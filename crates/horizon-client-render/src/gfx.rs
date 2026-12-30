//! GPU renderer: terrain, sky, block outline and HUD. Camera-relative section origins keep world coordinates precise.
use crate::{
    Result,
    block_entity_render::{
        Rest, SkullCandidates, StaticCacheFrameStats, StaticSectionRevision, StaticSectionSnapshot,
        StillSkullFrame,
    },
    environment::Sky,
    fast_hash::FxHashMap,
    graphics::GraphicsApi,
    hud::{HudBatch, HudRenderer},
    mesher::{Part as Quads, SectionMesh, Sides, TerrainVertex, Vertex, narrow, packed},
    section_mask::SectionMask,
    sprites::SpriteAnimation,
};
use clouds::PreparedClouds;
use display_watch::{
    DISPLAY_POLL, DisplayWatch, flush_display_log, log_os_reported, window_on_wayland,
};
#[cfg(test)]
use display_watch::{macos_hdr, os_reported};
#[cfg(any(test, feature = "test-support"))]
use glam::Vec4;
use glam::{DVec3, Mat4, Vec3};
use pack_atlas::TerrainInput;
use shadow_lists::ShadowRanges;
use std::{
    collections::HashMap,
    path::PathBuf,
    sync::Arc,
    time::{Duration, Instant},
};
use wgpu::util::DeviceExt;
use winit::window::Window;
use world_features::QuadCounts;
// RenderPipelines.CRUMBLING: dst * src + src * dst, alpha replaced.
const CRUMBLING_BLEND: wgpu::BlendState = wgpu::BlendState {
    color: wgpu::BlendComponent {
        src_factor: wgpu::BlendFactor::Dst,
        dst_factor: wgpu::BlendFactor::Src,
        operation: wgpu::BlendOperation::Add,
    },
    alpha: wgpu::BlendComponent::REPLACE,
};
/// `TerrainVertex` for `vs_terrain`: position, UV, layer, light, colour.
const TERRAIN_ATTRIBUTES: [wgpu::VertexAttribute; 5] =
    wgpu::vertex_attr_array![0=>Float32x3,1=>Uint16x2,2=>Uint16,4=>Uint8x2,3=>Unorm8x4];

/// entity.wgsl after the OverlayTexture constants it reads.
pub(crate) fn entity_shader() -> String {
    world_warp::with_warp(
        &(crate::overlay::wgsl_constants() + wgsl_prefix::HDR_LIGHT + include_str!("entity.wgsl")),
    )
}

fn no_pack_hdr_gain(layered: bool, pack: bool, world: bool) -> bool {
    layered && !pack && world
}

/// Whether the player's TAA may run this frame: not at the title, not under a `shaders/` pack
/// (`shaders_pack`), and under a native one only where the renderer resolves its world
/// (`Capabilities::engine_resolve`: no post chain, a frame of gamma light).
fn taa_allowed(title: bool, shaders_pack: bool, executor: Option<external::Capabilities>) -> bool {
    !title && !shaders_pack && executor.is_none_or(|c| c.engine_resolve || c.chain_resolve)
}

/// Engine TAA and frame generation reproject the world with its depth, which the hand
/// leaves untouched. Keep the hand in the overlay when either resolves this frame.
fn scene_hand_allowed(taa_allowed: bool, taa_enabled: bool, frame_generation: bool) -> bool {
    !(frame_generation || (taa_allowed && taa_enabled))
}

/// What TAA's history is drawn under this frame: a native pack's world frame (`pack`) is lit
/// for the display its `Frame` describes; any other frame keys as without a pack.
fn taa_light_key(
    pack: bool,
    display: output::DisplayValues,
    gain: bool,
    settings: [f32; 4],
) -> world_post::LightKey {
    if pack {
        world_post::LightKey::Pack(display)
    } else {
        world_post::LightKey::engine(gain, settings)
    }
}

pub(in crate::gfx) fn terrain_shader() -> String {
    let terrain = include_str!("terrain.wgsl");
    let terrain = match bound_sprite_arrays() > SPRITE_ARRAYS {
        true => more_sprite_arrays(terrain),
        false => terrain.to_owned(),
    };
    let terrain = match WITHOUT_EMISSIVE.load(std::sync::atomic::Ordering::Relaxed) {
        true => without_emissive(&terrain),
        false => terrain,
    };
    world_warp::with_warp(&(wgsl_prefix::HDR_LIGHT.to_owned() + &terrain))
}

/// Whether the renderer's terrain shaders look for no emissive overlays (terrain.wgsl's
/// `EMISSIVE_LAYERS`): on OpenGL, until there are some (`native_emissive::wanted`).
static WITHOUT_EMISSIVE: std::sync::atomic::AtomicBool = std::sync::atomic::AtomicBool::new(false);

fn without_emissive(terrain: &str) -> String {
    terrain.replacen(
        "override EMISSIVE_LAYERS: bool = true;",
        "override EMISSIVE_LAYERS: bool = false;",
        1,
    )
}

/// terrain.wgsl with [`MORE_SPRITE_ARRAYS`] arrays: `sprites_8`... at bindings 13 and up,
/// and the samplers' switches reaching them.
fn more_sprite_arrays(terrain: &str) -> String {
    let last = "@group(0) @binding(11) var sprites_7: texture_2d_array<f32>;";
    let more: String = (SPRITE_ARRAYS..MORE_SPRITE_ARRAYS)
        .map(|i| {
            format!(
                "\n@group(0) @binding({}) var sprites_{i}: texture_2d_array<f32>;",
                MORE_ARRAYS_BINDING + i - SPRITE_ARRAYS
            )
        })
        .collect();
    let mut out = terrain.replacen(last, &format!("{last}{more}"), 1);
    for (call, args) in [
        ("textureSampleGrad", "sprite_sampler, uv, l, dx, dy"),
        ("textureSampleLevel", "sprite_sampler, uv, l, lod"),
    ] {
        let default = format!("default: {{ return {call}(sprites_7, {args}); }}");
        let cases: String = (SPRITE_ARRAYS - 1..MORE_SPRITE_ARRAYS - 1)
            .map(|i| format!("case {i}u: {{ return {call}(sprites_{i}, {args}); }}\n        "))
            .collect();
        let last = MORE_SPRITE_ARRAYS - 1;
        let new_default = format!("default: {{ return {call}(sprites_{last}, {args}); }}");
        out = out.replacen(&default, &format!("{cases}{new_default}"), 1);
    }
    out
}

fn border_shader() -> String {
    world_warp::with_warp(&(wgsl_prefix::HDR_LIGHT.to_owned() + include_str!("border.wgsl")))
}

fn entity_binding_entries() -> [wgpu::BindGroupLayoutEntry; 8] {
    let vf = wgpu::ShaderStages::VERTEX_FRAGMENT;
    let entry = |binding, visibility, ty| wgpu::BindGroupLayoutEntry {
        binding,
        visibility,
        ty,
        count: None,
    };
    [
        entry(
            0,
            vf,
            wgpu::BindingType::Buffer {
                ty: wgpu::BufferBindingType::Uniform,
                has_dynamic_offset: false,
                min_binding_size: None,
            },
        ),
        entry(
            1,
            vf,
            wgpu::BindingType::Texture {
                sample_type: wgpu::TextureSampleType::Float { filterable: true },
                view_dimension: wgpu::TextureViewDimension::D2,
                multisampled: false,
            },
        ),
        entry(
            2,
            vf,
            wgpu::BindingType::Sampler(wgpu::SamplerBindingType::Filtering),
        ),
        entry(
            3,
            vf,
            wgpu::BindingType::Texture {
                sample_type: wgpu::TextureSampleType::Float { filterable: true },
                view_dimension: wgpu::TextureViewDimension::D2,
                multisampled: false,
            },
        ),
        entry(
            4,
            vf,
            wgpu::BindingType::Sampler(wgpu::SamplerBindingType::Filtering),
        ),
        entry(
            5,
            vf,
            wgpu::BindingType::Texture {
                sample_type: wgpu::TextureSampleType::Float { filterable: true },
                view_dimension: wgpu::TextureViewDimension::D2,
                multisampled: false,
            },
        ),
        entry(
            6,
            vf,
            wgpu::BindingType::Sampler(wgpu::SamplerBindingType::Filtering),
        ),
        entry(
            7,
            vf,
            wgpu::BindingType::Texture {
                sample_type: wgpu::TextureSampleType::Float { filterable: true },
                view_dimension: wgpu::TextureViewDimension::D2,
                multisampled: false,
            },
        ),
    ]
}

const ENTITY_ATTRIBUTES: [wgpu::VertexAttribute; 7] = wgpu::vertex_attr_array![0=>Float32x3,1=>Float32x2,2=>Uint32,3=>Unorm8x4,4=>Uint8x4,5=>Snorm8x4,6=>Float32x2];

/// The depth bias entities and the first-person hand draw with.
const ENTITY_BIAS: wgpu::DepthBiasState = wgpu::DepthBiasState {
    constant: 128,
    slope_scale: 0.0,
    clamp: 0.0,
};

struct EntityPipelineOptions<'a> {
    label: &'a str,
    cull_mode: Option<wgpu::Face>,
    depth_write: bool,
    compare: wgpu::CompareFunction,
    bias: wgpu::DepthBiasState,
    blend: wgpu::BlendState,
    clouds: bool,
    /// `vs_entity` for the entity vertex layout. Clouds enter at `vs_cloud` and `fs_cloud`.
    vertex: &'a str,
    fragment: &'a str,
    write_mask: wgpu::ColorWrites,
}

/// Constructs the entity shader pipelines shared by the renderer and its pixel tests.
fn entity_pipeline_factory<'a>(
    kept: &'a reuse::On<'a>,
    entity_layout: &'a wgpu::PipelineLayout,
    cloud_layout: &'a wgpu::PipelineLayout,
    entity_shader: &'a wgpu::ShaderModule,
    entity_vertex: &'a [Option<wgpu::VertexBufferLayout<'a>>],
    frame_format: wgpu::TextureFormat,
    linear: bool,
) -> impl Fn(EntityPipelineOptions<'_>) -> wgpu::RenderPipeline + Copy + 'a {
    move |options| {
        let EntityPipelineOptions {
            label,
            cull_mode,
            depth_write,
            compare,
            bias,
            blend,
            clouds,
            vertex,
            fragment,
            write_mask,
        } = options;
        kept.create_render_pipeline(&wgpu::RenderPipelineDescriptor {
            label: Some(label),
            layout: Some(if clouds { cloud_layout } else { entity_layout }),
            vertex: wgpu::VertexState {
                module: entity_shader,
                entry_point: Some(if clouds { "vs_cloud" } else { vertex }),
                compilation_options: Default::default(),
                buffers: if clouds {
                    &crate::clouds::INSTANCES
                } else {
                    entity_vertex
                },
            },
            primitive: wgpu::PrimitiveState {
                cull_mode,
                ..Default::default()
            },
            depth_stencil: Some(wgpu::DepthStencilState {
                format: wgpu::TextureFormat::Depth32Float,
                depth_write_enabled: Some(depth_write),
                depth_compare: Some(compare),
                stencil: Default::default(),
                bias,
            }),
            multisample: Default::default(),
            fragment: Some(wgpu::FragmentState {
                module: entity_shader,
                entry_point: Some(if clouds { "fs_cloud" } else { fragment }),
                compilation_options: wgpu::PipelineCompilationOptions {
                    constants: &linear_blend::frame_constants(frame_format, linear),
                    ..Default::default()
                },
                targets: &[Some(wgpu::ColorTargetState {
                    format: frame_format,
                    blend: Some(blend),
                    write_mask,
                })],
            }),
            multiview_mask: None,
            cache: None,
        })
    }
}

/// The static block-entity vertex entry point shares entity shading but lives
/// in its own source file and pipeline.
fn static_entity_shader() -> String {
    entity_shader() + include_str!("static_entity.wgsl")
}

mod block_instances;
#[cfg(test)]
mod crumbling_tests;
mod entity_batch;
mod entity_outline;
#[cfg(any(test, feature = "test-support"))]
#[doc(hidden)]
pub mod entity_pixel_test;
mod fluid;
mod hand_pipelines;
mod prepared_model;
mod still_skulls;
pub use block_instances::{BannerDraws, BlockInstances};
#[cfg(feature = "test-support")]
thread_local! {
    static FAIL_CLASSIC_PACK_THREAD: std::cell::Cell<bool> = const { std::cell::Cell::new(false) };
}

/// Make the next classic pack build on this thread fail to start.
#[cfg(feature = "test-support")]
pub fn fail_next_classic_pack_thread() {
    FAIL_CLASSIC_PACK_THREAD.with(|flag| flag.set(true));
}

#[cfg(feature = "test-support")]
thread_local! {
    static ABANDON_HUD_ANIMATION_TICK: std::cell::Cell<Option<u64>> = const { std::cell::Cell::new(None) };
    static ABANDONED_HUD_ANIMATION_TICK: std::cell::Cell<Option<u64>> = const { std::cell::Cell::new(None) };
}

/// Give up the real frame at this texture tick just after its HUD animation commands were recorded.
#[cfg(feature = "test-support")]
pub fn abandon_hud_animation_frame_at(tick: u64) {
    ABANDON_HUD_ANIMATION_TICK.with(|armed| assert!(armed.replace(Some(tick)).is_none()));
    ABANDONED_HUD_ANIMATION_TICK.with(|done| assert!(done.get().is_none()));
}

/// The controlled abandonment that actually ran, not merely the requested tick.
#[cfg(feature = "test-support")]
pub fn take_abandoned_hud_animation_tick() -> Option<u64> {
    ABANDONED_HUD_ANIMATION_TICK.with(|done| done.take())
}

#[cfg(feature = "test-support")]
pub use prepared_model::fail_next_prepared_upload;
pub use prepared_model::{
    PreparedInstanceBuilder, PreparedModelDraw, PreparedModelInstance, PreparedModelVertex,
    PreparedModels, camera_matrix,
};
#[cfg(feature = "test-support")]
pub use prepared_model::{
    cap_prepared_instance_slots, capped_prepared_room, set_test_prepared_generation,
    test_prepared_generation,
};
mod block_entity_positions;
#[cfg(test)]
mod inter_stage_tests;
#[cfg(test)]
mod look_pack_tests;
mod msaa;
mod particle_expand;
pub use particle_expand::{ParticleQuad, ParticleQuads};
mod section_fade;
mod section_store;
#[cfg(test)]
mod sprite_arrays_tests;
mod terrain_model;
#[cfg(any(test, feature = "test-support"))]
pub(crate) mod test_gpu;
mod weather;
mod world_text;
use cull::occlusion_culling_requested;
use entity_batch::EntityBatch;
pub use entity_batch::{
    ADDITIVE_PARTICLE_OVERLAY, ARMOR_GLINT_ONLY_OVERLAY, BANNER_PATTERN, CORE_ITEM_QUAD,
    DISSOLVE_OVERLAY, DRAGON_RAYS_OVERLAY, DYNAMIC_OPAQUE_OVERLAY, DYNAMIC_TRANSLUCENT_OVERLAY,
    ENERGY_SWIRL_OVERLAY, FADED_GLINT_ITEM_OVERLAY, FLUID_OVERLAY, OIT_ENTITY, SHADOW_OVERLAY,
    TERRAIN_MODEL_CUTOUT_MIPPED_OVERLAY, TERRAIN_MODEL_CUTOUT_OVERLAY, TERRAIN_MODEL_SOLID_OVERLAY,
    TERRAIN_MODEL_TRANSLUCENT_OVERLAY, TEXT_POLYGON_OFFSET_OVERLAY, TRANSLUCENT_GLINT_ITEM_OVERLAY,
    TRANSLUCENT_ITEM_OVERLAY, TRANSLUCENT_PARTICLE_OVERLAY, WATER_MASK_OVERLAY, WORLD_TEXT_OVERLAY,
    WORLD_TEXT_POLYGON_OFFSET_OVERLAY, collect_dynamic_texture_runs, dynamic_texture_handle,
    encode_dynamic_texture_handle, is_dynamic_overlay, is_native_terrain, mark_oit,
};
use external::{shadow_box, shadow_runs, sort_shadow_sections};
pub use frustum::{Cull, Frusta, JoinedFrusta, ShadowCull};
use frustum::{block_entities_within_reach, frustum, shadow_casters, taa_frustum};
use section_fade::{
    CHUNK_VISIBILITY_THRESHOLD, FadeInputs, chunk_visibility, fade_millis, section_instance,
    section_visibility,
};
pub use view::{View, ViewSet};

/// Window.getAppropriateLineWidth, in framebuffer pixels.
pub fn outline_width(width: u32) -> f32 {
    2.5f32.max(width as f32 / 1920.0 * 2.5)
}

/// ScreenSize, stroke width and ProjectionType.PERSPECTIVE layering.
pub fn outline_params(width: u32, height: u32) -> [f32; 4] {
    [
        width as f32,
        height.max(1) as f32,
        outline_width(width),
        1.0 - 1.0 / 4096.0,
    ]
}

/// How far a view's merged quads stand out of their edges (terrain.wgsl's `merged_position`), in
/// blocks per block of distance from its eye: an eighth of its pixel.
fn merged_spread(tan_half_fov: f32, height: u32) -> f32 {
    tan_half_fov / (4.0 * height.max(1) as f32)
}

/// Camera-relative segment endpoints; no shape expansion in vanilla 26.3.
pub fn outline_vertices(edges: &[[f64; 6]], camera: glam::DVec3) -> Vec<[f32; 6]> {
    let mut out = Vec::with_capacity(edges.len());
    outline_vertices_into(edges, camera, &mut out);
    out
}

fn outline_vertices_into(edges: &[[f64; 6]], camera: glam::DVec3, out: &mut Vec<[f32; 6]>) {
    let camera = camera.to_array();
    out.clear();
    out.extend(
        edges
            .iter()
            .map(|e| std::array::from_fn(|i| (e[i] - camera[i % 3]) as f32)),
    );
}

/// `DrawableGizmoPrimitives.getGroup`: a line whose ARGB alpha is 255 joins the
/// opaque group, drawn with `RenderTypes.lines` (depth written); the rest
/// with `RenderTypes.linesTranslucentNoDepthWrite`.
fn debug_line_opaque(line: &[f32; 8]) -> bool {
    line[6].to_bits() >> 24 == 0xFF
}

/// The depth-tested gizmo lines in their upload order: the opaque group first,
/// then the translucent one, each in submission order.
fn debug_lines_opaque_first(lines: &[[f32; 8]]) -> impl Iterator<Item = &[f32; 8]> {
    let opaque = lines.iter().filter(|l| debug_line_opaque(l));
    opaque.chain(lines.iter().filter(|l| !debug_line_opaque(l)))
}

/// Whether Translucent Batching is on: where
/// indirect multi-draws take its batches. OpenGL needs the native list command too,
/// otherwise the backend loops over the entries on the CPU.
/// Frames drawn flat (Metal, Intel Gen11/Gen12's Vulkan driver) take it too: their
/// translucent calls then come one per page of its arena rather than about one per section.
fn translucent_batchable(info: &wgpu::AdapterInfo, multi_draw: bool, gl_multi_draw: bool) -> bool {
    multi_draw && (info.backend != wgpu::Backend::Gl || gl_multi_draw)
}

/// The parts of a mesh's solid quads that its draws hold, each with its group: group 0's draws
/// come first (`[..opaque_end]`), then group 1's (`[cutout_start..]`). Without `split`, one
/// group of every quad. The two solid passes (`splits_solid`) put a fading mesh's quads
/// all in the cutout pass, whose shader fades them. A shader pack drawing solid and cutout
/// terrain with programs of their own (`pack`, `PackPost::split_terrain`) picks a quad's part by
/// its layer alone, fading or not, but a distant tile's lava by its sprite, which the mesh's
/// parts don't know: each part's program gets all of a tile's quads, and leaves out the others.
fn solid_parts(split: bool, pack: bool, fading: bool, tile: bool) -> &'static [(u8, Quads)] {
    match (split, pack, fading, tile) {
        (false, ..) => &[(0, Quads::All)],
        (true, true, _, true) => &[(0, Quads::All), (1, Quads::All)],
        (true, true, _, false) | (true, false, false, _) => {
            &[(0, Quads::Opaque), (1, Quads::Cutout)]
        }
        (true, false, true, _) => &[(1, Quads::All)],
    }
}

/// Where Metal's opaque pass ends and its cutout pass starts in phase 1's draws, for the game's
/// own passes. Lists laid out for a split pack (`pack_split`) put a fading section's opaque
/// quads in the first group, which the opaque pass clips: both passes then take all of phase 1.
fn metal_solid_bounds(
    pack_split: bool,
    opaque_end: usize,
    cutout_start: usize,
    phase1_draws: u32,
) -> (u32, u32) {
    if pack_split {
        (phase1_draws, 0)
    } else {
        (opaque_end as u32, cutout_start as u32)
    }
}

/// Whether the adapter is one of Apple's tiled GPUs, where a discard costs
/// hidden-surface removal. Metal is just the API on a Mac — Intel and AMD
/// Macs use it too, with no tiled-memory discard penalty. Metal reports no PCI
/// vendor, so the name is what tells Apple's GPUs apart.
fn tiled_solid_gpu(info: &wgpu::AdapterInfo) -> bool {
    info.backend == wgpu::Backend::Metal && info.name.starts_with("Apple")
}

/// Whether solid terrain draws in two passes, opaque quads through a shader that never
/// discards and then the cutout ones: on Apple's tiled GPUs, and on Intel's integrated GPUs
/// under Vulkan. There the pixels, not the second pass's draws, are the dear part: on a UHD
/// Graphics 620 a fixed scene took 15 to 25% less GPU time.
fn splits_solid(info: &wgpu::AdapterInfo) -> bool {
    let intel_integrated = info.backend == wgpu::Backend::Vulkan
        && info.vendor == 0x8086
        && info.device_type == wgpu::DeviceType::IntegratedGpu;
    tiled_solid_gpu(info) || intel_integrated
}

/// The vertices flat draws bind for a call's page key: a page of the section arena, or of
/// the translucent arena up to its last range in use (`flat::TRANSLUCENT_KEYS`).
fn flat_vertices<'a>(
    arena: &'a arena::Arena,
    translucent: Option<&'a arena::Arena>,
) -> impl Fn(u32) -> wgpu::BufferSlice<'a> + Copy {
    move |key| match (translucent, key.checked_sub(flat::TRANSLUCENT_KEYS)) {
        (Some(translucent), Some(page)) => translucent.binding(page),
        _ => arena.buffer(key).slice(..),
    }
}

/// Sentinel `index_page` in `draw_pages` for translucent draws that bind the
/// shared sequential quad index buffer `self.indices` directly (order-independent
/// transparency and flat `Centers::Coplanar` sections): vertices still come from
/// `translucent_arena`, with zero per-section `sorted_indices` VRAM allocation,
/// CPU upload, or `sorted_indices` page switches.
const UNSORTED_TRANSLUCENT_INDEX: u32 = u32::MAX;

/// Whether a section with `translucent` quads needs a dedicated slice in
/// `sorted_indices`: coplanar horizontal sections draw in exact order directly
/// through `UNSORTED_TRANSLUCENT_INDEX` (`self.indices`).
#[inline]
fn needs_sorted_indices(translucent: u32, sort: &translucency::SortState) -> bool {
    translucent > 0 && !sort.is_coplanar()
}

/// Quads of `Renderer::shared_quads`: a flat water plane is 256 faces, seen from both sides.
const SHARED_QUADS: u32 = 1024;

/// Puts a copy of the first `SHARED_QUADS` quads' indices in `arena`, the sorted indices,
/// unless `shared` already names one: coplanar sections draw them from the page sorted
/// sections bind, so that the two kinds share a multi-draw instead of each ending the
/// other's. Without room they draw through `indices`, as longer ones do.
fn share_quads(
    shared: &mut Option<(u32, u64)>,
    arena: &mut arena::Arena,
    uploads: &mut upload::Uploads,
    device: &wgpu::Device,
    encoder: &mut wgpu::CommandEncoder,
) {
    if shared.is_some() {
        return;
    }
    *shared = arena.alloc(device, encoder, u64::from(SHARED_QUADS) * 6);
    if let Some((page, start)) = *shared {
        let indices = rt::query::quad_index_data(SHARED_QUADS);
        uploads.buffer(
            encoder,
            arena.buffer(page),
            start * 4,
            bytemuck::cast_slice(&indices),
        );
    }
}

/// The index page and first index a section of `quads` translucent quads with no sorted
/// indices of its own (or, under OIT, any) draws through: `shared`'s where it holds them.
fn unsorted_indices(quads: u32, shared: Option<(u32, u64)>) -> (u32, u32) {
    match shared {
        Some((page, start)) if quads <= SHARED_QUADS => (page, start as u32),
        _ => (UNSORTED_TRANSLUCENT_INDEX, 0),
    }
}

/// The world's section lists and the arena pages they draw from, borrowed apart from the rest
/// of the renderer: a shader pack's shadow passes draw the light's lists through them.
#[derive(Clone, Copy)]
pub struct SectionLists<'a> {
    draws: &'a [[u32; 5]],
    pages: &'a [(u32, Option<u32>)],
    arena: &'a arena::Arena,
    translucent_arena: Option<&'a arena::Arena>,
    sorted_indices: &'a arena::Arena,
    /// The quad indices.
    pub indices: &'a wgpu::Buffer,
    /// The flat draws' lists, where they are made.
    pub flat: Option<&'a flat::Flat>,
    multi_draw: bool,
    /// The pages' quad looks, bound beside them while the pack's pipelines take them.
    looks: Option<&'a looks::LookGroups>,
}

impl<'a> SectionLists<'a> {
    /// `Renderer::draw_sections_from`.
    pub(super) fn draw(
        &self,
        pass: &mut wgpu::RenderPass<'_>,
        indirect: &wgpu::Buffer,
        base: u32,
        first: u32,
        count: u32,
        pulled: bool,
    ) {
        self.draw_paged(pass, indirect, base, first, count, pulled, &|_, _| {});
    }
    /// `draw`, calling `paged` with each run's arena page before drawing it: a shader pack's
    /// flat program binds that page's vertices for reading there, as it does before each of
    /// `flat::Flat::draw_with`'s calls.
    pub(super) fn draw_paged(
        &self,
        pass: &mut wgpu::RenderPass<'_>,
        indirect: &wgpu::Buffer,
        base: u32,
        first: u32,
        count: u32,
        pulled: bool,
        paged: &dyn Fn(&mut wgpu::RenderPass<'_>, u32),
    ) {
        let (draws, pages) = (self.draws, self.pages);
        let (mut i, end) = (first as usize, (first + count) as usize);
        while i < end {
            let (page, index_page) = pages[i];
            let run = pages[i..end]
                .iter()
                .take_while(|&&p| p == (page, index_page))
                .count();
            // Translucent draws, and only they, have sorted (or OIT-unsorted) index tags;
            // split, their large pages are bound up to their last range in use (`Arena::binding`).
            let (vertices, indices) = match (self.translucent_arena, index_page) {
                (Some(arena), Some(UNSORTED_TRANSLUCENT_INDEX)) => {
                    (arena.binding(page), self.indices.slice(..))
                }
                (Some(arena), Some(p)) => (arena.binding(page), self.sorted_indices.binding(p)),
                (None, Some(UNSORTED_TRANSLUCENT_INDEX)) => {
                    (self.arena.buffer(page).slice(..), self.indices.slice(..))
                }
                (_, p) => (
                    self.arena.buffer(page).slice(..),
                    p.map_or(self.indices, |p| self.sorted_indices.buffer(p))
                        .slice(..),
                ),
            };
            pass.set_vertex_buffer(0, vertices);
            if let Some(looks) = self.looks {
                let translucent = self.translucent_arena.is_some() && index_page.is_some();
                pass.set_bind_group(looks::GROUP, looks.page(page, translucent), &[]);
            }
            // The page's group, of the arena the draw's quads are in.
            let key = if index_page.is_some() && self.translucent_arena.is_some() {
                page + flat::TRANSLUCENT_KEYS
            } else {
                page
            };
            if pulled && let Some(group) = self.flat.and_then(|f| f.page_group(key)) {
                pass.set_bind_group(1, group, &[]);
            }
            paged(pass, page);
            pass.set_index_buffer(indices, wgpu::IndexFormat::Uint32);
            if self.multi_draw {
                let offset = indirect_offset(i, base);
                pass.multi_draw_indexed_indirect(indirect, offset, run as u32);
            } else {
                for d in &draws[i..i + run] {
                    pass.draw_indexed(d[2]..d[2] + d[0], d[3] as i32, d[4]..d[4] + 1);
                }
            }
            i += run;
        }
        if pages[first as usize..end]
            .iter()
            .any(|(_, sorted)| sorted.is_some_and(|p| p != UNSORTED_TRANSLUCENT_INDEX))
        {
            pass.set_index_buffer(self.indices.slice(..), wgpu::IndexFormat::Uint32);
        }
    }
    /// `flat_vertices` of these arenas.
    pub(super) fn flat_vertices(&self) -> impl Fn(u32) -> wgpu::BufferSlice<'a> + Copy {
        flat_vertices(self.arena, self.translucent_arena)
    }
}

/// Bytes of `texture` with every mip level of every layer.
pub(crate) fn texture_bytes(texture: &wgpu::Texture) -> u64 {
    let size = texture.size();
    let block = u64::from(texture.format().block_copy_size(None).unwrap_or(4));
    (0..texture.mip_level_count())
        .map(|level| {
            let side = |v: u32| u64::from((v >> level).max(1));
            side(size.width) * side(size.height) * block
        })
        .sum::<u64>()
        * u64::from(size.depth_or_array_layers)
        * u64::from(texture.sample_count())
}

/// Whether translucent quads have an arena of their own: with Translucent Batching
/// (`batching`), unless a shader pack's frames can draw terrain flat (as for `flat_frame`),
/// which reads them in the section arena through its tables: where flat draws exist and
/// are on (`flat_draws`), for a `shaders/` pack's terrain or water programs (`terrain`) or a shadow
/// pass (`shadow`: a `shaders/` pack's, or the `[shadow]` of one of Horizon's own).
fn translucent_split(batching: bool, flat_draws: bool, terrain: bool, shadow: bool) -> bool {
    batching && !(flat_draws && (terrain || shadow))
}

/// Windows Vulkan drivers on both GeForce and Radeon have drawn corrupt terrain
/// after travelling (#28198). Keep the wide layout there until the cause is isolated.
fn packed_wanted(backend: wgpu::Backend, windows: bool, setting: Option<&str>) -> bool {
    match setting {
        Some("0") => false,
        Some("1") => true,
        _ => !(windows && backend == wgpu::Backend::Vulkan),
    }
}

/// Whether a `shaders/` pack's shadow pass draws its solid list (draws `solid` of `draws`) with
/// indirect multi-draws over the quad indices, each at its section's base vertex, rather than
/// from the flat list (`flat::Flat::prepare`'s `skip`). Its program reads the arena page
/// itself and sees the same vertex index either way, the base vertex plus the quad's corner;
/// the frame no longer copies every index of the light's sections, its largest list, into the
/// flat list each frame and reads them back. Only where frames without a pack draw section by
/// section (`vanilla_flat` false, `flat::for_vanilla`: not where multi-draws are emulated or
/// mishandled), where the device runs each of the list's multi-draws as one command (`limit`,
/// `native_multi_draw_limit`; a page's run holds at most the whole list), as one replayed draw
/// by draw would turn the flat list's few calls into a command a draw, for a shadow program
/// without a geometry stage, which reads the flat list's indices itself (`program`), while
/// another draw keeps the frame flat, and unless `HORIZON_PACK_SHADOW_INDIRECT=0` (`wanted`).
fn pack_shadow_indirect(
    wanted: bool,
    limit: u32,
    vanilla_flat: bool,
    program: bool,
    draws: &[[u32; 5]],
    solid: std::ops::Range<usize>,
) -> bool {
    wanted
        && solid.len() <= limit as usize
        && !vanilla_flat
        && program
        && !solid.is_empty()
        && (draws.iter().enumerate()).any(|(i, d)| !solid.contains(&i) && d[0] > 0)
}

/// `pack_shadow_indirect`'s switch, for A/B checks: on unless `HORIZON_PACK_SHADOW_INDIRECT=0`.
fn pack_shadow_indirect_wanted() -> bool {
    static WANTED: std::sync::OnceLock<bool> = std::sync::OnceLock::new();
    *WANTED.get_or_init(|| std::env::var("HORIZON_PACK_SHADOW_INDIRECT").as_deref() != Ok("0"))
}

/// The most draws one of the device's indirect multi-draws may hold and still be one command,
/// 0 where they are replayed draw by draw or missing (`multi_draw`): all of them under DirectX 12
/// (`ExecuteIndirect`); on Vulkan up to `maxDrawIndirectCount` with `multiDrawIndirect`
/// (`horizon_hdr::vulkan_multi_draw_limit`), past which wgpu-hal issues one
/// `vkCmdDrawIndexedIndirect` a draw. Keep the shadow and quad culling paths off on Metal
/// and OpenGL, even where GL offers native lists for translucent batching.
fn native_multi_draw_limit(adapter: &wgpu::Adapter, multi_draw: bool) -> u32 {
    match adapter.get_info().backend {
        _ if !multi_draw => 0,
        wgpu::Backend::Dx12 => u32::MAX,
        #[cfg(not(target_vendor = "apple"))]
        wgpu::Backend::Vulkan => horizon_hdr::vulkan_multi_draw_limit(adapter).unwrap_or(0),
        _ => 0,
    }
}

/// Where draw `i`'s `DrawIndexedIndirectArgs` sit in an indirect buffer that holds them from
/// draw `base` on: 20 bytes a draw.
fn indirect_offset(i: usize, base: u32) -> u64 {
    (i - base as usize) as u64 * 20
}

/// What a frame writes to its indirect buffer: the byte offset, and the draws whose
/// `DrawIndexedIndirectArgs` (index count, instance count, first index, base vertex, first
/// instance) go there, each where `SectionLists::draw_paged` reads it (`indirect_offset` from
/// draw 0). A frame drawn section by section gives all of its draws, as listed, where it has
/// indirect multi-draws (`multi_draw`; elsewhere each draw is a call of its own). A flat frame
/// gives only the shadow camera's solid draws a `shaders/` pack draws indirectly (`shadow`,
/// `pack_shadow_indirect`), at their base vertices, each turned into instance 0 as the flat
/// list's calls draw theirs, which is what `gl_InstanceID` reads there.
fn indirect_upload(
    draws: &mut [[u32; 5]],
    flat_frame: bool,
    shadow: Option<std::ops::Range<usize>>,
    multi_draw: bool,
) -> Option<(u64, std::ops::Range<usize>)> {
    let range = if flat_frame {
        let range = shadow?;
        for d in &mut draws[range.clone()] {
            d[4] = 0;
        }
        range
    } else if multi_draw && !draws.is_empty() {
        0..draws.len()
    } else {
        return None;
    };
    Some((indirect_offset(range.start, 0), range))
}

/// Whether a frame may use the visibility buffer alongside mesh shaders: visibility
/// resolve only shades mesh pages, so resident far-terrain LOD tiles disable it on mesh
/// frames (keeping hardware mesh shaders active via the color pass).
fn mesh_vis_frame_allowed(mesh_frame: bool, lods_empty: bool) -> bool {
    !mesh_frame || lods_empty
}

/// Indirect draw ranges (`0..solid_draws`) for far-terrain LOD solid draws in a mesh
/// frame, where near-section solid draws are handled by the mesh pipeline and `self.draws`
/// begins with the LOD solid draws. Returns `(opaque_or_all, cutout)` ranges; when
/// `solid_draws == 0`, both ranges are empty.
fn mesh_lod_solid_ranges(
    split_solid: bool,
    opaque_end: usize,
    cutout_start: usize,
    solid_draws: u32,
) -> (std::ops::Range<u32>, std::ops::Range<u32>) {
    if solid_draws == 0 {
        return (0..0, 0..0);
    }
    if split_solid {
        (0..opaque_end as u32, cutout_start as u32..solid_draws)
    } else {
        (0..solid_draws, 0..0)
    }
}

/// On Vulkan and Metal, naga's SPIR-V and MSL writers leave a loop they prove finite without the
/// bound wgpu forces on every loop (`naga::back::bounded_loop`, THIRD_PARTY_NOTICES.md), so the
/// driver's compiler sees its trip count; its HLSL writer still bounds them all.
/// `HORIZON_SHADER_LOOP_PROOFS=0` bounds every loop of every shader again, for A/B checks: read
/// once, before the renderer makes its first pipeline.
fn shader_loop_proofs() {
    static READ: std::sync::Once = std::sync::Once::new();
    READ.call_once(|| {
        if std::env::var("HORIZON_SHADER_LOOP_PROOFS").as_deref() == Ok("0") {
            naga::back::bounded_loop::set_enabled(false);
            log::info!(
                "Horizon renderer: HORIZON_SHADER_LOOP_PROOFS=0: every shader loop keeps wgpu's bound"
            );
        }
    });
}

pub(crate) mod animate;
pub mod api_trial;
mod arena;
pub mod capture;
mod celestial;
mod census;
mod clouds;
pub mod compositor;
pub(crate) mod core_lightmap;
pub(crate) mod core_lines;
pub(crate) mod core_models;
pub(crate) mod core_sky;
pub(crate) mod core_text;
pub(crate) mod core_water;
mod cull;
mod display_watch;
mod dx12_compiler;
mod end_sky;
pub mod entity_skin;
pub mod external;
mod flat;
mod frame_export;
mod frame_gen;
mod frame_start;
#[cfg(any(test, feature = "test-support"))]
mod lightmap_test_support;
pub use frame_export::{ExportFrame, FRAME_EXPORT_STALL_TIMEOUT};
pub(crate) mod frame_targets;
mod frustum;
mod gpu_culling;
mod gpu_wait;
mod hdr;
mod hdr_icc;
mod hdr_start;
mod hdr_stats;
pub(crate) mod hud_coverage;
mod in_flight;
mod material_animate;
#[cfg(test)]
mod material_animation_tests;
mod quad_cull;
pub mod safe_start;
#[cfg(test)]
mod screen_blend_tests;
pub use hdr::{Calibration as HdrCalibration, Output as HdrOutput};
pub use output::{DisplayReading, EffectiveOutput, FrameConfiguration, FrameRequest};

pub mod block_grid;
pub mod block_light;
mod custom_sky;
mod displace;
mod frame_policy;
pub mod lightning;
mod linear_blend;
pub mod ray_lights;
#[cfg(test)]
use frame_policy::frame_format;
use frame_policy::{frame_configuration, hand_depth_store, horizon_tone_curve, overlay_format};
mod lod;
mod looks;
#[cfg(any(test, feature = "test-support"))]
pub use looks::PartLooks;
mod mod_celestial;
pub mod mod_pipelines;
pub mod native_entity;
mod native_executor;
mod native_material;
mod native_pack;
mod native_pack_async;
pub use native_pack_async::{NativePackData, NativePackOutcome};
mod motion_field;
mod motion_guide;
mod native_post;
use crate::render_slots as native_render;
use crate::section_map::SectionMap;
mod deferred;
mod native_shadow;
mod native_sky;
mod occlusion;
pub use occlusion::Occlusion;
mod oit;
mod oit_features;
pub(crate) mod output;
mod output_apply;
mod pack_atlas;
pub(crate) use pack_atlas::stitch::stitch_rectangles;
mod pack_center_depth;
pub mod pack_draw;
mod pack_entities;
mod pack_hand;
mod pack_images;
mod pack_lines;
mod pack_loading;
mod pack_post;
mod pack_primitives;
mod pack_shadow;
mod pack_sky;
mod pack_textures;
pub mod pack_timing;
pub mod pack_uniforms;
mod pack_visibility;
mod pack_weather;
mod pass_timing_api;
mod tune;
use pass_timing_api::{after_culling_pass, pixel_count, world_pass_after_culling};
mod not_drawn;
pub use not_drawn::NotDrawn;
mod page_runs;
pub mod panorama;
mod readback;
mod resident;
pub(crate) mod reuse;
use reuse::together;
mod rt;
mod screenshot;
pub use screenshot::{PendingScreenshot, ScreenshotSave};
mod screenshot_readback;
mod shadow_lists;
#[doc(hidden)]
pub mod stars;
mod static_block_entities;
mod surface_setup;
use surface_setup::{AdapterChoice, AdapterFailure, open_adapter, pick_adapter, set_up_surface};
mod off_page;
use off_page::move_off_page;
pub mod submit;
mod sunrise_fan;
mod timing;
pub mod translucency;
pub(crate) mod upload;
mod upload_cache;
mod upload_retry;
use upload_retry::UploadRetries;
pub mod cube_capture;
mod view;
mod view_sections;
mod visbuffer;
mod water_mirror;
mod wgsl_prefix;
mod world_features;
mod world_handover;
mod world_oit;
mod world_post;
pub mod world_primitives;
mod world_views;
pub mod world_warp;
pub use world_warp::WorldWarp;

/// A section's instance: its camera-relative origin and, in `w`, the step of
/// its fixed-point UVs (`terrain.wgsl`'s `terrain_uv`).
/// The world pass again after occlusion culling's test: it loads both
/// targets (phase 2 draws over phase 1, reading the test's results).
/// `LevelRenderer.addSkyPass`: fluids and camera effects block the sky pass.
/// The fog colour and distances of the renderer's `Globals` (`fog_color`; `fog`: the
/// environment's start and end, the render distance's start and end): what terrain.wgsl's
/// `apply_fog` mixes, and what a shader pack that fogs its stages itself reads
/// (`Frame.fog_environment`, `fog_render`).
pub(crate) fn fog_uniform(frame: &Frame) -> ([f32; 4], [f32; 4]) {
    if let Some(f) = frame.fog {
        (
            f.color,
            [
                f.environmental_start,
                f.environmental_end,
                f.render_distance_start,
                f.render_distance_end,
            ],
        )
    } else if frame.underwater {
        (
            [
                frame.water_fog[0],
                frame.water_fog[1],
                frame.water_fog[2],
                1.0,
            ],
            [-8.0, 96.0, -8.0, 96.0],
        )
    } else {
        let d = frame.distance;
        (
            [
                frame.sky.fog_color[0],
                frame.sky.fog_color[1],
                frame.sky.fog_color[2],
                1.0,
            ],
            // FogRenderer: render-distance fog starts at max(d - 16, 0)... d.
            {
                let (start, end) = frame.environment_fog.unwrap_or((f32::MAX, f32::MAX));
                [start, end, (d - d.min(64.0) * 0.25).max(0.0), d]
            },
        )
    }
}

fn sky_open(frame: &Frame) -> bool {
    !frame.sky_blocked
}

/// The Overworld-style sky (disc, sunset, stars, void) draws this frame.
fn sky_visible(frame: &Frame) -> bool {
    !frame.title && frame.skybox && sky_open(frame)
}

/// The End during the dragon fight, whose world fog leaves out vanilla's sky: a shader pack's
/// `gbuffers_skybasic` still draws a fan around the horizon (`pack_sky`), as our probe packs read
/// it in Iris 1.11.7.
fn end_fog_sky(frame: &Frame) -> bool {
    !frame.title && frame.end_sky && frame.boss_world_fog
}

/// The vanilla-equivalent celestial parts the renderer leaves out for a mod-owned dimension.
/// A shader pack's own replacement sky remains responsible for its custom output.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
pub struct CelestialVisibility {
    pub hide_sun: bool,
    pub hide_moon: bool,
    pub hide_sunrise: bool,
}

/// The world pass's part that draws a shader pack's solid terrain: the world's colour and
/// depth loaded, and its `surface` target, cleared on the first of these passes, with its
/// `albedo` target where the pack has one (`[material] surface_albedo`). The translucent terrain's
/// pass is the same with the translucent surface as `surface` (`[material] translucent_surface`).
fn surface_pass<'e>(
    encoder: &'e mut wgpu::CommandEncoder,
    view: &wgpu::TextureView,
    surface: &wgpu::TextureView,
    albedo: Option<&wgpu::TextureView>,
    depth: &wgpu::TextureView,
    clear_surface: bool,
    clear_albedo: bool,
    timestamp_writes: Option<wgpu::RenderPassTimestampWrites<'_>>,
) -> wgpu::RenderPass<'e> {
    let keep = |load| wgpu::Operations {
        load,
        store: wgpu::StoreOp::Store,
    };
    let pack_load = |clear| {
        if clear {
            wgpu::LoadOp::Clear(wgpu::Color::TRANSPARENT)
        } else {
            wgpu::LoadOp::Load
        }
    };
    let mut targets = vec![
        Some(wgpu::RenderPassColorAttachment {
            view,
            resolve_target: None,
            depth_slice: None,
            ops: keep(wgpu::LoadOp::Load),
        }),
        Some(wgpu::RenderPassColorAttachment {
            view: surface,
            resolve_target: None,
            depth_slice: None,
            ops: keep(pack_load(clear_surface)),
        }),
    ];
    if let Some(albedo) = albedo {
        targets.push(Some(wgpu::RenderPassColorAttachment {
            view: albedo,
            resolve_target: None,
            depth_slice: None,
            ops: keep(pack_load(clear_albedo)),
        }));
    }
    encoder.begin_render_pass(&wgpu::RenderPassDescriptor {
        label: Some("Horizon world, pack terrain"),
        timestamp_writes,
        color_attachments: &targets,
        depth_stencil_attachment: Some(wgpu::RenderPassDepthStencilAttachment {
            view: depth,
            depth_ops: Some(wgpu::Operations {
                load: wgpu::LoadOp::Load,
                store: wgpu::StoreOp::Store,
            }),
            stencil_ops: None,
        }),
        ..Default::default()
    })
}
/// The point a `shaders/` pack's terrain is drawn relative to: the camera with the fraction of
/// each coordinate rounded to the nearest 1/65536 block. Read back with a probe pack of ours,
/// Iris 1.11.7's terrain `gl_Vertex` is the block's position minus this, for cameras from 13
/// to 40000 blocks out (#8464); `cameraPosition` and the matrices keep the exact camera. Off by
/// up to 2^-17 blocks, a fragment on a texel boundary of the shadow map reads the other texel.
fn pack_terrain_camera(camera: DVec3) -> DVec3 {
    let whole = camera.floor();
    whole + ((camera - whole) * 65536.0).round() / 65536.0
}
/// Which terrain a shader pack draws this frame, solid and translucent apart: `ready` when the
/// pack takes terrain and the frame's vertices are laid out as its programs read them, `has` what
/// it has programs for. The game draws the rest.
fn pack_terrain_draws(ready: bool, has: (bool, bool)) -> (bool, bool) {
    (ready && has.0, ready && has.1)
}
/// A new value for `Renderer::block_entity_revision`.
fn next_block_entity_revision() -> u64 {
    static NEXT: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(0);
    NEXT.fetch_add(1, std::sync::atomic::Ordering::Relaxed)
}

#[repr(C)]
#[derive(Clone, Copy, bytemuck::Pod, bytemuck::Zeroable)]
struct Globals {
    view_proj: [[f32; 4]; 4],
    fog_color: [f32; 4],
    fog: [f32; 4],
    sky_color: [f32; 4],
    misc: [f32; 4],
    inverse_view: [[f32; 4]; 4],
    sunrise: [f32; 4],
    sun: [f32; 4],
    /// x: sky fog end, y: cloud fog end, z: dark disc (camera below the horizon),
    /// w: the glint strength (`GlintAlpha`).
    fog_ends: [f32; 4],
    /// Atlas rects (u0, v0, width, height) of end_sky.png and end_portal.png.
    end_portal_sprites: [[f32; 4]; 2],
    /// x: vanilla's `GameTime` uniform; y: nether cardinal lighting; z: how many
    /// `dynamic_lights` are set; w: the glint scroll clock (`Glint::scroll_ticks`).
    time: [f32; 4],
    /// Atlas rect of a destroy stage (entity.wgsl takes only its size: every stage's is the same,
    /// and each crack carries its own stage's origin).
    crumbling_sprite: [f32; 4],
    /// Framebuffer size, selection stroke width, perspective layering scale.
    outline_params: [f32; 4],
    /// Horizon Extras' dynamic lights: camera-relative position and level (`dynamic_light`).
    dynamic_lights: [[f32; 4]; crate::dynamic_light::MAX],
    colored_lights: [crate::dynamic_light::Colored; crate::dynamic_light::MAX],
    colored_count: [u32; 4],
    emissive_layers: [[u32; 4]; crate::native_emissive::MAX],
    emissive_count: [u32; 4],
    /// The sunrise fan's triangles as the sky shader tests them (`sunrise_fan::normals`).
    sunrise_fan: [[f32; 4]; 2 * sunrise_fan::TRIANGLES],
    /// x: `Options.textureFiltering` (0 none, 1 RGSS, 2 anisotropic); y: the sprite arrays' width;
    /// z: the mip level at which a sprite is one texel, when the views reach it, else 0;
    /// w: `log2(y)` for `terrain.wgsl`'s `rotated_grid` and `sample_nearest`.
    filtering: [f32; 4],
    /// x and y unused; z 1 with HDR output on; w the world's writers write light (terrain.wgsl).
    hdr_light: [f32; 4],
    /// The display's headroom, an unused lane, world/look and debug (`Hdr::draw_params`).
    hdr_settings: [f32; 4],
    /// The view's camera-relative eye, zero but in a mod's world view; w its `merged_spread`.
    view_origin: [f32; 4],
    /// A mod's world view's own (`world_views::ViewCamera`), zero outside one: x -1 when it is
    /// mirrored, else 1; y the clip-space depth its entities come forward; z 1 with a clip plane.
    world_view: [f32; 4],
    /// The world warp (`world_warp::WorldWarp::uniform`): `[0].x` 1 with one, `[1]` its
    /// parameters; zero draws the world flat.
    world_warp: world_warp::WarpUniform,
}
#[repr(C)]
#[derive(Clone, Copy, bytemuck::Pod, bytemuck::Zeroable)]
struct StaticEntityUniform {
    camera_block: [i32; 4],
    camera_fraction: [f32; 4],
}
struct GpuStaticEntitySection {
    buffer: wgpu::Buffer,
    origin_buffer: wgpu::Buffer,
    origin: Option<[i32; 3]>,
    capacity: u64,
    revision: u64,
    vertices: u32,
    blended: bool,
}
const STATIC_ENTITY_POOL_MAX_BYTES: u64 = 16 << 20;
const STATIC_ENTITY_POOL_MAX_ORIGINS: usize = 256;
#[derive(Default)]
struct StaticEntityBufferPool {
    vertices: Vec<(u64, wgpu::Buffer)>,
    origins: Vec<wgpu::Buffer>,
    pooled_vertex_bytes: u64,
}
impl StaticEntityBufferPool {
    fn take_vertex(&mut self, needed: u64) -> Option<(u64, wgpu::Buffer)> {
        let max_cap = needed.saturating_mul(4);
        let best = self
            .vertices
            .iter()
            .enumerate()
            .filter(|(_, (cap, _))| *cap >= needed && *cap <= max_cap)
            .min_by_key(|(_, (cap, _))| *cap)
            .map(|(idx, _)| idx)?;
        let (cap, buffer) = self.vertices.swap_remove(best);
        let bytes = cap.saturating_mul(std::mem::size_of::<Vertex>() as u64);
        self.pooled_vertex_bytes = self.pooled_vertex_bytes.saturating_sub(bytes);
        Some((cap, buffer))
    }
    fn put_vertex(&mut self, capacity: u64, buffer: wgpu::Buffer) {
        let bytes = capacity.saturating_mul(std::mem::size_of::<Vertex>() as u64);
        if self.pooled_vertex_bytes.saturating_add(bytes) <= STATIC_ENTITY_POOL_MAX_BYTES {
            self.pooled_vertex_bytes += bytes;
            self.vertices.push((capacity, buffer));
        }
    }
    fn take_origin(&mut self) -> Option<wgpu::Buffer> {
        self.origins.pop()
    }
    fn put_origin(&mut self, buffer: wgpu::Buffer) {
        if self.origins.len() < STATIC_ENTITY_POOL_MAX_ORIGINS {
            self.origins.push(buffer);
        }
    }
    fn clear(&mut self) {
        self.vertices.clear();
        self.origins.clear();
        self.pooled_vertex_bytes = 0;
    }
    fn shrink_to_fit(&mut self) {
        self.vertices.shrink_to_fit();
        self.origins.shrink_to_fit();
    }
}
pub type SectionKey = (i32, i32, i32);
/// What `Renderer::section_columns` answers with.
pub struct SectionColumns {
    /// The camera's column.
    pub center: (i32, i32),
    /// The render distance in chunks.
    pub radius: i32,
    /// The columns with a mesh, and whether one of their sections was in view.
    pub meshed: crate::fast_hash::FxHashMap<(i32, i32), bool>,
}
/// What a section's mesh brings with it besides its quads (`Renderer::upload`): placed with
/// the mesh.
struct MeshFacts<'a> {
    visibility: u64,
    block_entities: &'a [([i32; 3], u32)],
    lights: &'a [([i32; 3], u32)],
    bounds: Option<[glam::Vec3; 2]>,
    /// It has no quads at all: that is its mesh.
    empty: bool,
    deferred: bool,
}
impl<'a> MeshFacts<'a> {
    fn of(mesh: &'a SectionMesh) -> Self {
        Self {
            visibility: mesh.visibility,
            block_entities: &mesh.block_entities,
            lights: &mesh.lights,
            bounds: mesh.bounds,
            empty: mesh.solid.is_empty() && mesh.translucent.is_empty(),
            deferred: mesh.deferred,
        }
    }
}
/// The water mirror's targets: the world as a camera mirrored about the water plane sees
/// it, at half or full resolution (`[reflection] scale`; the material stage's `reflection`).
struct MirrorTarget {
    size: [u32; 2],
    color: wgpu::TextureView,
    depth: wgpu::TextureView,
}
struct SectionGpu {
    /// Arena page and first vertex of its solid quads, and after them its
    /// translucent quads unless those have an arena of their own; (0, 0),
    /// unused, when that leaves it no quads in `arena`.
    page: u32,
    start: u64,
    /// The page and first vertex of its translucent quads: in
    /// `translucent_arena` when there is one, else after the solid quads.
    /// Unused without translucent quads.
    translucent_at: (u32, u64),
    solid: u32,
    /// Slots its solid quads take in `arena`: four vertices each, or in the compact layout
    /// (`packed`, `mesher::packed`) a record each and the vertices of those without one.
    solid_slots: u64,
    packed: bool,
    /// Its records are a far tile's (`lod::packed`), not a section's: the two
    /// layouts are told apart by the base vertex its draws use.
    packed_far: bool,
    /// Its records are the 12-byte ones (`mesher::narrow`), told apart the same way.
    narrow: bool,
    /// Where the solid quads' buckets by facing side end (`mesher::Sides`).
    sides: Sides,
    translucent: u32,
    /// Arena slots of its translucent range: its vertices, or their records
    /// (`translucent_packed`).
    translucent_slots: u64,
    translucent_packed: bool,
    /// Whether any translucent quad in this section uses a sprite with alpha > 252
    /// (`> 0.99`, OIT's `OIT_FULLY_OPAQUE_ALPHA` threshold).
    has_opaque_translucent: bool,
    sort: translucency::SortState,
    sorted_indices: Option<(u32, u64)>,
    /// Its id for flat draws (`flat::Flat::add`), when they are on.
    flat_id: Option<u32>,
    /// Its record's id in GPU culling's table (`gpu_culling::Records`), while
    /// that is on and it has solid quads.
    gpu_id: Option<u32>,
    /// Its record is `FADING` (GPU culling on): the CPU draws its solid quads
    /// while its instance carries a fade (`drawn_faded`), and GPU culling's
    /// pass leaves it out.
    gpu_fading: bool,
    /// First upload in this column's lifetime, also kept by key for empty
    /// sections and remeshes. Visible draws already have the resident slot.
    uploaded: Option<Instant>,
    /// When it came in over the far terrain it replaces (drawn whole at once,
    /// `fade`): a section new where far tiles are drawn, which skips vanilla's
    /// fade-in. Meshed again, it stays as it was.
    fading: Option<std::time::Instant>,
    /// When it began to fade out, its column gone over far terrain that
    /// stays behind it (`Renderer::leave_section`); released once it has.
    leaving: Option<std::time::Instant>,
    /// Animated sprite layers present in this section.
    animated_layers: Box<[u16]>,
    /// Its solid then its translucent quads' looks, one a quad, when it was uploaded while the
    /// ray scene keeps them (`Renderer::ray_looks`): the scene writes them with a part's BLAS.
    /// Replaced only by its next mesh.
    ray_looks: [Box<[crate::mesher::QuadLook]>; 2],
}
/// Extracts the animated sprite layers present in a section mesh. Meshing
/// records the distinct layers, so uploading does not rescan every vertex.
pub(crate) fn collect_animated_layers(
    mesh: &SectionMesh,
    is_animated: impl Fn(u16) -> bool,
) -> Box<[u16]> {
    mesh.sprite_layers
        .iter()
        .copied()
        .filter(|&layer| is_animated(layer))
        .collect()
}

impl SectionGpu {
    /// Its fade code this frame: 0, drawn whole, or `lod::HELD` (whole, in
    /// front of far terrain) while it leaves (`leaving`) or its column has left
    /// the render distance and far terrain is coming in under it (`retiring`).
    /// A near section never dithers over far terrain: the holes of its pattern
    /// showed its own inside (cave walls, the stone under the grass), nearer
    /// than the tile behind, an x-ray of each column coming in or going out.
    /// It comes in whole over the tile it replaces, which stays behind it until
    /// `fading` is `lod::FADE` old, and leaves whole after as long.
    fn fade(&self, retiring: bool) -> u32 {
        if self.leaving.is_some() || retiring {
            lod::HELD
        } else {
            0
        }
    }
    /// Its vertices in `arena`, and in `translucent_arena` when `split` (there
    /// is one): (page, first vertex, vertices) of each.
    fn vertex_ranges(&self, split: bool) -> (Option<(u32, u64, u64)>, Option<(u32, u64, u64)>) {
        if !split {
            let vertices = self.solid_slots + self.translucent_slots;
            return (Some((self.page, self.start, vertices)), None);
        }
        let (page, start) = self.translucent_at;
        (
            (self.solid > 0).then_some((self.page, self.start, self.solid_slots)),
            (self.translucent > 0).then_some((page, start, self.translucent_slots)),
        )
    }
    /// The base vertex of its translucent draws: index `4 * q + corner` on from it is a
    /// corner of quad `q` (the quad indices, sorted or not), in vertices or in records
    /// (`fluid_records::RECORD_BASE`, three a slot).
    fn translucent_base(&self) -> u32 {
        let start = self.translucent_at.1 as u32;
        if self.translucent_packed {
            crate::mesher::fluid_records::RECORD_BASE + 12 * start
        } else {
            start
        }
    }
    /// Whether GPU culling keeps a record of it at `key` while it is on (`gpu_id`):
    /// it has solid quads, in one of the level's `sections`, which the pass's
    /// tables span.
    fn gpu_recorded(&self, key: SectionKey, sections: usize) -> bool {
        self.solid > 0 && (0..sections as i32).contains(&key.1)
    }
    /// The base vertex of its solid draws: quad `q`'s corners are `base + 4 * q` on (the
    /// quad indices). In a compact layout they name its record's slot past
    /// `PACKED_BASE`, or past `FAR_BASE` for a far tile's records, which is how
    /// terrain.wgsl's `section_corner` tells the two apart.
    fn solid_base(&self) -> u32 {
        if !self.packed {
            return self.start as u32;
        }
        if self.narrow {
            let base = if self.packed_far {
                crate::lod::packed::FAR_NARROW_BASE
            } else {
                narrow::NARROW_BASE
            };
            return base + 8 * self.start as u32;
        }
        let base = if self.packed_far {
            crate::lod::packed::FAR_BASE
        } else {
            packed::PACKED_BASE
        };
        base + 4 * self.start as u32
    }
    /// GPU culling's record of it at `key`, its quads within `bounds`
    /// (`SectionMesh::bounds`) and in their buckets by facing side (`sides`),
    /// `FADING` while it fades (`gpu_fading`).
    fn record(&self, key: SectionKey, bounds: Option<[Vec3; 2]>) -> gpu_culling::Record {
        let boxed = gpu_culling::rounded_box(bounds);
        gpu_culling::Record::new(
            key,
            self.page,
            u64::from(self.solid_base()),
            self.solid,
            boxed,
        )
        .facing(&self.sides)
        .fading(self.gpu_fading)
    }
    /// Whether GPU frames' walk lists it within the render distance
    /// (`Resident::walk`): its mark. Its translucent quads are the CPU's, or
    /// GPU culling can have no record of it, which holds whether GPU culling is
    /// on or not; or, while it is, its solid quads are the CPU's while it fades
    /// (`gpu_fading`).
    fn listed(&self, key: SectionKey, sections: usize) -> bool {
        self.translucent > 0 || !self.gpu_recorded(key, sections) || self.gpu_fading
    }
    /// Whether GPU culling draws its solid quads in a GPU frame, `near`: its
    /// column within the render distance.
    fn gpu_draws_solid(&self, near: bool) -> bool {
        near && self.gpu_id.is_some() && !self.gpu_fading
    }
    /// Whether frames draw it faded at `f.now`: its instance, as the instance
    /// loop makes it (`section_instance` with its `fade` and its vanilla
    /// visibility), is not a whole section's. As time goes on a fade only ends:
    /// once false, this stays false until the section is meshed again, leaves,
    /// is held (`lod_retiring`), or the chunk fade-in time changes.
    fn drawn_faded(&self, key: SectionKey, f: FadeInputs<'_>) -> bool {
        let fade = self.fade(f.retiring.contains(&key));
        let visibility = section_visibility(f.uploaded.get(&key), f.fade_ms, f.now);
        section_instance([0.0; 3], fade, visibility)[3].to_bits()
            != section_instance([0.0; 3], 0, 1.0)[3].to_bits()
    }
    /// When its fade is over at the latest (`drawn_faded`): the end of
    /// vanilla's fade-in (its first upload and `f.fade_ms`; one coming in over
    /// far terrain is whole at once, `fade`). None while it leaves or is held,
    /// which ends only when it goes or is meshed again, and without a fade-in.
    fn fade_end(&self, key: SectionKey, f: FadeInputs<'_>) -> Option<Instant> {
        if self.leaving.is_some() || f.retiring.contains(&key) {
            return None;
        }
        let vanilla = f.uploaded.get(&key).filter(|_| f.fade_ms > 0);
        vanilla.map(|&t| t + std::time::Duration::from_millis(f.fade_ms))
    }
}
/// Which of a mesh's ranges `move_off_page` moves: what it holds in the section
/// arena (`split`: its solid quads alone, `SectionGpu::vertex_ranges`), its
/// translucent quads in `translucent_arena`, or its sorted indices.
#[derive(Clone, Copy)]
enum Part {
    Section { split: bool },
    Translucent,
    Indices,
}
impl Part {
    /// (page, first vertex or index, count), as the release paths free it.
    fn of(self, s: &SectionGpu) -> Option<(u32, u64, u64)> {
        match self {
            Self::Section { split } => s.vertex_ranges(split).0,
            Self::Translucent => s.vertex_ranges(true).1,
            Self::Indices => s
                .sorted_indices
                .map(|(page, at)| (page, at, u64::from(s.translucent) * 6)),
        }
    }
    /// Points the mesh where its range moved.
    fn set(self, s: &mut SectionGpu, to: (u32, u64)) {
        match self {
            Self::Section { split } => {
                (s.page, s.start) = to;
                if !split {
                    // Its translucent quads came along, after the solid ones.
                    s.translucent_at = (to.0, to.1 + s.solid_slots);
                }
            }
            Self::Translucent => s.translucent_at = to,
            Self::Indices => s.sorted_indices = Some(to),
        }
    }
}
/// Starts moving a page far larger than its ranges in use (`pick`:
/// `Arena::oversized` for `Renderer::shrink_translucent`'s large pages,
/// `Arena::settled_oversized` for `Renderer::compact_arena`'s section pages) into
/// a new page of the size they get (`Arena::open_page`): the page closes and
/// `move_off_page` empties it. None: no page to shrink. False, and nothing changes: no video memory for
/// the new page, or a range there without its mesh in `meshes`, which would keep
/// the page from ever emptying. `loose`: (page, length) of a range no mesh holds that
/// the caller moves itself (`Renderer::shared_quads`).
fn begin_shrink<'a>(
    arena: &mut arena::Arena,
    device: &wgpu::Device,
    meshes: impl Iterator<Item = &'a mut SectionGpu>,
    part: Part,
    loose: Option<(u32, u64)>,
    pick: fn(&arena::Arena) -> Option<(u32, u64)>,
) -> Option<bool> {
    let (page, capacity) = pick(arena)?;
    let held: u64 = meshes
        .filter_map(|s| part.of(s).map(|(page, _, n)| (page, n)))
        .chain(loose)
        .filter(|r| r.0 == page)
        .map(|(_, n)| arena::Arena::span(n))
        .sum();
    debug_assert_eq!(held, arena.used(page), "a range in use without its mesh");
    if held != arena.used(page) || !arena.open_page(device, capacity) {
        return Some(false);
    }
    arena.close(page);
    Some(true)
}
/// GPU culling's flag (`SectionGpu::gpu_fading`) for its recorded section `s`
/// at `key`, decided at `f.now`: whether it draws faded (`drawn_faded`), and if
/// time ends that, its end waited for in `fades` (`fade_end`).
fn decide_fade(
    s: &SectionGpu,
    key: SectionKey,
    fades: &mut gpu_culling::Fades,
    f: FadeInputs<'_>,
) -> bool {
    let fading = s.drawn_faded(key, f);
    if let Some(end) = s.fade_end(key, f).filter(|_| fading) {
        fades.push(end, key);
    }
    fading
}
/// GPU culling: the section at `key` began to fade out over far terrain
/// (`Renderer::leave_section`), or is held while far terrain comes in
/// (`Renderer::lod_retiring`). It draws faded until it goes or is meshed again,
/// so its record is flagged and the CPU draws it, with no end to wait for.
fn hold_fading(
    sections: &mut resident::Resident<SectionGpu>,
    records: &mut gpu_culling::Records,
    key: SectionKey,
) {
    let Some(s) = sections.find_mut(key).filter(|s| !s.gpu_fading) else {
        return;
    };
    let Some(id) = s.gpu_id else {
        return;
    };
    s.gpu_fading = true;
    records.set_fading(id, true);
    sections.set_marked(key, true);
}
/// GPU culling switched off (`Renderer::set_gpu_culling`): no section keeps a
/// record or a flag, and those it flagged get back the walk marks they have
/// while it is off (`SectionGpu::listed`). `rows`: the level's sections.
fn forget_records(sections: &mut resident::Resident<SectionGpu>, rows: usize) {
    let mut marks = Vec::new();
    for (key, s, _) in sections.iter_mut() {
        s.gpu_id = None;
        if std::mem::take(&mut s.gpu_fading) {
            marks.push((key, s.listed(key, rows)));
        }
    }
    for (key, marked) in marks {
        sections.set_marked(key, marked);
    }
}
/// GPU culling's fading sections brought up to `f.now`, before a frame's gate
/// and `prepare`: every recorded section anew when the flags were decided with
/// another chunk fade-in time (GPU culling just switched on, or Video Settings
/// changed it), else those whose fade was due to end, handed back to the GPU if
/// whole by then. A section's record (`FADING`) and its walk mark follow its
/// `gpu_fading`. `rows`: the level's sections.
fn mark_fades(
    sections: &mut resident::Resident<SectionGpu>,
    records: &mut gpu_culling::Records,
    fades: &mut gpu_culling::Fades,
    rows: usize,
    f: FadeInputs<'_>,
) {
    let mut marks = Vec::new();
    if fades.fade_ms != Some(f.fade_ms) {
        fades.clear();
        fades.fade_ms = Some(f.fade_ms);
        for (key, s, _) in sections.iter_mut() {
            let Some(id) = s.gpu_id else {
                continue;
            };
            let fading = decide_fade(s, key, fades, f);
            if fading != s.gpu_fading {
                s.gpu_fading = fading;
                records.set_fading(id, fading);
                marks.push((key, s.listed(key, rows)));
            }
        }
    } else {
        while let Some(key) = fades.pop_due(f.now) {
            // Gone since, or no longer flagged.
            let Some(s) = sections.find_mut(key).filter(|s| s.gpu_fading) else {
                continue;
            };
            // Still fading: meshed again since, with its own end waited for
            // (`decide_fade`), or leaving or held, with none.
            if s.drawn_faded(key, f) {
                continue;
            }
            s.gpu_fading = false;
            records.set_fading(s.gpu_id.expect("flagged sections have records"), false);
            marks.push((key, s.listed(key, rows)));
        }
    }
    for (key, marked) in marks {
        sections.set_marked(key, marked);
    }
}
/// Line segments the hit outline can hold.
const MAX_OUTLINE_EDGES: u64 = 256;
/// Staging buffer size for section meshes: a frame of uploads while
/// exploring fits in a few.
const SECTION_UPLOAD_CHUNK: u64 = 4 << 20;
/// Section copies are submitted early past this many staged bytes, which
/// bounds the staging memory frames that are not drawn can hold.
const SECTION_COPY_LIMIT: u64 = 64 << 20;
/// What compaction copies in a frame, `compact_arena` first and
/// `shrink_translucent` with what it left, and a range more where a call's
/// first is larger (`move_off_page`): a page empties over a few frames, with
/// no hitch.
const COMPACT_BUDGET: u64 = 32 << 20;
/// Arena compaction may reclaim below-half-free pages this long after terrain
/// last arrived; large translucent pages also start to shrink then. Retry a
/// failed shrink after `SHRINK_RETRY`.
/// `Renderer::remove_columns` filters each store once rather than looking up every
/// section key from this many keys, or from as many as there are resident sections.
const BULK_REMOVAL_KEYS: usize = 256;
const SHRINK_SETTLE: std::time::Duration = std::time::Duration::from_secs(1);
const SHRINK_RETRY: std::time::Duration = std::time::Duration::from_secs(5);
/// Not before then may settled-view arena compaction or translucent shrinking start.
#[derive(Default)]
struct ShrinkGate(Option<Instant>);
impl ShrinkGate {
    /// Not before `wait` from `now`, nor before an earlier wait is over.
    fn wait(&mut self, now: Instant, wait: std::time::Duration) {
        self.0 = self.0.max(Some(now + wait));
    }
    /// New section meshes can still grow the arenas; edits to resident sections cannot.
    fn mesh_arrived(&mut self, now: Instant, was_resident: bool) {
        if !was_resident {
            self.wait(now, SHRINK_SETTLE);
        }
    }
    /// Whether one may start now: the waits are over, and `compact_arena` copied
    /// nothing this frame (it `left` the whole budget).
    fn may_start(&self, now: Instant, left: u64) -> bool {
        left == COMPACT_BUDGET && self.0.is_none_or(|at| now >= at)
    }
}

/// Vanilla's `GlobalSettingsUniform.update` uses signed remainder. GUI packs
/// such as GameUI encode screen state in negative `GameTime` values.
pub fn shader_game_time(game_time: i64, partial: f32) -> f32 {
    ((game_time % 24_000) as f32 + partial) / 24_000.0
}

pub struct Frame<'a> {
    pub camera: DVec3,
    pub yaw: f32,
    pub pitch: f32,
    pub fov_degrees: f32,
    /// The camera entity's eye and view rotation (yaw, pitch): the camera's own except in a
    /// third-person view.
    pub eye: DVec3,
    pub eye_rotation: [f32; 2],
    /// The camera is the entity's eye: no third-person view.
    pub first_person: bool,
    /// The `GameRenderer.bobHurt`/`bobView` pose multiplied into the
    /// projection (`crate::camera::bob_matrix`).
    pub bob: Mat4,
    /// The spinning effect multiplied into the level's projection only
    /// (`crate::camera::spinning_effect_matrix`), not the hand's.
    pub spin: Mat4,
    pub sky: Sky,
    /// Vanilla celestial parts hidden by the active dimension's mod-owned sky settings.
    pub celestial_visibility: CelestialVisibility,
    /// Block edits and chunk membership that can change the shader pack's shadow map.
    pub shadow_scene_revision: (u64, u64),
    /// Opt-in reuse of the shader pack's last shadow map when the key still matches
    /// (`horizon-graphics.txt` `shadowCache`; off by default).
    pub shadow_cache: bool,
    /// Render distance in blocks (fog end).
    pub distance: f32,
    /// Full-detail terrain distance in blocks; distant LODs bypass the cave graph.
    pub detail_distance: f32,
    /// How the world shaders bend the world before projecting it (`world_warp`); `None`
    /// draws it flat. Culling bends what it tests the same way.
    pub world_warp: Option<WorldWarp>,
    /// `Camera.depthFar`: the far plane (`crate::camera::depth_far`).
    pub depth_far: f32,
    pub underwater: bool,
    /// The y of the horizontal water plane around the camera, in world blocks, while one
    /// of Horizon's own packs reads the water mirror (`Game::water_plane`,
    /// `Renderer::wants_water_plane`).
    pub water_plane: Option<f32>,
    /// Skip sections the camera cannot see through open faces (vanilla's
    /// occlusion graph; off in spectator-like views inside blocks).
    pub cave_culling: bool,
    /// Title screen: only the dedicated panorama cube map and the HUD.
    pub title: bool,
    /// Present the HUD and screens over black, without a world or a panorama.
    pub gui_only: bool,
    /// Lava, powder snow, blindness, darkness or a boss bar's world fog leaves out the sky pass
    /// (`fog::sky_pass_skipped`).
    pub sky_blocked: bool,
    /// Dimensions without a skybox (the Nether) clear to the fog colour.
    pub skybox: bool,
    /// The End: clear to black and draw the resident sky box behind the world.
    pub end_sky: bool,
    /// End sky atlas bounds (u0, v0, u1, v1); absent when the sprite is missing.
    pub end_sky_sprite: Option<[f32; 4]>,
    /// A boss bar makes world fog (`BossHealthOverlay.shouldCreateWorldFog`: the Ender Dragon's).
    pub boss_world_fog: bool,
    /// Environmental fog start/end (Nether 10..96), if any.
    pub environment_fog: Option<(f32, f32)>,
    pub water_fog: [f32; 3],
    /// `FogRenderer.setupFog` result; replaces the underwater/environment fields when set.
    pub fog: Option<crate::fog::FogData>,
    /// Camera eye below the horizon height and not under water (`shouldRenderDarkDisc`).
    pub dark_disc: bool,
    /// The hit block outline as line segments (from, to) in world space.
    pub outline: Vec<[f64; 6]>,
    /// `BlockOutlineRenderState.isTranslucent`: draw after translucent terrain.
    pub outline_after_terrain: bool,
    /// `BlockOutlineRenderState.highContrast`: a thick black outline under a bright one.
    pub outline_high_contrast: bool,
    /// The outline, hurt overlay and glint colours a crate above set (`horizon_hooks::look`).
    pub look: horizon_hooks::look::Frame,
    /// `lines` with a colour and pixel width (`gizmos::camera_relative`):
    /// the fishing line and debug gizmos, depth tested, then gizmos drawn
    /// over everything.
    pub debug_lines: &'a [[f32; 8]],
    pub debug_lines_on_top: &'a [[f32; 8]],
    /// `DebugCrosshairRenderer`'s axes, camera relative like `debug_lines`:
    /// drawn after the hand at its projection, without the bob or fog.
    pub debug_crosshair: &'a [[f32; 8]],
    pub hud: &'a HudBatch,
    /// `GlintAlpha` (accessibility Glint Strength); the entity shader uses it
    /// for held/world items, independent of what the HUD batch last drew.
    pub glint_alpha: f32,
    /// The glint scroll clock (`Glint::scroll_ticks`): entity.wgsl's
    /// `ARMOR_ENTITY_GLINT_TEXTURING` phase.
    pub glint_ticks: f32,
    /// CardinalLighting.Type.NETHER, otherwise DEFAULT.
    pub nether_lighting: bool,
    /// Camera-relative entity geometry textured from the shared atlas. Particle quads the game
    /// handed over as records (`Renderer::stage_particle_quads`) are not in it.
    pub entities: &'a [Vertex],
    /// Per-section cacheable block-entity models. Positions are section-local.
    pub static_block_entities: &'a [StaticSectionSnapshot],
    /// Sections currently intersecting the coarse camera frustum.
    pub visible_static_block_entity_sections: &'a [[i32; 3]],
    /// Cache work for this frame, reported in bench summaries.
    pub static_block_entity_stats: StaticCacheFrameStats,
    /// Skulls and heads that hold still, drawn as instances.
    pub still_skulls: Option<&'a StillSkullFrame>,
    /// Which entity `entities`' vertices belong to: (first vertex, entity id), each run up
    /// to the next; id 0 for none. Frame generation follows these entities' own motion.
    pub entity_motion: &'a [(u32, u64)],
    /// For each mark of `entity_motion`, the GPU-posed vertex count at it (`skin`'s
    /// `vertices`): where that entity's posed vertices start. A shader pack's `at_velocity`
    /// matches both parts of an entity with last frame's.
    pub entity_motion_posed: &'a [u32],
    /// The glowing entities' silhouettes in their team colours (`OutlineBufferSource`),
    /// outlined through walls after the hand.
    pub glowing: &'a [Vertex],
    /// Runs of `entities` by entity, while a shader pack draws them (`pack_draw::EntitySpan`).
    pub entity_spans: &'a [pack_draw::EntitySpan],
    /// Ordinary entity models posed on the GPU (`entity_skin`), drawn before `entities`'
    /// ordinary ones; only when `Renderer::skins_entities` said so.
    pub skin: Option<&'a entity_skin::SkinFrame>,
    pub weather: &'a [crate::weather::Vertex],
    pub weather_time: crate::weather::Time,
    /// Horizon Extras' dynamic lights, nearest first (`dynamic_light::select`); empty when off.
    pub dynamic_lights: &'a [[f32; 4]],
    pub colored_lights: &'a [crate::dynamic_light::Colored],
    pub emissive_layers: &'a [[u32; 4]],
    /// Cloud mesh inputs; geometry and GPU storage are retained by the renderer.
    pub clouds: Option<crate::clouds::Input<'a>>,
    /// Retained lightning bolts, drawn before the other additive entities.
    pub lightning: lightning::Input<'a>,
    /// Additive translucent geometry after lightning (dragon rays).
    pub additive: &'a [Vertex],
    /// Name tags over everything, without depth (`TEXT_SEE_THROUGH`).
    pub see_through: &'a [Vertex],
    /// Native mods' lines, boxes, beams and text (`native_world_primitives`), drawn at the end
    /// of the world pass, before the first-person hand.
    pub world_primitives: world_primitives::Batch<'a>,
    /// Opaque entity quads only a native pack's shadow pass draws (the local player in first
    /// person).
    pub shadow_only: &'a [Vertex],
    /// Camera-relative sun and moon, or the animated End flash (additive,
    /// behind everything and after the resident End sky box).
    pub celestial: &'a [Vertex],
    /// The stars, drawn from their static buffer after the sun and moon:
    /// the sky's rotation (camera-relative world from star space) and the
    /// star brightness.
    pub stars: Option<(Mat4, f32)>,
    /// First-person hand and held item, drawn after clearing depth.
    pub hand: &'a [Vertex],
    /// Where the arm and each held item start in `hand` (first vertex), with the
    /// `currentRenderedItemId` a shader pack's `gbuffers_hand` reads for them.
    pub hand_items: &'a [(u32, i32)],
    /// `CameraRenderState.hudFov`: the hand's own field of view
    /// (`GameRenderer.render3dHud`).
    pub hand_fov_degrees: f32,
    /// Full-screen camera effects drawn over the world and hand, under the HUD.
    pub screen: &'a [crate::screen_effects::ScreenQuad],
    /// What a shader pack's uniforms need from the game.
    pub pack: pack_uniforms::PackInputs,
    /// The world border wall, when near enough to be drawn.
    pub border: Option<BorderDraw>,
    pub game_time: f32,
    /// `GlobalSettingsUniform` GameTime: (game time % 24000 + partial tick) / 24000.
    pub shader_game_time: f32,
    /// Atlas rects (u0, v0, width, height) of end_sky.png and end_portal.png
    /// (`rendertype_end_portal`'s Sampler0 and Sampler1).
    pub end_portal_sprites: [[f32; 4]; 2],
    /// A destroy-stage sprite: projected UVs repeat inside a rect of this size, from the
    /// origin each crack vertex carries (`breaking::stage_light`).
    pub crumbling_sprite: [f32; 4],
    pub ticks: u64,
    /// The darkness effect on the lightmap: the brightness it takes off the
    /// gamma option and the pulsing scale subtracted from the light.
    pub darkness: (f32, f32),
    /// Night vision (or conduit water vision) intensity on the lightmap.
    pub night_vision: f32,
    /// Torch flicker added to the block light factor of 1.4.
    pub block_flicker: f32,
    /// `lightmap.fsh` BossOverlayWorldDarkeningFactor (a wither's bar).
    pub boss_darken: f32,
    /// `Screen.extractBlurredBackground`: blur the frame by this radius
    /// (`menuBackgroundBlurriness`) before the screen is drawn over it.
    pub menu_blur: Option<f32>,
    /// `Options.chunkSectionFadeInTime`, in seconds: how long a section takes to fade in once
    /// uploaded (0 draws it whole at once).
    pub chunk_fade: f32,
    /// `GameRenderer.requestedPostEffects`: the chains that run over the world.
    pub post_effects: crate::post_chain::Request<'a>,
}
/// One frame of the world border wall (`WorldBorderRenderer.render`).
#[derive(Clone, Debug)]
pub struct BorderDraw {
    /// The cached wall buffer; uploaded only when `rebuilt`.
    pub vertices: [crate::border_render::BorderVertex; 16],
    pub rebuilt: bool,
    pub transforms: crate::border_render::BorderTransforms,
    /// Walls to draw (indices of four-vertex quads), nearest first.
    pub sides: Vec<usize>,
}
#[repr(C)]
#[derive(Clone, Copy, bytemuck::Pod, bytemuck::Zeroable)]
struct BorderUniform {
    color: [f32; 4],
    offset: [f32; 4],
    /// `WorldWarp::uniform` of the frame's warp.
    warp: world_warp::WarpUniform,
}
/// A frame to save as a PNG: F2's screenshot, an agent's `game_screenshot`,
/// or the icon the Select World list shows.
pub struct ScreenshotRequest {
    pub path: PathBuf,
    /// `GameRenderer.takeAutoScreenshot`: centre-crop the frame to a square
    /// and average it down to this size. `None` saves the frame as drawn.
    pub size: Option<[u32; 2]>,
    /// F2's: drawn at the game's resolution (Resolution Scale above 100%) times
    /// `Renderer::screenshot_quality`, not the window's.
    pub scaled: bool,
    /// Read back on a worker (F2 and world icons); CPU pixels arrive in
    /// `Renderer::screenshot_result` for the owning thread's hook before encoding.
    pub background: bool,
}
/// A solid terrain pipeline without HDR output's lighting (terrain.wgsl's `HDR_LIGHTING`),
/// for the frames HDR is off, and with it where the display offers HDR output: the
/// lighting's code, even never run, slows the shader on Apple GPUs (~15% of the solid
/// pass at Retina sizes).
pub struct SolidPipeline {
    plain: wgpu::RenderPipeline,
    hdr: Option<wgpu::RenderPipeline>,
    /// Its four-sample variant (`msaa::Msaa::built`).
    msaa: Option<Box<SolidPipeline>>,
}

impl SolidPipeline {
    /// The pipeline for a frame with HDR output on (`hdr`) or off.
    pub fn get(&self, hdr: bool) -> &wgpu::RenderPipeline {
        match &self.hdr {
            Some(lit) if hdr => lit,
            _ => &self.plain,
        }
    }
}

/// The final steps of `lightmap.fsh` apply equally to vanilla and pack light sources.
fn lightmap_table(
    darkness: f32,
    gamma: f32,
    boss_darken: f32,
    source: impl Fn(usize, usize) -> Vec3,
) -> [u8; 16 * 16 * 4] {
    let mut pixels = [0u8; 16 * 16 * 4];
    for s in 0..16 {
        for b in 0..16 {
            let mut color = source(s, b);
            // A boss bar mixes the light toward 70/60/60%.
            color = color.lerp(color * Vec3::new(0.7, 0.6, 0.6), boss_darken);
            color -= Vec3::splat(darkness);
            color = color.clamp(Vec3::ZERO, Vec3::ONE);
            let max = color.max_element().max(1e-6);
            let inverted = 1.0 - max;
            let scaled = 1.0 - inverted.powi(4);
            let not_gamma = color * (scaled / max);
            color = color.lerp(not_gamma, gamma);
            let i = (s * 16 + b) * 4;
            pixels[i] = (color.x * 255.0) as u8;
            pixels[i + 1] = (color.y * 255.0) as u8;
            pixels[i + 2] = (color.z * 255.0) as u8;
            pixels[i + 3] = 255;
        }
    }
    pixels
}

/// Exact bit-pattern key for `Renderer::update_lightmap`'s inputs. Skipping
/// the 256-texel recompute on unchanged frames keeps high-FPS frames free of
/// redundant lightmap math (fullbright still invalidates via its own bool).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
struct LightmapKey {
    sky_light_factor: u32,
    ambient_light_color: [u32; 3],
    sky_light_color: [u32; 3],
    block_light_tint: [u32; 3],
    darkness: u32,
    gamma: u32,
    night_vision: u32,
    flicker: u32,
    boss_darken: u32,
    fullbright: bool,
    palette: Option<(i32, u32, u32, bool)>,
}

impl LightmapKey {
    fn new(
        sky: &Sky,
        darkness: f32,
        gamma: f32,
        night_vision: f32,
        flicker: f32,
        boss_darken: f32,
        fullbright: bool,
    ) -> Self {
        if fullbright {
            return Self {
                sky_light_factor: 0,
                ambient_light_color: [0; 3],
                sky_light_color: [0; 3],
                block_light_tint: [0; 3],
                darkness: 0,
                gamma: 0,
                night_vision: 0,
                flicker: 0,
                boss_darken: 0,
                fullbright: true,
                palette: None,
            };
        }
        Self {
            sky_light_factor: sky.sky_light_factor.to_bits(),
            ambient_light_color: sky.ambient_light_color.map(f32::to_bits),
            sky_light_color: sky.sky_light_color.map(f32::to_bits),
            block_light_tint: sky.block_light_tint.map(f32::to_bits),
            darkness: darkness.to_bits(),
            gamma: gamma.to_bits(),
            night_vision: night_vision.to_bits(),
            flicker: flicker.to_bits(),
            boss_darken: boss_darken.to_bits(),
            fullbright: false,
            palette: None,
        }
    }
}

/// Tracks which animated sprite layers have already been processed on the
/// current game tick so repeated renders of the same tick skip redundant
/// animation walks and dispatches while still updating newly visible sprites
/// immediately on CPU-culled frames.
struct AnimatedTickCache {
    /// Last game tick whose animated layers were processed (`None` initially or after OOM forget).
    tick: Option<u64>,
    /// True once an unculled pass (`!cull_inactive`, e.g. GPU-culled or title frame)
    /// has processed every animated sprite for `tick`.
    all_layers: bool,
    /// Bitset of sprite layers already processed for `tick` when `!all_layers`.
    layers: Vec<u64>,
}

impl AnimatedTickCache {
    fn new(words: usize) -> Self {
        Self {
            tick: None,
            all_layers: false,
            layers: vec![0; words],
        }
    }

    /// Drops cached tick state when a frame is abandoned before submission (#13624).
    fn forget(&mut self) {
        self.tick = None;
        self.all_layers = false;
        self.layers.fill(0);
    }

    /// Whether every animated layer has already been processed for `tick`.
    fn all_done_for(&self, tick: u64) -> bool {
        self.tick == Some(tick) && self.all_layers
    }

    /// Records that an unculled pass processed every animated layer for `tick`.
    fn mark_all(&mut self, tick: u64) {
        self.tick = Some(tick);
        self.all_layers = true;
    }

    /// Returns whether `active` contains any animated layer not yet processed
    /// for `tick`, updating cached state to mark every bit in `active` as
    /// processed for `tick`.
    fn needs_culled_pass(&mut self, tick: u64, active: &[u64]) -> bool {
        if self.all_done_for(tick) {
            return false;
        }
        if self.tick != Some(tick) {
            self.tick = Some(tick);
            self.all_layers = false;
            self.layers.clear();
            self.layers.extend_from_slice(active);
            return active.iter().any(|&word| word != 0);
        }
        if self.layers.len() < active.len() {
            self.layers.resize(active.len(), 0);
        }
        let mut newly_visible = false;
        for (done, &word) in self.layers.iter_mut().zip(active) {
            newly_visible |= (word & !*done) != 0;
            *done |= word;
        }
        newly_visible
    }
}

/// Whether `hand_in_world` clears the depth with a render pass of the hand's own instead of
/// drawing over the whole screen. A desktop GPU clears a depth attachment for next to
/// nothing, while the draw fills every pixel. A tile-based GPU (phones, Apple) loads and
/// stores the colour for each pass, so there the draw stays.
const HAND_DEPTH_CLEARS_IN_A_PASS: bool = cfg!(all(
    any(target_arch = "x86", target_arch = "x86_64"),
    not(target_os = "android"),
    not(target_vendor = "apple"),
));

/// Pins a clip-space projection matrix to reversed-Z `z = 0.0` (the cleared
/// far plane) while keeping `x`, `y` and `w` bit-identical so sky geometry
/// drawn after solid terrain passes `CompareFunction::Equal` only on pixels
/// untouched by opaque terrain.
fn zero_z_row(m: Mat4) -> [[f32; 4]; 4] {
    let mut cols = m.to_cols_array_2d();
    for col in &mut cols {
        col[2] = 0.0;
    }
    cols
}

/// Inputs that decide whether the world sky can be deferred until after solid
/// and cutout terrain at reversed-Z `z = 0.0` with `CompareFunction::Equal`.
#[derive(Clone, Copy)]
struct SkyDeferral {
    title: bool,
    msaa_on: bool,
    sky_visible: bool,
    skybox: bool,
    end_sky: bool,
    custom_sky_drawing: bool,
    /// A mod's `celestial_sky` draw is installed and this is an Overworld-style sky, the only
    /// sky it draws in. Its triangles go in the main sky pass's order (over the disc and
    /// sunrise, under the sun, moon and stars), which only the undeferred route draws.
    mod_celestial: bool,
    /// `!pack_post` already gates `pack_draws_sky`, `pack_draws_celestial`, and
    /// non-default `pack_sky_visibility`; loosening this check must also gate
    /// all three so the sky and celestial bodies are never drawn twice or when
    /// hidden by `shaders.properties`.
    pack_post: bool,
    external_pack: bool,
    executor_active: bool,
    visbuf_active: bool,
    world_primitives: bool,
    gl_backend: bool,
    has_stars: bool,
    core_sky_draws_disc: bool,
    core_sky_draws_stars: bool,
    core_sky_draws_sunrise: bool,
}

/// Whether the vanilla sky pass can run after solid and cutout terrain so
/// early-Z skips shading every sky pixel occluded by opaque terrain.
fn should_defer_sky(s: SkyDeferral) -> bool {
    !s.title
        && !s.msaa_on
        && s.sky_visible
        && (s.skybox || s.end_sky)
        && !s.custom_sky_drawing
        && !s.mod_celestial
        && !s.pack_post
        && !s.external_pack
        && !s.executor_active
        && !s.visbuf_active
        && !s.world_primitives
        && !s.gl_backend
        && !s.core_sky_draws_disc
        && !(s.has_stars && s.core_sky_draws_stars)
        && !s.core_sky_draws_sunrise
}

pub struct Renderer {
    /// The last frame's world warp (`Frame::world_warp`), for culls made outside its draw.
    world_warp: Option<WorldWarp>,
    msaa: msaa::Msaa,
    instance: wgpu::Instance,
    adapter: wgpu::Adapter,
    /// Watched only while HDR is On or Auto, including Auto in SDR; before `surface` and
    /// `window`, so it's dropped first: its reader thread holds the surface.
    display: Option<DisplayWatch>,
    /// The window's swapchain; `None` when rendering offscreen (`--offscreen`). Shared
    /// with frame generation's present thread while it runs.
    surface: Option<Arc<wgpu::Surface<'static>>>,
    /// The surface `release_surface` set aside for the renderer that replaces
    /// this one on the same device: reused, not created again, as a new
    /// surface for the window can come back lost (Wayland on Mesa).
    spare_surface: std::sync::Mutex<Option<wgpu::Surface<'static>>>,
    /// The offscreen colour target, sized like `config`.
    offscreen: Option<wgpu::Texture>,
    frame_export: Option<frame_export::Readbacks>,
    /// Submissions still on the GPU that no swapchain paces (offscreen, or presented without
    /// VSync to a swapchain long enough for the compositor): at most two frames run ahead.
    in_flight: std::collections::VecDeque<wgpu::SubmissionIndex>,
    /// Splitscreen: the caller waits for the GPU once every player has submitted
    /// (`wait_in_flight`), so one player's work overlaps the GPU drawing another's.
    pub paced_elsewhere: bool,
    /// Which steps of the first frame on this device still go to the log
    /// (see `startup_step`).
    first_frame: FirstFrame,
    gpu_timer: Option<timing::GpuTimer>,
    /// Its terrain looks for no emissive overlays (`WITHOUT_EMISSIVE`).
    without_emissive: bool,
    /// A frame brought the first overlays: it is to be made again to draw them.
    emissive_rebuild: bool,
    /// GPU frame times (ms) read back since the caller last drained them.
    pub gpu_times: Vec<f32>,
    /// The last lightmap written, RGBA rows of sky level by block level
    /// (F3+4 shows it).
    pub lightmap_pixels: [u8; 16 * 16 * 4],
    /// The camera, render distance and view the last world draw culled sections with.
    section_view: Option<(DVec3, i32, Frustum)>,
    /// Time the last `render` spent blocked on the GPU or the display
    /// (acquiring, presenting, offscreen pacing, the submit thread holding the queue),
    /// excluded from CPU time.
    pub last_wait: std::time::Duration,
    /// CPU time of the last `render`, waits excluded.
    pub last_encode: std::time::Duration,
    /// What this renderer's display last reported (`DisplayWatch`), its own: another
    /// renderer's watch never changes it.
    reading: output::DisplayReading,
    /// The watch was just made: the settings' Auto values take what it reported.
    display_fresh: bool,
    /// Also present for a hidden winit window, absent for a windowless target.
    window: Option<Arc<Window>>,
    pub device: wgpu::Device,
    /// The shader modules, layouts and pipelines kept for the next renderer on
    /// this device ([`reuse`]).
    reuse: Arc<reuse::Reuse>,
    /// Frames are finished and submitted on its submit thread ([`submit`]).
    pub queue: submit::Queue,
    /// The last frame went to the submit thread; whether the swapchain doesn't pace it
    /// ([`Self::unpaced`]). The next frame takes it in ([`Self::land_frame`]).
    deferred: Option<bool>,
    /// Set by the device's lost callback. wgpu reports nothing else when an
    /// operation fails on a lost device (no error scope sees it).
    device_lost: Arc<std::sync::atomic::AtomicBool>,
    pub config: wgpu::SurfaceConfiguration,
    solid: SolidPipeline,
    /// `solid` split in two passes for the world pass (terrain.wgsl's `opaque_quad`).
    solid_opaque: SolidPipeline,
    solid_cutout: SolidPipeline,
    translucent: wgpu::RenderPipeline,
    /// Flat section draws (`flat`), where multi-draw is emulated.
    flat: Option<flat::Flat>,
    /// Sections upload their solid quads in the compact layout (`mesher::packed`): the solid
    /// passes read the arena themselves (`flat`) and no shader pack reads it as vertices.
    packed_quads: bool,
    /// Their records use the 12-byte form where it fits (`mesher::narrow`), including
    /// the looks of a Horizon pack that reads them.
    narrow_quads: bool,
    /// Whether the last world frame had a pack to lay sections out for.
    pack_laid_out: bool,
    /// Translucent quads upload as records (`mesher::fluid_records`).
    water_records: bool,
    /// Far tiles' records are the 12-byte ones (`lod::packed::narrow`): no looks and no
    /// visibility buffer (safe with flat shader packs, which decode `FAR_NARROW_BASE` and
    /// never populate far `solid_sources`).
    far_narrow_quads: bool,
    /// The running 0.2 pack's terrain pipelines take the quads' looks (`looks::wanted`):
    /// sections upload them (`follow_terrain_looks`).
    terrain_looks: bool,
    /// The running pack's rays read the terrain's looks (`NativePack::traces_looks`): sections
    /// uploaded keep a copy of theirs for the ray scene (`SectionGpu::ray_looks`). Follows the
    /// pack as `terrain_looks` does.
    ray_looks: bool,
    /// Their groups, while they are on, and the layout the pack's terrain pipelines read them
    /// with (`looks`), made for the first pack that takes them.
    look_groups: Option<looks::LookGroups>,
    looks_layout: Option<wgpu::BindGroupLayout>,
    /// The world taken from a renderer that ran one of Horizon's packs (`take_world`) keeps
    /// the looks and layouts that pack had until the game gives this renderer a pack again,
    /// drops it or fails to load it (`set_native_shader_pack`, `drop_shader_packs`,
    /// `release_world`): a renderer made again for another frame draws before its pack is back,
    /// and following no pack then would mesh the world twice.
    world_held: bool,
    /// The terrain's acceleration structures, with ray tracing on (`rt::scene`).
    ray_scene: Option<rt::scene::RayScene>,
    /// The compact layout is allowed (`HORIZON_PACKED_QUADS`, `set_packed_layout`).
    packed_on: bool,
    /// The visibility buffer for flat frames' solid terrain (`visbuffer`,
    /// `HORIZON_VISBUFFER=1`).
    visbuf: Option<visbuffer::Visbuffer>,
    /// Hardware task+mesh solid terrain (`mesh_shader`, `HORIZON_MESH_SHADER=1`).
    mesh_terrain: Option<surface_setup::mesh_shader::MeshTerrain>,
    /// Remaining frames to fall back to the legacy solid path after a mesh page-buffer OOM.
    mesh_oom_fallback_frames: u32,
    /// `flat` draws this frame's sections (off: the per-section draws).
    flat_on: bool,
    /// Occlusion culling of solid section draws, where the GPU's instance
    /// counts reach a multi-draw's entries (Vulkan, Metal).
    cull: Option<cull::Cull>,
    cull_on: bool,
    /// Explicit non-Hi-Z occlusion override (`HORIZON_GPU_CULL=shader|early`).
    cull_non_hiz_override: bool,
    /// Solid quads facing away from the eye are left out (`mesher::Sides`).
    sides_on: bool,
    /// Per-quad culling of the solid draws (`quad_cull`), where it is wanted and the device
    /// makes it.
    quad_cull: Option<quad_cull::QuadCull>,
    /// The near solid sections culled and drawn on the GPU (`gpu_culling`): its pass,
    /// records and fades while it is on, where it is offered (`gpu_culling_offer`, mirrored
    /// for the settings in `graphics::gpu_culling_offer`), and whether the last frame drew
    /// them so (`gpu_frame`).
    gpu_culling: Option<gpu_culling::GpuCulling>,
    gpu_culling_offer: crate::graphics::GpuCullingOffer,
    gpu_frame: bool,
    gpu_baseline: bool,
    /// Whether the last frame drew its terrain flat (`flat_frame`).
    drew_flat: bool,
    /// GPU frames since GPU culling was switched on: the first and every 64th after it
    /// check its records (`check_gpu_records`).
    #[cfg(debug_assertions)]
    gpu_checks: u32,
    sky: wgpu::RenderPipeline,
    /// The main sky without the sunrise fan, which `sunrise_pipeline` draws as
    /// geometry over it. The mirror keeps `sky`: its per-pixel fan is cheap at
    /// the reflection's size and needs no second projection.
    sky_base: wgpu::RenderPipeline,
    /// Depth-tested (`CompareFunction::Equal` at reversed-Z `z = 0.0`) variants
    /// drawn after solid terrain so occluded sky pixels are skipped by early-Z.
    sky_base_after_solid: wgpu::RenderPipeline,
    sunrise_pipeline: wgpu::RenderPipeline,
    sunrise_after_solid: wgpu::RenderPipeline,
    sunrise_buffer: wgpu::Buffer,
    dark_disc: wgpu::RenderPipeline,
    dark_disc_after_solid: wgpu::RenderPipeline,
    /// Clears the world pass's depth to the far plane so the first-person hand draws in the
    /// same pass (`hand_in_world`), where a pass of its own would cost more
    /// (`HAND_DEPTH_CLEARS_IN_A_PASS`).
    depth_reset: wgpu::RenderPipeline,
    lines: wgpu::RenderPipeline,
    lines_secondary: wgpu::RenderPipeline,
    /// A resource pack's `core/rendertype_lines`, which draws the block outline in their place.
    core_lines: Option<core_lines::CoreLines>,
    core_text: Option<core_text::CoreText>,
    core_models: Option<core_models::World>,
    /// The packs' `core/sky` and `core/stars`, drawn in place of the native sky and stars.
    core_sky: Option<core_sky::CoreSky>,
    /// A pack's `core/position_tex_color` on the underwater overlay, drawn in place of the
    /// native one.
    core_water: Option<core_water::CoreWater>,
    /// A resource pack's `core/lightmap`, which draws the lightmap texture in place of the
    /// CPU-built vanilla formula.
    pack_lightmap: Option<core_lightmap::PackLightmap>,
    light_palettes: Option<Arc<dyn crate::pack_hooks::Lightmaps>>,
    /// Whether the CPU built the lightmap texture last: the pack's shader
    /// redraws over a fullbright's CPU build even with unchanged inputs.
    lightmap_from_cpu: bool,
    /// Gizmo lines: opaque ones (`RenderTypes.lines`, which writes depth),
    /// translucent ones (`RenderTypes.linesTranslucentNoDepthWrite`) and the
    /// always-on-top ones.
    debug_lines_opaque: wgpu::RenderPipeline,
    debug_lines: wgpu::RenderPipeline,
    debug_lines_on_top: wgpu::RenderPipeline,
    debug_crosshair: Option<wgpu::RenderPipeline>,
    /// The debug crosshair and the first-person hand in `overlay_format`, where it isn't the
    /// frame's.
    overlay_crosshair: Option<wgpu::RenderPipeline>,
    overlay_hand: Option<wgpu::RenderPipeline>,
    debug_line_buffer: wgpu::Buffer,
    debug_line_capacity: u64,
    /// The terrain resources with the debug crosshair's projection
    /// (`crosshair_globals`).
    crosshair_group: wgpu::BindGroup,
    crosshair_globals: wgpu::Buffer,
    /// The water mirror: its solid terrain pipeline, its camera's globals and their group,
    /// and its targets once drawn.
    solid_mirror: wgpu::RenderPipeline,
    mirror_globals: wgpu::Buffer,
    mirror_group: wgpu::BindGroup,
    mirror: Option<MirrorTarget>,
    /// The size the mirror's targets had no room at (#13624): not tried again there.
    mirror_no_room: Option<[u32; 2]>,
    /// Native mods' world views' targets and pipelines, and the largest side the device gives one.
    world_views: world_views::Kept,
    world_view_side: u32,
    /// A panorama capture in progress (`cube_capture`).
    cube: cube_capture::Job,
    entity_pipeline: wgpu::RenderPipeline,
    static_entity_pipeline: wgpu::RenderPipeline,
    /// The same, blending: for the sections holding sign text.
    static_text_pipeline: wgpu::RenderPipeline,
    static_entity_group: wgpu::BindGroup,
    static_entity_transform: wgpu::Buffer,
    static_entity_camera: Option<DVec3>,
    static_entity_catalog_revision: u64,
    static_entity_frame_stats: StaticCacheFrameStats,
    weather: weather::Weather,
    crumbling_pipeline: wgpu::RenderPipeline,
    shadow_blob_pipeline: wgpu::RenderPipeline,
    translucent_item_pipeline: wgpu::RenderPipeline,
    /// `RenderPipelines.WATER_MASK`: depth writes only, no colour.
    water_mask_pipeline: wgpu::RenderPipeline,
    cloud_pipeline: wgpu::RenderPipeline,
    cloud_mesh: crate::clouds::Mesh,
    cloud_instances: wgpu::Buffer,
    /// The clouds' entity vertices, while a shader pack draws them.
    cloud_vertices: Option<wgpu::Buffer>,
    cloud_rebuild: crate::clouds::Rebuild,
    cloud_uniform: wgpu::Buffer,
    cloud_group: wgpu::BindGroup,
    additive_pipeline: wgpu::RenderPipeline,
    dragon_rays_pipeline: wgpu::RenderPipeline,
    /// `RenderPipelines.ENERGY_SWIRL`: additive, unlit, the sprite repeated within itself.
    energy_swirl_pipeline: wgpu::RenderPipeline,
    lightning_pipeline: wgpu::RenderPipeline,
    lightning: lightning::Renderer,
    see_through_pipeline: wgpu::RenderPipeline,
    /// `see_through_pipeline` over a Java shader pack's picture: the hand's depth hides it.
    see_through_over_pack_pipeline: wgpu::RenderPipeline,
    /// Native mods' world primitives (`Frame::world_primitives`).
    world_primitives: world_primitives::WorldPrimitives,
    /// The mod pipelines shading parts of the first-person hand.
    hand_pipelines: hand_pipelines::HandPipelines,
    /// What draws them over a Java shader pack's picture, made with the first such frame.
    pack_primitives: Option<pack_primitives::PackPrimitives>,
    text_polygon_offset_pipeline: wgpu::RenderPipeline,
    world_text_pipeline: wgpu::RenderPipeline,
    fluid_pipeline: wgpu::RenderPipeline,
    terrain_model_pipelines: [wgpu::RenderPipeline; 4],
    celestial: celestial::Celestial,
    /// Depth-equal (`CompareFunction::Equal` at reversed-Z `z = 0.0`) celestial
    /// pipelines and far-plane-pinned globals for drawing sun, moon and End sky
    /// after solid terrain.
    celestial_after_solid: celestial::Celestial,
    celestial_after_solid_globals: wgpu::Buffer,
    celestial_after_solid_group: wgpu::BindGroup,
    celestial_buffer: wgpu::Buffer,
    celestial_scratch: Vec<Vertex>,
    mod_celestial: Option<mod_celestial::Layer>,
    end_sky: end_sky::EndSky,
    stars: stars::Stars,
    /// Custom sky layers (`crate::custom_sky`), and the frame's from the game.
    custom_sky: custom_sky::CustomSky,
    custom_sky_draws: Vec<crate::custom_sky::Draw>,
    /// The glowing entities' outline (`LevelRenderer.entityOutlineTarget`).
    entity_outline: entity_outline::EntityOutline,
    panorama: panorama::Panorama,
    /// `RenderPipelines.WORLD_BORDER` and its buffers.
    border_pipeline: wgpu::RenderPipeline,
    border_group: wgpu::BindGroup,
    border_uniform: wgpu::Buffer,
    border_vertices: wgpu::Buffer,
    /// Screen effects: a pipeline for each `screen_effects::Blend` and
    /// sampling (index `blend * 4 + sampling`).
    screen_pipelines: [wgpu::RenderPipeline; 12],
    screen_buffer: wgpu::Buffer,
    screen_capacity: u64,
    entity_group: wgpu::BindGroup,
    /// The layout of `entity_group`, for the native shadow pass.
    entity_bindings: wgpu::BindGroupLayout,
    entity_dynamic: entity_batch::EntityDynamicTextures,
    /// Generation-owned prepared model geometry. World block entities instance it
    /// when the draw is not kept, spinning, or claimed by a shader pack.
    prepared_models: Option<PreparedModels>,
    prepared_draws: Vec<PreparedModelDraw>,
    /// The blocks staged for this frame (`stage_block_instances`), and what draws them.
    block_instances: BlockInstances,
    block_draws: std::sync::OnceLock<block_instances::BlockDraws>,
    /// Ordinary-stream cuts for `prepared_draws`, filled once per frame.
    prepared_cuts: Vec<u32>,
    prepared_ranges: Vec<prepared_model::OrderedSpan>,
    prepared_uploaded: Vec<PreparedModelInstance>,
    prepared_instance_buffer: wgpu::Buffer,
    prepared_instance_capacity: u64,
    /// The entity resources with the hand's projection (`hand_globals`).
    hand_group: wgpu::BindGroup,
    hand_globals: wgpu::Buffer,
    entity_buffer: wgpu::Buffer,
    entity_capacity: u64,
    static_entity_sections: HashMap<[i32; 3], GpuStaticEntitySection>,
    /// What draws `Frame::still_skulls`, made when a frame first has some.
    skull_draws: Option<still_skulls::SkullDraws>,
    static_entity_pool: StaticEntityBufferPool,
    static_entity_indices: wgpu::Buffer,
    static_entity_index_quads: u32,
    entity_batch: EntityBatch,
    /// Ordinary entity models posed on the GPU; `None` without compute shaders.
    entity_skin: Option<entity_skin::EntitySkin>,
    /// This frame's particle quads as records (`stage_particle_quads`), and where they go.
    particle_quads: ParticleQuads,
    /// Writes the records' vertices on the GPU; `None` with `HORIZON_PARTICLES_GPU=0` or
    /// without compute shaders (`EntityBatch` writes them then).
    particle_expand: Option<particle_expand::ParticleExpand>,
    /// The entity buffer's per-quad `[[entity_materials]]` ids, for an entity stage that reads them.
    entity_quads: native_entity::EntityQuads,
    /// The held items' ids in the next frame's hand (`take_hand_materials`).
    hand_materials: Vec<(u32, u32)>,
    group: wgpu::BindGroup,
    fluid_group: wgpu::BindGroup,
    fluid_sampler: wgpu::Sampler,
    terrain_model_group: wgpu::BindGroup,
    terrain_model_sampler: wgpu::Sampler,
    globals: wgpu::Buffer,
    /// Resource-pack normal/specular maps, split like the colour sprite arrays.
    pbr_maps: Option<Vec<[wgpu::Texture; 2]>>,
    /// `pbr_maps` stacked into one texture for native shader packs, once one needs it
    /// (`native_pbr_maps`); none while they fit one array.
    native_pbr_maps: Option<[wgpu::Texture; 2]>,
    lightmap: wgpu::Texture,
    /// The block sprites, `sprite_split` layers per array (the first is
    /// `sprites` in terrain.wgsl, the others `sprites_1`...).
    sprite_textures: Vec<wgpu::Texture>,
    /// Block sprite layers per array on this device ([`layer_split`]).
    sprite_split: u32,
    /// A 1-layer array bound where a pack needs fewer arrays.
    sprite_unused: wgpu::TextureView,
    /// The sprite arrays its terrain layout binds ([`SPRITE_ARRAYS`] or [`MORE_SPRITE_ARRAYS`]),
    /// not the ones the pack fills: its views are rebuilt with this count, whatever a later
    /// renderer chose.
    sprite_arrays: u32,
    /// The sprite arrays as the terrain samples them (`SPRITE_ARRAYS` views, `sprite_unused`
    /// past the ones in use, the Mipmap Levels option's levels), for native mods
    /// (`WorldDrawn::block_sprites`).
    sprite_views: Vec<wgpu::TextureView>,
    /// Incremented whenever `sprite_views` is rebuilt (e.g. Mipmap Levels or texture filtering
    /// changes), so an in-flight async native RT pack build compiled against older views is
    /// rejected as stale and rebuilt.
    sprite_views_generation: u64,
    /// Nearest, repeating, nearest mip level: for drawing a sprite's texels sharp elsewhere.
    sprite_nearest: wgpu::Sampler,
    mip_levels: u32,
    /// The mipmap levels sampled (the Mipmap Levels option), at most `mip_levels - 1`.
    mipmaps: u32,
    terrain_layout: wgpu::BindGroupLayout,
    /// terrain.wgsl's `SPRITE_ARRAYS` and `SPRITE_SPLIT`, for a shader pack's terrain.
    terrain_sprites: [f64; 2],
    sprite_sampler: wgpu::Sampler,
    /// `Options.textureFiltering`: 0 none, 1 RGSS, 2 anisotropic.
    texture_filtering: u32,
    /// The anisotropic sampler's clamp (`Options.maxAnisotropyValue`); 1 unless anisotropic.
    max_anisotropy: u16,
    lightmap_view: wgpu::TextureView,
    lightmap_sampler: wgpu::Sampler,
    animations: animate::SpriteAnimator,
    /// Per block-sprite layer: whether any texel (including animated frames) has
    /// alpha > 252 (`> 0.99`, OIT's `OIT_FULLY_OPAQUE_ALPHA` threshold).
    sprite_has_opaque_alpha: Vec<bool>,
    material_animations: material_animate::MaterialAnimations,
    active_animated_layers: Vec<u64>,
    animated_tick: AnimatedTickCache,
    last_hud_animated_tick: Option<u64>,
    uploads: upload::Uploads,
    /// Section meshes are staged through their own belt into
    /// `section_copies`, which the next frame records its commands after:
    /// `Queue::write_buffer` would make a staging buffer per write.
    section_uploads: upload::Uploads,
    section_copies: Option<wgpu::CommandEncoder>,
    /// Bytes staged in `section_copies`.
    section_copy_bytes: u64,
    /// When settled-view section compaction and large translucent page shrinking may start.
    shrink_gate: ShrinkGate,
    /// Whether `lightmap` holds `lightmap_pixels` yet.
    lightmap_uploaded: bool,
    /// Inputs of the last lightmap computation, to skip 256-texel recompute on unchanged frames.
    lightmap_key: Option<LightmapKey>,
    /// A window frame was given up after it recorded uploads (#13624): the next one uploads
    /// what is uploaded only when it changes again (`upload_again`).
    frame_lost: bool,
    /// Window frames given up in a row (`frame_given_up`).
    given_up: u32,
    /// The last frame went to the submit thread, and whether it was given up there is not
    /// looked at yet.
    handed_off: bool,
    /// That frame's atlas patches, uploaded again where the submit thread gave it up.
    handed_patches: Vec<crate::font::Patch>,
    /// The world border's vertices go up on the next frame that draws it, rebuilt or not.
    border_stale: bool,
    sprite_minimum_size: u32,
    /// Each sprite layer's own side, before the arrays scaled it up (`mipmap::Settings::native_size`).
    sprite_native: Vec<u32>,
    /// The Mipmap Levels option (`set_mipmap_levels`), which sets a shader pack atlas's padding.
    mipmap_option: u32,
    indices: wgpu::Buffer,
    index_quads: u32,
    instances: wgpu::Buffer,
    instance_capacity: u64,
    outline: wgpu::Buffer,
    /// `None` while it has no room at the window's size (`remake_depth`): window frames are
    /// skipped until it does.
    depth: Option<wgpu::TextureView>,
    sections: resident::Resident<SectionGpu>,
    lods: lod::Tiles,
    /// Far tiles' occlusion culling slots (`lod::Tile::cull_slot`): those
    /// free, and the next never used.
    lod_cull_free: Vec<u32>,
    lod_cull_next: u32,
    /// The chunk columns the resident tiles leave out (`Lod::take_cutout`):
    /// their sections are drawn even past the render distance, so terrain
    /// leaving it never opens a hole before the tiles fill it in.
    lod_cutout: crate::fast_hash::FxHashSet<(i32, i32)>,
    /// Removed sections of `lod_cutout` columns, released once tiles cover them.
    lod_retiring: crate::fast_hash::FxHashSet<SectionKey>,
    /// Removed sections fading out over far terrain (`leave_section`).
    lod_leaving: Vec<(SectionKey, std::time::Instant)>,
    /// Finished tile meshes `upload_lods` has yet to upload.
    lod_pending: Option<lod::Pending>,
    /// Tracks dying, stand-in, and unshown far tiles so calm frames
    /// (`upload_lods`) avoid scanning `lods`.
    lod_tracker: lod::LodTracker,
    detail_columns: FxHashMap<(i32, i32), SectionMask>,
    /// Bumped whenever a column becomes or stops being complete.
    detail_revision: u64,
    /// Sections whose mesh the arena refused (`upload`), waiting to be meshed again.
    upload_retries: UploadRetries,
    arena: arena::Arena,
    /// Translucent quads' own arena, with large pages, while the layout is split
    /// (`translucent_split`): the back-to-front list then stays in one page (and
    /// one sorted-index page) and draws in a few multi-draws rather than one per
    /// few sections.
    translucent_arena: Option<arena::Arena>,
    /// Translucent Batching: translucent quads in an arena of their own, where the device
    /// can batch them.
    translucent_batching: bool,
    /// Every section and far tile was dropped to change the layout since the game
    /// last asked (`take_dropped_sections`).
    sections_dropped: bool,
    sorted_indices: arena::Arena,
    /// Buffers of released arena pages, freed a few frames later on a thread of their own.
    graveyard: arena::Graveyard<wgpu::Buffer>,
    translucent_sorter: translucency::Sorter,
    translucency_cursor: usize,
    /// `DrawIndexedIndirectArgs` for this frame's solid then translucent draws.
    indirect: wgpu::Buffer,
    indirect_capacity: u64,
    /// Indirect draws may set `first_instance` (the section origin).
    pub multi_draw: bool,
    /// Without this downlevel flag wgpu accepts anisotropic samplers but uses 1x.
    pub anisotropic_filtering: bool,
    /// The most draws an indirect multi-draw may hold and still be one command
    /// (`native_multi_draw_limit`).
    multi_draw_limit: u32,
    /// Per-frame scratch, kept to avoid allocating every frame.
    visible: Vec<resident::Visible>,
    visible_lods: Vec<lod::Visible>,
    /// Far tiles the shadow camera's box sees, for the shadow pass's solid list.
    shadow_lods: Vec<lod::Visible>,
    /// The sections a shader pack's shadow camera sees (`external::ShadowView`).
    shadow_visible: Vec<resident::Visible>,
    /// The external shader pipeline world frames call (`external`); `None` draws vanilla's way.
    external: Option<Box<dyn external::ExternalPipeline>>,
    translucent_draws: Vec<(u64, usize, [u32; 5], (u32, Option<u32>))>,
    origins: Vec<[f32; 4]>,
    /// `DrawIndexedIndirectArgs` words: index count, instance count, first
    /// index, base vertex, first instance.
    draws: Vec<[u32; 5]>,
    /// Vertex arena page and optional sorted index arena page of each draw:
    /// with sorted indices (a translucent draw), a page of `translucent_arena`
    /// when there is one.
    draw_pages: Vec<(u32, Option<u32>)>,
    /// `share_quads`' range in `sorted_indices`: (page, first index).
    shared_quads: Option<(u32, u64)>,
    /// Solid draws left to occlusion culling's phase 2, while the list is
    /// built, and their pages.
    phase2_draws: Vec<[u32; 5]>,
    phase2_pages: Vec<(u32, Option<u32>)>,
    /// Camera-relative section tops for water-mirror occlusion culling, reused across frames.
    water_tops_scratch: Vec<f32>,
    /// Each section's solid draws, to group them by arena page.
    solid_runs: page_runs::PageRuns,
    phase2_runs: page_runs::PageRuns,
    /// The shadow camera's draws by page, in bands of distance from the light.
    shadow_runs: page_runs::PageRuns,
    /// Block-entity blocks per meshed section (world position, state id).
    block_entities: FxHashMap<SectionKey, Vec<([i32; 3], u32)>>,
    /// Changes on every mesh upload for that section; block-entity static
    /// geometry also depends on the section's packed light.
    block_entity_section_revisions: FxHashMap<SectionKey, u64>,
    /// Changes only when the block-entity positions/states in a section
    /// change. Empty-section tombstones remain until that section unloads so
    /// the static cache can remove deleted models without a global flush.
    block_entity_membership_revisions: FxHashMap<SectionKey, u64>,
    /// Each section's block-entity marks (`block_entity_sections`) put together,
    /// by the section's membership revision and the marks table they were worked out for.
    /// A frame asks this of every section within 256 blocks, and the lists hardly change.
    block_entity_marks: std::cell::RefCell<BlockEntityMarks>,
    /// When each section was first uploaded (`RenderSection.uploadedTime`): kept across meshing
    /// it again, gone with its column. Sections that fade in over far terrain are not in it.
    section_uploaded: SectionMap<std::time::Instant>,
    /// When `section_uploaded` last gained a section: once the fade time has passed since,
    /// every section is whole and frames skip the per-section lookups.
    newest_upload: Option<std::time::Instant>,
    /// When a section last began to fade in over far terrain (`SectionGpu::fading`), for the
    /// same shortcut.
    newest_lod_fade: Option<std::time::Instant>,
    /// Changes whenever `block_entities` does (unique across renderers).
    block_entity_revision: u64,
    /// The light sources of each section and their revision, for `block_light`.
    light_blocks: block_light::SectionLights,
    light_revision: u64,
    /// VisGraph face connectivity per meshed section (cave culling).
    occlusion: occlusion::Occlusion,
    deferred_sections: deferred::Deferred,
    /// The column `occlusion`, `sections` and `detail_columns` count in: the
    /// level's (`clear_sections`).
    layout: crate::chunk::ColumnLayout,
    /// Resolution scale, FXAA and TAA (Horizon settings).
    world_post: world_post::Post,
    /// Frame generation (Horizon setting).
    frame_gen: frame_gen::FrameGen,
    /// The entities' texture atlas (`entity_group`'s), for frame generation's motion.
    entity_atlas: wgpu::TextureView,
    /// HDR output (Horizon setting): `Some` while the swapchain is HDR.
    hdr: Option<hdr::Hdr>,
    /// Which pixels of each block sprite may shine in HDR output (terrain.wgsl's
    /// `emission_thresholds`), measured when HDR output turns on.
    emission_stats: hdr_stats::EmissionStats,
    /// What this renderer's destination offers and its device draws.
    output_caps: output::OutputCapabilities,
    /// An output that failed to apply, not tried again until something it needs changes.
    output_rejected: Option<output_apply::Rejected>,
    /// Since when Auto keeps HDR on through the display's loss of its report.
    auto_off_since: Option<std::time::Instant>,
    /// The output applied (`update_output`), with the frame every pipeline that draws it
    /// targets: the swapchain's 8-bit format, or `LINEAR_FRAME` (`frame_format`). A float frame
    /// with HDR off since reaches the swapchain through `readback`.
    output: output::EffectiveOutput,
    /// Whether a pack picked or dropped since the renderer was made has been told it runs on
    /// the frame that exists (`set_native_shader_pack`).
    frame_kept_logged: bool,
    /// The marker file of an HDR output that has not presented a frame yet
    /// (`graphics::HDR_MARKER`).
    hdr_marker: Option<std::path::PathBuf>,
    /// The window's graphics driver (`hdr_start`); `None` offscreen.
    hdr_driver: Option<String>,
    /// Whether the Look setting is Horizon's, kept for the HDR output made when HDR turns on.
    hdr_lighting_setting: bool,
    /// Player's hardware ray tracing setting (`Graphics::ray_tracing`).
    ray_tracing_mode: crate::graphics::RayTracingMode,
    /// The shader pack's post-processing, and the dimension (legacy id) it was loaded for.
    pack_post: Option<(i32, Option<pack_post::PackPost>)>,
    /// A `shaders/` pack whose pipelines build on a thread of their own (`load_shader_pack`).
    pack_loading: Option<PackLoading>,
    /// Cancelled or superseded classic pack build threads kept until they exit or teardown.
    retired_pack_builds: RetiredPackBuilds,
    /// Horizon's own shader pack building on a background worker thread (`load_native_shader_pack`).
    native_pack_loader: native_pack_async::NativePackLoader,
    /// The manifest of the Horizon pack `external` runs, as the game reads it.
    pack_metadata: Option<native_pack::Metadata>,
    /// What `external` does in the renderer's place, kept from its install on (`replace_executor`).
    executor: Option<external::Capabilities>,
    /// How often the running shader pack was installed or dropped (`pack_loads`).
    pack_loads: u32,
    /// The motion guide of a pack with `[motion]` (`Capabilities::motion`), made on its first frame.
    motion_guide: Option<motion_guide::MotionGuide>,
    /// Time the shader pack's passes on the GPU (F3, or a capture made with `--gpu`).
    pass_timing: bool,
    /// Times the parts of passes too (`set_pass_detail`).
    pass_detail: bool,
    /// Least time between timed frames (`set_pass_timing_gap`).
    pass_timing_gap: std::time::Duration,
    /// Whether the timers keep every timed frame for `take_timed_frames`.
    keep_timed_frames: bool,
    /// Times Horizon's own passes on the GPU, as `pass_timing` does (`own_pass_times`).
    own_timing: Option<pack_timing::PassTiming>,
    /// The entity vertices Horizon draws itself while a shader pack draws the others.
    pack_entity_rest: Vec<Vertex>,
    /// Set 1 of the cloud pipeline, for a shader pack's `gbuffers_clouds`.
    cloud_bindings: wgpu::BindGroupLayout,
    /// Rain and snow handed to a shader pack's `gbuffers_weather`, once a pack draws them.
    pack_weather: Option<pack_weather::PackWeather>,
    /// The block sprites as one atlas, while a shader pack is loaded.
    pack_atlases: pack_atlas::Atlases,
    /// The shared atlas's LabPBR normal and specular paged maps (`set_shared_material_maps`),
    /// which shader packs read for entities, items and the hand.
    shared_material_maps: [Option<wgpu::Texture>; 2],
    /// The pack's terrain program uses the flat draw list rather than section draws.
    pack_terrain_flat: bool,
    /// Both flat and storage-capable section programs pull vertices from arena pages.
    pack_terrain_storage: bool,
    /// OptiFine/Iris separate ambient occlusion: pass vertex alpha to hz_Color.a.
    pub separate_ao: bool,
    /// Shader-pack terrain pages used by post processing, retained between frames.
    pack_pages: Vec<pack_post::TerrainPage>,
    /// Camera-relative selection outline vertices, retained between frames.
    outline_edges_scratch: Vec<[f32; 6]>,
    /// Selection outline line vertices, retained between frames.
    outline_lines_scratch: Vec<[f32; 8]>,
    /// Debug line vertices, retained between frames.
    debug_lines_scratch: Vec<[f32; 8]>,
    /// Screen effect vertices, retained between frames.
    screen_vertices_scratch: Vec<crate::screen_effects::ScreenVertex>,
    /// LOD leaving chunk columns, retained between frames.
    lod_leaving_scratch: crate::fast_hash::FxHashSet<(i32, i32)>,
    /// Shadow visible boxed sections, retained between frames.
    shadow_boxed_scratch: Vec<resident::Visible>,
    /// Shadow visible seen section keys, retained between frames.
    shadow_seen_scratch: crate::fast_hash::FxHashSet<SectionKey>,
    /// Shadow translucent section draws, retained between frames.
    shadow_translucent_scratch: Vec<(u64, [u32; 5], (u32, Option<u32>))>,
    /// The frame's visible sections with translucent quads (`draw_frame`),
    /// then the ids already listed for flat tile origins.
    translucent_scratch: Vec<u32>,
    /// Lava's sprite layers, which a pack's solid terrain draws (`pack_atlas::game_terrain`).
    pack_lava_layers: Vec<u16>,
    pub hud: HudRenderer,
    /// Vanilla's menu background blur, made on first use.
    menu_blur: Option<crate::menu_blur::MenuBlur>,
    region_blur: Option<crate::menu_blur::MenuBlur>,
    /// `post_effect` chains, made on first use.
    post_effects: Option<crate::post_chain::PostEffects>,
    /// Where a screenshot's frame is drawn when the swapchain cannot be read back.
    readback: readback::Readback,
    pub info: wgpu::AdapterInfo,
    pub suspended: bool,
    /// Why the last window frame was not drawn; `None` once one is (`not_drawn`).
    not_drawn: Option<NotDrawn>,
    /// The reason the frame being drawn names at its way out, for `render` to settle.
    refusal: Option<NotDrawn>,
    /// Consecutive frames whose surface acquisition failed validation. The
    /// first gets the swapchain a fresh configuration; later ones reattach
    /// the window, as a lost surface does.
    acquire_validation_failures: u32,
    /// A surface from `recreate_surface` whose configuration failed. wgpu
    /// panics when such a surface is acquired from (it never had one that
    /// worked), so frames configure it again first and skip until it takes.
    surface_unconfigured: bool,
    /// The last `configure_surface` failed, so a resize to the same size configures it again.
    configure_failed: bool,
    surface_retry: SurfaceRetry,
    /// The last frame's statistics, all of one frame (`show_stats`): its sections drawn
    /// (F3's `C:`, the world icon's check), section draws (face ranges and translucent
    /// sections) and the draw calls the backend issued for them. A CPU frame's are its own;
    /// in GPU frames (`gpu_culling`) they are the newest GPU frame's whose counts came back,
    /// a frame or a few earlier (`stats_lag`).
    pub drawn_sections: usize,
    pub section_draws: usize,
    pub section_draw_calls: usize,
    /// `draw_frame`'s frames past its early returns, and the one whose statistics are shown.
    frame_serial: u64,
    stats_frame: u64,
    gui_only: bool,
    pub uploaded_bytes: u64,
    started: Instant,
    /// The next frame to write to a PNG path (control socket, F2, world icon).
    pub screenshot: Option<ScreenshotRequest>,
    /// Readback outcome: CPU pixels for the game to approve before writing, or an error.
    pub screenshot_result: Option<std::result::Result<PendingScreenshot, String>>,
    screenshot_readbacks: screenshot_readback::Readbacks,
    /// Screenshot Quality (Horizon setting): a `scaled` screenshot's frame is this many
    /// times the game's resolution (1, 2, 4 or 8).
    pub screenshot_quality: u32,
    /// How many times the pending scaled screenshot ran out of video memory: each
    /// halves its size, down to the window's.
    screenshot_halvings: u32,
    /// Brightness option (lightmap gamma), 0..1.
    pub gamma: f32,
    /// Optional full-light lightmap (Horizon Extras).
    pub fullbright: bool,
    /// The Improved transparency option (`GameRenderer.useImprovedTransparency`).
    pub improved_transparency: bool,
    /// The last frame drew translucent blocks' cracks through its path (`translucent_cracks_transparent`).
    cracks_transparent: bool,
    /// Its passes and targets, made when first drawn with.
    oit: Option<oit::Oit>,
    /// Advance animated block textures (Horizon setting; vanilla always does).
    pub animated_textures: bool,
    present_modes: Vec<wgpu::PresentMode>,
    /// CPU copies of the section and far tile meshes uploaded while `render-capture` is on
    /// (`keep_capture_copies`, or `HORIZON_RENDER_CAPTURE` at creation); `None` otherwise.
    capture_copies: Option<capture::Copies>,
    /// A scene to write from the next frame (`horizon-ctl render-capture DIR`).
    pub capture: Option<capture::Request>,
    /// Outcome of the last capture: its summary, or the error.
    pub capture_result: Option<std::result::Result<serde_json::Value, String>>,
}
/// Every layer's mip levels, layer major (`first` is the first layer's
/// index into `settings`), made by `MipmapGenerator`.
/// Block sprite layers per texture array at most: the
/// `max_texture_array_layers` of most GPUs. Mods add sprites past it into more
/// arrays (terrain.wgsl's `sprite`); a GPU with fewer layers per array gets a
/// smaller split ([`layer_split`]).
pub(crate) const SPRITE_SPLIT: u32 = 2048;
/// A smaller split from `HORIZON_SPRITE_SPLIT` (dev only: vanilla's sprites
/// drawn from several arrays must look the same).
fn requested_split() -> Option<u32> {
    std::env::var("HORIZON_SPRITE_SPLIT")
        .ok()
        .and_then(|v| v.parse().ok())
        .filter(|&n| (1..=SPRITE_SPLIT).contains(&n))
}
fn adapter_requested_split(info: &wgpu::AdapterInfo, asked: Option<u32>, n: u32) -> Option<u32> {
    // Metal can fail on big mipmapped arrays (#8471): 512 layers each, more only for n > 8 x 512.
    asked.or((info.backend == wgpu::Backend::Metal).then(|| n.div_ceil(SPRITE_ARRAYS).max(512)))
}
/// The split the CPU mip chains are cut by before the adapter is known.
pub(crate) fn sprite_split() -> u32 {
    requested_split().unwrap_or(SPRITE_SPLIT)
}
/// [`layer_split_in`] for terrain.wgsl's first [`SPRITE_ARRAYS`] arrays.
fn layer_split(
    max_layers: u32,
    gl: bool,
    requested: Option<u32>,
    layers: u32,
) -> std::result::Result<u32, String> {
    layer_split_in(max_layers, gl, requested, layers, SPRITE_ARRAYS)
}
/// The block sprite layers per texture array on an adapter that holds
/// `max_layers` layers per array: [`SPRITE_SPLIT`], `requested`
/// (`HORIZON_SPRITE_SPLIT`) or `max_layers`, whichever is smallest, with a full
/// array still fitting once [`array_layers`] pads it for OpenGL. Errors when
/// `layers` sprites need more than `arrays` arrays.
fn layer_split_in(
    max_layers: u32,
    gl: bool,
    requested: Option<u32>,
    layers: u32,
    arrays: u32,
) -> std::result::Result<u32, String> {
    let mut split = requested.unwrap_or(SPRITE_SPLIT).min(max_layers).max(1);
    if split > 1 && array_layers(split, gl) > max_layers {
        split -= 1;
    }
    if layers > split * arrays {
        return Err(format!(
            "GPU supports {max_layers} texture layers per array; {layers} block textures need \
             more than the {arrays} arrays of {split} Horizon draws from"
        ));
    }
    Ok(split)
}
/// Sprite arrays terrain.wgsl binds (`sprites`, `sprites_1`...).
pub(crate) const SPRITE_ARRAYS: u32 = 8;
/// The arrays it binds instead when a pack's block textures need more than
/// [`SPRITE_ARRAYS`] and the GPU samples enough textures per stage
/// ([`MORE_ARRAYS_TEXTURES`]): `sprites_8`... at bindings from [`MORE_ARRAYS_BINDING`].
/// Shader packs and native mods' draws still see the first [`SPRITE_ARRAYS`].
pub(crate) const MORE_SPRITE_ARRAYS: u32 = 16;
/// The binding of `sprites_8`, past group 0's others.
const MORE_ARRAYS_BINDING: u32 = 13;
/// Sampled textures per shader stage a GPU needs for [`MORE_SPRITE_ARRAYS`].
const MORE_ARRAYS_TEXTURES: u32 = 32;
/// The arrays terrain.wgsl binds on this device: [`SPRITE_ARRAYS`], or
/// [`MORE_SPRITE_ARRAYS`] once [`device::check_layers`] found a pack that needs them.
static BOUND_SPRITE_ARRAYS: std::sync::atomic::AtomicU32 =
    std::sync::atomic::AtomicU32::new(SPRITE_ARRAYS);
pub(crate) fn bound_sprite_arrays() -> u32 {
    BOUND_SPRITE_ARRAYS.load(std::sync::atomic::Ordering::Relaxed)
}
/// The most sprite arrays terrain.wgsl binds on an adapter with `limits`: [`MORE_SPRITE_ARRAYS`]
/// where it samples [`MORE_ARRAYS_TEXTURES`] textures per stage, else [`SPRITE_ARRAYS`].
pub(crate) fn sprite_arrays_for(limits: &wgpu::Limits) -> u32 {
    if limits.max_sampled_textures_per_shader_stage >= MORE_ARRAYS_TEXTURES {
        MORE_SPRITE_ARRAYS
    } else {
        SPRITE_ARRAYS
    }
}
/// [`sprite_arrays_for`] the adapter the last renderer opened, set as it opens. Until one has
/// (a resource load that plans before the boot renderer is up), the arrays every GPU binds.
static ADAPTER_SPRITE_ARRAYS: std::sync::atomic::AtomicU32 =
    std::sync::atomic::AtomicU32::new(SPRITE_ARRAYS);
/// The most sprite arrays the opened adapter binds: what a resource load fits its block
/// textures into (`sprites::max_layers`), so an adapter that binds eight gets the missing
/// texture for the rest instead of a renderer it can't build.
pub(crate) fn adapter_sprite_arrays() -> u32 {
    ADAPTER_SPRITE_ARRAYS.load(std::sync::atomic::Ordering::Relaxed)
}
fn note_adapter_sprite_arrays(limits: &wgpu::Limits) {
    ADAPTER_SPRITE_ARRAYS.store(
        sprite_arrays_for(limits),
        std::sync::atomic::Ordering::Relaxed,
    );
    let mut wait = ADAPTER_WAIT
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner);
    wait.noted = true;
    ADAPTER_NOTED.notify_all();
}
/// Whether a renderer is on its way ([`expect_adapter`]) and whether one has noted its
/// adapter ([`note_adapter_sprite_arrays`]).
struct AdapterWait {
    expected: bool,
    noted: bool,
}
static ADAPTER_WAIT: std::sync::Mutex<AdapterWait> = std::sync::Mutex::new(AdapterWait {
    expected: false,
    noted: false,
});
static ADAPTER_NOTED: std::sync::Condvar = std::sync::Condvar::new();
/// How long [`await_adapter`] waits for the renderer it expects: opening a device takes
/// seconds on some drivers, and a boot renderer that fails ends the game anyway.
const ADAPTER_WAIT_LIMIT: std::time::Duration = std::time::Duration::from_secs(20);
/// A window renderer opens beside the resource load about to start (the loading screen's):
/// a load whose block textures don't fit the eight arrays every GPU binds waits for its
/// adapter ([`await_adapter`]) instead of giving textures up that sixteen arrays would hold
/// (#21509).
pub fn expect_adapter() {
    ADAPTER_WAIT
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner)
        .expected = true;
}
/// Wait, at most [`ADAPTER_WAIT_LIMIT`], until the renderer [`expect_adapter`] announced has
/// noted its adapter's sprite arrays. Returns at once once one has, or when none is expected.
pub(crate) fn await_adapter() {
    let wait = ADAPTER_WAIT
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner);
    if !wait.expected || wait.noted {
        return;
    }
    let (mut wait, result) = ADAPTER_NOTED
        .wait_timeout_while(wait, ADAPTER_WAIT_LIMIT, |wait| !wait.noted)
        .unwrap_or_else(std::sync::PoisonError::into_inner);
    if result.timed_out() {
        // No renderer is coming: later loads must not each wait this out again.
        wait.expected = false;
        log::warn!(
            "Horizon: no renderer reported its GPU within {} s; block textures are planned \
             for the {SPRITE_ARRAYS} sprite arrays every GPU binds",
            ADAPTER_WAIT_LIMIT.as_secs()
        );
    }
}
/// [`BOUND_SPRITE_ARRAYS`] for a renderer being built; unless it is built (`kept`), the
/// count from before comes back, so a renderer kept after a failed replacement still
/// builds shaders for the arrays its layout binds.
struct BoundArrays<'a> {
    count: &'a std::sync::atomic::AtomicU32,
    previous: u32,
    kept: bool,
}
impl<'a> BoundArrays<'a> {
    fn set(count: &'a std::sync::atomic::AtomicU32, arrays: u32) -> Self {
        let previous = count.swap(arrays, std::sync::atomic::Ordering::Relaxed);
        Self {
            count,
            previous,
            kept: false,
        }
    }
}
impl Drop for BoundArrays<'_> {
    fn drop(&mut self) {
        if !self.kept {
            self.count
                .store(self.previous, std::sync::atomic::Ordering::Relaxed);
        }
    }
}
/// The layers to give a square texture of `count` layers viewed as a 2D
/// array. wgpu's OpenGL backend picks a texture's target from its layer
/// count when it is created: one layer makes a 2D texture and a multiple of
/// six a cube map, neither of which can be viewed as an array.
pub(crate) fn array_layers(count: u32, gl: bool) -> u32 {
    match count {
        _ if !gl => count,
        0 | 1 => 2,
        n if n % 6 == 0 => n + 1,
        n => n,
    }
}
/// The views of terrain.wgsl's sprite arrays, the unused ones a 1-layer
/// stand-in.
fn sprite_views(
    textures: &[wgpu::Texture],
    unused: &wgpu::TextureView,
    mips: Option<u32>,
    arrays: u32,
) -> Vec<wgpu::TextureView> {
    (0..arrays as usize)
        .map(|i| match textures.get(i) {
            Some(t) => t.create_view(&wgpu::TextureViewDescriptor {
                dimension: Some(wgpu::TextureViewDimension::D2Array),
                mip_level_count: mips,
                ..Default::default()
            }),
            None => unused.clone(),
        })
        .collect()
}
/// The block sprites sampled sharp, for native mods (`WorldDrawn::block_sprites`): nearest,
/// repeating, the nearest mip level.
const SPRITE_NEAREST: wgpu::SamplerDescriptor<'static> = wgpu::SamplerDescriptor {
    label: Some("Block sprites (nearest)"),
    address_mode_u: wgpu::AddressMode::Repeat,
    address_mode_v: wgpu::AddressMode::Repeat,
    address_mode_w: wgpu::AddressMode::ClampToEdge,
    mag_filter: wgpu::FilterMode::Nearest,
    min_filter: wgpu::FilterMode::Nearest,
    mipmap_filter: wgpu::MipmapFilterMode::Nearest,
    lod_min_clamp: 0.0,
    lod_max_clamp: 32.0,
    compare: None,
    anisotropy_clamp: 1,
    border_color: None,
};
/// The terrain sprites' sampler: LevelRenderer.chunkLayerSampler's linear one (clamped to the
/// edge) in every Texture Filtering mode, with `anisotropy` samples when it is above 1 (wgpu
/// then needs a linear mipmap filter too).
fn sprite_sampler_descriptor(anisotropy: u16) -> wgpu::SamplerDescriptor<'static> {
    wgpu::SamplerDescriptor {
        label: Some("Block sprites (filtered)"),
        address_mode_u: wgpu::AddressMode::ClampToEdge,
        address_mode_v: wgpu::AddressMode::ClampToEdge,
        mag_filter: wgpu::FilterMode::Linear,
        min_filter: wgpu::FilterMode::Linear,
        mipmap_filter: wgpu::MipmapFilterMode::Linear,
        anisotropy_clamp: anisotropy,
        ..Default::default()
    }
}
/// `Options.maxAnisotropyValue` for a `maxAnisotropyBit`: `1 << bit`, at most wgpu's 16.
pub fn sampler_anisotropy(bit: i32) -> u16 {
    1u16 << bit.clamp(0, 4)
}
/// The anisotropy bit a classic pack's stitched atlas is padded for: vanilla's `Stitcher`
/// counts Max Anisotropy only with anisotropic filtering on (`pack_terrain_inputs`).
fn pack_anisotropy_bit(filtering: u32, anisotropy: u16) -> u32 {
    if filtering == 2 {
        u32::from(anisotropy.max(1)).trailing_zeros()
    } else {
        0
    }
}
/// Whether a change of the anisotropy moves the padding of a classic pack's stitched atlas:
/// vanilla's `Stitcher` pads by `1 << mip << max(bit - 1, 0)`, so only 4x and 8x anisotropy
/// differ from no anisotropy, and a running pack whose atlas layout moves must be reloaded.
fn pack_atlas_padding_changes(
    old_filtering: u32,
    old_anisotropy: u16,
    filtering: u32,
    anisotropy: u16,
) -> bool {
    pack_anisotropy_bit(old_filtering, old_anisotropy).saturating_sub(1)
        != pack_anisotropy_bit(filtering, anisotropy).saturating_sub(1)
}
/// Uniform `Globals::filtering` for `terrain.wgsl`: mode, sprite width, single-texel mip level
/// (or 0 when the views stop before one), and `log2(sprite_width)`.
fn filtering_uniform(texture_filtering: u32, sprite_width: u32, mipmaps: u32) -> [f32; 4] {
    let size = sprite_width as f32;
    // The views' last level (`rebuild_terrain_group`), when a sprite is one texel
    // there: RGSS takes one tap from it on (terrain.wgsl's `rotated_grid`).
    let single = if sprite_width.checked_shr(mipmaps) == Some(1) {
        mipmaps as f32
    } else {
        0.0
    };
    [texture_filtering as f32, size, single, size.max(1.0).log2()]
}
/// terrain.wgsl's group 0.
pub(in crate::gfx) fn terrain_group(
    device: &wgpu::Device,
    label: &str,
    layout: &wgpu::BindGroupLayout,
    globals: &wgpu::Buffer,
    sprites: &[wgpu::TextureView],
    sprite_sampler: &wgpu::Sampler,
    lightmap: &wgpu::TextureView,
    lightmap_sampler: &wgpu::Sampler,
    emission_thresholds: &wgpu::TextureView,
) -> wgpu::BindGroup {
    let view = |binding, view| wgpu::BindGroupEntry {
        binding,
        resource: wgpu::BindingResource::TextureView(view),
    };
    device.create_bind_group(&wgpu::BindGroupDescriptor {
        label: Some(label),
        layout,
        entries: &[
            wgpu::BindGroupEntry {
                binding: 0,
                resource: globals.as_entire_binding(),
            },
            view(1, &sprites[0]),
            wgpu::BindGroupEntry {
                binding: 2,
                resource: wgpu::BindingResource::Sampler(sprite_sampler),
            },
            view(3, lightmap),
            wgpu::BindGroupEntry {
                binding: 4,
                resource: wgpu::BindingResource::Sampler(lightmap_sampler),
            },
            view(5, &sprites[1]),
            view(6, &sprites[2]),
            view(7, &sprites[3]),
            view(8, &sprites[4]),
            view(9, &sprites[5]),
            view(10, &sprites[6]),
            view(11, &sprites[7]),
            view(12, emission_thresholds),
        ]
        .into_iter()
        .chain(
            sprites
                .iter()
                .enumerate()
                .skip(SPRITE_ARRAYS as usize)
                .map(|(i, s)| view(MORE_ARRAYS_BINDING + i as u32 - SPRITE_ARRAYS, s)),
        )
        .collect::<Vec<_>>(),
    })
}
/// CPU texture uploads prepared by the resource worker. Consumed by renderer
/// construction so the temporary mip chains are released after GPU upload.
pub struct PreparedTextures {
    sprites: Vec<(Vec<u8>, u32)>,
    /// The sprite layers per array `sprites` is cut by.
    split: u32,
    /// Per block-sprite layer: whether any texel has alpha > 252.
    sprite_has_opaque_alpha: Vec<bool>,
    forcefield: (Vec<u8>, u32),
    /// The LabPBR maps' mip chains (normals, specular), their levels, layers and size.
    pbr: Option<(Vec<u8>, Vec<u8>, u32, u32, u32)>,
    /// The HUD atlas's texture, when the GPU has it already ([`Self::with_atlas`]).
    atlas: Option<wgpu::Texture>,
    /// The textures `sprites` and `pbr` became ([`Self::uploaded`]).
    uploaded: Option<SpriteTextures>,
}
/// The block sprites' arrays, their mip levels, and each one's LabPBR maps (normals, specular).
struct SpriteTextures {
    sprites: Vec<wgpu::Texture>,
    levels: u32,
    pbr: Option<Vec<[wgpu::Texture; 2]>>,
}
/// A renderer's GPU, for uploads on another thread ([`PreparedTextures::uploaded`]).
pub struct Gpu {
    adapter: wgpu::Adapter,
    device: wgpu::Device,
    queue: wgpu::Queue,
}
/// Every level of `layers` square RGBA layers of `size`, each the mean of four texels of the
/// one above, layer major: the LabPBR maps' mips (their channels are data, not colour).
fn box_mip_chain(pixels: &[u8], size: u32, layers: u32) -> Vec<u8> {
    let layer_bytes = (size * size * 4) as usize;
    let mut out = Vec::new();
    for layer in pixels.chunks_exact(layer_bytes).take(layers as usize) {
        let mut level = layer.to_vec();
        let mut side = size as usize;
        out.extend_from_slice(&level);
        while side > 1 {
            let half = side / 2;
            let mut next = Vec::with_capacity(half * half * 4);
            for y in 0..half {
                for x in 0..half {
                    for c in 0..4 {
                        let at = |dx: usize, dy: usize| {
                            u32::from(level[((2 * y + dy) * side + 2 * x + dx) * 4 + c])
                        };
                        next.push(((at(0, 0) + at(1, 0) + at(0, 1) + at(1, 1) + 2) / 4) as u8);
                    }
                }
            }
            out.extend_from_slice(&next);
            level = next;
            side = half;
        }
    }
    out
}
impl PreparedTextures {
    pub fn new(
        pixels: &[u8],
        size: u32,
        layers: u32,
        settings: &[crate::mipmap::Settings],
        forcefield: (&[u8], u32),
    ) -> Self {
        Self::with_split(pixels, size, layers, settings, forcefield, sprite_split())
    }

    fn with_split(
        pixels: &[u8],
        size: u32,
        layers: u32,
        settings: &[crate::mipmap::Settings],
        forcefield: (&[u8], u32),
        split: u32,
    ) -> Self {
        let layer_bytes = (size * size * 4) as usize;
        let sprites: Vec<_> = (0..layers.div_ceil(split).max(1))
            .map(|array| {
                let first = array * split;
                let count = layers.saturating_sub(first).clamp(1, split);
                let start = (first as usize * layer_bytes).min(pixels.len());
                mip_chain(&pixels[start..], size, settings, first, count)
            })
            .collect();
        // Scan the uploaded chains, not the base pixels: a mip level's alpha
        // can exceed the base level's (cutout strategies scale and bias alpha
        // towards coverage), and the OIT bounds shader samples those levels.
        // Each layer's slice of its array's chain holds every level's texels.
        let levels = size.trailing_zeros() + 1;
        let chain_bytes: usize = (0..levels).map(|l| layer_bytes >> (2 * l)).sum();
        let stride = split.max(1) as usize;
        let sprite_has_opaque_alpha = (0..layers as usize)
            .map(|layer| {
                let (array, within) = (layer / stride, layer % stride);
                sprites
                    .get(array)
                    .and_then(|(chain, _)| {
                        chain.get(within * chain_bytes..(within + 1) * chain_bytes)
                    })
                    .is_some_and(|slice| slice.as_chunks::<4>().0.iter().any(|p| p[3] > 252))
            })
            .collect();
        Self {
            sprites,
            split,
            sprite_has_opaque_alpha,
            forcefield: mip_chain(forcefield.0, forcefield.1, &[], 0, 1),
            pbr: None,
            atlas: None,
            uploaded: None,
        }
    }

    /// The block sprites' and LabPBR maps' textures of `size` and `layers`, unless
    /// [`Self::uploaded`] made them already.
    fn sprite_textures(
        &mut self,
        device: &wgpu::Device,
        queue: &wgpu::Queue,
        gl: bool,
        size: u32,
        layers: u32,
    ) -> SpriteTextures {
        if let Some(textures) = self.uploaded.take() {
            return textures;
        }
        let split = self.split;
        let mut mip_levels = 1;
        // Keep every colour layer's companion, split by the same device limit. Native
        // material stages read the first array; terrain packs stitch all of them.
        let pbr = self
            .pbr
            .take()
            .map(|(normals, specular, levels, map_layers, size)| {
                let layer_bytes = normals.len() / map_layers as usize;
                (0..map_layers.div_ceil(split))
                    .map(|array| {
                        let first = array * split;
                        let used = (map_layers - first).min(split);
                        let count = array_layers(used, gl);
                        [("LabPBR normals", &normals), ("LabPBR specular", &specular)].map(
                            |(label, data)| {
                                let start = first as usize * layer_bytes;
                                let mut data =
                                    data[start..start + used as usize * layer_bytes].to_vec();
                                data.resize(layer_bytes * count as usize, 0);
                                upload::create_texture_with_data(
                                    device,
                                    queue,
                                    &wgpu::TextureDescriptor {
                                        label: Some(label),
                                        size: wgpu::Extent3d {
                                            width: size,
                                            height: size,
                                            depth_or_array_layers: count,
                                        },
                                        mip_level_count: levels,
                                        sample_count: 1,
                                        dimension: wgpu::TextureDimension::D2,
                                        format: wgpu::TextureFormat::Rgba8Unorm,
                                        usage: wgpu::TextureUsages::TEXTURE_BINDING
                                            | wgpu::TextureUsages::COPY_SRC
                                            | wgpu::TextureUsages::COPY_DST,
                                        view_formats: &[],
                                        texture_binding_view_dimension: None,
                                    },
                                    &data,
                                )
                            },
                        )
                    })
                    .collect()
            });
        let sprites = std::mem::take(&mut self.sprites)
            .into_iter()
            .enumerate()
            .map(|(array, (mut mips, levels))| {
                let first = array as u32 * split;
                let used = layers.saturating_sub(first).clamp(1, split);
                let count = array_layers(used, gl);
                // The extra layers are empty.
                mips.resize(mips.len() / used as usize * count as usize, 0);
                mip_levels = levels;
                upload::create_texture_with_data(
                    device,
                    queue,
                    &wgpu::TextureDescriptor {
                        label: Some("Block sprites"),
                        size: wgpu::Extent3d {
                            width: size,
                            height: size,
                            depth_or_array_layers: count,
                        },
                        mip_level_count: levels,
                        sample_count: 1,
                        dimension: wgpu::TextureDimension::D2,
                        format: wgpu::TextureFormat::Rgba8Unorm,
                        usage: wgpu::TextureUsages::TEXTURE_BINDING
                            | wgpu::TextureUsages::COPY_DST
                            // Shader packs' atlas copies them (pack_atlas.rs).
                            | wgpu::TextureUsages::COPY_SRC
                            | wgpu::TextureUsages::STORAGE_BINDING,
                        view_formats: &[],
                        texture_binding_view_dimension: None,
                    },
                    &mips,
                )
            })
            .collect();
        SpriteTextures {
            sprites,
            levels: mip_levels,
            pbr,
        }
    }
    /// Make the block sprites' textures on `gpu` now, for a renderer that takes over from the
    /// one it is of: on a thread beside a menu that keeps drawing (#27765). Left to that renderer
    /// on OpenGL, whose one context the menu's frames would wait for, and where the GPU can't
    /// hold `layers`.
    pub fn uploaded(self, gpu: &Gpu, size: u32, layers: u32) -> Self {
        let Ok((_, split)) = check_layers(&gpu.adapter, layers) else {
            return self;
        };
        if gpu.adapter.get_info().backend == wgpu::Backend::Gl {
            return self;
        }
        let mut prepared = self.resplit(layers, split);
        let textures = prepared.sprite_textures(&gpu.device, &gpu.queue, false, size, layers);
        prepared.uploaded = Some(textures);
        prepared
    }
    /// The atlas texture of a renderer that is going away, made from the same `HudAtlas`: the
    /// new renderer draws from it, and nothing is unpacked or uploaded again.
    pub fn with_atlas(mut self, atlas: Option<wgpu::Texture>) -> Self {
        self.atlas = atlas;
        self
    }
    /// Whether the renderer needs no pixels of the HUD atlas.
    pub fn has_atlas(&self) -> bool {
        self.atlas.is_some()
    }

    /// With the resource packs' LabPBR `normals` and `specular` maps (`layers` layers of
    /// `size`, as `RenderAssets` holds them; nothing when empty).
    pub fn with_pbr(mut self, normals: &[u8], specular: &[u8], size: u32, layers: u32) -> Self {
        if !normals.is_empty() {
            self.pbr = Some((
                box_mip_chain(normals, size, layers),
                box_mip_chain(specular, size, layers),
                size.trailing_zeros() + 1,
                layers,
                size,
            ));
        }
        self
    }

    /// The same mip chains cut by `split` layers per array: chains made before
    /// the adapter was known, for a GPU with fewer layers per array.
    fn resplit(mut self, layers: u32, split: u32) -> Self {
        if self.split == split || layers <= split.min(self.split) {
            self.split = split;
            return self;
        }
        let levels = self.sprites[0].1;
        let all: Vec<u8> = self
            .sprites
            .drain(..)
            .flat_map(|(bytes, _)| bytes)
            .collect();
        // Every layer's mip levels are contiguous (layer major).
        let layer_bytes = all.len() / layers as usize;
        self.sprites = all
            .chunks(layer_bytes * split as usize)
            .map(|chunk| (chunk.to_vec(), levels))
            .collect();
        self.split = split;
        self
    }
}

fn mip_chain(
    pixels: &[u8],
    size: u32,
    settings: &[crate::mipmap::Settings],
    first: u32,
    layers: u32,
) -> (Vec<u8>, u32) {
    let levels = size.trailing_zeros() + 1;
    let layer_bytes = (size * size * 4) as usize;
    // Exactly the chain's size: cached animation frames count their capacity.
    let chain_bytes: usize = (0..levels).map(|l| layer_bytes >> (2 * l)).sum();
    let mut out = vec![0u8; chain_bytes * layers as usize];
    // Every layer makes its own mips from its own pixels, and a pack's array holds
    // thousands of them: the layers run on every thread, in chunks so a worker
    // takes one chunk at a time. Each chunk writes straight into its slice of
    // `out`, so no chunk chain is built only to be copied into it; the chunks
    // are layer major by construction.
    if !out.is_empty() {
        const LAYERS_PER_CHUNK: u32 = 16;
        let queue = std::sync::Mutex::new(
            out.chunks_mut(chain_bytes * LAYERS_PER_CHUNK as usize)
                .enumerate()
                .map(|(chunk, slice)| (chunk as u32 * LAYERS_PER_CHUNK, slice))
                .collect::<Vec<_>>(),
        );
        let process = |start: u32, slice: &mut [u8]| {
            mip_chain_layers(
                &pixels[start as usize * layer_bytes..],
                size,
                settings,
                first + start,
                (layers - start).min(LAYERS_PER_CHUNK),
                levels - 1,
                layer_bytes,
                chain_bytes,
                slice,
            );
        };
        let threads =
            horizon_threads::worker_count().min(layers.div_ceil(LAYERS_PER_CHUNK) as usize);
        if threads <= 1 {
            let queue = queue
                .into_inner()
                .unwrap_or_else(std::sync::PoisonError::into_inner);
            for (start, slice) in queue {
                process(start, slice);
            }
        } else {
            std::thread::scope(|scope| {
                for _ in 0..threads {
                    scope.spawn(|| {
                        loop {
                            let next = queue
                                .lock()
                                .unwrap_or_else(std::sync::PoisonError::into_inner)
                                .pop();
                            let Some((start, slice)) = next else {
                                break;
                            };
                            process(start, slice);
                        }
                    });
                }
            });
        }
    }
    debug_assert_eq!(out.len(), chain_bytes * layers as usize);
    (out, levels)
}

/// The mip chain of `layers` layers from `pixels` that start at layer `first`,
/// written into `out` (exactly `chain_bytes` per layer): each layer's base
/// level followed by its reductions, layer major.
fn mip_chain_layers(
    pixels: &[u8],
    size: u32,
    settings: &[crate::mipmap::Settings],
    first: u32,
    layers: u32,
    levels: u32,
    layer_bytes: usize,
    chain_bytes: usize,
    out: &mut [u8],
) {
    for layer in 0..layers as usize {
        let src = &pixels[layer * layer_bytes..(layer + 1) * layer_bytes];
        let s = settings
            .get(first as usize + layer)
            .copied()
            .unwrap_or_default();
        let has_transparent = s.has_transparent || src.as_chunks::<4>().0.iter().any(|p| p[3] == 0);
        let settings = crate::mipmap::Settings {
            has_transparent,
            ..s
        };
        let dst = &mut out[layer * chain_bytes..(layer + 1) * chain_bytes];
        if crate::mipmap::generate_mean_into(src, size, levels, settings, dst) {
            continue;
        }
        let base = crate::mipmap::Image {
            width: size,
            height: size,
            pixels: src.as_chunks::<4>().0.to_vec(),
        };
        let mut cursor = 0;
        for image in crate::mipmap::generate(base, levels, settings) {
            for px in &image.pixels {
                dst[cursor..cursor + 4].copy_from_slice(px);
                cursor += 4;
            }
        }
        debug_assert_eq!(cursor, dst.len());
    }
}
mod device;
pub use device::*;
/// Logs a step of the renderer's start, for a native crash in the graphics
/// driver: it leaves no panic or crash report, so the log's last line is the
/// only sign of where the game stopped. The log file is written unbuffered;
/// the flush is for loggers that buffer.
fn startup_step(step: std::fmt::Arguments) {
    log::info!("Horizon renderer: {step}");
    log::logger().flush();
}
/// How far the first frame on a new device got, for `startup_step`.
#[derive(Clone, Copy, PartialEq, Eq)]
enum FirstFrame {
    Acquire,
    Submit,
    Drawn,
}
fn on_off(on: bool) -> &'static str {
    if on { "on" } else { "off" }
}
impl Renderer {
    /// The resolved swapchain route, or `None` when it cannot be queried.
    pub fn swapchain_route(&self) -> Option<&'static str> {
        self.surface.as_ref()?;
        device::swapchain_route(&self.instance, self.info.backend)
    }

    /// Uploads one generation of prepared geometry. A failed upload leaves the previous
    /// generation in place.
    pub fn install_prepared_models(
        &mut self,
        generation: u64,
        vertices: &[PreparedModelVertex],
        ranges: Vec<Option<(u32, u32)>>,
    ) -> Result<()> {
        if vertices.is_empty() {
            self.prepared_models = None;
            return Ok(());
        }
        let next = PreparedModels::create(
            &self.device,
            &self.reuse,
            &self.entity_bindings,
            prepared_model::prepared_attachment(self.output.frame.format),
            generation,
            vertices,
            ranges,
        )?;
        self.prepared_models = Some(next);
        Ok(())
    }

    /// The uploaded generation, when a prepared buffer is resident.
    pub fn prepared_generation(&self) -> Option<u64> {
        self.prepared_models
            .as_ref()
            .map(|models| models.generation())
    }

    /// This frame's prepared copies, in entity-stream order. The stored list keeps its capacity.
    pub fn stage_prepared_draws(&mut self, draws: &[PreparedModelDraw]) {
        self.prepared_draws.clear();
        self.prepared_draws.extend_from_slice(draws);
    }

    /// Still heads write world depth. Frame generation and the upscaler get their camera
    /// motion from that depth, just as for other stationary blocks. Keep custom entity
    /// shaders and mods that read the entity stream on the ordinary path.
    pub fn instances_still_skulls(&self) -> bool {
        self.pack_post.is_none()
            && self.core_models.is_none()
            && self.executor.is_none_or(still_skulls::ordinary_entities)
            && !native_render::needs().entity_spans
            && !native_render::world_drawn_hooked()
            && BlockInstances::usable(&self.device.limits())
    }

    /// Moving blocks also need the entity stream when tracking object motion.
    pub fn instances_blocks(&self) -> bool {
        !self.frame_gen.on && !self.draws_motion_guide() && self.instances_still_skulls()
    }

    /// This frame's blocks drawn as instances, their runs among the prepared draws. Leaves
    /// `blocks` with an earlier frame's room.
    pub fn stage_block_instances(&mut self, blocks: &mut BlockInstances) {
        std::mem::swap(&mut self.block_instances, blocks);
    }

    /// How many of `incoming` copies still fit after `already` are staged.
    pub fn prepared_instance_room(&self, already: u64, incoming: usize) -> usize {
        prepared_model::prepared_instance_room_for(
            already,
            incoming,
            self.device.limits().max_buffer_size,
        )
    }

    fn finish_prepared_frame(&mut self) {
        prepared_model::finish_staged(&mut self.prepared_draws);
        self.prepared_cuts.clear();
        self.prepared_ranges.clear();
    }

    /// The native window, including a replacement at startup, if one was supplied.
    pub fn surface_window(&self) -> Option<&Arc<Window>> {
        self.window.as_ref()
    }

    fn on_wayland(&self) -> bool {
        self.window.as_deref().is_some_and(window_on_wayland)
    }

    fn pre_present(&self) {
        // Only VSync (Fifo) waits for Wayland's frame callbacks.
        if self.config.present_mode == wgpu::PresentMode::Fifo
            && let Some(window) = &self.window
        {
            window.pre_present_notify();
        }
    }

    pub async fn new<'a>(
        window: impl Into<RendererWindow<'a>>,
        offscreen: bool,
        sprite_pixels: &[u8],
        sprite_size: u32,
        sprite_minimum_size: u32,
        layers: u32,
        sprite_mips: &[crate::mipmap::Settings],
        animations: &[SpriteAnimation],
        hud_atlas: (&[u8], u32, u32),
        glint: (&[u8], u32, u32),
        glint_armor: (&[u8], u32, u32),
        forcefield: (&[u8], u32),
        panorama_faces: Arc<panorama::Faces>,
        prepared: Option<PreparedTextures>,
        previous: Option<&Self>,
        api: GraphicsApi,
        (shader_pack, pack_starts_wide): (bool, bool),
        // The settings and the pack's `request` pick the frame (`output::resolve_frame`),
        // with what this window's display reported to the renderer before (`display`).
        settings: &crate::graphics::Graphics,
        request: output::FrameRequest,
        display: output::DisplayReading,
    ) -> Result<Self> {
        shader_loop_proofs();
        let mut target = window.into();
        let offscreen = offscreen || target.native().is_none();
        let Opened {
            instance,
            surface,
            adapter,
            device,
            queue,
            device_lost,
            configured,
        } = match previous {
            // Reload resources on the same device; replacing live Vulkan
            // devices can invalidate the driver's swapchain state on the same
            // window.
            Some(renderer) => {
                describe_adapter(&renderer.adapter);
                check_layers(&renderer.adapter, layers)?;
                Opened {
                    surface: if let Some(window) = target.native().filter(|_| !offscreen) {
                        let spare = renderer
                            .spare_surface
                            .lock()
                            .unwrap_or_else(std::sync::PoisonError::into_inner)
                            .take();
                        Some(match spare {
                            Some(surface) => surface,
                            None => renderer.instance.create_surface(window.clone())?,
                        })
                    } else {
                        None
                    },
                    instance: renderer.instance.clone(),
                    adapter: renderer.adapter.clone(),
                    device: renderer.device.clone(),
                    queue: renderer.queue.clone(),
                    device_lost: renderer.device_lost.clone(),
                    configured: None,
                }
            }
            None => {
                let _step = crate::spans::startup::step("renderer.open_device");
                open_device(
                    &mut target,
                    offscreen,
                    api,
                    request.needs(layers, settings.ray_tracing, settings.terrain_pipeline),
                )
                .await?
            }
        };
        // An error below drops `surface`, on which this device may have work.
        let mut on_error = gpu_wait::FinishOnDrop(surface.is_some().then(|| device.clone()));
        // A device that is already lost, one `previous` handed over included, makes every
        // resource built below invalid, so building them is work nobody can use (#15464).
        // Report the loss, which the game answers with a renderer on a new device.
        if device_lost.load(std::sync::atomic::Ordering::Relaxed) {
            return Err("the graphics device was lost".into());
        }
        // Background sessions should leave Metal's shader compiler at its normal concurrency.
        let _compiling = target
            .native()
            .map(|_| horizon_hdr::CompileOnAllCores::new(&device));
        // The shared atlas is laid out for this device's texture limit from
        // now on, noted before the adapter wait below wakes a load beside
        // this renderer, so that load reads it.
        let limits = device.limits();
        let max_side = limits.max_texture_dimension_2d;
        crate::hud::note_atlas_limit(max_side);
        // The next resource load plans its block textures for this adapter's arrays.
        note_adapter_sprite_arrays(&adapter.limits());
        // Computed once: the sprite arrays, the shaders' constants and the
        // shader pack atlas all cut the sprites by it.
        let (bound_arrays, split) = check_layers(&adapter, layers)?;
        // The shaders built below read the count; a replacement that fails puts the
        // kept renderer's back.
        let mut bound = BoundArrays::set(&BOUND_SPRITE_ARRAYS, bound_arrays);
        let info = adapter.get_info();
        surface_setup::log_sprite_split(&info, split, layers);
        let (window, size) = target.into_parts();
        // No resize event can rescue an invalid windowless extent.
        if window.is_none() && !drawable_size(size.width, size.height, max_side) {
            return Err(format!(
                "invalid windowless target {}x{} (each dimension must be 1..={max_side})",
                size.width, size.height
            )
            .into());
        }
        let configured = match (&surface, configured) {
            (Some(_), Some(configured)) => Some(configured),
            (Some(surface), None) => Some(set_up_surface(
                surface,
                &adapter,
                &device,
                &device_lost,
                surface.get_capabilities(&adapter),
                size,
                previous.map(|renderer| renderer.config.present_mode),
                window.as_deref().is_some_and(window_on_wayland),
                previous.is_none(),
            )?),
            (None, _) => None,
        };
        let downlevel = adapter.get_downlevel_capabilities().flags;
        let (config, present_modes, hdr_output) = if let Some((config, caps)) = configured {
            let hdr_output = hdr::output(&caps);
            if previous.is_none() {
                log::info!(
                    "Horizon renderer: HDR output {}",
                    hdr_output.map_or("not offered by this display", hdr::Output::name)
                );
            }
            (config, caps.present_modes, hdr_output)
        } else {
            let bgra_ok = adapter
                .get_texture_format_features(wgpu::TextureFormat::Bgra8Unorm)
                .allowed_usages
                .contains(wgpu::TextureUsages::RENDER_ATTACHMENT);
            let format = if bgra_ok {
                wgpu::TextureFormat::Bgra8Unorm
            } else {
                wgpu::TextureFormat::Rgba8Unorm
            };
            let view_formats = if downlevel.contains(wgpu::DownlevelFlags::VIEW_FORMATS) {
                vec![format]
            } else {
                Vec::new()
            };
            let config = wgpu::SurfaceConfiguration {
                // Bound by the splitscreen compositor where it draws the frame on a window
                // whose surface takes no copies (`gfx/compositor.rs`).
                usage: wgpu::TextureUsages::RENDER_ATTACHMENT
                    | wgpu::TextureUsages::TEXTURE_BINDING
                    | wgpu::TextureUsages::COPY_SRC
                    | wgpu::TextureUsages::COPY_DST,
                format,
                width: size.width.clamp(1, max_side),
                height: size.height.clamp(1, max_side),
                present_mode: wgpu::PresentMode::Immediate,
                desired_maximum_frame_latency: 2,
                alpha_mode: wgpu::CompositeAlphaMode::Opaque,
                view_formats,
                color_space: wgpu::SurfaceColorSpace::default(),
            };
            let hdr_output = hdr::offscreen_output();
            // Only where one is named: splitscreen's views draw offscreen too.
            if let Some(output) = hdr_output
                && previous.is_none()
            {
                log::info!(
                    "Horizon renderer: HDR output {} offscreen (HORIZON_HDR_OUTPUT)",
                    output.name()
                );
            }
            (config, Vec::new(), hdr_output)
        };
        let offscreen = surface
            .is_none()
            .then(|| Self::offscreen_target(&device, &config));
        let float_ok = draws_frame(adapter.get_texture_format_features(LINEAR_FRAME));
        if request.linear_pack && !float_ok {
            log::warn!(
                "Horizon renderer: the device can't draw a float frame; the shader API 0.2 pack runs on the 8-bit one"
            );
        }
        let frame_gen_supported = frame_gen::FrameGen::supported(&adapter, &device);
        let coverage_ok = hud_coverage::supported(
            limits.max_color_attachments,
            downlevel,
            adapter.get_texture_format_features(hud_coverage::FORMAT),
        );
        let hdr_driver = surface.is_some().then(|| output::window_driver(&info));
        let output_caps = output::OutputCapabilities {
            hdr: hdr_output,
            float_frame: float_ok,
            hud_layer: coverage_ok,
            held: output::held(settings, hdr_driver.as_deref()),
        };
        output_caps.log_missing_hdr_frame(previous.is_none());
        let frame = output::resolve_frame(settings, request, output_caps, display, config.format);
        let (frame_format, hud_coverage, overlay_format) =
            (frame.format, frame.hud_layer, frame.overlay_format);
        let linear_light = frame.linear_light;
        if previous.is_none() {
            startup_step(format_args!("creating the pipelines"));
        }
        // A renderer on the same device takes the previous one's shader
        // modules, layouts and pipelines where they come out the same.
        let reuse = previous.map_or_else(Default::default, |r| r.reuse.clone());
        let generation = reuse.begin();
        let kept = reuse.on(&device);
        let msaa = msaa::Msaa::new(
            &kept,
            &device,
            &adapter,
            frame_format,
            linear_light,
            settings.msaa4x,
        );
        let parallel = reuse::side_by_side(&device);
        let pipelines_step = crate::spans::startup::step("renderer.pipelines_textures");
        let shown_panorama = previous.map(|renderer| &renderer.panorama);
        let terrain_step = crate::spans::startup::step("renderer.terrain_pipelines");
        let gpu_timer = timing::GpuTimer::new(
            &device,
            &queue,
            downlevel.contains(wgpu::DownlevelFlags::NONBLOCKING_QUERY_RESOLVE),
        );
        let without_emissive =
            info.backend == wgpu::Backend::Gl && !crate::native_emissive::wanted();
        WITHOUT_EMISSIVE.store(without_emissive, std::sync::atomic::Ordering::Relaxed);
        let shader = kept.create_shader_module(wgpu::ShaderModuleDescriptor {
            label: Some("Horizon terrain"),
            source: wgpu::ShaderSource::Wgsl(terrain_shader().into()),
        });
        let entry = |binding, visibility, ty| wgpu::BindGroupLayoutEntry {
            binding,
            visibility,
            ty,
            count: None,
        };
        let vf = wgpu::ShaderStages::VERTEX_FRAGMENT;
        let sprite_arrays = layers.div_ceil(split).max(1);
        if sprite_arrays > 1 {
            log::info!("Horizon: {layers} block textures in {sprite_arrays} arrays");
        }
        let sprite_constants = [
            ("SPRITE_ARRAYS", f64::from(sprite_arrays)),
            ("SPRITE_SPLIT", f64::from(split)),
        ];
        let terrain_entries = if surface_setup::mesh_shader::on(&device) {
            surface_setup::mesh_shader::terrain_entries()
        } else {
            native_material::terrain_entries()
        };
        let bindings = kept.create_bind_group_layout(&wgpu::BindGroupLayoutDescriptor {
            label: Some("Horizon terrain bindings"),
            entries: &terrain_entries,
        });
        let layout = kept.create_pipeline_layout(&wgpu::PipelineLayoutDescriptor {
            label: Some("Horizon terrain layout"),
            bind_group_layouts: &[Some(&bindings)],
            ..Default::default()
        });
        let instance_attributes = wgpu::vertex_attr_array![5=>Float32x4];
        let terrain_buffers = [
            Some(wgpu::VertexBufferLayout {
                array_stride: std::mem::size_of::<TerrainVertex>() as u64,
                step_mode: wgpu::VertexStepMode::Vertex,
                attributes: &TERRAIN_ATTRIBUTES,
            }),
            Some(wgpu::VertexBufferLayout {
                array_stride: 16,
                step_mode: wgpu::VertexStepMode::Instance,
                attributes: &instance_attributes,
            }),
        ];
        let alpha_blend = wgpu::BlendState::ALPHA_BLENDING;
        let debug_line_attributes =
            wgpu::vertex_attr_array![0=>Float32x3,1=>Float32x3,2=>Unorm8x4,3=>Float32];
        let debug_line_buffers = [Some(wgpu::VertexBufferLayout {
            array_stride: 32,
            step_mode: wgpu::VertexStepMode::Instance,
            attributes: &debug_line_attributes,
        })];
        // The solid terrain's fragment constants without HDR output's lighting, for the
        // frames HDR is off (`SolidPipeline`).
        let plain_constants = [
            sprite_constants[0],
            sprite_constants[1],
            ("HDR_LIGHTING", 0.0),
        ];
        // `hud`: the debug crosshair, drawn with the HUD in the overlays' format, with its
        // coverage or without.
        let pipeline_with = |constants: &[(&str, f64)],
                             layout: &wgpu::PipelineLayout,
                             label: &str,
                             vertex: &str,
                             fragment: &str,
                             buffers: &[Option<wgpu::VertexBufferLayout<'_>>],
                             topology: wgpu::PrimitiveTopology,
                             cull: Option<wgpu::Face>,
                             depth_write: bool,
                             depth_test: bool,
                             blend: Option<wgpu::BlendState>,
                             hud: Option<bool>,
                             samples: u32| {
            let mut constants = constants.to_vec();
            // The debug crosshair draws with the HUD, in gamma.
            constants.extend(linear_blend::frame_constants(
                frame_format,
                linear_light && hud.is_none(),
            ));
            let desc = wgpu::RenderPipelineDescriptor {
                label: Some(label),
                layout: Some(layout),
                vertex: wgpu::VertexState {
                    module: &shader,
                    entry_point: Some(vertex),
                    compilation_options: Default::default(),
                    buffers,
                },
                primitive: wgpu::PrimitiveState {
                    topology,
                    cull_mode: cull,
                    ..Default::default()
                },
                depth_stencil: Some(wgpu::DepthStencilState {
                    format: wgpu::TextureFormat::Depth32Float,
                    depth_write_enabled: Some(depth_write),
                    depth_compare: Some(if depth_test {
                        wgpu::CompareFunction::GreaterEqual
                    } else {
                        wgpu::CompareFunction::Always
                    }),
                    stencil: Default::default(),
                    bias: Default::default(),
                }),
                multisample: msaa::state(samples),
                fragment: Some(wgpu::FragmentState {
                    module: &shader,
                    entry_point: Some(fragment),
                    compilation_options: wgpu::PipelineCompilationOptions {
                        constants: &constants,
                        ..Default::default()
                    },
                    targets: &[Some(wgpu::ColorTargetState {
                        format: if hud.is_some() {
                            overlay_format
                        } else {
                            frame_format
                        },
                        blend,
                        write_mask: wgpu::ColorWrites::ALL,
                    })],
                }),
                multiview_mask: None,
                cache: None,
            };
            if hud == Some(true) {
                hud_coverage::pipeline(
                    &device,
                    &desc,
                    wgpu::ShaderSource::Wgsl(terrain_shader().into()),
                )
                .expect("the debug crosshair's coverage")
            } else {
                kept.create_render_pipeline(&desc)
            }
        };
        let pipeline_in = |layout: &wgpu::PipelineLayout,
                           label: &str,
                           vertex: &str,
                           fragment: &str,
                           buffers: &[Option<wgpu::VertexBufferLayout<'_>>],
                           topology: wgpu::PrimitiveTopology,
                           cull: Option<wgpu::Face>,
                           depth_write: bool,
                           depth_test: bool,
                           blend: Option<wgpu::BlendState>| {
            pipeline_with(
                &sprite_constants,
                layout,
                label,
                vertex,
                fragment,
                buffers,
                topology,
                cull,
                depth_write,
                depth_test,
                blend,
                None,
                1,
            )
        };
        // A solid terrain pipeline (`cull` faces culled, depth written, no blend) without HDR
        // output's lighting, and with it where the display offers HDR output.
        let solid_in = |layout: &wgpu::PipelineLayout,
                        label: &str,
                        vertex: &str,
                        fragment: &str,
                        buffers: &[Option<wgpu::VertexBufferLayout<'_>>],
                        cull: wgpu::Face| {
            let build = |constants: &[(&str, f64)], fragment: &str, samples| {
                pipeline_with(
                    constants,
                    layout,
                    label,
                    vertex,
                    fragment,
                    buffers,
                    wgpu::PrimitiveTopology::TriangleList,
                    Some(cull),
                    true,
                    true,
                    None,
                    None,
                    samples,
                )
            };
            let pair = |fragment, samples| SolidPipeline {
                plain: build(&plain_constants, fragment, samples),
                hdr: hdr_output
                    .is_some()
                    .then(|| build(&sprite_constants, fragment, samples)),
                msaa: None,
            };
            // 4x MSAA draws the solid quads in one pass: the cutout pass's pipelines get none.
            let multisampled =
                msaa.built() && fragment == "fs_solid" && !vertex.ends_with("_cutout");
            SolidPipeline {
                msaa: multisampled.then(|| Box::new(pair("fs_solid_msaa", msaa::SAMPLES))),
                ..pair(fragment, 1)
            }
        };
        let pipeline = |label: &str,
                        vertex: &str,
                        fragment: &str,
                        buffers: &[Option<wgpu::VertexBufferLayout<'_>>],
                        topology: wgpu::PrimitiveTopology,
                        cull: Option<wgpu::Face>,
                        depth_write: bool,
                        depth_test: bool,
                        blend: Option<wgpu::BlendState>| {
            pipeline_in(
                &layout,
                label,
                vertex,
                fragment,
                buffers,
                topology,
                cull,
                depth_write,
                depth_test,
                blend,
            )
        };
        let tri = wgpu::PrimitiveTopology::TriangleList;
        // The water mirror's camera sees the world from the other side of the plane, and a
        // mirrored world view's picture is flipped (`world_views::Flipped`): each turns the
        // winding round, so their terrain culls the front.
        let front = |label, fragment, blend| {
            pipeline(
                label,
                "vs_terrain",
                fragment,
                &terrain_buffers,
                tri,
                Some(wgpu::Face::Front),
                true,
                true,
                blend,
            )
        };
        let alpha = Some(alpha_blend);
        // Depth-equal (`z == 0.0` in reversed-Z) sky pipelines for drawing after
        // solid terrain: only pixels left untouched at the cleared far plane run
        // the sky fragment shaders.
        let sky_depth_equal = |label: &str,
                               vertex: &str,
                               fragment: &str,
                               buffers: &[Option<wgpu::VertexBufferLayout<'_>>],
                               blend: Option<wgpu::BlendState>| {
            let mut constants = sprite_constants.to_vec();
            constants.extend(linear_blend::frame_constants(frame_format, linear_light));
            kept.create_render_pipeline(&wgpu::RenderPipelineDescriptor {
                label: Some(label),
                layout: Some(&layout),
                vertex: wgpu::VertexState {
                    module: &shader,
                    entry_point: Some(vertex),
                    compilation_options: Default::default(),
                    buffers,
                },
                primitive: wgpu::PrimitiveState {
                    topology: tri,
                    cull_mode: None,
                    ..Default::default()
                },
                depth_stencil: Some(wgpu::DepthStencilState {
                    format: wgpu::TextureFormat::Depth32Float,
                    depth_write_enabled: Some(false),
                    depth_compare: Some(wgpu::CompareFunction::Equal),
                    stencil: Default::default(),
                    bias: Default::default(),
                }),
                multisample: Default::default(),
                fragment: Some(wgpu::FragmentState {
                    module: &shader,
                    entry_point: Some(fragment),
                    compilation_options: wgpu::PipelineCompilationOptions {
                        constants: &constants,
                        ..Default::default()
                    },
                    targets: &[Some(wgpu::ColorTargetState {
                        format: frame_format,
                        blend,
                        write_mask: wgpu::ColorWrites::ALL,
                    })],
                }),
                multiview_mask: None,
                cache: None,
            })
        };
        let sunrise_attributes = wgpu::vertex_attr_array![0=>Float32x4, 1=>Float32];
        let sunrise_buffers = [Some(wgpu::VertexBufferLayout {
            array_stride: 20,
            step_mode: wgpu::VertexStepMode::Vertex,
            attributes: &sunrise_attributes,
        })];
        let sunrise_blend = wgpu::BlendState {
            color: wgpu::BlendComponent {
                src_factor: wgpu::BlendFactor::SrcAlpha,
                dst_factor: wgpu::BlendFactor::OneMinusSrcAlpha,
                operation: wgpu::BlendOperation::Add,
            },
            // The sky's HDR alpha is the destination's; the fan only tints it.
            alpha: wgpu::BlendComponent {
                src_factor: wgpu::BlendFactor::Zero,
                dst_factor: wgpu::BlendFactor::One,
                operation: wgpu::BlendOperation::Add,
            },
        };
        // The debug crosshair with the HUD: with its coverage on the layered frame, and in the
        // overlays' format where that isn't the frame's.
        let crosshair = |coverage| {
            pipeline_with(
                &sprite_constants,
                &layout,
                "3d crosshair",
                "vs_debug_line",
                "fs_debug_line",
                &debug_line_buffers,
                wgpu::PrimitiveTopology::TriangleStrip,
                None,
                false,
                false,
                Some(alpha_blend),
                Some(coverage),
                1,
            )
        };
        // Flat draws bring per-section pipelines of their own (below): these are for
        // the backends without them, or when the flat ones can't be made.
        let buffered_solids = || {
            together! { parallel;
            let solid = solid_in(
                &layout,
                "Terrain solid",
                "vs_terrain",
                "fs_solid",
                &terrain_buffers,
                wgpu::Face::Back,
            );
            // `solid` in two passes (terrain.wgsl's `opaque_quad`, `mesher::Part`), for the
            // world pass without a shader pack: no cutout first, through a shader that never
            // discards, then the rest.
            let solid_opaque = solid_in(
                &layout,
                "Terrain solid opaque",
                "vs_terrain_opaque",
                "fs_opaque",
                &terrain_buffers,
                wgpu::Face::Back,
            );
            let solid_cutout = solid_in(
                &layout,
                "Terrain solid cutout",
                "vs_terrain_cutout",
                "fs_solid",
                &terrain_buffers,
                wgpu::Face::Back,
            );
            let solid_mirror = front("Terrain solid (mirrored)", "fs_solid_mirror", None);
            let flipped = solid_in(
                &layout,
                "Terrain solid (flipped)",
                "vs_terrain",
                "fs_solid",
                &terrain_buffers,
                wgpu::Face::Front,
            );
            }
            (solid, solid_opaque, solid_cutout, solid_mirror, flipped)
        };
        let flat_wanted = flat::wanted(&adapter, &device);
        let compute = animate::SpriteAnimator::compute(&adapter, &device);
        together! { parallel;
        let fluid_pipeline = fluid::pipeline(
            &device,
            Some(&layout),
            &shader,
            (frame_format, linear_light),
            &sprite_constants,
        );
        let terrain_model_pipelines = terrain_model::pipelines(
            &device,
            Some(&layout),
            &shader,
            (frame_format, linear_light),
            &sprite_constants,
        );
        let buffered = (!flat_wanted).then(buffered_solids);
        let translucent_flipped = front("Terrain translucent (flipped)", "fs_translucent", alpha);
        let translucent = pipeline(
            "Terrain translucent",
            "vs_terrain",
            "fs_translucent",
            &terrain_buffers,
            tri,
            Some(wgpu::Face::Back),
            true,
            true,
            Some(alpha_blend),
        );
        // Only the water mirror draws it: the colour over the clear's, the clear's alpha kept
        // (`native_post::MIRROR_SKY_BLEND`).
        let sky = pipeline(
            "Sky",
            "vs_sky",
            "fs_sky",
            &[],
            tri,
            None,
            false,
            false,
            Some(native_post::MIRROR_SKY_BLEND),
        );
        let sky_base = pipeline(
            "Sky base",
            "vs_sky",
            "fs_sky_base",
            &[],
            tri,
            None,
            false,
            false,
            None,
        );
        let sky_base_after_solid =
            sky_depth_equal("Sky base (after solid)", "vs_sky", "fs_sky_base", &[], None);
        let sunrise_pipeline = pipeline(
            "Sunrise fan",
            "vs_sunrise",
            "fs_sunrise",
            &sunrise_buffers,
            tri,
            None,
            false,
            false,
            Some(sunrise_blend),
        );
        let sunrise_after_solid = sky_depth_equal(
            "Sunrise fan (after solid)",
            "vs_sunrise_depth",
            "fs_sunrise",
            &sunrise_buffers,
            Some(sunrise_blend),
        );
        let dark_disc = pipeline(
            "Dark disc",
            "vs_sky",
            "fs_dark_disc",
            &[],
            tri,
            None,
            false,
            false,
            Some(alpha_blend),
        );
        let dark_disc_after_solid = sky_depth_equal(
            "Dark disc (after solid)",
            "vs_sky",
            "fs_dark_disc",
            &[],
            Some(alpha_blend),
        );
        let depth_reset = kept.create_render_pipeline(&wgpu::RenderPipelineDescriptor {
            label: Some("Hand depth reset"),
            layout: Some(&layout),
            vertex: wgpu::VertexState {
                module: &shader,
                entry_point: Some("vs_sky"),
                compilation_options: Default::default(),
                buffers: &[],
            },
            primitive: Default::default(),
            depth_stencil: Some(wgpu::DepthStencilState {
                format: wgpu::TextureFormat::Depth32Float,
                depth_write_enabled: Some(true),
                depth_compare: Some(wgpu::CompareFunction::Always),
                stencil: Default::default(),
                bias: Default::default(),
            }),
            multisample: Default::default(),
            fragment: Some(wgpu::FragmentState {
                module: &shader,
                entry_point: Some("fs_depth_reset"),
                compilation_options: wgpu::PipelineCompilationOptions {
                    constants: &sprite_constants,
                    ..Default::default()
                },
                targets: &[Some(wgpu::ColorTargetState {
                    format: frame_format,
                    blend: None,
                    write_mask: wgpu::ColorWrites::empty(),
                })],
            }),
            multiview_mask: None,
            cache: None,
        });
        let lines = pipeline(
            "Block outline",
            "vs_line",
            "fs_line",
            &debug_line_buffers,
            wgpu::PrimitiveTopology::TriangleStrip,
            None,
            true,
            true,
            Some(alpha_blend),
        );
        // RenderTypes.secondaryBlockOutline: the black stroke under a high contrast outline.
        let lines_secondary = pipeline(
            "Block outline secondary",
            "vs_line",
            "fs_line",
            &debug_line_buffers,
            wgpu::PrimitiveTopology::TriangleStrip,
            None,
            false,
            true,
            Some(alpha_blend),
        );
        // RenderPipelines.LINES: DepthStencilState.DEFAULT, so an opaque hitbox or
        // chunk border keeps the water and clouds drawn after it behind it.
        let debug_lines_opaque = pipeline(
            "Debug lines opaque",
            "vs_debug_line",
            "fs_debug_line",
            &debug_line_buffers,
            wgpu::PrimitiveTopology::TriangleStrip,
            None,
            true,
            true,
            Some(alpha_blend),
        );
        let debug_lines = pipeline(
            "Debug lines",
            "vs_debug_line",
            "fs_debug_line",
            &debug_line_buffers,
            wgpu::PrimitiveTopology::TriangleStrip,
            None,
            false,
            true,
            Some(alpha_blend),
        );
        let debug_lines_on_top = pipeline(
            "Debug lines on top",
            "vs_debug_line",
            "fs_debug_line",
            &debug_line_buffers,
            wgpu::PrimitiveTopology::TriangleStrip,
            None,
            false,
            false,
            Some(alpha_blend),
        );
        let debug_crosshair = hud_coverage.then(|| crosshair(true));
        let overlay_crosshair =
            (overlay_format != frame_format || linear_light).then(|| crosshair(false));
        let emission_stats = hdr_stats::EmissionStats::new(&device, split, sprite_arrays);
        let entity_skin = entity_skin::EntitySkin::new(&device, compute);
        let particle_expand = particle_expand::ParticleExpand::new(&device, compute);
        let world_post = world_post::Post::new(&device, frame_format);
        let stars = stars::Stars::new(&device, (frame_format, linear_light));
        let custom_sky = custom_sky::CustomSky::new(&device, (frame_format, linear_light));
        let panorama = panorama::Panorama::new(
            &device,
            frame_format,
            panorama_faces.clone(),
            shown_panorama,
        );
        let world_primitives =
            world_primitives::WorldPrimitives::new(&device, (frame_format, linear_light));
        }
        drop(terrain_step);
        let make_globals = |label| {
            device.create_buffer(&wgpu::BufferDescriptor {
                label: Some(label),
                size: std::mem::size_of::<Globals>() as u64,
                usage: wgpu::BufferUsages::UNIFORM | wgpu::BufferUsages::COPY_DST,
                mapped_at_creation: false,
            })
        };
        let globals = make_globals("Horizon globals");
        let hand_globals = make_globals("First-person hand globals");
        let celestial_after_solid_globals = make_globals("Sky celestial globals");
        let crosshair_globals = make_globals("Debug crosshair globals");
        let mirror_globals = make_globals("Water mirror globals");
        let mut prepared = match prepared {
            Some(prepared) => prepared.resplit(layers, split),
            None => PreparedTextures::with_split(
                sprite_pixels,
                sprite_size,
                layers,
                sprite_mips,
                forcefield,
                split,
            ),
        };
        let gl = info.backend == wgpu::Backend::Gl;
        let SpriteTextures {
            sprites: sprite_textures,
            levels: mip_levels,
            pbr: pbr_maps,
        } = prepared.sprite_textures(&device, &queue, gl, sprite_size, layers);
        let mut sprite_has_opaque_alpha = prepared.sprite_has_opaque_alpha;
        for anim in animations {
            if let Some(slot) = sprite_has_opaque_alpha.get_mut(anim.layer as usize)
                && !*slot
                && anim.has_opaque_alpha()
            {
                *slot = true;
            }
        }
        let material_animations = material_animate::MaterialAnimations::new(animations);
        let animations = animate::SpriteAnimator::new(
            &device,
            animations,
            sprite_size,
            sprite_mips,
            &sprite_textures,
            split,
            compute,
        );
        // Animated layers upload their own mip chains (whose alpha can
        // exceed the raw frames' above); fold in what those chains hold.
        for (layer, slot) in sprite_has_opaque_alpha.iter_mut().enumerate() {
            if !*slot && animations.layer_has_opaque_alpha(layer as u32) {
                *slot = true;
            }
        }
        let active_layer_words = animations.active_layer_words();
        let sprite_unused = device
            .create_texture(&wgpu::TextureDescriptor {
                label: Some("Block sprites (unused)"),
                size: wgpu::Extent3d {
                    width: 1,
                    height: 1,
                    depth_or_array_layers: array_layers(1, gl),
                },
                mip_level_count: 1,
                sample_count: 1,
                dimension: wgpu::TextureDimension::D2,
                format: wgpu::TextureFormat::Rgba8Unorm,
                usage: wgpu::TextureUsages::TEXTURE_BINDING,
                view_formats: &[],
                texture_binding_view_dimension: None,
            })
            .create_view(&wgpu::TextureViewDescriptor {
                dimension: Some(wgpu::TextureViewDimension::D2Array),
                ..Default::default()
            });
        let sprite_views = sprite_views(&sprite_textures, &sprite_unused, None, bound_arrays);
        let sprite_sampler = device.create_sampler(&sprite_sampler_descriptor(1));
        let sprite_nearest = device.create_sampler(&SPRITE_NEAREST);
        let lightmap = device.create_texture(&wgpu::TextureDescriptor {
            label: Some("Lightmap"),
            size: wgpu::Extent3d {
                width: 16,
                height: 16,
                depth_or_array_layers: 1,
            },
            mip_level_count: 1,
            sample_count: 1,
            dimension: wgpu::TextureDimension::D2,
            format: wgpu::TextureFormat::Rgba8Unorm,
            usage: wgpu::TextureUsages::TEXTURE_BINDING
                | wgpu::TextureUsages::COPY_DST
                // A pack's core/lightmap draws the texture in place (`Lightmap.render`).
                | wgpu::TextureUsages::RENDER_ATTACHMENT,
            view_formats: &[],
            texture_binding_view_dimension: None,
        });
        let lightmap_view = lightmap.create_view(&Default::default());
        let lightmap_sampler = device.create_sampler(&wgpu::SamplerDescriptor {
            label: Some("Lightmap"),
            mag_filter: wgpu::FilterMode::Linear,
            min_filter: wgpu::FilterMode::Linear,
            ..Default::default()
        });
        let group = terrain_group(
            &device,
            "Horizon terrain resources",
            &bindings,
            &globals,
            &sprite_views,
            &sprite_sampler,
            &lightmap_view,
            &lightmap_sampler,
            &emission_stats.view,
        );
        let fluid_sampler = device.create_sampler(&fluid::SAMPLER);
        let fluid_group = terrain_group(
            &device,
            "Still fluid resources",
            &bindings,
            &globals,
            &sprite_views,
            &fluid_sampler,
            &lightmap_view,
            &lightmap_sampler,
            &emission_stats.view,
        );
        let terrain_model_sampler = device.create_sampler(&terrain_model::MOVING_BLOCK_SAMPLER);
        let terrain_model_group = terrain_group(
            &device,
            "Native terrain model resources",
            &bindings,
            &globals,
            &sprite_views,
            &terrain_model_sampler,
            &lightmap_view,
            &lightmap_sampler,
            &emission_stats.view,
        );
        let crosshair_group = terrain_group(
            &device,
            "Debug crosshair resources",
            &bindings,
            &crosshair_globals,
            &sprite_views,
            &sprite_sampler,
            &lightmap_view,
            &lightmap_sampler,
            &emission_stats.view,
        );
        let mirror_group = terrain_group(
            &device,
            "Water mirror resources",
            &bindings,
            &mirror_globals,
            &sprite_views,
            &sprite_sampler,
            &lightmap_view,
            &lightmap_sampler,
            &emission_stats.view,
        );
        let index_quads = 1 << 16;
        let indices = Self::quad_indices(&device, index_quads)
            .ok_or("the graphics device did not take the terrain's index buffer")?;
        let instance_capacity = 4096;
        let instances = device.create_buffer(&wgpu::BufferDescriptor {
            label: Some("Section origins"),
            size: instance_capacity * 16,
            usage: wgpu::BufferUsages::VERTEX
                | wgpu::BufferUsages::COPY_DST
                | wgpu::BufferUsages::STORAGE,
            mapped_at_creation: false,
        });
        let prepared_instance_capacity = 64;
        let vertex_buffer = |label, size| {
            device.create_buffer(&wgpu::BufferDescriptor {
                label: Some(label),
                size,
                usage: wgpu::BufferUsages::VERTEX | wgpu::BufferUsages::COPY_DST,
                mapped_at_creation: false,
            })
        };
        let prepared_instance_buffer = vertex_buffer(
            "Prepared model instances",
            prepared_instance_capacity * std::mem::size_of::<PreparedModelInstance>() as u64,
        );
        let outline = vertex_buffer("Outline", 32 * 2 * MAX_OUTLINE_EDGES);
        let debug_line_buffer = vertex_buffer("Debug lines", 32 * 4096);
        let (atlas_pixels, atlas_width, atlas_height) = hud_atlas;
        if atlas_width.max(atlas_height) > max_side {
            return Err(format!(
                "the shared atlas is {atlas_width}x{atlas_height}; this GPU allows {max_side}x{max_side}"
            )
            .into());
        }
        let mut atlas_usage = wgpu::TextureUsages::TEXTURE_BINDING
            | wgpu::TextureUsages::COPY_DST
            // COPY_SRC: a shader pack's weather copies the rain and snow sprites out.
            | wgpu::TextureUsages::COPY_SRC;
        if animate::SpriteAnimator::compute(&adapter, &device) {
            // STORAGE_BINDING: animated HUD/item/entity sprites update on the GPU (hud/animate.wgsl).
            atlas_usage |= wgpu::TextureUsages::STORAGE_BINDING;
        }
        let atlas = prepared.atlas.unwrap_or_else(|| {
            upload::create_texture_with_data(
                &device,
                &queue,
                &wgpu::TextureDescriptor {
                    label: Some("Shared atlas"),
                    size: wgpu::Extent3d {
                        width: atlas_width,
                        height: atlas_height,
                        depth_or_array_layers: 1,
                    },
                    mip_level_count: 1,
                    sample_count: 1,
                    dimension: wgpu::TextureDimension::D2,
                    format: wgpu::TextureFormat::Rgba8Unorm,
                    usage: atlas_usage,
                    view_formats: &[],
                    texture_binding_view_dimension: None,
                },
                atlas_pixels,
            )
        });
        let atlas_view = atlas.create_view(&Default::default());
        // vanilla's `GlintSampler`: enchanted_glint_item as its own texture,
        // repeated per pixel (`clamp: false`), linear without mipmaps
        // (`blur: true`).
        let (glint_pixels, glint_width, glint_height) =
            if texture_within_limit("Enchanted glint", glint.1, glint.2, max_side) {
                glint
            } else {
                (FALLBACK_TEXEL, 1, 1)
            };
        let glint_texture = device.create_texture_with_data(
            &queue,
            &wgpu::TextureDescriptor {
                label: Some("Enchanted glint"),
                size: wgpu::Extent3d {
                    width: glint_width,
                    height: glint_height,
                    depth_or_array_layers: 1,
                },
                mip_level_count: 1,
                sample_count: 1,
                dimension: wgpu::TextureDimension::D2,
                format: wgpu::TextureFormat::Rgba8Unorm,
                usage: wgpu::TextureUsages::TEXTURE_BINDING,
                view_formats: &[],
                texture_binding_view_dimension: None,
            },
            wgpu::util::TextureDataOrder::LayerMajor,
            glint_pixels,
        );
        let glint_view = glint_texture.create_view(&Default::default());
        let glint_sampler = device.create_sampler(&wgpu::SamplerDescriptor {
            label: Some("Glint"),
            address_mode_u: wgpu::AddressMode::Repeat,
            address_mode_v: wgpu::AddressMode::Repeat,
            mag_filter: wgpu::FilterMode::Linear,
            min_filter: wgpu::FilterMode::Linear,
            ..Default::default()
        });
        // ARMOR_ENTITY_GLINT_TEXTURING's sampler is vanilla's GlintSampler: the
        // same repeat and linear filtering as the item glint.
        let (glint_armor_pixels, glint_armor_width, glint_armor_height) = if texture_within_limit(
            "Enchanted armor glint",
            glint_armor.1,
            glint_armor.2,
            max_side,
        ) {
            glint_armor
        } else {
            (FALLBACK_TEXEL, 1, 1)
        };
        let glint_armor_texture = device.create_texture_with_data(
            &queue,
            &wgpu::TextureDescriptor {
                label: Some("Enchanted armor glint"),
                size: wgpu::Extent3d {
                    width: glint_armor_width,
                    height: glint_armor_height,
                    depth_or_array_layers: 1,
                },
                mip_level_count: 1,
                sample_count: 1,
                dimension: wgpu::TextureDimension::D2,
                format: wgpu::TextureFormat::Rgba8Unorm,
                usage: wgpu::TextureUsages::TEXTURE_BINDING,
                view_formats: &[],
                texture_binding_view_dimension: None,
            },
            wgpu::util::TextureDataOrder::LayerMajor,
            glint_armor_pixels,
        );
        let glint_armor_view = glint_armor_texture.create_view(&Default::default());
        let entity_step = crate::spans::startup::step("renderer.entity_pipelines");
        let entity_shader = kept.create_shader_module(wgpu::ShaderModuleDescriptor {
            label: Some("Horizon entities"),
            source: wgpu::ShaderSource::Wgsl(entity_shader().into()),
        });
        let static_entity_shader = device.create_shader_module(wgpu::ShaderModuleDescriptor {
            label: Some("Horizon static block entities"),
            source: wgpu::ShaderSource::Wgsl(static_entity_shader().into()),
        });
        let entity_bindings = kept.create_bind_group_layout(&wgpu::BindGroupLayoutDescriptor {
            label: Some("Entity bindings"),
            entries: &entity_binding_entries(),
        });
        let static_entity_bindings =
            device.create_bind_group_layout(&wgpu::BindGroupLayoutDescriptor {
                label: Some("Static block-entity transform"),
                entries: &[entry(
                    0,
                    wgpu::ShaderStages::VERTEX,
                    wgpu::BindingType::Buffer {
                        ty: wgpu::BufferBindingType::Uniform,
                        has_dynamic_offset: false,
                        min_binding_size: None,
                    },
                )],
            });
        let atlas_sampler = device.create_sampler(&wgpu::SamplerDescriptor {
            label: Some("Atlas"),
            ..Default::default()
        });
        let entity_group = device.create_bind_group(&wgpu::BindGroupDescriptor {
            label: Some("Entity resources"),
            layout: &entity_bindings,
            entries: &[
                wgpu::BindGroupEntry {
                    binding: 0,
                    resource: globals.as_entire_binding(),
                },
                wgpu::BindGroupEntry {
                    binding: 1,
                    resource: wgpu::BindingResource::TextureView(&atlas_view),
                },
                wgpu::BindGroupEntry {
                    binding: 2,
                    resource: wgpu::BindingResource::Sampler(&atlas_sampler),
                },
                wgpu::BindGroupEntry {
                    binding: 3,
                    resource: wgpu::BindingResource::TextureView(&lightmap_view),
                },
                wgpu::BindGroupEntry {
                    binding: 4,
                    resource: wgpu::BindingResource::Sampler(&lightmap_sampler),
                },
                wgpu::BindGroupEntry {
                    binding: 5,
                    resource: wgpu::BindingResource::TextureView(&glint_view),
                },
                wgpu::BindGroupEntry {
                    binding: 6,
                    resource: wgpu::BindingResource::Sampler(&glint_sampler),
                },
                wgpu::BindGroupEntry {
                    binding: 7,
                    resource: wgpu::BindingResource::TextureView(&glint_armor_view),
                },
            ],
        });
        let static_entity_transform =
            device.create_buffer_init(&wgpu::util::BufferInitDescriptor {
                label: Some("Static block-entity camera position"),
                contents: bytemuck::bytes_of(&StaticEntityUniform {
                    camera_block: [0; 4],
                    camera_fraction: [0.0; 4],
                }),
                usage: wgpu::BufferUsages::UNIFORM | wgpu::BufferUsages::COPY_DST,
            });
        let static_entity_group = device.create_bind_group(&wgpu::BindGroupDescriptor {
            label: Some("Static block-entity transform"),
            layout: &static_entity_bindings,
            entries: &[wgpu::BindGroupEntry {
                binding: 0,
                resource: static_entity_transform.as_entire_binding(),
            }],
        });
        let hand_group = device.create_bind_group(&wgpu::BindGroupDescriptor {
            label: Some("First-person hand resources"),
            layout: &entity_bindings,
            entries: &[
                wgpu::BindGroupEntry {
                    binding: 0,
                    resource: hand_globals.as_entire_binding(),
                },
                wgpu::BindGroupEntry {
                    binding: 1,
                    resource: wgpu::BindingResource::TextureView(&atlas_view),
                },
                wgpu::BindGroupEntry {
                    binding: 2,
                    resource: wgpu::BindingResource::Sampler(&atlas_sampler),
                },
                wgpu::BindGroupEntry {
                    binding: 3,
                    resource: wgpu::BindingResource::TextureView(&lightmap_view),
                },
                wgpu::BindGroupEntry {
                    binding: 4,
                    resource: wgpu::BindingResource::Sampler(&lightmap_sampler),
                },
                wgpu::BindGroupEntry {
                    binding: 5,
                    resource: wgpu::BindingResource::TextureView(&glint_view),
                },
                wgpu::BindGroupEntry {
                    binding: 6,
                    resource: wgpu::BindingResource::Sampler(&glint_sampler),
                },
                wgpu::BindGroupEntry {
                    binding: 7,
                    resource: wgpu::BindingResource::TextureView(&glint_armor_view),
                },
            ],
        });
        let celestial_after_solid_group = device.create_bind_group(&wgpu::BindGroupDescriptor {
            label: Some("Sky celestial resources"),
            layout: &entity_bindings,
            entries: &[
                wgpu::BindGroupEntry {
                    binding: 0,
                    resource: celestial_after_solid_globals.as_entire_binding(),
                },
                wgpu::BindGroupEntry {
                    binding: 1,
                    resource: wgpu::BindingResource::TextureView(&atlas_view),
                },
                wgpu::BindGroupEntry {
                    binding: 2,
                    resource: wgpu::BindingResource::Sampler(&atlas_sampler),
                },
                wgpu::BindGroupEntry {
                    binding: 3,
                    resource: wgpu::BindingResource::TextureView(&lightmap_view),
                },
                wgpu::BindGroupEntry {
                    binding: 4,
                    resource: wgpu::BindingResource::Sampler(&lightmap_sampler),
                },
                wgpu::BindGroupEntry {
                    binding: 5,
                    resource: wgpu::BindingResource::TextureView(&glint_view),
                },
                wgpu::BindGroupEntry {
                    binding: 6,
                    resource: wgpu::BindingResource::Sampler(&glint_sampler),
                },
                wgpu::BindGroupEntry {
                    binding: 7,
                    resource: wgpu::BindingResource::TextureView(&glint_armor_view),
                },
            ],
        });
        let entity_layout = kept.create_pipeline_layout(&wgpu::PipelineLayoutDescriptor {
            label: Some("Entity layout"),
            bind_group_layouts: &[Some(&entity_bindings)],
            ..Default::default()
        });
        let static_entity_layout = device.create_pipeline_layout(&wgpu::PipelineLayoutDescriptor {
            label: Some("Static block-entity layout"),
            bind_group_layouts: &[Some(&entity_bindings), Some(&static_entity_bindings)],
            ..Default::default()
        });
        let cloud_bindings = kept.create_bind_group_layout(&wgpu::BindGroupLayoutDescriptor {
            label: Some("Cloud bindings"),
            entries: &[entry(
                0,
                wgpu::ShaderStages::VERTEX,
                wgpu::BindingType::Buffer {
                    ty: wgpu::BufferBindingType::Uniform,
                    has_dynamic_offset: false,
                    min_binding_size: None,
                },
            )],
        });
        let cloud_uniform = device.create_buffer(&wgpu::BufferDescriptor {
            label: Some("Cloud transforms and colors"),
            size: std::mem::size_of::<crate::clouds::Uniform>() as u64,
            usage: wgpu::BufferUsages::UNIFORM | wgpu::BufferUsages::COPY_DST,
            mapped_at_creation: false,
        });
        let cloud_group = device.create_bind_group(&wgpu::BindGroupDescriptor {
            label: Some("Cloud resources"),
            layout: &cloud_bindings,
            entries: &[wgpu::BindGroupEntry {
                binding: 0,
                resource: cloud_uniform.as_entire_binding(),
            }],
        });
        let cloud_layout = kept.create_pipeline_layout(&wgpu::PipelineLayoutDescriptor {
            label: Some("Cloud layout"),
            bind_group_layouts: &[Some(&entity_bindings), Some(&cloud_bindings)],
            ..Default::default()
        });
        let cloud_instances = vertex_buffer("Cloud quads", 4);
        let entity_vertex = [Some(wgpu::VertexBufferLayout {
            array_stride: std::mem::size_of::<Vertex>() as u64,
            step_mode: wgpu::VertexStepMode::Vertex,
            attributes: &ENTITY_ATTRIBUTES,
        })];
        let static_entity_origin_attributes = wgpu::vertex_attr_array![7=>Sint32x3];
        let static_entity_vertex = [
            Some(wgpu::VertexBufferLayout {
                array_stride: std::mem::size_of::<Vertex>() as u64,
                step_mode: wgpu::VertexStepMode::Vertex,
                attributes: &ENTITY_ATTRIBUTES,
            }),
            Some(wgpu::VertexBufferLayout {
                array_stride: std::mem::size_of::<[i32; 3]>() as u64,
                step_mode: wgpu::VertexStepMode::Instance,
                attributes: &static_entity_origin_attributes,
            }),
        ];
        let entity_pipeline_with = entity_pipeline_factory(
            &kept,
            &entity_layout,
            &cloud_layout,
            &entity_shader,
            &entity_vertex,
            frame_format,
            linear_light,
        );
        let entity_pipeline = |label, cull_mode, depth_write, compare, bias, blend, clouds| {
            entity_pipeline_with(EntityPipelineOptions {
                label,
                cull_mode,
                depth_write,
                compare,
                bias,
                blend,
                clouds,
                vertex: "vs_entity",
                fragment: "fs_entity",
                write_mask: wgpu::ColorWrites::ALL,
            })
        };
        // RenderPipelines.ENTITY_SOLID: a surface of an entity that is coplanar with
        // terrain wins the tie in vanilla (the boat's floor over the trapdoor on the
        // ground it is stopped by, #5950). Terrain and entities are separate draw
        // paths here, so their fp32 depths of the same plane differ by a few dozen
        // ulps and the tie came out either way, as a jagged strip of the trapdoor
        // through the hull's floor. The same constant as the shadows' covers that
        // spread; a model's feet sit 0.001 above the ground, far beyond it.
        let entity_bias = ENTITY_BIAS;
        // RenderPipelines.ENERGY_SWIRL: BlendFunction.ADDITIVE (one, one), no culling; no depth
        // writes either: vanilla sorts the quads far to near, so every face passes the test.
        let one_one = wgpu::BlendComponent {
            src_factor: wgpu::BlendFactor::One,
            dst_factor: wgpu::BlendFactor::One,
            operation: wgpu::BlendOperation::Add,
        };
        let static_entities = |blend, fragment| {
            device.create_render_pipeline(&wgpu::RenderPipelineDescriptor {
                label: Some("Static block entities"),
                layout: Some(&static_entity_layout),
                vertex: wgpu::VertexState {
                    module: &static_entity_shader,
                    entry_point: Some("vs_static_entity"),
                    compilation_options: Default::default(),
                    buffers: &static_entity_vertex,
                },
                primitive: wgpu::PrimitiveState::default(),
                depth_stencil: Some(wgpu::DepthStencilState {
                    format: wgpu::TextureFormat::Depth32Float,
                    depth_write_enabled: Some(true),
                    depth_compare: Some(wgpu::CompareFunction::GreaterEqual),
                    stencil: Default::default(),
                    bias: Default::default(),
                }),
                multisample: Default::default(),
                fragment: Some(wgpu::FragmentState {
                    module: &static_entity_shader,
                    entry_point: Some(fragment),
                    compilation_options: wgpu::PipelineCompilationOptions {
                        constants: &linear_blend::frame_constants(frame_format, linear_light),
                        ..Default::default()
                    },
                    targets: &[Some(wgpu::ColorTargetState {
                        format: frame_format,
                        // fs_entity's discard handles binary cutout alpha. Any
                        // sprite with fractional alpha stays on the blended
                        // dynamic entity path; a section with sign text blends,
                        // as a pack's font may have partly clear pixels.
                        blend,
                        write_mask: wgpu::ColorWrites::ALL,
                    })],
                }),
                multiview_mask: None,
                cache: None,
            })
        };
        // Attribute 7: 6 is the entity vertex buffer's glint UV.
        let lightning_attributes = wgpu::vertex_attr_array![7=>Float32x3];
        let lightning_vertex = [
            entity_vertex[0].clone(),
            Some(wgpu::VertexBufferLayout {
                array_stride: std::mem::size_of::<[f32; 3]>() as u64,
                step_mode: wgpu::VertexStepMode::Instance,
                attributes: &lightning_attributes,
            }),
        ];
        // BlendFunction.LIGHTNING: src alpha, one; no depth writes.
        let additive_descriptor = wgpu::RenderPipelineDescriptor {
            label: Some("Additive entities"),
            layout: Some(&entity_layout),
            vertex: wgpu::VertexState {
                module: &entity_shader,
                entry_point: Some("vs_entity"),
                compilation_options: Default::default(),
                buffers: &entity_vertex,
            },
            primitive: wgpu::PrimitiveState {
                cull_mode: None,
                ..Default::default()
            },
            depth_stencil: Some(wgpu::DepthStencilState {
                format: wgpu::TextureFormat::Depth32Float,
                depth_write_enabled: Some(false),
                depth_compare: Some(wgpu::CompareFunction::GreaterEqual),
                stencil: Default::default(),
                // The entities' bias: the dragon's eyes lie on its head, which `entity_bias`
                // lifts, and lost every tie to it.
                bias: entity_bias,
            }),
            multisample: Default::default(),
            fragment: Some(wgpu::FragmentState {
                module: &entity_shader,
                entry_point: Some("fs_celestial"),
                compilation_options: wgpu::PipelineCompilationOptions {
                    constants: &linear_blend::frame_constants(frame_format, linear_light),
                    ..Default::default()
                },
                targets: &[Some(wgpu::ColorTargetState {
                    format: frame_format,
                    blend: Some(wgpu::BlendState {
                        color: wgpu::BlendComponent {
                            src_factor: wgpu::BlendFactor::SrcAlpha,
                            dst_factor: wgpu::BlendFactor::One,
                            operation: wgpu::BlendOperation::Add,
                        },
                        alpha: wgpu::BlendComponent {
                            src_factor: wgpu::BlendFactor::SrcAlpha,
                            dst_factor: wgpu::BlendFactor::One,
                            operation: wgpu::BlendOperation::Add,
                        },
                    }),
                    write_mask: wgpu::ColorWrites::ALL,
                })],
            }),
            multiview_mask: None,
            cache: None,
        };
        let previous_clouds = previous.map(|renderer| &renderer.cloud_rebuild);
        together! { parallel;
        let cloud_rebuild = if crate::clouds::gpu::wanted(&info) {
            crate::clouds::Rebuild::new(&adapter, &device, previous_clouds)
        } else {
            crate::clouds::Rebuild::default()
        };
        let hud = HudRenderer::new(
            &device,
            overlay_format,
            &atlas_view,
            &glint_view,
            &glint_armor_view,
            &glint_sampler,
            hud_coverage,
        )
        .map_err(|error| error.to_string());
        let weather = weather::Weather::new(
            &device,
            (frame_format, linear_light),
            &entity_bindings,
            &entity_shader,
        );
        // RenderPipelines.WATER_MASK: the boat's water patch writes depth only.
        let water_mask_pipeline = entity_pipeline_with(EntityPipelineOptions {
            label: "Water mask",
            cull_mode: None,
            depth_write: true,
            compare: wgpu::CompareFunction::GreaterEqual,
            bias: Default::default(),
            blend: alpha_blend,
            clouds: false,
            vertex: "vs_entity",
            fragment: "fs_water_mask",
            write_mask: wgpu::ColorWrites::empty(),
        });
        let crumbling_pipeline = entity_pipeline(
            "Breaking cracks",
            Some(wgpu::Face::Back),
            false,
            wgpu::CompareFunction::GreaterEqual,
            wgpu::DepthBiasState {
                constant: 10,
                slope_scale: 1.0,
                clamp: 0.0,
            },
            CRUMBLING_BLEND,
            false,
        );
        // RenderPipelines.ENTITY_SHADOW: translucent, back-face culled, depth
        // test without writes. The quads lie exactly on the block tops like
        // vanilla's, facing +Y so looking up from below culls them, but
        // terrain and shadows are separate draw paths, so their fp32 depth
        // interpolations disagree by a few dozen ulps of the fragment depth
        // and the shadow's rim z-fights with the block top (speckle that
        // re-rolls as the camera drifts a subpixel). A constant bias of 128
        // ulps covers that spread at any resolution while staying far below
        // the 0.001 a model's feet sit higher, so shadows never bleed onto
        // the feet.
        let shadow_blob_pipeline = entity_pipeline_with(EntityPipelineOptions {
            label: "Entity shadows",
            cull_mode: Some(wgpu::Face::Back),
            depth_write: false,
            compare: wgpu::CompareFunction::GreaterEqual,
            bias: wgpu::DepthBiasState {
                constant: 128,
                slope_scale: 0.015,
                clamp: 0.0,
            },
            blend: alpha_blend,
            clouds: false,
            vertex: "vs_entity",
            fragment: "fs_entity_shadow",
            write_mask: wgpu::ColorWrites::ALL,
        });
        // RenderPipelines.ITEM_TRANSLUCENT: blended, depth tested and, like
        // every vanilla pipeline that does not turn it off, depth writing.
        // `LevelRenderer.executeClassicTransparency` draws the translucent
        // features before the translucent terrain, so without the writes
        // ice or water behind a dropped slime block or glass item would blend
        // over it and the item would all but vanish (#7031, #7033).
        let translucent_item_pipeline = entity_pipeline(
            "Translucent items",
            None,
            true,
            wgpu::CompareFunction::GreaterEqual,
            Default::default(),
            alpha_blend,
            false,
        );
        let cloud_pipeline = entity_pipeline(
            "Clouds",
            Some(wgpu::Face::Back),
            true,
            wgpu::CompareFunction::GreaterEqual,
            Default::default(),
            alpha_blend,
            true,
        );
        // RenderPipelines.TEXT_SEE_THROUGH: translucent, no depth test or
        // writes, culled like every world text pipeline (TEXT_SNIPPET keeps
        // RenderPipeline.Builder's default): a name tag or text display hides
        // its back.
        let see_through_pipeline = entity_pipeline_with(EntityPipelineOptions {
            label: "See-through text",
            cull_mode: Some(wgpu::Face::Back),
            depth_write: false,
            compare: wgpu::CompareFunction::Always,
            bias: Default::default(),
            blend: alpha_blend,
            clouds: false,
            vertex: "vs_entity",
            fragment: "fs_entity_unmarked",
            write_mask: wgpu::ColorWrites::ALL,
        });
        // The same over a Java shader pack's picture, which may already hold the hand: drawn at
        // one depth (`pack_primitives::SEE_THROUGH_DEPTH`) that only the hand is in front of.
        let see_through_over_pack_pipeline = entity_pipeline_with(EntityPipelineOptions {
            label: "See-through text over the shader pack",
            cull_mode: Some(wgpu::Face::Back),
            depth_write: false,
            compare: wgpu::CompareFunction::GreaterEqual,
            bias: Default::default(),
            blend: alpha_blend,
            clouds: false,
            vertex: "vs_entity",
            fragment: "fs_entity_unmarked",
            write_mask: wgpu::ColorWrites::ALL,
        });
        // RenderPipelines.TEXT_POLYGON_OFFSET: a text display's text and
        // background win against the surface they lie on (bias 1, 10), from
        // the front only.
        let text_polygon_offset_pipeline = entity_pipeline_with(EntityPipelineOptions {
            label: "Polygon offset text",
            cull_mode: Some(wgpu::Face::Back),
            depth_write: true,
            compare: wgpu::CompareFunction::GreaterEqual,
            bias: wgpu::DepthBiasState {
                constant: 10,
                slope_scale: 1.0,
                clamp: 0.0,
            },
            blend: alpha_blend,
            clouds: false,
            vertex: "vs_entity",
            fragment: "fs_world_text",
            write_mask: wgpu::ColorWrites::ALL,
        });
        let world_text_pipeline = world_text::pipeline(
            &device,
            Some(&entity_layout),
            &entity_shader,
            (frame_format, linear_light),
        );
        let entity_pipeline = entity_pipeline(
            "Entities",
            None,
            true,
            wgpu::CompareFunction::GreaterEqual,
            entity_bias,
            alpha_blend,
            false,
        );
        // The hand as `entity_pipeline` draws it, in the overlays' format.
        let overlay_hand = (overlay_format != frame_format || linear_light).then(|| {
            entity_pipeline_factory(
                &kept,
                &entity_layout,
                &cloud_layout,
                &entity_shader,
                &entity_vertex,
                overlay_format,
                false,
            )(EntityPipelineOptions {
                label: "First-person hand",
                cull_mode: None,
                depth_write: true,
                compare: wgpu::CompareFunction::GreaterEqual,
                bias: entity_bias,
                blend: alpha_blend,
                clouds: false,
                vertex: "vs_entity",
                fragment: "fs_entity",
                write_mask: wgpu::ColorWrites::ALL,
            })
        });
        let static_entity_pipeline = static_entities(None, "fs_entity_unmarked");
        let static_text_pipeline = static_entities(Some(alpha_blend), "fs_entity");
        let energy_swirl_pipeline = entity_pipeline_with(EntityPipelineOptions {
            label: "Energy swirls",
            cull_mode: None,
            depth_write: false,
            compare: wgpu::CompareFunction::GreaterEqual,
            bias: Default::default(),
            blend: wgpu::BlendState {
                color: one_one,
                alpha: one_one,
            },
            clouds: false,
            vertex: "vs_entity",
            fragment: "fs_energy_swirl",
            write_mask: wgpu::ColorWrites::ALL,
        });
        let additive_pipeline = kept.create_render_pipeline(&additive_descriptor);
        // `RenderPipelines.DRAGON_RAYS` uses DepthStencilState.DEFAULT:
        // unlike eyes, a ray hides the faces and rays behind it.
        let dragon_rays_pipeline = kept.create_render_pipeline(&wgpu::RenderPipelineDescriptor {
            label: Some("Dragon death rays"),
            primitive: wgpu::PrimitiveState {
                cull_mode: Some(wgpu::Face::Back),
                ..additive_descriptor.primitive
            },
            depth_stencil: Some(wgpu::DepthStencilState {
                depth_write_enabled: Some(true),
                ..additive_descriptor.depth_stencil.clone().unwrap()
            }),
            ..additive_descriptor.clone()
        });
        let lightning_pipeline = kept.create_render_pipeline(&wgpu::RenderPipelineDescriptor {
            label: Some("Lightning"),
            vertex: wgpu::VertexState {
                entry_point: Some("vs_lightning"),
                buffers: &lightning_vertex,
                ..additive_descriptor.vertex.clone()
            },
            ..additive_descriptor.clone()
        });
        let celestial = celestial::Celestial::new(
            &kept,
            &entity_layout,
            &entity_shader,
            &entity_vertex,
            (frame_format, linear_light),
            wgpu::CompareFunction::Always,
        );
        let celestial_after_solid = celestial::Celestial::new(
            &kept,
            &entity_layout,
            &entity_shader,
            &entity_vertex,
            (frame_format, linear_light),
            wgpu::CompareFunction::Equal,
        );
        let entity_outline = entity_outline::EntityOutline::new(
            &device,
            (&entity_shader, &entity_layout, &entity_vertex),
            overlay_format,
        );
        }
        let mut hud = hud?;
        hud.atlas_texture = Some(atlas.clone());
        let mod_celestial =
            mod_celestial::Layer::listened(&entity_layout, (frame_format, linear_light));
        drop(entity_step);
        // WorldBorderRenderer: misc/forcefield.png as a MipmappedTexture
        // (repeat, linear minification with mipmaps, nearest magnification).
        let (forcefield_mips, forcefield_levels) = prepared.forcefield;
        let (forcefield_size, forcefield_levels, forcefield_data): (u32, u32, &[u8]) =
            if texture_within_limit("Forcefield", forcefield.1, forcefield.1, max_side) {
                (forcefield.1, forcefield_levels, &forcefield_mips)
            } else {
                (1, 1, FALLBACK_TEXEL)
            };
        let forcefield_texture = device.create_texture_with_data(
            &queue,
            &wgpu::TextureDescriptor {
                label: Some("Forcefield"),
                size: wgpu::Extent3d {
                    width: forcefield_size,
                    height: forcefield_size,
                    depth_or_array_layers: 1,
                },
                mip_level_count: forcefield_levels,
                sample_count: 1,
                dimension: wgpu::TextureDimension::D2,
                format: wgpu::TextureFormat::Rgba8Unorm,
                usage: wgpu::TextureUsages::TEXTURE_BINDING | wgpu::TextureUsages::COPY_DST,
                view_formats: &[],
                texture_binding_view_dimension: None,
            },
            wgpu::util::TextureDataOrder::LayerMajor,
            forcefield_data,
        );
        let forcefield_view = forcefield_texture.create_view(&Default::default());
        let forcefield_sampler = device.create_sampler(&wgpu::SamplerDescriptor {
            label: Some("Forcefield"),
            address_mode_u: wgpu::AddressMode::Repeat,
            address_mode_v: wgpu::AddressMode::Repeat,
            min_filter: wgpu::FilterMode::Linear,
            mag_filter: wgpu::FilterMode::Nearest,
            mipmap_filter: wgpu::MipmapFilterMode::Linear,
            ..Default::default()
        });
        let border_uniform = device.create_buffer(&wgpu::BufferDescriptor {
            label: Some("World border"),
            size: std::mem::size_of::<BorderUniform>() as u64,
            usage: wgpu::BufferUsages::UNIFORM | wgpu::BufferUsages::COPY_DST,
            mapped_at_creation: false,
        });
        let border_vertices = vertex_buffer(
            "World border vertices",
            16 * std::mem::size_of::<crate::border_render::BorderVertex>() as u64,
        );
        let border_bindings = kept.create_bind_group_layout(&wgpu::BindGroupLayoutDescriptor {
            label: Some("World border bindings"),
            entries: &[
                entry(
                    0,
                    vf,
                    wgpu::BindingType::Buffer {
                        ty: wgpu::BufferBindingType::Uniform,
                        has_dynamic_offset: false,
                        min_binding_size: None,
                    },
                ),
                entry(
                    1,
                    vf,
                    wgpu::BindingType::Texture {
                        sample_type: wgpu::TextureSampleType::Float { filterable: true },
                        view_dimension: wgpu::TextureViewDimension::D2,
                        multisampled: false,
                    },
                ),
                entry(
                    2,
                    vf,
                    wgpu::BindingType::Sampler(wgpu::SamplerBindingType::Filtering),
                ),
                entry(
                    3,
                    vf,
                    wgpu::BindingType::Buffer {
                        ty: wgpu::BufferBindingType::Uniform,
                        has_dynamic_offset: false,
                        min_binding_size: None,
                    },
                ),
            ],
        });
        let border_group = device.create_bind_group(&wgpu::BindGroupDescriptor {
            label: Some("World border resources"),
            layout: &border_bindings,
            entries: &[
                wgpu::BindGroupEntry {
                    binding: 0,
                    resource: globals.as_entire_binding(),
                },
                wgpu::BindGroupEntry {
                    binding: 1,
                    resource: wgpu::BindingResource::TextureView(&forcefield_view),
                },
                wgpu::BindGroupEntry {
                    binding: 2,
                    resource: wgpu::BindingResource::Sampler(&forcefield_sampler),
                },
                wgpu::BindGroupEntry {
                    binding: 3,
                    resource: border_uniform.as_entire_binding(),
                },
            ],
        });
        let border_layout = kept.create_pipeline_layout(&wgpu::PipelineLayoutDescriptor {
            label: Some("World border layout"),
            bind_group_layouts: &[Some(&border_bindings)],
            ..Default::default()
        });
        let border_shader = kept.create_shader_module(wgpu::ShaderModuleDescriptor {
            label: Some("Horizon world border"),
            source: wgpu::ShaderSource::Wgsl(border_shader().into()),
        });
        let border_attributes = wgpu::vertex_attr_array![0=>Float32x3,1=>Float32x2];
        let screen_shader = kept.create_shader_module(wgpu::ShaderModuleDescriptor {
            label: Some("Horizon screen effects"),
            source: wgpu::ShaderSource::Wgsl(include_str!("screen.wgsl").into()),
        });
        let screen_attributes =
            wgpu::vertex_attr_array![0=>Float32x4,1=>Float32x2,2=>Float32x4,3=>Float32x4];
        let screen_vertex = [Some(wgpu::VertexBufferLayout {
            array_stride: std::mem::size_of::<crate::screen_effects::ScreenVertex>() as u64,
            step_mode: wgpu::VertexStepMode::Vertex,
            attributes: &screen_attributes,
        })];
        let screen_capacity = 64;
        let screen_buffer = vertex_buffer(
            "Screen effect vertices",
            screen_capacity * std::mem::size_of::<crate::screen_effects::ScreenVertex>() as u64,
        );
        let celestial_buffer = vertex_buffer(
            "Celestial vertices",
            2048 * 4 * std::mem::size_of::<Vertex>() as u64,
        );
        let sunrise_buffer = vertex_buffer(
            "Sunrise fan vertices",
            (sunrise_fan::VERTICES * 5 * std::mem::size_of::<f32>()) as u64,
        );
        let entity_capacity = 1 << 14;
        let entity_buffer = device.create_buffer(&wgpu::BufferDescriptor {
            label: Some("Entity vertices"),
            size: entity_capacity * std::mem::size_of::<Vertex>() as u64,
            usage: entity_skin::EntitySkin::usage(
                entity_skin.is_some() || particle_expand.is_some(),
            ),
            mapped_at_creation: false,
        });
        let static_entity_index_quads = 1 << 14;
        let static_entity_indices = Self::quad_indices(&device, static_entity_index_quads)
            .ok_or("the graphics device did not take the block entities' index buffer")?;
        let indirect_execution = downlevel.contains(wgpu::DownlevelFlags::INDIRECT_EXECUTION);
        // Where solid terrain draws in two passes (`splits_solid`), meshes put all
        // their opaque quads first, so each pass draws its part in a run or two.
        crate::mesher::group_parts(splits_solid(&info));
        // Section draws can read the same page even without flat-list compute support.
        let mut arena = arena::Arena::new(
            &device,
            std::mem::size_of::<TerrainVertex>() as u64,
            1 << 20,
            flat_wanted || TerrainInput::can_pull(&adapter, &device),
        );
        if info.device_type == wgpu::DeviceType::IntegratedGpu
            || info.device_type == wgpu::DeviceType::Cpu
            || info.backend == wgpu::Backend::Gl
        {
            arena.set_compact_min_free(arena::COMPACT_MIN_FREE_LOW_VRAM);
        }
        // Sections as one index list per frame where multi-draw is emulated.
        // HORIZON_GPU_CULL=0 turns occlusion culling off, `all` culls every
        // frame however few its draws and little it hides, `shader` tests in
        // the fragment shader (`InShader`), `early` forces early-depth box
        // rasterization (`Early`), `compute` forces Hi-Z compute (`Compute`).
        let cull_env = std::env::var("HORIZON_GPU_CULL");
        let cull_non_hiz_override = matches!(cull_env.as_deref(), Ok("shader" | "early"));
        let page_vertices = arena.page_vertices();
        together! { parallel;
        // RenderPipelines.WORLD_BORDER: BlendFunction.OVERLAY, no culling,
        // depth writes with a polygon offset of 3 towards the camera.
        let border_pipeline = kept.create_render_pipeline(&wgpu::RenderPipelineDescriptor {
            label: Some("World border"),
            layout: Some(&border_layout),
            vertex: wgpu::VertexState {
                module: &border_shader,
                entry_point: Some("vs_border"),
                compilation_options: Default::default(),
                buffers: &[Some(wgpu::VertexBufferLayout {
                    array_stride: std::mem::size_of::<crate::border_render::BorderVertex>() as u64,
                    step_mode: wgpu::VertexStepMode::Vertex,
                    attributes: &border_attributes,
                })],
            },
            primitive: wgpu::PrimitiveState {
                cull_mode: None,
                ..Default::default()
            },
            depth_stencil: Some(wgpu::DepthStencilState {
                format: wgpu::TextureFormat::Depth32Float,
                depth_write_enabled: Some(true),
                depth_compare: Some(wgpu::CompareFunction::GreaterEqual),
                stencil: Default::default(),
                bias: wgpu::DepthBiasState {
                    constant: 3,
                    slope_scale: 3.0,
                    clamp: 0.0,
                },
            }),
            multisample: Default::default(),
            fragment: Some(wgpu::FragmentState {
                module: &border_shader,
                entry_point: Some("fs_border"),
                compilation_options: wgpu::PipelineCompilationOptions {
                    constants: &linear_blend::frame_constants(frame_format, linear_light),
                    ..Default::default()
                },
                targets: &[Some(wgpu::ColorTargetState {
                    format: frame_format,
                    blend: Some(wgpu::BlendState {
                        color: wgpu::BlendComponent {
                            src_factor: wgpu::BlendFactor::SrcAlpha,
                            dst_factor: wgpu::BlendFactor::One,
                            operation: wgpu::BlendOperation::Add,
                        },
                        alpha: wgpu::BlendComponent {
                            src_factor: wgpu::BlendFactor::One,
                            dst_factor: wgpu::BlendFactor::Zero,
                            operation: wgpu::BlendOperation::Add,
                        },
                    }),
                    write_mask: wgpu::ColorWrites::ALL,
                })],
            }),
            multiview_mask: None,
            cache: None,
        });
        // One per blend and `.png.mcmeta` sampling (screen_effects::SAMPLE_*):
        // the shader is specialised, so a pixel pays for none of the others.
        let screen_pipelines = reuse::each(parallel, std::array::from_fn(|i| i), |i: usize| {
            let blur = i as u32 & crate::screen_effects::SAMPLE_BLUR != 0;
            let blend = crate::screen_effects::Blend::ALL[i / 4];
            let entry = match (blend == crate::screen_effects::Blend::Vignette, blur) {
                (false, false) => "fs_screen",
                (false, true) => "fs_screen_blur",
                (true, false) => "fs_vignette",
                (true, true) => "fs_vignette_blur",
            };
            let clamp = i as u32 & crate::screen_effects::SAMPLE_CLAMP != 0;
            let constants = [("CLAMP", f64::from(u8::from(clamp)))];
            let compilation_options = wgpu::PipelineCompilationOptions {
                constants: &constants,
                ..Default::default()
            };
            kept.create_render_pipeline(&wgpu::RenderPipelineDescriptor {
                label: Some("Screen effects"),
                layout: Some(&entity_layout),
                vertex: wgpu::VertexState {
                    module: &screen_shader,
                    entry_point: Some("vs_screen"),
                    compilation_options: compilation_options.clone(),
                    buffers: &screen_vertex,
                },
                primitive: wgpu::PrimitiveState {
                    cull_mode: None,
                    ..Default::default()
                },
                depth_stencil: None,
                multisample: Default::default(),
                fragment: Some(wgpu::FragmentState {
                    module: &screen_shader,
                    entry_point: Some(entry),
                    compilation_options,
                    targets: &[Some(wgpu::ColorTargetState {
                        format: overlay_format,
                        blend: Some(blend.state()),
                        write_mask: wgpu::ColorWrites::ALL,
                    })],
                }),
                multiview_mask: None,
                cache: None,
            })
        });
        let flat = if flat_wanted {
            let buffers = [Some(wgpu::VertexBufferLayout {
                array_stride: std::mem::size_of::<TerrainVertex>() as u64,
                step_mode: wgpu::VertexStepMode::Vertex,
                attributes: &TERRAIN_ATTRIBUTES,
            })];
            // Metal's per-section path drops cutout leaves (the canopy above trunks vanishes),
            // and cave culling can drop the listed count below MIN_SECTIONS on a normal view:
            // so Metal draws vanilla terrain flat at any count.
            let min_sections = if flat::is_broken_intel_vulkan(&info)
                || flat::is_adreno_dx12(&info)
                || info.backend == wgpu::Backend::Metal
                || std::env::var("HORIZON_FLAT_DRAWS").as_deref() == Ok("1")
            {
                0
            } else if flat::for_vanilla(&info) {
                flat::MIN_SECTIONS
            } else {
                // Only a shader pack's terrain and shadow pass draw flat here.
                usize::MAX
            };
            flat::Flat::new(
                &device,
                &bindings,
                page_vertices,
                min_sections,
                indirect_execution,
                |layout, label, vertex, fragment, blend, cull, pulled| {
                    let buffers: &[Option<wgpu::VertexBufferLayout<'_>>] =
                        if pulled { &[] } else { &buffers };
                    pipeline_in(
                        layout, label, vertex, fragment, buffers, tri, cull, true, true, blend,
                    )
                },
                |layout, label, vertex, fragment, cull| {
                    solid_in(layout, label, vertex, fragment, &[], cull)
                },
            )
            .map(|mut flat| {
                flat.direct = flat::draws_direct(&info, indirect_execution);
                flat
            })
        } else {
            None
        };
        let cull = cull::Cull::supported(&adapter, &device)
            .filter(|_| occlusion_culling_requested(&info, cull_env.as_deref().ok()))
            .map(|depth_test| match cull_env.as_deref() {
                Ok("shader") => cull::DepthTest::InShader,
                Ok("compute") if cull::compute_hiz_supported(&adapter, &device) => {
                    cull::DepthTest::Compute
                }
                Ok("early")
                    if device
                        .features()
                        .contains(wgpu::Features::SHADER_EARLY_DEPTH_TEST) =>
                {
                    cull::DepthTest::Early
                }
                _ => depth_test,
            })
            .and_then(|depth_test| {
                let mut cull = cull::Cull::pick(&adapter, &device, frame_format, depth_test)?;
                cull.always = cull_env.as_deref() == Ok("all");
                if !cull.always && tiled_solid_gpu(&info) {
                    cull.min_sections = cull::TILED_MIN_SECTIONS;
                }
                Some(cull)
            });
        }
        let (mut flat, mut cull) = (flat, cull);
        // With flat draws' page groups the per-section solid draws read their vertices from
        // the page too (`Flat::page_group`), in either layout of the solid quads
        // (`mesher::packed`): only the origins stay a vertex buffer, at slot 1.
        // Quad culling's passes are made with the renderer, not by the first frame that culls:
        // compiling them then would be a hitch.
        let quad_hiz = cull.as_ref().and_then(cull::Cull::hiz_read_layout).zip(
            quad_cull::wanted(&info, &device)
                // Measured needs the GPU's times; without them nothing changes.
                .filter(|policy| policy.mode == quad_cull::Mode::Always || gpu_timer.is_some()),
        );
        let (solid, solid_opaque, solid_cutout, solid_mirror, flipped, quad_cull) = match &flat {
            Some(f) => {
                let pulled_layout = kept.create_pipeline_layout(&wgpu::PipelineLayoutDescriptor {
                    label: Some("Horizon terrain layout (pulled)"),
                    bind_group_layouts: &[Some(&bindings), Some(&f.draw_layout)],
                    ..Default::default()
                });
                let origins = [None, terrain_buffers[1].clone()];
                let section = |label: &str, vertex: &str, fragment: &str, cull| {
                    solid_in(&pulled_layout, label, vertex, fragment, &origins, cull)
                };
                let (back, front) = (wgpu::Face::Back, wgpu::Face::Front);
                together! { parallel;
                    let solid = section("Terrain solid", "vs_section", "fs_solid", back);
                    let solid_opaque = section(
                        "Terrain solid opaque",
                        "vs_section_opaque",
                        "fs_opaque",
                        back,
                    );
                    let solid_cutout = section(
                        "Terrain solid cutout",
                        "vs_section_cutout",
                        "fs_solid",
                        back,
                    );
                    let solid_mirror = pipeline_in(
                        &pulled_layout,
                        "Terrain solid (mirrored)",
                        "vs_section",
                        "fs_solid_mirror",
                        &origins,
                        tri,
                        Some(front),
                        true,
                        true,
                        None,
                    );
                    let flipped =
                        section("Terrain solid (flipped)", "vs_section", "fs_solid", front);
                    let quad_cull = quad_hiz.and_then(|(hiz, policy)| {
                        quad_cull::QuadCull::new(&device, &terrain_shader(), hiz, policy)
                    });
                }
                (
                    solid,
                    solid_opaque,
                    solid_cutout,
                    solid_mirror,
                    flipped,
                    quad_cull,
                )
            }
            None => {
                let (solid, solid_opaque, solid_cutout, solid_mirror, flipped) =
                    buffered.unwrap_or_else(buffered_solids);
                (
                    solid,
                    solid_opaque,
                    solid_cutout,
                    solid_mirror,
                    flipped,
                    None,
                )
            }
        };
        // The solid quads in the compact layout where every pass reads it; the first world
        // frames settle it for the picked pack (`follow_packed_layout`).
        let packed_on = packed_wanted(
            info.backend,
            cfg!(windows),
            std::env::var("HORIZON_PACKED_QUADS").ok().as_deref(),
        );
        let packed_quads = flat.is_some() && !pack_starts_wide && packed_on;
        packed::pack_quads(packed_quads);
        // The visibility buffer's ids name 24-byte records.
        let narrow_quads = packed_quads && !visbuffer::wanted(&device);
        narrow::narrow_quads(narrow_quads);
        let far_narrow_quads = narrow_quads;
        crate::lod::packed::far_narrow_quads(far_narrow_quads);
        let visbuf = flat
            .as_ref()
            .filter(|_| visbuffer::wanted(&device))
            .map(|f| {
                log::info!(
                    "Horizon: solid terrain through a visibility buffer (HORIZON_VISBUFFER)"
                );
                visbuffer::Visbuffer::new(
                    &device,
                    &bindings,
                    f,
                    (frame_format, linear_light),
                    &sprite_constants,
                )
            });
        let multi_draw = device
            .features()
            .contains(wgpu::Features::INDIRECT_FIRST_INSTANCE)
            && indirect_execution;
        let multi_draw_limit = native_multi_draw_limit(&adapter, multi_draw);
        // Where flat page groups exist, translucent draws read their vertices or records
        // from the arena page, as the solid ones do (`vs_section`; also #18478, a GL driver
        // that read their vertex buffers wrong).
        let (translucent, translucent_flipped) = match &flat {
            Some(f) => {
                let layout = kept.create_pipeline_layout(&wgpu::PipelineLayoutDescriptor {
                    label: Some("Horizon terrain layout (pulled)"),
                    bind_group_layouts: &[Some(&bindings), Some(&f.draw_layout)],
                    ..Default::default()
                });
                let pulled = |label, cull| {
                    pipeline_in(
                        &layout,
                        label,
                        "vs_section",
                        "fs_translucent",
                        &[None, terrain_buffers[1].clone()],
                        tri,
                        Some(cull),
                        true,
                        true,
                        Some(alpha_blend),
                    )
                };
                (
                    pulled("Terrain translucent (pulled)", wgpu::Face::Back),
                    pulled("Terrain translucent flipped (pulled)", wgpu::Face::Front),
                )
            }
            None => (translucent, translucent_flipped),
        };
        #[cfg(not(target_vendor = "apple"))]
        let gl_multi_draw =
            info.backend == wgpu::Backend::Gl && horizon_hdr::gl_multi_draw(&adapter);
        #[cfg(target_vendor = "apple")]
        let gl_multi_draw = false;
        let batchable = translucent_batchable(&info, multi_draw, gl_multi_draw);
        crate::graphics::offer_flat_pipeline(flat.is_some());
        let translucent_batching = batchable;
        // A new renderer runs no shader pack: the game loads the picked one on its
        // first world frame (`shader_pack`: the picked pack draws flat, a `shaders/`
        // pack or one of Horizon's own with `[shadow]`), and the frames before it, the
        // level loading screen's among them, keep the layout the sections upload in
        // (`draw_frame`). It starts as that pack's (`pack_starts_wide`: a `shaders/` pack
        // taken to draw terrain), so the pack loading keeps it.
        let (sorted_indices, translucent_arena) = arena::Arena::translucent_arenas(
            &device,
            std::mem::size_of::<TerrainVertex>() as u64,
            flat.is_some(),
            translucent_split(translucent_batching, flat.is_some(), shader_pack, false),
            // Nor sections with looks (`terrain_looks`).
            false,
        );
        if let (Some(flat), Some(arena)) = (&mut flat, &translucent_arena) {
            flat.set_translucent_page_vertices(arena.page_vertices());
        }
        // Without indirect draws (OpenGL before 4.0 without indirect execution, or
        // before 4.2 + GL_ARB_shader_draw_parameters without indirect first instance)
        // even creating an indirect buffer fails; one draw per section reads
        // `draws` on the CPU instead.
        let indirect = device.create_buffer(&wgpu::BufferDescriptor {
            label: Some("Section draws"),
            size: 1024 * 20,
            usage: if multi_draw {
                wgpu::BufferUsages::INDIRECT | wgpu::BufferUsages::COPY_DST
            } else {
                wgpu::BufferUsages::COPY_DST
            },
            mapped_at_creation: false,
        });
        let mesh_mode = surface_setup::mesh_shader::switch_with(settings.terrain_pipeline);
        let (mesh_terrain, auto_backend) = match flat.as_ref() {
            Some(f) => surface_setup::mesh_shader::MeshTerrain::new_autotuned(
                &device,
                &queue,
                &info,
                &bindings,
                &f.draw_layout,
                Some(solid_opaque.get(false)),
                multi_draw,
                cull.as_mut(),
                (frame_format, linear_light),
                &sprite_constants,
                hdr_output.is_some(),
                mesh_mode,
            ),
            None => (None, None),
        };
        // `TerrainPipelineMode::Flat` draws every frame flat, unless `HORIZON_FLAT_DRAWS=0`.
        // The autotuner never does: flat costs more than it saves below `flat::MIN_SECTIONS`.
        if let Some(f) = &mut flat
            && settings.terrain_pipeline == crate::graphics::TerrainPipelineMode::Flat
            && std::env::var("HORIZON_FLAT_DRAWS").as_deref() != Ok("0")
        {
            f.min_sections = 0;
        }
        // Publish the effective backend Auto will actually route to after applying renderer constraints.
        if mesh_mode == surface_setup::mesh_shader::Switch::Auto {
            let effective_pick = if mesh_terrain.is_some() {
                crate::graphics::MeshPipelineAutoPick::Mesh
            } else if flat.as_ref().is_some_and(|f| f.min_sections == 0) {
                crate::graphics::MeshPipelineAutoPick::Flat
            } else {
                crate::graphics::MeshPipelineAutoPick::Mdi
            };
            crate::graphics::set_mesh_pipeline_auto_pick(effective_pick);
        } else if let Some(backend) = auto_backend {
            crate::graphics::set_mesh_pipeline_auto_pick(backend.auto_pick());
        }
        // Compute GPU Culling offer after Flat threshold selection so Flat
        // does not publish GPU Culling as available and conflict with flat_frame.
        let gpu_culling_offer = gpu_culling::offer(
            &info,
            gpu_culling::supported(
                &info,
                device.features(),
                downlevel,
                &limits,
                multi_draw,
                flat.as_ref().map(|f| f.min_sections),
            ),
            flat.is_some(),
        );
        // Not again after the device was lost in one of its frames, until Horizon restarts.
        let gpu_culling_offer = if crate::graphics::gpu_culling_lost() {
            crate::graphics::GpuCullingOffer::DeviceLost
        } else {
            gpu_culling_offer
        };
        crate::graphics::offer_gpu_culling(gpu_culling_offer);
        crate::mesher::meshlet::pack_meshlets(mesh_terrain.is_some());
        let depth = Self::depth(&device, &config);
        let uploads = upload::Uploads::new(&device);
        let section_uploads =
            upload::Uploads::with_chunk(&device, SECTION_UPLOAD_CHUNK).with_spares();
        drop(pipelines_step);
        reuse.finish(generation);
        if previous.is_some() {
            log::info!(
                "Horizon renderer: rebuilt on the same device ({} shader modules, layouts and pipelines kept)",
                reuse.len()
            );
        }
        if previous.is_none() {
            if cfg!(windows) && info.backend == wgpu::Backend::Vulkan && !packed_on {
                startup_step(format_args!(
                    "using wide terrain vertices on Windows Vulkan (#28198, HORIZON_PACKED_QUADS=1 to opt in to compact quads)"
                ));
            }
            startup_step(format_args!(
                "pipelines ready (multi-draw {}, occlusion culling {}, GPU culling {}, GPU timer {})",
                on_off(multi_draw),
                on_off(cull.is_some()),
                if gpu_culling_offer == crate::graphics::GpuCullingOffer::Offered {
                    "available"
                } else {
                    "unavailable"
                },
                on_off(gpu_timer.is_some()),
            ));
        }
        let mut world_primitives = world_primitives;
        world_primitives.reserve(
            &device,
            &mut |buffer, offset, bytes| queue.write_buffer(buffer, offset, bytes),
            world_primitives::DEFAULT_CAPACITY,
            world_primitives::DEFAULT_CAPACITY,
        );
        let views = world_views::Kept::new(flipped, translucent_flipped, entity_pipeline_with);
        bound.kept = true;
        let submit_thread = submit::wanted_for(info.backend);
        on_error.0 = None;
        Ok(Self {
            world_warp: None,
            msaa,
            display: None,
            reading: display,
            display_fresh: false,
            instance,
            adapter,
            surface: surface.map(Arc::new),
            spare_surface: std::sync::Mutex::new(None),
            offscreen,
            frame_export: None,
            in_flight: std::collections::VecDeque::new(),
            paced_elsewhere: false,
            first_frame: if previous.is_none() {
                FirstFrame::Acquire
            } else {
                FirstFrame::Drawn
            },
            gpu_timer,
            without_emissive,
            emissive_rebuild: false,
            gpu_times: Vec::new(),
            lightmap_pixels: [0; 16 * 16 * 4],
            section_view: None,
            last_wait: std::time::Duration::ZERO,
            last_encode: std::time::Duration::ZERO,
            window,
            ray_scene: rt::scene::RayScene::forced(&device, settings.ray_tracing),
            looks_layout: None,
            device,
            reuse,
            queue: submit::Queue::new(queue, submit_thread),
            deferred: None,
            device_lost,
            config,
            solid,
            solid_opaque,
            solid_cutout,
            translucent,
            flat_on: flat.is_some(),
            packed_quads,
            narrow_quads,
            pack_laid_out: false,
            water_records: false,
            far_narrow_quads,
            terrain_looks: false,
            ray_looks: false,
            look_groups: None,
            world_held: false,
            packed_on,
            cull_on: cull.is_some(),
            sides_on: true,
            gpu_culling: None,
            quad_cull,
            gpu_culling_offer,
            gpu_frame: false,
            gpu_baseline: false,
            drew_flat: false,
            #[cfg(debug_assertions)]
            gpu_checks: 0,
            cull,
            cull_non_hiz_override,
            flat,
            visbuf,
            mesh_terrain,
            mesh_oom_fallback_frames: 0,
            sky,
            sky_base,
            sky_base_after_solid,
            sunrise_pipeline,
            sunrise_after_solid,
            sunrise_buffer,
            dark_disc,
            dark_disc_after_solid,
            depth_reset,
            lines,
            lines_secondary,
            core_lines: None,
            core_text: None,
            core_models: None,
            core_sky: None,
            core_water: None,
            pack_lightmap: None,
            light_palettes: None,
            lightmap_from_cpu: false,
            debug_lines_opaque,
            debug_lines,
            debug_lines_on_top,
            debug_crosshair,
            overlay_crosshair,
            overlay_hand,
            debug_line_buffer,
            debug_line_capacity: 4096,
            crosshair_group,
            crosshair_globals,
            solid_mirror,
            mirror_globals,
            mirror_group,
            mirror: None,
            mirror_no_room: None,
            world_views: views,
            world_view_side: max_side,
            cube: Default::default(),
            entity_pipeline,
            static_entity_pipeline,
            static_text_pipeline,
            weather,
            crumbling_pipeline,
            shadow_blob_pipeline,
            translucent_item_pipeline,
            water_mask_pipeline,
            cloud_pipeline,
            cloud_mesh: Default::default(),
            cloud_instances,
            cloud_vertices: None,
            cloud_rebuild,
            cloud_uniform,
            cloud_group,
            additive_pipeline,
            dragon_rays_pipeline,
            energy_swirl_pipeline,
            lightning_pipeline,
            lightning: lightning::Renderer::new(),
            see_through_pipeline,
            see_through_over_pack_pipeline,
            world_primitives,
            pack_primitives: None,
            text_polygon_offset_pipeline,
            world_text_pipeline,
            fluid_pipeline,
            terrain_model_pipelines,
            celestial,
            celestial_after_solid,
            celestial_after_solid_globals,
            celestial_after_solid_group,
            celestial_buffer,
            celestial_scratch: Vec::new(),
            mod_celestial,
            end_sky: end_sky::EndSky::default(),
            stars,
            custom_sky,
            custom_sky_draws: Vec::new(),
            entity_outline,
            hand_pipelines: Default::default(),
            panorama,
            border_pipeline,
            border_group,
            border_uniform,
            border_vertices,
            screen_pipelines,
            screen_buffer,
            screen_capacity,
            entity_group,
            entity_bindings,
            entity_dynamic: entity_batch::EntityDynamicTextures::new(
                glint_view,
                glint_sampler,
                glint_armor_view,
            ),
            prepared_models: None,
            prepared_draws: Vec::new(),
            block_instances: Default::default(),
            block_draws: std::sync::OnceLock::new(),
            prepared_cuts: Vec::new(),
            prepared_ranges: Vec::new(),
            prepared_uploaded: Vec::new(),
            prepared_instance_buffer,
            prepared_instance_capacity,
            static_entity_group,
            static_entity_transform,
            static_entity_camera: None,
            static_entity_catalog_revision: 0,
            static_entity_frame_stats: Default::default(),
            hand_group,
            hand_globals,
            entity_buffer,
            entity_capacity,
            static_entity_sections: HashMap::default(),
            skull_draws: None,
            static_entity_pool: StaticEntityBufferPool::default(),
            static_entity_indices,
            static_entity_index_quads,
            entity_batch: EntityBatch::default(),
            entity_skin,
            particle_quads: ParticleQuads::default(),
            particle_expand,
            entity_quads: Default::default(),
            hand_materials: Vec::new(),
            group,
            fluid_group,
            fluid_sampler,
            terrain_model_group,
            terrain_model_sampler,
            globals,
            pbr_maps,
            native_pbr_maps: None,
            lightmap,
            sprite_textures,
            sprite_unused,
            sprite_arrays: bound_arrays,
            sprite_views,
            sprite_views_generation: 0,
            mip_levels,
            mipmaps: mip_levels - 1,
            terrain_layout: bindings,
            terrain_sprites: sprite_constants.map(|(_, v)| v),
            sprite_split: split,
            sprite_sampler,
            sprite_nearest,
            texture_filtering: 0,
            max_anisotropy: 1,
            lightmap_view,
            lightmap_sampler,
            animations,
            sprite_has_opaque_alpha,
            material_animations,
            active_animated_layers: vec![0; active_layer_words],
            animated_tick: AnimatedTickCache::new(active_layer_words),
            last_hud_animated_tick: None,
            uploads,
            section_uploads,
            section_copies: None,
            section_copy_bytes: 0,
            shrink_gate: ShrinkGate::default(),
            lightmap_uploaded: false,
            lightmap_key: None,
            frame_lost: false,
            given_up: 0,
            handed_off: false,
            handed_patches: Vec::new(),
            border_stale: false,
            sprite_minimum_size,
            sprite_native: sprite_mips.iter().map(|s| s.native_size).collect(),
            mipmap_option: 4,
            indices,
            index_quads,
            instances,
            instance_capacity,
            outline,
            depth: Some(depth),
            sections: resident::Resident::default(),
            lods: lod::Tiles::default(),
            lod_cull_free: Vec::new(),
            lod_cull_next: 0,
            lod_cutout: Default::default(),
            lod_retiring: Default::default(),
            lod_leaving: Vec::new(),
            lod_pending: None,
            lod_tracker: lod::LodTracker::default(),
            detail_columns: Default::default(),
            detail_revision: 0,
            upload_retries: UploadRetries::default(),
            arena,
            translucent_arena,
            translucent_batching,
            sections_dropped: false,
            sorted_indices,
            graveyard: Default::default(),
            translucent_sorter: translucency::Sorter::default(),
            translucency_cursor: 0,
            indirect,
            indirect_capacity: 1024,
            multi_draw,
            anisotropic_filtering: downlevel.contains(wgpu::DownlevelFlags::ANISOTROPIC_FILTERING),
            multi_draw_limit,
            visible: Vec::new(),
            visible_lods: Vec::new(),
            shadow_lods: Vec::new(),
            shadow_visible: Vec::new(),
            translucent_draws: Vec::new(),
            origins: Vec::new(),
            draws: Vec::new(),
            draw_pages: Vec::new(),
            shared_quads: None,
            phase2_draws: Vec::new(),
            phase2_pages: Vec::new(),
            water_tops_scratch: Vec::new(),
            solid_runs: page_runs::PageRuns::default(),
            phase2_runs: page_runs::PageRuns::default(),
            shadow_runs: page_runs::PageRuns::default(),
            external: None,
            block_entities: Default::default(),
            block_entity_section_revisions: Default::default(),
            block_entity_membership_revisions: Default::default(),
            block_entity_marks: Default::default(),
            section_uploaded: Default::default(),
            newest_upload: None,
            newest_lod_fade: None,
            block_entity_revision: next_block_entity_revision(),
            light_blocks: Default::default(),
            light_revision: 0,
            occlusion: occlusion::Occlusion::new(crate::chunk::MIN_Y, crate::chunk::HEIGHT / 16),
            deferred_sections: Default::default(),
            layout: crate::chunk::ColumnLayout::VANILLA,
            world_post,
            frame_gen: frame_gen::FrameGen::new(frame_gen_supported),
            entity_atlas: atlas_view.clone(),
            hdr: None,
            hdr_lighting_setting: true,
            ray_tracing_mode: settings.ray_tracing,
            emission_stats,
            output_caps,
            output_rejected: None,
            auto_off_since: None,
            // Nothing is presented as HDR yet: `update_output` applies the settings.
            output: output::resolve_output(settings, output_caps, display, frame, false),
            frame_kept_logged: false,
            hdr_marker: None,
            hdr_driver,
            pack_post: None,
            pack_loading: None,
            retired_pack_builds: RetiredPackBuilds::default(),
            native_pack_loader: native_pack_async::NativePackLoader::default(),
            pack_metadata: None,
            executor: None,
            pack_loads: 0,
            motion_guide: None,
            pass_timing: false,
            pass_detail: false,
            pass_timing_gap: std::time::Duration::ZERO,
            keep_timed_frames: false,
            own_timing: None,
            pack_entity_rest: Vec::new(),
            cloud_bindings,
            pack_weather: None,
            pack_atlases: Default::default(),
            shared_material_maps: [None, None],
            pack_terrain_flat: false,
            pack_terrain_storage: false,
            separate_ao: false,
            pack_pages: Vec::new(),
            outline_edges_scratch: Vec::new(),
            outline_lines_scratch: Vec::new(),
            debug_lines_scratch: Vec::new(),
            screen_vertices_scratch: Vec::new(),
            lod_leaving_scratch: crate::fast_hash::FxHashSet::default(),
            shadow_boxed_scratch: Vec::new(),
            shadow_seen_scratch: crate::fast_hash::FxHashSet::default(),
            shadow_translucent_scratch: Vec::new(),
            translucent_scratch: Vec::new(),
            pack_lava_layers: Vec::new(),
            hud,
            menu_blur: None,
            region_blur: None,
            post_effects: None,
            readback: readback::Readback::default(),
            info,
            suspended: !drawable_size(size.width, size.height, max_side),
            not_drawn: None,
            refusal: None,
            acquire_validation_failures: 0,
            surface_unconfigured: false,
            configure_failed: false,
            surface_retry: SurfaceRetry::Idle,
            drawn_sections: 0,
            section_draws: 0,
            section_draw_calls: 0,
            frame_serial: 0,
            stats_frame: 0,
            gui_only: false,
            uploaded_bytes: 0,
            started: Instant::now(),
            screenshot: None,
            screenshot_result: None,
            screenshot_readbacks: screenshot_readback::Readbacks::default(),
            screenshot_quality: 1,
            screenshot_halvings: 0,
            gamma: 0.5,
            improved_transparency: false,
            cracks_transparent: false,
            oit: None,
            fullbright: false,
            animated_textures: true,
            present_modes,
            capture_copies: std::env::var_os("HORIZON_RENDER_CAPTURE")
                .is_some()
                .then(capture::Copies::default),
            capture: None,
            capture_result: None,
        })
    }

    /// Classifies this renderer's active GPU adapter + system RAM for first-launch presets.
    pub fn hardware_tier(&self) -> crate::graphics::HardwareTier {
        crate::graphics::detect_hardware_tier(&self.adapter.get_info(), horizon_system::ram_bytes())
    }
    /// The parts of the next frame's hand that mods' pipelines shade: `Frame::hand`'s vertex
    /// ranges with a pipeline's slot, in order and apart.
    pub fn set_hand_shading(&mut self, ranges: &[(std::ops::Range<u32>, u32)]) {
        self.hand_pipelines.set_ranges(ranges);
    }

    /// Builds what `set_hand_shading`'s pipelines need. Under a shader pack nothing is: the
    /// hand is the pack's to shade.
    fn prepare_hand_pipelines(
        &mut self,
        encoder: &mut wgpu::CommandEncoder,
        batch: &mod_pipelines::Batch<'_>,
    ) {
        let pack = self.pack_post.as_ref().is_some_and(|(_, p)| p.is_some());
        let set = batch.set.filter(|_| !pack && self.external.is_none());
        let frame = (self.output.frame.format, self.output.frame.linear_light);
        let overlay = (self.output.frame.overlay_format, false);
        let uploads = &mut self.uploads;
        self.hand_pipelines.prepare(
            &self.device,
            &self.entity_pipeline,
            batch,
            set,
            [frame, overlay],
            [self.config.width, self.config.height],
            &mut |buffer, offset, bytes| uploads.buffer(encoder, buffer, offset, bytes),
        );
    }

    /// The first-person hand's quads, which follow `first` quads of the entity buffer.
    fn draw_hand(&self, pass: &mut wgpu::RenderPass<'_>, quads: u32, first: u32) {
        pass.set_pipeline(&self.entity_pipeline);
        pass.set_index_buffer(self.indices.slice(..), wgpu::IndexFormat::Uint32);
        pass.set_vertex_buffer(0, self.entity_buffer.slice(..));
        let shade = Some((&self.entity_pipeline, hand_pipelines::Target::Frame));
        self.draw_hand_runs(pass, quads, (first * 4) as i32, shade);
    }

    /// `shade` is the pipeline the pass draws the hand with and what it draws into, where mods'
    /// pipelines may stand in for it (`shade_hand`); `None` draws all of it as the pass does.
    fn draw_hand_runs(
        &self,
        pass: &mut wgpu::RenderPass<'_>,
        quads: u32,
        first_vertex: i32,
        shade: Option<(&wgpu::RenderPipeline, hand_pipelines::Target)>,
    ) {
        let draw = |pass: &mut wgpu::RenderPass<'_>, range: std::ops::Range<u32>| {
            let first = first_vertex + (range.start * 4) as i32;
            let count = range.end - range.start;
            let Some((base, target)) = shade else {
                pass.draw_indexed(0..count * 6, first, 0..1);
                return;
            };
            self.hand_pipelines
                .draw(pass, base, target, first_vertex, range);
        };
        if self.entity_dynamic.hand_runs.is_empty() {
            pass.set_bind_group(0, &self.hand_group, &[]);
            draw(pass, 0..quads);
            return;
        }
        for (handle, range) in &self.entity_dynamic.hand_runs {
            let group = handle
                .and_then(|h| self.entity_dynamic.hand_group(h))
                .unwrap_or(&self.hand_group);
            pass.set_bind_group(0, group, &[]);
            draw(pass, range.clone());
        }
    }
    /// The shared atlas's LabPBR maps (`HudAtlas::material_maps`), uploaded for the shader packs
    /// loaded from now on; a map too large for this GPU is left out.
    pub fn set_shared_material_maps(&mut self, maps: &[Option<crate::paged_maps::PagedMap>; 2]) {
        let limit = self.device.limits().max_texture_dimension_2d;
        let sizes: Vec<String> = (maps.iter().zip(["normals", "specular"]))
            .filter_map(|(m, name)| {
                m.as_ref()
                    .map(|m| format!("{name} {}x{}", m.width, m.height))
            })
            .collect();
        if !sizes.is_empty() {
            let bytes: usize = maps.iter().flatten().map(|m| m.pixels.len()).sum();
            log::info!(
                "shared atlas LabPBR maps: {} ({:.1} MiB)",
                sizes.join(", "),
                bytes as f64 / f64::from(1 << 20)
            );
        }
        self.shared_material_maps = maps.each_ref().map(|map| {
            let map = map.as_ref().filter(|m| m.width.max(m.height) <= limit)?;
            Some(self.device.create_texture_with_data(
                &self.queue,
                &wgpu::TextureDescriptor {
                    label: Some("Shared atlas material map"),
                    size: wgpu::Extent3d {
                        width: map.width,
                        height: map.height,
                        depth_or_array_layers: 1,
                    },
                    mip_level_count: 1,
                    sample_count: 1,
                    dimension: wgpu::TextureDimension::D2,
                    format: wgpu::TextureFormat::Rgba8Unorm,
                    usage: wgpu::TextureUsages::TEXTURE_BINDING,
                    view_formats: &[],
                    texture_binding_view_dimension: None,
                },
                wgpu::util::TextureDataOrder::LayerMajor,
                &map.pixels,
            ))
        });
    }
    /// The pack's custom sky layer textures (`crate::custom_sky::load`).
    pub fn set_custom_sky(&mut self, pack: &dyn crate::custom_sky::SkyLayers) {
        self.custom_sky.set_pack(&self.device, &self.queue, pack);
    }
    /// The custom sky layers the next frame draws (`SkyLayers::draws`): the game refills it each
    /// frame, empty when the world's sky has none.
    pub fn custom_sky_draws(&mut self) -> &mut Vec<crate::custom_sky::Draw> {
        &mut self.custom_sky_draws
    }
    /// The resource packs' `core/rendertype_lines` (`HudAtlas::lines_shader`) for the block
    /// outline, or the built-in one.
    pub fn set_lines_shader(&mut self, program: Option<&crate::core_shader::CoreProgram>) {
        let format = self.output.frame.format;
        // A pack's GLSL writes vanilla's gamma: a frame of linear light keeps the built-in one.
        let program = program.filter(|_| !self.output.frame.linear_light);
        self.core_lines =
            program.and_then(|program| core_lines::CoreLines::new(&self.device, format, program));
    }
    /// The resource packs' sky disc, stars, and sunrise/sunset programs, or the built-in sky.
    pub fn set_sky_shaders(
        &mut self,
        disc: Option<&crate::core_shader::CoreProgram>,
        stars: Option<&crate::core_shader::CoreProgram>,
        sunrise: Option<&crate::core_shader::CoreProgram>,
    ) {
        // As `set_lines_shader`: not on a frame of linear light.
        let keep = !self.output.frame.linear_light;
        self.core_sky = core_sky::CoreSky::new(
            &self.device,
            self.output.frame.format,
            disc.filter(|_| keep),
            stars.filter(|_| keep),
            sunrise.filter(|_| keep),
        );
    }
    /// Pictures for the CPU path, used when no `core/lightmap` shader draws the texture.
    pub fn set_light_palettes(&mut self, palettes: Option<Arc<dyn crate::pack_hooks::Lightmaps>>) {
        self.light_palettes = palettes;
        self.lightmap_key = None;
    }
    /// The GPU this renderer draws on.
    pub fn gpu(&self) -> Gpu {
        Gpu {
            adapter: self.adapter.clone(),
            device: self.device.clone(),
            queue: self.queue.clone(),
        }
    }
    /// The streaks of `atlas`'s rain and snow sprites, which the renderer
    /// holds, so the classic weather pass can draw only those.
    pub fn set_weather_streaks(&mut self, atlas: &crate::hud::HudAtlas) {
        for (kind, name) in crate::weather::SPRITES.into_iter().enumerate() {
            let rect = (atlas.sprites.get(name)).map_or([0.0; 2], |r| [r.u0, r.v0]);
            let streaks = atlas.weather_streaks[kind].as_deref();
            self.weather.set_streaks(&self.queue, kind, rect, streaks);
        }
    }
    /// The resource packs' `core/position_tex_color` on the underwater overlay
    /// (`HudAtlas::water_shader`) over `misc/underwater` of `atlas`, or the native overlay.
    pub fn set_water_shader(
        &mut self,
        program: Option<&crate::core_shader::CoreProgram>,
        atlas: &crate::hud::HudAtlas,
    ) {
        let sprite = "misc/underwater";
        self.core_water = program
            .zip(self.hud.atlas_texture.as_ref())
            .zip(atlas.sprites.get(sprite))
            .and_then(|((program, source), &rect)| {
                core_water::CoreWater::new(
                    &self.device,
                    &self.queue,
                    self.output.frame.overlay_format,
                    program,
                    source,
                    rect,
                    atlas.flags.get(sprite).copied().unwrap_or_default(),
                )
            });
    }
    /// A resource pack's `core/lightmap` (`HudAtlas::lightmap_shader`), which draws the
    /// lightmap texture in place of the CPU-built table.
    pub fn set_lightmap_shader(&mut self, program: Option<&crate::core_shader::CoreProgram>) {
        self.pack_lightmap =
            program.and_then(|p| core_lightmap::PackLightmap::new(&self.device, p));
        // The next frame draws the lightmap again, whichever shader won.
        self.lightmap_uploaded = false;
        self.lightmap_key = None;
        self.lightmap_from_cpu = false;
    }
    /// Resource-pack `core/item` and `core/entity`, bound to this generation's material images.
    pub fn set_core_model_shaders(
        &mut self,
        atlas: &crate::hud::HudAtlas,
        item_sheets: [&std::collections::HashMap<String, crate::hud::Rect>; 2],
        gui_lights: [[glam::Vec3; 2]; 2],
    ) -> crate::hud::ItemSprites {
        self.core_models = self.hud.atlas_texture.as_ref().and_then(|source| {
            core_models::World::new(
                &self.device,
                &self.queue,
                self.output.frame.format,
                source,
                atlas,
                (&self.lightmap_view, &self.lightmap_sampler),
            )
        });
        let gui = self.hud.atlas_texture.as_ref().and_then(|source| {
            core_models::Gui::new(
                &self.device,
                &self.queue,
                self.output.frame.overlay_format,
                self.hud.pack_model_coverage(),
                source,
                atlas,
                item_sheets,
                gui_lights,
                (&self.lightmap_view, &self.lightmap_sampler),
            )
        });
        let Some((gui, sprites)) = gui else {
            self.hud.pack_item = None;
            return Default::default();
        };
        self.hud.pack_item = Some(gui);
        sprites
    }
    /// The `Radius` of the glowing outline's blur passes from the next frame on (vanilla's
    /// is 2).
    pub fn set_outline_radius(&mut self, radius: f32) {
        self.entity_outline.radius = radius;
    }
    /// LevelRenderer.submitBlockOutline: the buffer holds `edges` per stroke, the black
    /// secondary stroke first when high contrast is on.
    #[horizon_mod_api_macros::replaceable]
    fn draw_outline(&self, pass: &mut wgpu::RenderPass<'_>, edges: u32, high_contrast: bool) {
        pass.set_vertex_buffer(0, self.outline.slice(..));
        // Both strokes are LINES: a pack's rendertype_lines draws them.
        if let Some(lines) = &self.core_lines {
            if high_contrast {
                lines.draw(pass, true, 0..edges);
            }
            let first = if high_contrast { edges } else { 0 };
            lines.draw(pass, false, first..first + edges);
            pass.set_bind_group(0, &self.group, &[]);
            return;
        }
        if high_contrast {
            pass.set_pipeline(&self.lines_secondary);
            pass.draw(0..4, 0..edges);
        }
        pass.set_pipeline(&self.lines);
        let first = if high_contrast { edges } else { 0 };
        pass.draw(0..4, first..first + edges);
    }
    /// The terrain's `quads` quad indices: `None` when the device would not make the
    /// buffer, a lost or full one (#15464).
    fn quad_indices(device: &wgpu::Device, quads: u32) -> Option<wgpu::Buffer> {
        rt::query::quad_indices(device, quads)
    }
    /// Room in the indirect buffer for the arguments of `draws` draws, grown to the next power
    /// of two: `false` where video memory had none (#13624, warned of once as `kind`), the
    /// buffer left as it was.
    /// Takes the fields it changes rather than `self`, so a frame can grow the buffer while it
    /// still holds other fields of the renderer.
    fn grow_indirect(
        device: &wgpu::Device,
        indirect: &mut wgpu::Buffer,
        indirect_capacity: &mut u64,
        draws: usize,
        kind: frame_targets::Kind,
    ) -> bool {
        if draws as u64 <= *indirect_capacity {
            return true;
        }
        // A scaled screenshot's `made` checks nothing, and a buffer that failed would replace
        // this one: the shadow's draws stay in the flat list instead (`pack_shadow_indirect`).
        if matches!(kind, frame_targets::Kind::ShadowDraws) && frame_targets::screenshot_frame() {
            return false;
        }
        let capacity = (draws as u64).next_power_of_two();
        let made = frame_targets::made(device, kind, || {
            device.create_buffer(&wgpu::BufferDescriptor {
                label: Some("Section draws"),
                size: capacity * 20,
                usage: wgpu::BufferUsages::INDIRECT | wgpu::BufferUsages::COPY_DST,
                mapped_at_creation: false,
            })
        });
        let Some(buffer) = made else {
            return false;
        };
        *indirect_capacity = capacity;
        *indirect = buffer;
        true
    }

    /// A window frame was given up (#13624). Where video memory stays full, every frame would
    /// be: black frames, or the last one held, behind one warning. After `GIVEN_UP_LIMIT` in a
    /// row the game ends, as running out of memory did before.
    fn frame_given_up(&mut self) {
        self.static_entity_pool.clear();
        // A frame refused before the HUD is prepared would hold these through every retry.
        self.hud.release_item_pictures();
        // Its last frame may be this one, never shown, and its target one that failed to be made.
        self.motion_guide = None;
        self.world_post.drop_motion();
        self.given_up += 1;
        if self.given_up >= GIVEN_UP_LIMIT {
            panic!(
                "Horizon renderer: video memory is full: {GIVEN_UP_LIMIT} frames in a row could                  not be drawn (#13624)"
            );
        }
    }
    /// After a frame given up whose uploads never reached the GPU (#13624): what frames upload
    /// only when it changes is uploaded again.
    fn upload_again(&mut self) {
        self.world_primitives.pipelines.forget();
        // The kept terrain shadow was saved by commands that never ran.
        if let Some(native) = &mut self.external {
            native.forget_kept_shadow();
        }
        if let Some((_, Some(pack))) = &mut self.pack_post {
            external::ExternalPipeline::forget_kept_shadow(pack);
        }
        self.lightmap_uploaded = false;
        self.lightmap_key = None;
        self.lightmap_from_cpu = false;
        self.static_entity_catalog_revision = 0;
        for section in self.static_entity_sections.values_mut() {
            section.revision = 0;
            section.origin = None;
        }
        // The camera's transform was written by commands that never ran.
        self.static_entity_camera = None;
        if let Some(skulls) = &mut self.skull_draws {
            skulls.forget_uploads();
        }
        self.cloud_rebuild.forget();
        self.border_stale = true;
        self.animations.forget();
        self.material_animations.forget();
        self.animated_tick.forget();
        self.last_hud_animated_tick = None;
        self.hud.forget_pictures();
        // The given-up frame's commands never reached the GPU, so TAA history from it is
        // stale (including an external-upscaler handoff recorded into its encoder): the
        // next frame resets instead of sampling it.
        self.world_post.forget_history();
        if let Some(gpu) = &mut self.gpu_culling {
            gpu.forget();
        }
        if let Some(flat) = &mut self.flat {
            flat.forget_origins();
        }
        if let Some(vis) = &mut self.visbuf {
            vis.forget();
        }
        if let Some(mesh_terrain) = &mut self.mesh_terrain {
            mesh_terrain.forget_uploads();
        }
        // Its arena ranges' seen bits were to be cleared, as after `abandon_frame`.
        if let Some(quads) = &mut self.quad_cull {
            quads.remake();
        }
        if let Some(skin) = &mut self.entity_skin {
            skin.forget_uploads();
        }
        if let Some(rt) = &mut self.ray_scene {
            rt.forget(&self.device);
        }
        for section in self.sections.values_mut() {
            section.sort.forget();
        }
        for tile in self.lods.values_mut() {
            for mesh in tile.meshes_mut() {
                mesh.sort.forget();
            }
        }
    }
    /// The atlas patches of the frame the submit thread gave up (#13624), uploaded again.
    fn upload_handed_patches(&mut self) {
        if self.handed_patches.is_empty() {
            return;
        }
        let mut encoder = self
            .device
            .create_command_encoder(&wgpu::CommandEncoderDescriptor {
                label: Some("Horizon atlas patches"),
            });
        self.hud
            .upload_patches(&mut self.uploads, &mut encoder, &self.handed_patches);
        self.uploads.finish(&encoder);
        self.queue.submit([encoder.finish()]);
        self.handed_patches.clear();
    }
    /// The index buffer of `quads` quads, for a frame that grows one: `None` where there was no
    /// room for it (#13624).
    fn grown_quad_indices(
        device: &wgpu::Device,
        queue: &submit::Queue,
        quads: u32,
    ) -> Option<wgpu::Buffer> {
        frame_targets::made(device, frame_targets::Kind::Buffers, || {
            rt::query::written_quad_indices(device, queue, quads)
        })
    }
    fn offscreen_target(
        device: &wgpu::Device,
        config: &wgpu::SurfaceConfiguration,
    ) -> wgpu::Texture {
        device.create_texture(&wgpu::TextureDescriptor {
            label: Some("Offscreen frame"),
            size: wgpu::Extent3d {
                width: config.width,
                height: config.height,
                depth_or_array_layers: 1,
            },
            mip_level_count: 1,
            sample_count: 1,
            dimension: wgpu::TextureDimension::D2,
            format: config.format,
            usage: config.usage,
            view_formats: &config.view_formats,
            texture_binding_view_dimension: None,
        })
    }
    /// Hand the window surface over to the renderer that replaces this one on
    /// the same device (it takes `spare_surface`).
    #[horizon_mod_api_macros::replaceable]
    pub fn release_surface(&mut self) {
        self.finish_surface_work();
        // Room for the new one: what this one let go of, once the GPU is done with it.
        self.graveyard = Default::default();
        let _ = gpu_wait::wait(&self.device, None, None);
        *self
            .spare_surface
            .get_mut()
            .unwrap_or_else(std::sync::PoisonError::into_inner) =
            self.surface.take().and_then(|s| Arc::try_unwrap(s).ok());
    }

    fn finish_surface_work(&mut self) {
        self.frame_gen.stop();
        self.stop_display_reader();
        self.queue.wait();
    }

    /// Android destroys the native window after the suspend callback. Drop both
    /// surface slots and join any threads holding the old surface before returning.
    #[cfg(target_os = "android")]
    pub fn suspend_android_surface(&mut self) {
        self.finish_surface_work();
        let spare = self
            .spare_surface
            .get_mut()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        drop_android_surfaces(&mut self.surface, spare, || {
            gpu_wait::before_surface_change(&self.device);
        });
        self.suspended = true;
    }

    /// Winit's Android Window resolves its handle through the activity's current
    /// native window. Only the swapchain and size-dependent targets need updating.
    #[cfg(target_os = "android")]
    pub fn resume_android_surface(&mut self) -> Result<Arc<Window>> {
        let window = self.window.clone().ok_or("no Android window to resume")?;
        if self.device_lost() {
            // The caller can recover the device once the window is active again.
            return Ok(window);
        }
        if self.offscreen.is_none() {
            self.surface = Some(Arc::new(self.instance.create_surface(window.clone())?));
            // Even when the extent is unchanged, the new swapchain needs configuring.
            self.surface_unconfigured = true;
        }
        // An offscreen export keeps its own fixed extent (`resize` skips it).
        self.suspended = false;
        let size = window.inner_size();
        self.resize(size.width, size.height);
        if !self.suspended && !self.configure_failed {
            self.surface_unconfigured = false;
        }
        if self.surface.is_some() {
            self.surface_recreated();
        }
        Ok(window)
    }

    /// Reattach a window after surface loss or a failed renderer replacement.
    pub fn recreate_surface(&mut self) -> Result<()> {
        self.queue.wait();
        if self.offscreen.is_some() {
            return Ok(());
        }
        self.frame_gen.stop_to_configure();
        if self.frame_gen.surface_busy() {
            self.surface_unconfigured = true;
            return Ok(());
        }
        // The surface set aside for a replacement that failed, else a new one
        // (Wayland allows only one tearing-control object per window surface,
        // so the old one goes first).
        let spare = self
            .spare_surface
            .get_mut()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .take();
        self.stop_display_reader();
        gpu_wait::before_surface_change(&self.device);
        self.surface = None;
        let surface = match spare {
            Some(surface) => surface,
            None => self
                .instance
                .create_surface(self.window.clone().ok_or("missing surface window")?)?,
        };
        let configured = Self::configure(
            &self.device,
            &surface,
            &self.surface_config(),
            self.hdr.as_ref(),
            self.on_wayland(),
            &self.device_lost,
        );
        if let Err(e) = &configured {
            log::warn!(
                "Horizon renderer: the new window surface did not configure ({e}); retrying"
            );
            self.surface_unconfigured = true;
        } else {
            self.surface_configured();
        }
        self.surface = Some(Arc::new(surface));
        self.surface_recreated();
        Ok(())
    }
    /// The world's depth, which occlusion culling's test and post effects may read.
    fn depth(device: &wgpu::Device, config: &wgpu::SurfaceConfiguration) -> wgpu::TextureView {
        device
            .create_texture(&wgpu::TextureDescriptor {
                label: Some("Horizon depth"),
                size: wgpu::Extent3d {
                    width: config.width,
                    height: config.height,
                    depth_or_array_layers: 1,
                },
                mip_level_count: 1,
                sample_count: 1,
                dimension: wgpu::TextureDimension::D2,
                format: wgpu::TextureFormat::Depth32Float,
                // TEXTURE_BINDING: a post effect may read the depth buffer.
                // COPY_SRC: improved transparency and a native shader pack's
                // `opaque_depth` copy it.
                usage: wgpu::TextureUsages::RENDER_ATTACHMENT
                    | wgpu::TextureUsages::TEXTURE_BINDING
                    | wgpu::TextureUsages::COPY_SRC,
                view_formats: &[],
                texture_binding_view_dimension: None,
            })
            .create_view(&Default::default())
    }
    /// Makes the window's depth again at its size. The old one is let go first, occlusion
    /// culling's binding of it too, so the two are never held together. Without the room for it
    /// (#13624) there is none, and window frames are skipped until a try finds room.
    fn remake_depth(&mut self) -> bool {
        self.depth = None;
        if let Some(cull) = &mut self.cull {
            cull.forget_depth();
        }
        self.depth = frame_targets::made(&self.device, frame_targets::Kind::Depth, || {
            Self::depth(&self.device, &self.config)
        });
        self.depth.is_some()
    }
    /// VSync on presents with Fifo first, capped to the display's refresh
    /// rate in a window and in fullscreen alike; Horizon's present-mode
    /// setting applies only with VSync off (`window::chosen_present_mode`).
    pub fn set_present_mode(&mut self, vsync: bool, mode: crate::graphics::PresentMode) {
        use crate::graphics::PresentMode as P;
        use crate::window::{PresentMode, chosen_present_mode};
        let supported: Vec<PresentMode> = self
            .present_modes
            .iter()
            .filter_map(|m| match m {
                wgpu::PresentMode::Fifo => Some(PresentMode::Fifo),
                wgpu::PresentMode::Mailbox => Some(PresentMode::Mailbox),
                wgpu::PresentMode::Immediate => Some(PresentMode::Immediate),
                _ => None,
            })
            .collect();
        let setting = match mode {
            P::Auto => None,
            P::Fifo => Some(PresentMode::Fifo),
            P::Mailbox => Some(PresentMode::Mailbox),
            P::Immediate => Some(PresentMode::Immediate),
        };
        let mode = match chosen_present_mode(&supported, vsync, setting) {
            Some(PresentMode::Mailbox) => wgpu::PresentMode::Mailbox,
            Some(PresentMode::Immediate) => wgpu::PresentMode::Immediate,
            Some(PresentMode::Fifo) => wgpu::PresentMode::Fifo,
            // No known mode is offered (an offscreen renderer was given
            // none): keep the configured mode instead of forcing a Fifo
            // the surface may not offer (#21436).
            None => return,
        };
        if self.config.present_mode != mode {
            self.config.present_mode = mode;
            // With no surface yet the mode is kept in the config, so the
            // surface takes it when one is made, instead of dropping the
            // caller's choice until the settings next apply.
            if self.surface.is_some() {
                self.configure_surface();
            }
        }
    }
    /// Follows the window to `width` x `height`. A size the swapchain can't take
    /// ([`drawable_size`]) keeps the last one and draws nothing until the next.
    pub fn resize(&mut self, width: u32, height: u32) {
        if self.frame_export.is_some() {
            return;
        }
        let max = self.device.limits().max_texture_dimension_2d;
        self.suspended = !drawable_size(width, height, max);
        if self.surface_retry != SurfaceRetry::Idle && !self.surface_drawable() {
            self.surface_retry = SurfaceRetry::Idle;
        }
        if self.suspended {
            return;
        }
        if !resize_needs_reconfigure(
            [self.config.width, self.config.height],
            [width, height],
            self.surface_unconfigured || self.configure_failed,
            // A depth target that failed to allocate is retried too (frame export relies on it).
            (self.surface.is_some() || self.offscreen.is_some()) && self.depth.is_some(),
        ) {
            return;
        }
        self.config.width = width;
        self.config.height = height;
        if self.surface.is_some() {
            self.configure_surface();
        } else {
            self.offscreen = Some(Self::offscreen_target(&self.device, &self.config));
        }
        self.remake_depth();
        // Effects that had no room try again at the new size (#13624).
        self.frame_gen.no_room = false;
        self.frame_gen.mod_no_room = false;
        if let Some(oit) = &mut self.oit {
            oit.no_room = false;
        }
        if let Some(pipeline) = &mut self.external {
            pipeline.resize([width, height]);
        }
    }
    /// Whether sections are drawn as one index list per frame (`flat`).
    pub fn flat_draws(&self) -> bool {
        self.flat_on
    }
    /// Switches between flat and per-section draws, for A/B checks.
    pub fn set_flat_draws(&mut self, on: bool) -> Result<()> {
        if on && self.flat.is_none() {
            return Err("flat section draws are off on this device".into());
        }
        self.flat_on = on;
        Ok(())
    }
    /// Whether the running pack's passes read the blocks around the camera (`blocks = true`).
    pub fn reads_blocks(&self) -> bool {
        self.external.as_ref().is_some_and(|p| p.reads_blocks())
    }
    /// Each block state's texel of the blocks around the camera the running pack reads
    /// (`block_grid::word`).
    pub fn set_block_words(&mut self, words: block_grid::Words) {
        if let Some(pipeline) = &mut self.external {
            pipeline.set_block_words(words);
        }
    }
    /// The world's blocks around the player's `camera` this frame, for a pack that reads them,
    /// with their revision (blocks, loaded chunks).
    pub fn feed_blocks(
        &mut self,
        camera: DVec3,
        chunks: &crate::chunk_map::ChunkMap,
        revision: (u64, u64),
    ) {
        if let Some(pipeline) = self.external.as_mut().filter(|p| p.reads_blocks()) {
            pipeline.feed_blocks(&self.queue, camera, chunks, revision);
        }
    }
    /// Whether one of Horizon's own packs reads the water mirror, which needs the frame's
    /// `water_plane`.
    pub fn wants_water_plane(&self) -> bool {
        self.executor.is_some_and(|c| c.reflection)
    }
    /// Whether solid quads facing away from the eye are left out.
    pub fn section_sides(&self) -> bool {
        self.sides_on
    }
    /// Switches leaving out solid quads facing away, for A/B checks.
    pub fn set_section_sides(&mut self, on: bool) {
        self.sides_on = on;
    }
    /// Whether solid sections are occlusion culled (`cull`).
    pub fn section_cull(&self) -> bool {
        self.cull_on
    }
    /// Switches occlusion culling, for A/B checks.
    pub fn set_section_cull(&mut self, on: bool) -> Result<()> {
        if on && self.cull.is_none() {
            return Err("occlusion culling is off on this device".into());
        }
        self.cull_on = on;
        Ok(())
    }
    /// Of the boxes occlusion culling's last test read back drew, how many
    /// it did not see and how many it drew, and the share of solid indices
    /// it hid.
    pub fn culled_sections(&self) -> Option<([usize; 2], f32)> {
        if self.gpu_frame {
            // GPU culling's own test, on Vulkan.
            let gpu = self.gpu_culling.as_ref().filter(|_| self.cull_on);
            return gpu.and_then(|g| g.hidden());
        }
        self.cull
            .as_ref()
            .filter(|_| self.cull_on)
            .map(|c| c.hidden)
    }
    /// Whether the near solid sections are culled and drawn on the GPU where
    /// frames allow it (`gpu_culling`).
    pub fn gpu_culling(&self) -> bool {
        self.gpu_culling.is_some()
    }
    /// Whether the last frame GPU culling drew ran its occlusion test.
    pub fn gpu_occluding(&self) -> bool {
        self.gpu_frame && self.gpu_culling.as_ref().is_some_and(|g| g.occluding())
    }
    /// Whether the last frame drew them so.
    pub fn gpu_frame(&self) -> bool {
        self.gpu_frame
    }
    /// Last frame usable by Auto: eligible CPU baseline or completed GPU pass.
    pub fn gpu_culling_sample(&self) -> Option<bool> {
        (self.gpu_baseline || self.gpu_frame).then_some(self.gpu_frame)
    }
    /// Of the sections GPU culling keeps records of, those it leaves to the CPU
    /// while they fade (`SectionGpu::gpu_fading`); `None` while it is off.
    pub fn gpu_fading(&self) -> Option<u32> {
        self.gpu_culling.as_ref().map(|g| g.records.fading())
    }
    /// Switches GPU culling: the GPU Culling setting sets it (`apply_ui_settings`, after
    /// every settings change and every new renderer), and so does the control word. It
    /// turns on only where it is offered (`gpu_culling_offer`); unchanged, it does nothing.
    /// Its pass, its records of the resident sections and their flags while they
    /// fade are made when it is switched on (the next world frame decides the
    /// flags, `mark_fades`) and dropped when it is switched off, with the walk
    /// marks the flags gave: nothing is kept for it while it is off but the
    /// sections' other walk marks (`SectionGpu::listed`) and the cave-culling
    /// graph's bits (`occlusion::Reach`), which are the same either way.
    pub fn set_gpu_culling(&mut self, on: bool) -> Result<()> {
        if !on {
            if self.gpu_culling.take().is_some() {
                forget_records(&mut self.sections, self.layout.sections());
            }
            self.gpu_frame = false;
            return Ok(());
        }
        if self.gpu_culling.is_some() {
            return Ok(());
        }
        if let Some(why) = self.gpu_culling_offer.reason() {
            return Err(why.into());
        }
        let gpu = match self.cull.as_ref().and_then(|c| c.hiz_read_layout()) {
            Some(hiz_layout) => gpu_culling::GpuCulling::new_hiz(&self.device, hiz_layout),
            None => {
                let test = self
                    .cull
                    .as_ref()
                    .filter(|c| c.early())
                    .map(|_| self.output.frame.format);
                gpu_culling::GpuCulling::new(&self.device, test)
            }
        };
        let Some(mut gpu) = gpu else {
            // Not offered from now on: its switch greys out.
            self.offer_gpu_culling(crate::graphics::GpuCullingOffer::Unsupported);
            return Err("GPU culling could not be set up on this device".into());
        };
        let sections = self.layout.sections();
        for (key, s, bounds) in self.sections.iter_mut() {
            if s.gpu_recorded(key, sections) {
                s.gpu_id = Some(gpu.records.insert(s.record(key, bounds)));
            }
        }
        self.gpu_culling = Some(gpu);
        #[cfg(debug_assertions)]
        {
            self.gpu_checks = 0;
        }
        Ok(())
    }
    /// GPU culling offered or not from now on, here and in the settings' switch.
    fn offer_gpu_culling(&mut self, offer: crate::graphics::GpuCullingOffer) {
        self.gpu_culling_offer = offer;
        crate::graphics::offer_gpu_culling(offer);
    }
    /// Whether GPU culling is offered here, and why not (the status's `gpu_culling_offer`).
    pub fn gpu_culling_offer(&self) -> crate::graphics::GpuCullingOffer {
        self.gpu_culling_offer
    }
    /// Debug builds: GPU culling's records are the sections' as they are now,
    /// compaction's moves included: each section it keeps a record of
    /// (`SectionGpu::gpu_recorded`) has its own, no record is left without its
    /// section, and each page they count is the arena's. A record left behind
    /// would draw another section's quads, or from a freed page. And each
    /// section's walk mark is `SectionGpu::listed`: one unmarked that should be
    /// would leave its translucent quads, or all of it, undrawn. And the bits
    /// the pass copies of the cave-culling graph are its cells'
    /// (`occlusion::Reach`): one off would hide a section the walk shows. And,
    /// at `f.now`, a recorded section draws faded only while it is flagged
    /// (`SectionGpu::gpu_fading`, its record's `FADING`), and an end is waited
    /// for while it is unless it leaves or is held: one the pass drew whole
    /// would pop in, one flagged for good would cost the CPU its draws.
    #[cfg(debug_assertions)]
    fn check_gpu_records(&self, f: FadeInputs<'_>) {
        let Some(gpu) = &self.gpu_culling else {
            return;
        };
        assert!(
            self.occlusion.reach_is_exact(),
            "the reach bits are the graph's cells"
        );
        let (records, sections) = (&gpu.records, self.layout.sections());
        let pending: crate::fast_hash::FxHashSet<SectionKey> = gpu.fades.pending().collect();
        let mut pages = vec![0; records.page_sections().len()];
        let (mut live, mut flagged) = (0, 0);
        for (key, s, bounds) in self.sections.iter() {
            let recorded = s.gpu_recorded(key, sections);
            assert_eq!(s.gpu_id.is_some(), recorded, "{key:?}: a record");
            let marked = self.sections.is_marked(key);
            assert_eq!(marked, s.listed(key, sections), "{key:?}: its walk mark");
            assert!(
                !s.gpu_fading || s.gpu_id.is_some(),
                "{key:?}: flagged without a record"
            );
            assert!(
                s.gpu_id.is_none() || s.gpu_fading || !s.drawn_faded(key, f),
                "{key:?}: GPU culling draws it whole while it fades"
            );
            assert!(
                !s.gpu_fading || s.fade_end(key, f).is_none() || pending.contains(&key),
                "{key:?}: flagged, with no end waited for"
            );
            if let Some(id) = s.gpu_id {
                let record = s.record(key, bounds);
                assert_eq!(records.at(id), Some(&record), "{key:?}: its record {id}");
                pages[s.page as usize] += 1;
                live += 1;
                flagged += u32::from(s.gpu_fading);
            }
        }
        assert_eq!(records.live(), live, "records of sections gone");
        assert_eq!(records.fading(), flagged, "flagged records");
        assert_eq!(records.page_sections(), pages, "records per page");
        for (page, &n) in pages.iter().enumerate() {
            assert!(
                n == 0 || self.arena.has_page(page as u32),
                "records on freed page {page}"
            );
        }
    }
    pub fn section_count(&self) -> usize {
        self.sections.len()
    }
    /// Whether the running native pack gives any block a `[[lights]]` colour.
    pub fn has_light_colors(&self) -> bool {
        self.pack_metadata
            .as_ref()
            .is_some_and(|pack| !pack.light_colors.is_empty())
    }
    /// The running native pack's `[[lights]]` colour of the block `name`.
    pub fn light_color(&self, name: &str) -> Option<[f32; 3]> {
        let pack = self.pack_metadata.as_ref()?;
        horizon_shader_api::manifest::light_color(&pack.light_colors, name)
    }
    /// The running native pack's `[[particle_lights]]`.
    pub fn particle_lights(&self) -> Option<&[horizon_shader_api::manifest::ParticleLight]> {
        (self.pack_metadata.as_ref()).map(|n| n.particle_lights.as_slice())
    }
    /// The running native pack's `frame.biome_key` for the biome `name`: the first
    /// `[[biomes]]` entry naming it, or 0 when none does or no pack runs.
    pub fn biome_key(&mut self, name: Option<&str>) -> u32 {
        self.pack_metadata
            .as_mut()
            .map_or(0, |pack| pack.biome_key(name))
    }
    /// Whether one of Horizon's own packs with `[shadow]` draws, whose shadow pass takes the
    /// frame's `shadow_only` quads.
    pub fn native_shadow(&self) -> bool {
        self.executor.is_some_and(|c| c.shadow)
    }
    /// Whether the running Horizon pack's shadow map takes the entities
    /// (`[shadow] entities_option`), in place of their round shadows.
    pub fn native_entity_shadow(&self) -> bool {
        self.executor.is_some_and(|c| c.entity_shadow)
    }
    /// What a shader pack's shadow pass draws of the entities this frame: (entities or block
    /// entities other than the player, so those Horizon's culling hides from the camera are
    /// kept for it; the local player, so its model is built in first person too). (false,
    /// false) without a pack or its shadow pass.
    pub fn pack_shadow_casters(&self) -> (bool, bool) {
        let Some((_, Some(post))) = &self.pack_post else {
            return (false, false);
        };
        let c = post.shadow_casters();
        ((c.entities && !c.only_player) || c.blocks, c.entities)
    }

    /// A standard pack replaces mobs' vanilla blob shadows only when its compiled
    /// shadow path actually draws entities other than the player.
    pub fn pack_entity_shadows(&self) -> bool {
        self.pack_post
            .as_ref()
            .and_then(|(_, post)| post.as_ref())
            .is_some_and(|post| {
                let casters = post.shadow_casters();
                casters.entities && !casters.only_player
            })
    }

    /// Horizon's resolution scale (world pixels per window pixel) and FXAA.
    /// Configures `surface` and, while HDR output is on, sends its HDR metadata
    /// again: a new swapchain starts without it. Errs when `surface` was left
    /// unconfigured (a validation error, or a lost device, which wgpu reports
    /// to no error scope).
    fn configure(
        device: &wgpu::Device,
        surface: &wgpu::Surface<'_>,
        config: &wgpu::SurfaceConfiguration,
        hdr: Option<&hdr::Hdr>,
        direct_scanout: bool,
        device_lost: &std::sync::atomic::AtomicBool,
    ) -> std::result::Result<(), String> {
        // Every configuration goes through here, so the frames ahead always follow the mode
        // (and the compositor, #23086): the first setup, a resize or HDR switch, and the
        // retry after a refusal or a lost device all configure the same way.
        let config = &wgpu::SurfaceConfiguration {
            desired_maximum_frame_latency: output_apply::frame_latency(
                config.present_mode,
                direct_scanout,
            ),
            ..config.clone()
        };
        // A lost device never configures it (wgpu errs before its own wait).
        if !device_lost.load(std::sync::atomic::Ordering::Relaxed) {
            gpu_wait::before_surface_change(device);
        }
        let validation = device.push_error_scope(wgpu::ErrorFilter::Validation);
        let memory = device.push_error_scope(wgpu::ErrorFilter::OutOfMemory);
        {
            let _queries = output_apply::SURFACE_QUERY
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner);
            surface.configure(device, config);
        }
        let memory = pollster::block_on(memory.pop());
        if let Some(e) = memory.or(pollster::block_on(validation.pop())) {
            return Err(e.to_string());
        }
        if device_lost.load(std::sync::atomic::Ordering::Relaxed) {
            return Err("the graphics device was lost".into());
        }
        if let Some(hdr) = hdr {
            let (peak, black) = hdr.metadata();
            horizon_hdr::set_metadata(device, surface, peak, black);
        }
        surface_setup::log_configured(config, None);
        Ok(())
    }
    /// Startup must reject a failed resize or VSync change too: DXGI can
    /// lose the swapchain even after the initial setup succeeded (#31915).
    pub fn surface_needs_configure(&self) -> bool {
        self.surface_unconfigured || self.configure_failed
    }

    fn surface_drawable(&self) -> bool {
        !self.suspended
            && self.window.as_ref().is_some_and(|window| {
                let size = window.inner_size();
                size.width > 0 && size.height > 0 && window.is_minimized() != Some(true)
            })
    }

    fn surface_configured(&mut self) {
        self.surface_unconfigured = false;
        if cfg!(windows) {
            self.configure_failed = false;
            self.surface_retry = SurfaceRetry::Idle;
        }
    }

    pub fn surface_recovery_failed(&self) -> bool {
        self.surface_retry == SurfaceRetry::Failed
    }

    /// Reconfigure the existing window surface. DXGI can lose the swapchain
    /// on failure, so Windows must retry before acquiring another frame.
    fn configure_surface(&mut self) {
        self.frame_gen.stop_to_configure();
        if self.frame_gen.surface_busy() {
            self.surface_unconfigured = true;
            return;
        }
        // The submit thread may still present to the old swapchain.
        self.queue.wait();
        let Some(surface) = &self.surface else {
            return;
        };
        let configured = Self::configure(
            &self.device,
            surface,
            &self.surface_config(),
            self.hdr.as_ref(),
            self.on_wayland(),
            &self.device_lost,
        );
        self.configure_failed = configured.is_err();
        if let Err(e) = configured {
            log::warn!("Horizon renderer: the window surface did not configure ({e})");
            self.frame_gen.refused = true;
            self.surface_refused();
        } else if cfg!(windows) {
            self.surface_configured();
        }
    }
    /// HDR calibration's test picture (`crate::hdr_calibration`) while it runs, else None.
    pub fn set_hdr_calibration(&mut self, calibration: Option<HdrCalibration>) {
        let Some(hdr) = &mut self.hdr else {
            return;
        };
        if hdr.calibration == calibration {
            return;
        }
        let declared = hdr.declared_peak();
        hdr.calibration = calibration;
        if hdr.declared_peak() != declared {
            self.send_hdr_metadata();
        }
    }
    fn send_hdr_metadata(&self) {
        if let (Some(surface), Some(hdr)) = (&self.surface, &self.hdr) {
            let (peak, black) = hdr.metadata();
            horizon_hdr::set_metadata(&self.device, surface, peak, black);
        }
    }
    /// This renderer's output as applied, with what its destination offers and reports.
    pub fn output(&self) -> output::EffectiveOutput {
        output::EffectiveOutput {
            cacheable_shadows: self.executor.is_some_and(|c| c.shadow_keepable)
                || self
                    .pack_post
                    .as_ref()
                    .and_then(|(_, post)| post.as_ref())
                    .is_some_and(pack_post::PackPost::can_cache_shadows),
            // A chain resolve copies TAA history without the sharpening pass.
            pack_sharpens: self
                .executor
                .is_some_and(|c| c.engine_resolve && c.engine_upscale),
            no_gpu_timer: self.gpu_timer.is_none(),
            no_anisotropy: !self.anisotropic_filtering,
            msaa: self.msaa_offered(),
            api: self.active_backend(),
            ..self.output_with_rays()
        }
    }
    /// What this renderer's display last reported: a renderer made again for the window
    /// starts from it (`Renderer::new`'s `display`).
    pub fn display_reading(&self) -> output::DisplayReading {
        self.reading
    }
    /// The selectable GPU graphics API this renderer is currently running on, if any.
    /// Software adapters (`Cpu`) return `None` so recovery does not treat WARP/llvmpipe as a GPU match.
    pub fn graphics_api(&self) -> Option<GraphicsApi> {
        if self.info.device_type == wgpu::DeviceType::Cpu {
            return None;
        }
        self.active_backend()
    }
    /// The API displayed in settings, including a software adapter's backend.
    pub fn active_backend(&self) -> Option<GraphicsApi> {
        match self.info.backend {
            wgpu::Backend::Vulkan => Some(GraphicsApi::Vulkan),
            wgpu::Backend::Dx12 => Some(GraphicsApi::Dx12),
            wgpu::Backend::Gl => Some(GraphicsApi::OpenGl),
            _ => None,
        }
    }
    /// Whether this renderer draws with `api`, on a GPU or in software.
    pub fn runs_api(&self, api: GraphicsApi) -> bool {
        matches!(
            (api, self.info.backend),
            (GraphicsApi::Vulkan, wgpu::Backend::Vulkan)
                | (GraphicsApi::Dx12, wgpu::Backend::Dx12)
                | (GraphicsApi::OpenGl, wgpu::Backend::Gl)
        )
    }
    /// Whether HDR output is on: the setting, where the display offers it.
    pub fn hdr_on(&self) -> bool {
        self.output.hdr_on()
    }
    /// The F3 screen's HDR line while the setting is on: the swapchain HDR presents to with
    /// its paper white and peak, or that the surface offers none.
    pub fn hdr_line(&self) -> String {
        match &self.hdr {
            Some(hdr) => format!(
                "HDR: {}, {}/{} nits",
                hdr.output.name(),
                hdr.paper_white.round(),
                hdr.peak.round()
            ),
            None => "HDR: not offered by this display".into(),
        }
    }
    /// Whether the Look setting is Horizon's (`Hdr::look`).
    pub fn set_hdr_lighting(&mut self, on: bool) {
        self.hdr_lighting_setting = on;
        if let Some(hdr) = &mut self.hdr {
            hdr.look = on;
        }
    }
    /// Applies the player's `rayTracing` setting (`Graphics::ray_tracing`), dropping or building
    /// `RayScene` immediately when the device supports hardware ray queries.
    pub fn set_ray_tracing(&mut self, mode: crate::graphics::RayTracingMode) {
        if self.ray_tracing_mode == mode {
            return;
        }
        self.ray_tracing_mode = mode;
        let traces = self.executor.is_some_and(|c| c.ray_scene);
        let had = self.ray_scene.is_some();
        rt::scene::follow(
            &mut self.ray_scene,
            &self.device,
            rt::query::wanted(rt::query::switch_with(mode), traces),
        );
        // The pack's trace groups hold the dropped scene's buffers: they go with it, so a later
        // scene, whose generations start over, never draws with them.
        if had
            && self.ray_scene.is_none()
            && let Some(native) = &mut self.external
        {
            native.bind_scene(&self.device, None, glam::DVec3::ZERO);
        }
    }
    /// Measures which pixels of each block sprite may shine (`hdr_stats`), at the current
    /// masks. Only with HDR output on: nothing else reads them.
    pub fn measure_emission(&mut self) {
        if let Some(hdr) = &self.hdr {
            // The thresholds pass binds the first arrays only; past them the texels stay 0
            // and every pixel of a light source may shine, as with HDR off.
            let views = sprite_views(
                &self.sprite_textures,
                &self.sprite_unused,
                None,
                self.sprite_arrays,
            );
            let first = &views[..SPRITE_ARRAYS as usize];
            self.emission_stats
                .measure(&self.device, &self.queue, first, hdr.masks);
        }
    }
    /// The share of real frames frame generation shows a made frame before (1 while it
    /// keeps up), `None` while it isn't running.
    /// The posed models' store size (`SkinFrame::base`), with entity skinning.
    pub fn skinned_models(&self) -> Option<u32> {
        self.entity_skin
            .as_ref()
            .map(entity_skin::EntitySkin::stored)
    }

    /// Whether ordinary entity models may be posed on the GPU (`Frame::skin`, `entity_skin::poses`).
    /// Not while the ray scene has the entity layer (`traces_entities`): its BLAS is built from
    /// the CPU-posed vertices.
    pub fn skins_entities(&self) -> bool {
        self.entity_skin.is_some()
            // The ray scene's entity BLAS is built from the CPU-posed vertices.
            && !self.traces_entities()
            // So is the motion guide's entities' motion (#16011, until it matches posed ones).
            && !self.draws_motion_guide()
            && entity_skin::poses(
                self.frame_gen.on,
                (self.pack_post.as_ref())
                    .map(|(_, p)| p.as_ref().is_some_and(|p| p.skins_entities())),
                self.executor.is_some(),
                || native_render::needs().entity_spans,
            )
    }

    /// Whether this frame's particle quads may come as records (`stage_particle_quads`) instead
    /// of vertices in `Frame::entities`: unless `HORIZON_PARTICLES_GPU=0`, where nothing reads the stream
    /// they then stay out of. A shader pack's `gbuffers_particles` and `gbuffers_textured` draw
    /// its PARTICLES runs (and Horizon's own packs their entity stages), frame generation follows
    /// its motion, the ray scene's entity layer is built from its vertices, and a mod may read
    /// its spans or `world_drawn`'s entities: each keeps the vertices.
    pub fn expands_particles(&self) -> bool {
        particle_expand::wanted()
            && self.pack_post.as_ref().is_none_or(|p| p.1.is_none())
            && self.executor.is_none()
            && !self.frame_gen.on
            && !self.traces_entities()
            && !native_render::needs().entity_spans
            && !native_render::world_drawn_hooked()
    }

    /// This frame's particle quads as records (`ParticleEngine::render_quads_in_view`), for
    /// `render` to put where their `cut` says in the entity stream. They are swapped for the
    /// renderer's last ones, handed back empty.
    pub fn stage_particle_quads(&mut self, quads: &mut ParticleQuads) {
        std::mem::swap(&mut self.particle_quads, quads);
        quads.clear();
    }

    /// Whether the motion guide is drawn: for a `[motion]` pack's post passes, or for an
    /// upscaler (`Post::upscaler_wants_motion`) or a mod's frame generator that reads
    /// per-pixel motion.
    fn draws_motion_guide(&self) -> bool {
        self.executor.is_some_and(|c| c.motion)
            || self.world_post.upscaler_wants_motion()
            || self.frame_gen.by_mod()
    }

    /// Whether the layers tagged `OIT_ENTITY` (the eyes render type's, horse
    /// markings, a slime's outer cube) may be posed on the GPU too
    /// (`mobs::skin::SkinModels::tagged`): only with improved transparency off,
    /// where they are ordinary entity quads. On, `EntityBatch` sorts them into
    /// its stages by the CPU vertices' `OIT_ENTITY` tag.
    pub fn skins_tagged(&self) -> bool {
        self.skins_entities() && !self.improved_transparency && self.pack_post.is_none()
    }

    /// Standalone cutouts draw outside the atlas runs. Keep all readers of
    /// the ordinary vertex stream and the shader packs' entity IDs intact.
    pub fn skins_cutouts(&self) -> bool {
        self.skins_tagged()
            && self.executor.is_none()
            && self.core_models.is_none()
            // entity_vertex multiplies alpha by the lightmap. Only the CPU
            // table guarantees that a covered texel stays opaque.
            && (self.fullbright || self.pack_lightmap.is_none())
            && !native_render::needs().entity_spans
            && !native_render::world_drawn_hooked()
    }

    /// The made frames for each real one while frame generation runs, and whether a mod makes
    /// them.
    pub fn frame_generation_share(&self) -> Option<(f32, bool)> {
        self.frame_gen
            .made_share
            .map(|share| (share, self.frame_gen.by_mod()))
    }
    /// Frame generation on or off (FSR 3.1's frame interpolation).
    pub fn set_frame_generation(&mut self, on: bool) {
        if !on {
            self.frame_gen.stop();
        }
        self.frame_gen.on = on;
    }
    /// `upscale`: output pixels per rendered pixel, for TAA to rebuild (1: native).
    /// `sharpness`: how much TAA's upscaled picture is sharpened, 0..=1.
    pub fn set_world_post(
        &mut self,
        scale: f32,
        antialias: bool,
        taa: bool,
        upscale: f32,
        sharpness: f32,
    ) {
        self.world_post.set_sharpness(&self.device, sharpness);
        let taa = taa && self.world_post.supports_taa();
        self.world_post.scale = scale.clamp(0.25, 2.0);
        self.world_post.antialias = antialias && !taa;
        self.world_post.taa = taa;
        self.world_post.upscale = if taa { upscale.clamp(1.0, 4.0) } else { 1.0 };
    }
    /// The Texture Filtering and Max Anisotropy options (`filtering`: 0 none, 1 RGSS, 2
    /// anisotropic; `bit`: `maxAnisotropyBit`). All take LevelRenderer's chunk layer sampler
    /// (linear, clamped, `bit` anisotropy when anisotropic) and terrain.wgsl's sampleNearest,
    /// or sampleRGSS for RGSS. A classic pack's block atlas takes the anisotropy too (#23294):
    /// its sampler follows the change, and the pack reloads when its stitched atlas's padding
    /// for the anisotropy changes.
    pub fn set_texture_filtering(&mut self, filtering: i32, bit: i32) {
        let filtering = filtering.clamp(0, 2) as u32;
        let anisotropy = if filtering == 2 {
            sampler_anisotropy(bit)
        } else {
            1
        };
        if filtering == self.texture_filtering && anisotropy == self.max_anisotropy {
            return;
        }
        let (old_filtering, old_anisotropy) = (self.texture_filtering, self.max_anisotropy);
        self.texture_filtering = filtering;
        self.max_anisotropy = anisotropy;
        self.sprite_sampler = self
            .device
            .create_sampler(&sprite_sampler_descriptor(anisotropy));
        self.rebuild_terrain_group();
        if anisotropy != old_anisotropy {
            self.update_pack_texture_filtering(old_filtering, old_anisotropy);
        }
    }
    /// A classic pack samples its block atlas with the player's anisotropy and its atlas was
    /// stitched with an anisotropy padding: update the running pack's sampler where the atlas
    /// layout stays, and unload it where the atlas must be stitched again (#23294).
    fn update_pack_texture_filtering(&mut self, old_filtering: u32, old_anisotropy: u16) {
        let padding_moves = pack_atlas_padding_changes(
            old_filtering,
            old_anisotropy,
            self.texture_filtering,
            self.max_anisotropy,
        );
        // Only a changed stitched layout makes the atlas on hand wrong: a pack still building
        // gets the current sampler when it is installed (`install_shader_pack`), and a running
        // pack's sampler is updated below, so only a padding move needs the pack reloaded.
        let reload = padding_moves
            && (self.pack_loading.is_some()
                || self.pack_post.as_ref().is_some_and(|p| p.1.is_some()));
        if reload {
            self.unload_classic_shader_pack();
        } else if let Some((_, Some(post))) = &mut self.pack_post {
            post.set_texture_filtering(&self.device, self.texture_filtering, self.max_anisotropy);
        }
    }
    fn rebuild_terrain_group(&mut self) {
        self.sprite_views = sprite_views(
            &self.sprite_textures,
            &self.sprite_unused,
            Some(self.mipmaps + 1),
            self.sprite_arrays,
        );
        self.sprite_views_generation = self.sprite_views_generation.wrapping_add(1);
        self.group = terrain_group(
            &self.device,
            "Horizon terrain resources",
            &self.terrain_layout,
            &self.globals,
            &self.sprite_views,
            &self.sprite_sampler,
            &self.lightmap_view,
            &self.lightmap_sampler,
            &self.emission_stats.view,
        );
        self.fluid_group = terrain_group(
            &self.device,
            "Still fluid resources",
            &self.terrain_layout,
            &self.globals,
            &self.sprite_views,
            &self.fluid_sampler,
            &self.lightmap_view,
            &self.lightmap_sampler,
            &self.emission_stats.view,
        );
        self.terrain_model_group = terrain_group(
            &self.device,
            "Native terrain model resources",
            &self.terrain_layout,
            &self.globals,
            &self.sprite_views,
            &self.terrain_model_sampler,
            &self.lightmap_view,
            &self.lightmap_sampler,
            &self.emission_stats.view,
        );
    }
    /// Block sprite layers per array on this device: a sprite's array is its layer over it, its
    /// layer in that array the rest (`block_sprites::Lookup`).
    pub fn sprite_split(&self) -> u32 {
        self.sprite_split
    }
    /// The Mipmap Levels option: block textures sample at most `levels`
    /// reduced copies (0: none).
    pub fn set_mipmap_levels(&mut self, levels: u32) {
        self.mipmap_option = levels;
        let levels = crate::sprites::sprite_mipmap_limit(
            levels,
            self.sprite_textures[0].width(),
            self.sprite_minimum_size,
            self.mip_levels,
        );
        if levels == self.mipmaps {
            return;
        }
        self.mipmaps = levels;
        self.rebuild_terrain_group();
    }
    /// The views `render` draws `frame` from.
    pub fn views(&self, frame: &Frame) -> ViewSet {
        ViewSet::single(self.screen_view(
            frame.fov_degrees,
            frame.yaw,
            frame.pitch,
            frame.depth_far,
        ))
    }
    /// The section columns meshed around the camera of the last world draw, and whether one
    /// of their sections was in its view (`DebugEntryChunkSectionStatus`).
    pub fn section_columns(&self) -> Option<SectionColumns> {
        let (camera, radius, view) = &self.section_view?;
        let column = |k: &SectionKey| (k.0, k.2);
        let mut meshed: crate::fast_hash::FxHashMap<(i32, i32), bool> = self
            .sections
            .iter()
            .map(|(key, ..)| (column(&key), false))
            .collect();
        let mut visible = Vec::new();
        let reachable = self.occlusion.reach().is_some();
        self.sections.visible(
            *camera,
            *radius,
            view,
            |k| !reachable || self.occlusion.contains(k),
            |_, _| false,
            &mut visible,
        );
        meshed.extend(visible.iter().map(|v| (column(&v.key), true)));
        Some(SectionColumns {
            center: (
                (camera.x.floor() as i32) >> 4,
                (camera.z.floor() as i32) >> 4,
            ),
            radius: *radius,
            meshed,
        })
    }
    /// The frusta `render` will cull with from `camera`, for culling geometry built before the
    /// frame (entities, block entities) the same way: the camera's and this frame's world
    /// views', which it asks the mods for (once a frame, `view_sections`).
    pub fn camera_frustum(
        &mut self,
        camera: DVec3,
        fov_degrees: f32,
        yaw: f32,
        pitch: f32,
        bob: Mat4,
        depth_far: f32,
    ) -> JoinedFrusta {
        let views = ViewSet::single(self.screen_view(fov_degrees, yaw, pitch, depth_far));
        let planes = frustum(views.cull().view_proj(bob));
        let camera_view = Frustum::new(planes).warped(self.world_warp);
        self.ask_world_views(camera, depth_far, camera_view)
    }
    /// This frame's world warp (`Frame::world_warp`), set before the culls made outside its
    /// draw (`camera_frustum`, `camera_frustum_with_jitter`) so they bend each box as the draw
    /// will; the draw sets it again from its frame.
    pub fn set_world_warp(&mut self, warp: Option<WorldWarp>) {
        self.world_warp = warp.filter(WorldWarp::is_valid);
    }
    /// A conservative view for geometry built before TAA chooses this frame's
    /// jitter. Cover a whole rendered pixel on each side, at the configured
    /// resolution scale/upscale, rather than borrowing the previous frame's size.
    /// With `camera_frustum`'s world views.
    pub fn camera_frustum_with_jitter(
        &self,
        fov_degrees: f32,
        yaw: f32,
        pitch: f32,
        bob: Mat4,
        depth_far: f32,
    ) -> JoinedFrusta {
        let views = ViewSet::single(self.screen_view(fov_degrees, yaw, pitch, depth_far));
        let size = self
            .world_post
            .taa_render_size([self.config.width, self.config.height]);
        self.asked_world_views(
            taa_frustum(views.cull().view_proj(bob), size).warped(self.world_warp),
        )
    }
    fn screen_view(&self, fov_degrees: f32, yaw: f32, pitch: f32, far: f32) -> View {
        let aspect = self.config.width as f32 / self.config.height.max(1) as f32;
        View::screen(yaw, pitch, fov_degrees, aspect, far)
    }
    /// Select this frame's light sources once, before filling the 16×16 table.
    fn cpu_lightmap_pixels(
        palettes: Option<&dyn crate::pack_hooks::Lightmaps>,
        sky: &Sky,
        darkness: f32,
        gamma: f32,
        night_vision: f32,
        flicker: f32,
        boss_darken: f32,
    ) -> [u8; 16 * 16 * 4] {
        if let Some(rows) = palettes.and_then(|p| p.columns(sky, flicker, night_vision > 0.0)) {
            lightmap_table(darkness, gamma, boss_darken, |s, b| {
                (Vec3::from(rows[s]) + Vec3::from(rows[16 + b])) / 255.0
            })
        } else {
            Self::vanilla_lightmap_pixels(sky, darkness, gamma, night_vision, flicker, boss_darken)
        }
    }
    /// Vanilla's `lightmap.fsh` sources, also used for the debug table during a shader draw.
    fn vanilla_lightmap_pixels(
        sky: &Sky,
        darkness: f32,
        gamma: f32,
        night_vision: f32,
        flicker: f32,
        boss_darken: f32,
    ) -> [u8; 16 * 16 * 4] {
        let brightness = |level: f32| level / (4.0 - 3.0 * level);
        lightmap_table(darkness, gamma, boss_darken, |s, b| {
            let block_level = b as f32 / 15.0;
            let sky_level = s as f32 / 15.0;
            let block_brightness = brightness(block_level) * (1.4 + flicker);
            let sky_brightness = brightness(sky_level) * sky.sky_light_factor;
            // NightVisionColor defaults to 0x999999.
            let mut color =
                Vec3::from(sky.ambient_light_color).max(Vec3::splat(0.6 * night_vision));
            color += Vec3::from(sky.sky_light_color) * sky_brightness;
            let parabolic = (2.0 * block_level - 1.0).powi(2);
            let block_color = Vec3::from(sky.block_light_tint).lerp(Vec3::ONE, 0.9 * parabolic);
            color + block_color * block_brightness
        })
    }
    /// Whether the pack's lightmap shader redraws the texture this frame:
    /// nothing drew it yet, or the CPU built it last (a fullbright toggle
    /// overwrote the pack's draw), or an input changed.
    fn pack_lightmap_needs_draw(
        uploaded: bool,
        from_cpu: bool,
        key: Option<LightmapKey>,
        next: &LightmapKey,
    ) -> bool {
        !uploaded || from_cpu || key != Some(*next)
    }
    /// Whether the CPU-built lightmap re-uploads this frame: it differs from
    /// the last table, or the texture doesn't hold the CPU's table (including
    /// after a shader draw, when the debug table needn't match the texture).
    fn cpu_lightmap_needs_upload(
        pixels: &[u8; 16 * 16 * 4],
        table: &[u8; 16 * 16 * 4],
        uploaded: bool,
    ) -> bool {
        pixels != table || !uploaded
    }
    fn update_lightmap(
        &mut self,
        encoder: &mut wgpu::CommandEncoder,
        sky: &Sky,
        darkness: f32,
        gamma: f32,
        night_vision: f32,
        flicker: f32,
        boss_darken: f32,
    ) {
        // A resource pack's core/lightmap draws the texture on the GPU
        // (`RenderPipelines.LIGHTMAP`, `Lightmap.render`), a fullbright pack's
        // lightmap shader among them. During a shader draw the debug table
        // and the external lightmap keep the vanilla formula's values.
        let mut key = LightmapKey::new(
            sky,
            darkness,
            gamma,
            night_vision,
            flicker,
            boss_darken,
            self.fullbright,
        );
        if !self.fullbright {
            if let Some(lightmap) = self.pack_lightmap.as_ref() {
                if Self::pack_lightmap_needs_draw(
                    self.lightmap_uploaded,
                    self.lightmap_from_cpu,
                    self.lightmap_key,
                    &key,
                ) {
                    let data = core_lightmap::uniforms(
                        sky,
                        darkness,
                        gamma,
                        night_vision,
                        flicker,
                        boss_darken,
                    );
                    lightmap.prepare(&mut self.uploads, encoder, &data);
                    let view = self.lightmap_view.clone();
                    {
                        let mut pass = encoder.begin_render_pass(&wgpu::RenderPassDescriptor {
                            label: Some("Resource pack lightmap"),
                            color_attachments: &[Some(wgpu::RenderPassColorAttachment {
                                view: &view,
                                depth_slice: None,
                                resolve_target: None,
                                ops: wgpu::Operations {
                                    load: wgpu::LoadOp::Load,
                                    store: wgpu::StoreOp::Store,
                                },
                            })],
                            ..Default::default()
                        });
                        lightmap.draw(&mut pass);
                    }
                    self.lightmap_uploaded = true;
                    self.lightmap_from_cpu = false;
                    self.lightmap_key = Some(key);
                    self.lightmap_pixels = Self::vanilla_lightmap_pixels(
                        sky,
                        darkness,
                        gamma,
                        night_vision,
                        flicker,
                        boss_darken,
                    );
                }
                return;
            }
            if self.light_palettes.is_some() {
                let (rain, thunder) = sky.lightmap_weather;
                key.palette = Some((
                    sky.lightmap_world,
                    rain.to_bits(),
                    thunder.to_bits(),
                    sky.lightning_flash,
                ));
            }
        }
        // Same inputs as the texture the CPU last built: nothing to redo.
        if self.lightmap_uploaded && self.lightmap_from_cpu && self.lightmap_key == Some(key) {
            return;
        }
        let pixels = if self.fullbright {
            [255; 16 * 16 * 4]
        } else {
            Self::cpu_lightmap_pixels(
                self.light_palettes.as_deref(),
                sky,
                darkness,
                gamma,
                night_vision,
                flicker,
                boss_darken,
            )
        };
        // The lightmap changes with the time of day, flicker and effects,
        // not every frame: upload only what differs from the texture.
        self.lightmap_key = Some(key);
        if !Self::cpu_lightmap_needs_upload(
            &pixels,
            &self.lightmap_pixels,
            self.lightmap_uploaded && self.lightmap_from_cpu,
        ) {
            return;
        }
        self.uploads.texture(
            encoder,
            wgpu::TexelCopyTextureInfo {
                texture: &self.lightmap,
                mip_level: 0,
                origin: wgpu::Origin3d::ZERO,
                aspect: wgpu::TextureAspect::All,
            },
            16,
            16,
            &pixels,
        );
        self.lightmap_pixels = pixels;
        self.lightmap_uploaded = true;
        self.lightmap_from_cpu = true;
    }
    /// The LabPBR maps native shader packs bind (`stages.rs` `horizon_block_pbr`): the one array
    /// while they fit one; past the device's layers per array, every array stacked down one
    /// texture, a sprite's height each (array `a` at rows `a * size`), made on first use. Native
    /// stages bind one texture a map, so without this the layers past the first array (a pack's
    /// connected-texture variants) read as having no map.
    fn native_pbr_maps(&mut self) -> Option<[wgpu::Texture; 2]> {
        let arrays = self.pbr_maps.as_ref()?;
        if arrays.len() == 1 {
            return arrays.first().cloned();
        }
        if let Some(stacked) = &self.native_pbr_maps {
            return Some(stacked.clone());
        }
        let first = &arrays[0];
        let (size, levels, layers) = (
            first[0].width(),
            first[0].mip_level_count(),
            first[0].depth_or_array_layers(),
        );
        let n = arrays.len() as u32;
        // The shader finds a layer's array as layer / layers: every array but the last full.
        if size * n > self.device.limits().max_texture_dimension_2d || layers != self.sprite_split {
            log::warn!(
                "Horizon: the LabPBR maps' {n} arrays of {size} px don't stack on this device; native shader packs see the first {layers} layers' maps"
            );
            return arrays.first().cloned();
        }
        // Made on this thread, outside the pack loader's containment: a device out of room
        // keeps the first array, as one too small does.
        let checks = GpuChecks::push(&self.device);
        let mut encoder = self
            .device
            .create_command_encoder(&wgpu::CommandEncoderDescriptor {
                label: Some("LabPBR maps, stacked"),
            });
        let stacked = [0, 1].map(|kind| {
            let texture = self.device.create_texture(&wgpu::TextureDescriptor {
                label: Some(["LabPBR normals, stacked", "LabPBR specular, stacked"][kind]),
                size: wgpu::Extent3d {
                    width: size,
                    height: size * n,
                    depth_or_array_layers: layers,
                },
                mip_level_count: levels,
                sample_count: 1,
                dimension: wgpu::TextureDimension::D2,
                format: first[kind].format(),
                usage: wgpu::TextureUsages::TEXTURE_BINDING | wgpu::TextureUsages::COPY_DST,
                view_formats: &[],
                texture_binding_view_dimension: None,
            });
            for (array, pair) in arrays.iter().enumerate() {
                for level in 0..levels {
                    let side = (size >> level).max(1);
                    encoder.copy_texture_to_texture(
                        wgpu::TexelCopyTextureInfo {
                            texture: &pair[kind],
                            mip_level: level,
                            origin: wgpu::Origin3d::ZERO,
                            aspect: wgpu::TextureAspect::All,
                        },
                        wgpu::TexelCopyTextureInfo {
                            texture: &texture,
                            mip_level: level,
                            origin: wgpu::Origin3d {
                                x: 0,
                                y: array as u32 * side,
                                z: 0,
                            },
                            aspect: wgpu::TextureAspect::All,
                        },
                        wgpu::Extent3d {
                            width: side,
                            height: side,
                            depth_or_array_layers: pair[kind].depth_or_array_layers().min(layers),
                        },
                    );
                }
            }
            texture
        });
        self.queue.submit([encoder.finish()]);
        if let Some(e) = checks.pop() {
            log::warn!(
                "Horizon: the LabPBR maps' {n} arrays of {size} px didn't stack on this device ({e}); native shader packs see the first {layers} layers' maps"
            );
            return arrays.first().cloned();
        }
        log::info!(
            "Horizon: LabPBR maps stacked for native shader packs: {n} arrays of {layers} layers at {size} px"
        );
        self.native_pbr_maps = Some(stacked.clone());
        Some(stacked)
    }
    fn animate(&mut self, encoder: &mut wgpu::CommandEncoder, tick: u64, cull_inactive: bool) {
        let active = cull_inactive.then_some(&self.active_animated_layers[..]);
        self.animations.animate_modes(
            encoder,
            &mut self.uploads,
            tick,
            active,
            self.own_timing.as_mut(),
        );
        if let Some(arrays) = &self.pbr_maps
            && let Some(pair) = arrays.first()
        {
            let selected = self.animations.changed_frames().iter().copied();
            let size = pair[0].width();
            let levels = pair[0].mip_level_count();
            let changed = self.material_animations.animate(
                selected,
                size,
                levels,
                |layer, kind, level, size, pixels| {
                    let array = layer / self.sprite_split;
                    let Some(pair) = arrays.get(array as usize) else {
                        return;
                    };
                    if let Some(stacked) = &self.native_pbr_maps {
                        self.uploads.texture(
                            encoder,
                            wgpu::TexelCopyTextureInfo {
                                texture: &stacked[kind],
                                mip_level: level,
                                origin: wgpu::Origin3d {
                                    x: 0,
                                    y: array * size,
                                    z: layer % self.sprite_split,
                                },
                                aspect: wgpu::TextureAspect::All,
                            },
                            size,
                            size,
                            pixels,
                        );
                    }
                    self.uploads.texture(
                        encoder,
                        wgpu::TexelCopyTextureInfo {
                            texture: &pair[kind],
                            mip_level: level,
                            origin: wgpu::Origin3d {
                                x: 0,
                                y: 0,
                                z: layer % self.sprite_split,
                            },
                            aspect: wgpu::TextureAspect::All,
                        },
                        size,
                        size,
                        pixels,
                    );
                },
            );
            if let Some(atlases) = &self.pack_atlases.materials {
                for (kind, layers) in changed.into_iter().enumerate() {
                    if layers.is_empty() {
                        continue;
                    }
                    let arrays: Vec<_> = arrays.iter().map(|pair| pair[kind].clone()).collect();
                    atlases[kind].copy(&self.device, encoder, &arrays, layers);
                }
            }
        }
        if let Some(atlas) = &self.pack_atlases.colour {
            atlas.copy(
                &self.device,
                encoder,
                &self.sprite_textures,
                self.animations.changed().iter().copied(),
            );
        }
    }
    /// Whether the renderer is to be made again to draw emissive overlays; true once. Packs and
    /// mods with an `emissive/` texture have it made with them, so this is only for a mod that
    /// lays another sprite over a block.
    pub fn take_emissive_rebuild(&mut self) -> bool {
        std::mem::take(&mut self.emissive_rebuild)
    }

    #[horizon_mod_api_macros::replaceable]
    pub fn render(&mut self, frame: &Frame) -> Result<bool> {
        if self.without_emissive
            && !frame.emissive_layers.is_empty()
            && !crate::native_emissive::wanted()
        {
            crate::native_emissive::want();
            self.emissive_rebuild = true;
        }
        self.world_warp = frame.world_warp.filter(WorldWarp::is_valid);
        // A lost device cannot accept uploads either. Leave recovery to the
        // owner instead of submitting atlas patches to the invalid device.
        if self.device_lost() {
            // The staged particle quads were this frame's: a later frame must not draw them.
            self.particle_quads.clear();
            return Err("the graphics device was lost".into());
        }
        // Submit mutations independently of surface acquisition and discardable frame work.
        if !frame.hud.dynamic_commands.is_empty()
            && let Some(store) = &frame.hud.dynamic_store
        {
            let mut encoder = self.device.create_command_encoder(&Default::default());
            store.lock().unwrap().apply(
                &self.device,
                &mut self.uploads,
                &mut encoder,
                &frame.hud.dynamic_commands,
            );
            self.uploads.finish(&encoder);
            self.queue.submit([encoder.finish()]);
        }
        if let Some(pages) = self.hud.font_pages() {
            if pages.needs_upload() {
                pages.upload(&self.device, &self.queue);
            }
            self.prepare_world_text();
        }
        if !frame_export::Readbacks::draw_allowed(self.frame_export.as_ref()) {
            // A settling redraw only drains terrain transfers. Running the world
            // passes here would spend a TAA phase and mutate shader-pack history.
            self.particle_quads.clear();
            self.flush_frame_export_uploads();
            return Ok(false);
        }
        // A scene capture describes a world, unlike a screenshot of what was presented.
        if !frame.gui_only
            && let Some(request) = self.capture.take()
        {
            let result = self.write_capture(&request, frame);
            self.capture_result = Some(result.map_err(|e| e.to_string()));
        }
        let scaled = self.screenshot_size();
        self.refusal = None;
        let rendered = match scaled {
            Some(size) => self.draw_scaled_frame(frame, size),
            None => self.draw_frame(frame, None, self.output),
        };
        // As `render` answers the game below: a scaled screenshot's frame never reached the window.
        let refusal = self.refusal.take();
        self.not_drawn = NotDrawn::settle(self.not_drawn, refusal, &rendered, scaled.is_some());
        self.finish_prepared_frame();
        // The staged particle quads were this frame's.
        self.particle_quads.clear();
        // A frame that was not drawn still submits the section copies and
        // atlas patches (glyphs, skins, maps), which the caller already took.
        if self.device_lost() {
            return Err("the graphics device was lost".into());
        }
        let (presented, replay) =
            frame_targets::finish_frame(rendered, scaled.is_some(), &frame.hud.patches);
        if !replay.is_empty() {
            let section_copies = self.section_copies.take();
            let has_section_copies = section_copies.is_some();
            let mut encoder = section_copies.unwrap_or_else(|| {
                self.device
                    .create_command_encoder(&wgpu::CommandEncoderDescriptor {
                        label: Some("Horizon atlas patches"),
                    })
            });
            self.hud
                .upload_patches(&mut self.uploads, &mut encoder, replay);
            self.uploads.finish(&encoder);
            if has_section_copies {
                self.section_copy_bytes = 0;
                self.section_uploads.finish(&encoder);
            }
            self.queue.submit([encoder.finish()]);
        } else if let Some(copies) = self.take_section_copies() {
            self.queue.submit([copies]);
        }
        presented
    }
    /// Why the last frame was not drawn; `None` when it was (#19436).
    pub fn not_drawn(&self) -> Option<NotDrawn> {
        self.not_drawn
    }
    /// A frame's way out before it was drawn, named.
    fn refuse(&mut self, why: NotDrawn) -> Result<bool> {
        self.refusal = Some(why);
        Ok(false)
    }
    /// The largest side of a texture the active device can allocate.
    pub fn max_texture_side(&self) -> u32 {
        self.device.limits().max_texture_dimension_2d
    }
    /// Whether the device's loss callback has fired. A surface reconfigure
    /// alone cannot restore resources belonging to a lost device.
    pub fn device_lost(&self) -> bool {
        self.device_lost.load(std::sync::atomic::Ordering::Relaxed)
    }
    /// The frame size of the pending `scaled` screenshot when it is larger than the
    /// window: the window's times the Resolution Scale (when above 100%) and
    /// `screenshot_quality`, cut down to what one texture and one readback buffer hold,
    /// and halved for each time it ran out of video memory.
    fn screenshot_size(&self) -> Option<[u32; 2]> {
        let request = self.screenshot.as_ref()?;
        if !request.scaled || request.size.is_some() || self.suspended {
            return None;
        }
        let window = [self.config.width, self.config.height];
        let limits = self.device.limits();
        let factor = scaled_screenshot_factor(
            window,
            self.world_post.scale,
            self.screenshot_quality,
            limits.max_texture_dimension_2d,
            limits.max_buffer_size,
        ) / 2f32.powi(self.screenshot_halvings as i32);
        (factor > 1.0).then(|| window.map(|side| (side as f32 * factor) as u32))
    }
    /// Draws one frame at `size` into a texture of its own, for the pending screenshot:
    /// every pass sizes itself by `config`, which says `size` for this frame, the HUD
    /// keeps its layout at a larger scale, and the world is drawn at `size` (a Resolution
    /// Scale below 100% stays as low). The window keeps its last frame.
    fn draw_scaled_frame(&mut self, frame: &Frame, size: [u32; 2]) -> Result<bool> {
        let window = [self.config.width, self.config.height];
        let mut config = self.config.clone();
        [config.width, config.height] = size;
        config.usage |= wgpu::TextureUsages::RENDER_ATTACHMENT | wgpu::TextureUsages::COPY_SRC;
        // A frame the overlays draw on past 8 bits (the layered float frame), read
        // back through an 8-bit copy (`take_readback`). A 0.2 pack's float frame in SDR keeps
        // the swapchain's format here, which its picture finishes on (`Readback::finish`).
        if self.output.frame.overlay_format != config.format.remove_srgb_suffix() {
            config.format = self.output.frame.format;
            config.view_formats = vec![self.output.frame.format];
            config.usage |= wgpu::TextureUsages::TEXTURE_BINDING;
        }
        // The layered float frame keeps HDR: its world's light and HUD layer make the picture
        // (`Hdr::sdr_screenshot`), in HDR's own targets at `size`; it presents nothing, as the
        // swapchain is set aside. Other frames draw without HDR, into a target of their own.
        let output = self.output.scaled_screenshot();
        let layered = output.hdr_on();
        // Out of video memory (an invalid texture's view is a validation error):
        // tried again at half the size next frame; the window keeps its last one.
        let checks = GpuChecks::push(&self.device);
        let target = (!layered).then(|| Self::offscreen_target(&self.device, &config));
        let depth = Self::depth(&self.device, &config);
        if let Some(e) = checks.pop() {
            log::warn!(
                "Horizon renderer: no memory for a {}x{} screenshot ({e}); trying half the size",
                size[0],
                size[1]
            );
            self.screenshot_halvings += 1;
            return self.refuse(NotDrawn::ScreenshotNoMemory);
        }
        let scale = self.world_post.scale;
        self.world_post.scale = scale / scale.max(1.0);
        self.hud.zoom = size[0] as f32 / window[0] as f32;
        [self.config.width, self.config.height] = size;
        // Frame generation's present thread shows the window's frames, not this one: it stops,
        // and the window's next frame starts it again.
        self.frame_gen.stop();
        let surface = self.surface.take();
        let hdr = self.hdr.take_if(|_| !layered);
        let offscreen = std::mem::replace(&mut self.offscreen, target);
        let window_depth = self.depth.replace(depth);
        // The frame's own targets at `size` can run out of memory too.
        let drawn = frame_targets::in_screenshot(|| {
            self.draw_frame(frame, Some(GpuChecks::push(&self.device)), output)
        });
        self.depth = window_depth;
        self.offscreen = offscreen;
        match hdr {
            Some(hdr) => self.hdr = Some(hdr),
            // Not kept for the window, which makes its own at its size next frame.
            None => {
                if let Some(hdr) = &mut self.hdr {
                    hdr.release_targets();
                }
            }
        }
        self.surface = surface;
        [self.config.width, self.config.height] = window;
        self.hud.end_capture();
        self.world_post.scale = scale;
        drawn
    }
    /// `checks`: the error scopes of a scaled screenshot's frame, checked before its PNG is written.
    /// `output`: what this frame is drawn for, the window's output or a screenshot's.
    fn draw_frame(
        &mut self,
        frame: &Frame,
        checks: Option<GpuChecks>,
        output: output::EffectiveOutput,
    ) -> Result<bool> {
        debug_assert_eq!(output.encoding, self.hdr.as_ref().map(|hdr| hdr.output));
        // Its steps as spans (HORIZON_SPIKES): each lap names the step that just ended.
        let mut laps = crate::spans::laps();
        let landed = self.settle_previous_frame();
        self.prepare_frame_layout(frame);
        if let Err(why) = self.reserve_frame_targets(frame, checks.is_some()) {
            return self.refuse(why);
        }
        let started = Instant::now();
        if self.first_frame == FirstFrame::Acquire {
            // Once: a minimized window acquires nothing for a while.
            startup_step(format_args!("acquiring the first frame"));
            self.first_frame = FirstFrame::Submit;
        }
        if (self.surface_unconfigured || (cfg!(windows) && self.configure_failed))
            && let Some(surface) = &self.surface
        {
            // Acquiring from it would panic: configure it again, or skip the
            // frame. A lost device never configures it.
            if self.device_lost.load(std::sync::atomic::Ordering::Relaxed) {
                return Err("the graphics device was lost".into());
            }
            self.frame_gen.stop_to_configure();
            if self.frame_gen.surface_busy() {
                return self.refuse(NotDrawn::AcquireTimeout);
            }
            if Self::configure(
                &self.device,
                surface,
                &self.surface_config(),
                self.hdr.as_ref(),
                self.on_wayland(),
                &self.device_lost,
            )
            .is_err()
            {
                if cfg!(windows) && !self.device_lost() {
                    let previous = self.surface_retry;
                    self.surface_retry = previous.failed(Instant::now(), self.surface_drawable());
                    if self.surface_recovery_failed() {
                        return Err("the replacement window surface could not be configured".into());
                    }
                    if matches!(previous, SurfaceRetry::Original(_))
                        && matches!(self.surface_retry, SurfaceRetry::Replacement(_))
                    {
                        self.recreate_surface()
                            .inspect_err(|_| self.surface_retry = SurfaceRetry::Failed)?;
                    }
                }
                return self.refuse(NotDrawn::Unconfigured);
            }
            self.surface_configured();
        }
        laps.lap("r_prepare");
        // Frame generation: its present thread acquires and presents, this frame draws
        // into frames of its own. Not over menus that blur the frame, a shader pack's own post
        // passes (an Iris-style pack's; a native pack draws inside the frame's passes, so the
        // offscreen frames carry it and it is allowed unless HORIZON_FRAMEGEN_NATIVE_PACK=0),
        // HDR output without the HUD's layer (or the float frame HDR was started with) or
        // the title screen.
        let fg = !frame.gui_only
            && self.frame_export.is_none()
            && !(self.frame_gen.stalled() || self.frame_gen.paused || self.frame_gen.refused)
            // Without HDR, the frame is the surface's format, except a native pack's float
            // frame, which draws through a readback stand-in.
            && (self.hdr.as_ref()).map_or(
                self.executor.is_some()
                    || self.output.frame.format == self.config.format.remove_srgb_suffix(),
                hdr::Hdr::layered,
            )
            && !frame.title
            && frame.menu_blur.is_none()
            && frame.hud.blur_regions(0..u32::MAX).next().is_none()
            && self.pack_post.as_ref().is_none_or(|p| p.1.is_none())
            && (self.executor.is_none() || frame_gen::native_pack_allowed())
            && (self.surface.is_none()
                || self.config.usage.contains(wgpu::TextureUsages::COPY_DST));
        // A mod's frames, whatever the player's setting is, else Horizon's own. HDR's last pass
        // and a bent world's motion are not what a mod is told it gets.
        let mod_can = fg && self.hdr.is_none() && frame.world_warp.is_none();
        let by_mod = self.frame_gen.ask_mod(&self.device, &self.config, mod_can) > 0;
        let own = self.frame_gen.on && self.frame_gen.supported && !self.frame_gen.no_room;
        let fg = fg && (by_mod || own);
        // Why frame generation stayed off while the player asked for it, once per
        // condition change: a wrong-looking refusal is otherwise invisible.
        if !fg && self.frame_gen.on && self.frame_export.is_none() && !frame.title {
            let reason = if !self.frame_gen.supported {
                Some("this GPU/backend does not support frame generation compute")
            } else if self.frame_gen.stalled()
                || self.frame_gen.paused
                || self.frame_gen.refused
                || self.frame_gen.no_room
            {
                None // Its own state; it said so when it changed.
            } else if self.hdr.as_ref().is_some_and(|h| !h.layered()) {
                Some("HDR output without the HUD's layer")
            } else if self.hdr.is_none()
                && self.executor.is_none()
                && self.output.frame.format != self.config.format.remove_srgb_suffix()
            {
                Some("the float frame HDR was started with")
            } else if frame.menu_blur.is_some()
                || frame.hud.blur_regions(0..u32::MAX).next().is_some()
            {
                None // Transient: the pause menu's blur, or a mod's region blur.
            } else if self.pack_post.as_ref().is_some_and(|p| p.1.is_some()) {
                Some("a shaders/ pack's own post passes")
            } else if self.executor.is_some() && !frame_gen::native_pack_allowed() {
                Some("HORIZON_FRAMEGEN_NATIVE_PACK=0")
            } else if !(self.surface.is_none()
                || self.config.usage.contains(wgpu::TextureUsages::COPY_DST))
            {
                Some("the surface cannot be copied to")
            } else {
                None
            };
            if let Some(reason) = reason
                && self.frame_gen.logged_refusal.as_deref() != Some(reason)
            {
                log::info!("Horizon renderer: frame generation off while enabled ({reason})");
                self.frame_gen.logged_refusal = Some(reason.to_owned());
            }
        }
        if fg {
            self.frame_gen.logged_refusal = None;
        } else {
            self.frame_gen.stop();
        }
        // Waits for the submit thread since the last frame's present (this frame's uploads).
        let queued = self.queue.take_waited();
        let acquire = Instant::now();
        // Its frames and world target are made here, before the frame is drawn: without the room
        // for them (#13624) whoever makes them is off until the surface is configured again.
        let fg_frames = if fg {
            let config = self.surface_config();
            // The world target takes the frame's format: a pack's output pass draws
            // its composed picture onto it directly, and the engine's resolve does
            // the same without a pack.
            let format = self.output.frame.format;
            let (device, frame_gen) = (&self.device, &mut self.frame_gen);
            let kind = if by_mod {
                frame_targets::Kind::ModFrameGeneration
            } else {
                frame_targets::Kind::FrameGeneration
            };
            let made = frame_targets::made(device, kind, || {
                let frames = frame_gen.frames(
                    device,
                    &self.queue,
                    self.surface.as_ref().zip(self.window.as_ref()),
                    self.offscreen.as_ref(),
                    &config,
                );
                if frames.as_ref().is_some_and(|f| !f.by_mod) {
                    frame_gen.world(device, &config, format, self.hdr.is_some());
                }
                frames
            });
            if made.is_none() {
                self.frame_gen.out_of_room();
            }
            made.flatten()
        } else {
            None
        };
        // A timed-out present may need the window loop to run. Never acquire
        // concurrently with it, even on the first frame of the fallback.
        if self.frame_gen.surface_busy() {
            return self.refuse(NotDrawn::AcquireTimeout);
        }
        // The present thread failed: this frame acquires as without frame generation.
        let fg = fg_frames.is_some();
        // Horizon makes the frame between, along with this one; a mod does once it is whole.
        let fg_own = fg_frames.as_ref().is_some_and(|f| !f.by_mod);
        let mut fg_made = 0;
        let acquired = if fg {
            None
        } else {
            self.surface.as_ref().map(|s| s.get_current_texture())
        };
        self.last_wait = landed + queued + acquire.elapsed();
        // Inside the acquire's time already.
        self.queue.take_waited();
        let (surface_frame, reconfigure) = match acquired {
            None => (None, false),
            Some(wgpu::CurrentSurfaceTexture::Success(f)) => (Some(f), false),
            Some(wgpu::CurrentSurfaceTexture::Suboptimal(f)) => (Some(f), true),
            Some(wgpu::CurrentSurfaceTexture::Timeout) => {
                return self.refuse(NotDrawn::AcquireTimeout);
            }
            Some(wgpu::CurrentSurfaceTexture::Occluded) => {
                return self.refuse(NotDrawn::Occluded);
            }
            Some(wgpu::CurrentSurfaceTexture::Outdated) => {
                self.configure_surface();
                return self.refuse(NotDrawn::Outdated);
            }
            Some(wgpu::CurrentSurfaceTexture::Lost) => {
                self.recreate_surface()?;
                return self.refuse(NotDrawn::Lost);
            }
            Some(wgpu::CurrentSurfaceTexture::Validation) => {
                // Acquire caught a validation error: the swapchain cannot be
                // used as configured (wgpu reports a configuration raced with
                // a submission this way). Give it a fresh configuration like
                // an Outdated one, and once that has not helped, reattach the
                // window like a Lost one — a fullscreen loading screen then
                // skips frames instead of failing every one of them.
                if self.acquire_validation_failures == 0 {
                    self.configure_surface();
                } else {
                    self.recreate_surface()?;
                }
                self.acquire_validation_failures =
                    self.acquire_validation_failures.saturating_add(1);
                return self.refuse(NotDrawn::Validation);
            }
        };
        if surface_frame.is_some() {
            self.acquire_validation_failures = 0;
            self.frame_gen.paused = false;
        }
        // A window frame's own scopes, read before its commands are finished (`frame_lost`):
        // where something no fallback of its own covers runs out of memory (#13624), the frame
        // is given up rather than submitted with what failed. Native error scopes resolve at
        // once.
        let backstop = checks.is_none().then(|| GpuChecks::push(&self.device));
        let size = [self.config.width, self.config.height];
        let mut target_texture = match (&surface_frame, &mut self.hdr) {
            (_, Some(hdr)) => hdr.frame(&self.device, size),
            _ if let Some(frames) = &fg_frames => self
                .readback
                .target(
                    &self.device,
                    &frames.real.texture,
                    self.output.frame.format,
                    false,
                )
                .unwrap_or_else(|| frames.real.texture.clone()),
            // A screenshot of a swapchain without COPY_SRC (OpenGL), and a float frame
            // with HDR off, draw into a texture of their own, then onto the swapchain or
            // the offscreen target.
            (f, None) => {
                let image = match f {
                    Some(f) => f.texture.clone(),
                    None => self.offscreen.clone().ok_or("no offscreen target")?,
                };
                self.readback
                    .target(
                        &self.device,
                        &image,
                        self.output.frame.format,
                        self.screenshot.is_some(),
                    )
                    .unwrap_or(image)
            }
        };
        // The section copies staged since the last frame, in a command buffer of their own
        // submitted before the frame's: a frame given up (`abandon_frame`) still submits them.
        let copies = self.take_section_copies();
        let mut encoder = self
            .device
            .create_command_encoder(&wgpu::CommandEncoderDescriptor {
                label: Some("Horizon frame"),
            });
        // Horizon's own passes are timed like a shader pack's, from the frame's first pass.
        if self.own_timing.is_some() != self.pass_timing {
            self.own_timing = self
                .pass_timing
                .then(|| pack_timing::PassTiming::new(&self.device, &self.queue))
                .flatten();
        }
        if let Some(t) = &mut self.own_timing {
            t.gap = self.pass_timing_gap;
            t.keep_frames(self.keep_timed_frames);
            t.set_detail(self.pass_detail);
            t.begin(&self.device, &self.queue);
        }
        if self.animated_textures && !self.hud.sprite_animations.is_empty() {
            let same_tick = self.last_hud_animated_tick == Some(frame.ticks)
                && self
                    .hud
                    .sprite_animations
                    .iter()
                    .all(|(_, a, prev)| a.mode().is_none() && prev.0 != usize::MAX);
            if !same_tick {
                self.hud.animate(
                    &mut self.uploads,
                    &mut encoder,
                    frame.ticks,
                    &self.animations,
                );
                if let (Some(item), Some(source)) = (&self.hud.pack_item, &self.hud.atlas_texture) {
                    item.animate(&mut encoder, source);
                }
                self.last_hud_animated_tick = Some(frame.ticks);
                #[cfg(feature = "test-support")]
                if !frame.gui_only
                    && checks.is_none()
                    && ABANDON_HUD_ANIMATION_TICK.with(|armed| armed.get() == Some(frame.ticks))
                {
                    ABANDON_HUD_ANIMATION_TICK.with(|armed| armed.set(None));
                    // This is a controlled discarded encoder, not an actual
                    // video-memory error. Close the frame scopes first.
                    let (memory, validation) = backstop.expect("normal frame scopes").errors();
                    assert!(memory.is_none() && validation.is_none());
                    drop(encoder);
                    ABANDONED_HUD_ANIMATION_TICK.with(|done| done.set(Some(frame.ticks)));
                    return self.abandon_frame(frame_targets::Abandoned {
                        encoder: None,
                        copies,
                        surface: surface_frame,
                        generated: fg_frames,
                        screenshot: None,
                        backstop: None,
                    });
                }
            }
        }
        if frame.gui_only {
            self.frame_serial += 1;
            self.show_stats(self.frame_serial, [0; 3]);
            self.hud.prepare(
                &self.device,
                &mut self.uploads,
                &mut encoder,
                frame.hud,
                size,
            );
            if let Some(timer) = &mut self.gpu_timer {
                timer.begin(&mut encoder);
            }
            let view_target = target_texture.create_view(&wgpu::TextureViewDescriptor {
                format: Some(self.output.frame.format),
                ..Default::default()
            });
            // Clear the actual frame, including the world-light target under the layered
            // HDR HUD. No previous world pixels can show through.
            let color_attachments = [Some(wgpu::RenderPassColorAttachment {
                view: &view_target,
                resolve_target: None,
                depth_slice: None,
                ops: wgpu::Operations {
                    load: wgpu::LoadOp::Clear(wgpu::Color::BLACK),
                    store: wgpu::StoreOp::Store,
                },
            })];
            drop(
                encoder.begin_render_pass(&wgpu::RenderPassDescriptor {
                    label: Some("GUI background"),
                    timestamp_writes: self
                        .own_timing
                        .as_mut()
                        .and_then(|t| t.writes("GUI background")),
                    color_attachments: &color_attachments,
                    ..Default::default()
                }),
            );
            return self.present_frame(PresentFrame {
                frame,
                overlay: Overlay {
                    real: true,
                    ..Default::default()
                },
                target_texture,
                view_target,
                encoder,
                copies,
                surface_frame,
                reconfigure,
                fg_frames,
                fg_made,
                checks,
                backstop,
                started,
                laps,
                world: None,
            });
        }
        self.update_lightmap(
            &mut encoder,
            &frame.sky,
            frame.darkness.1,
            (self.gamma - frame.darkness.0).max(0.0),
            frame.night_vision,
            frame.block_flicker,
            frame.boss_darken,
        );
        let views = self.views(frame);
        let pose = frame.bob * frame.spin;
        let view_proj = views.primary().view_proj(pose);
        laps.lap("r_acquire");
        // TAA runs where the world post pass does, and where it resolves a native pack's world.
        let taa = taa_allowed(
            frame.title,
            self.pack_post.as_ref().is_some_and(|p| p.1.is_some()),
            self.executor,
        );
        let hdr_lighting = self.shader_pack_kind().is_none();
        if let Some(hdr) = &mut self.hdr {
            hdr.lighting = hdr_lighting && hdr.look;
        }
        let hdr_gain = no_pack_hdr_gain(
            self.hdr.as_ref().is_some_and(|h| h.layered()),
            self.shader_pack_kind().is_some(),
            !frame.title,
        );
        let hdr_settings = self
            .hdr
            .as_ref()
            .map_or([0.0; 4], |h| h.draw_params(!frame.title));
        self.world_post.baked_light(taa_light_key(
            !frame.title && self.executor.is_some(),
            output.display(),
            hdr_gain,
            hdr_settings,
        ));
        // A pack that resolves its own world may still ask for TAA's offset (`[frame] jitter`).
        let pack_jitter = !frame.title && self.executor.is_some_and(|c| c.jitter);
        let jitter = self.world_post.jitter(
            [self.config.width, self.config.height],
            taa,
            pack_jitter,
            view_proj,
            frame.camera,
            frame.world_warp,
        );
        let jittered = jitter * view_proj;
        if frame.title {
            self.panorama.prepare(
                &self.device,
                &self.queue,
                self.config.width,
                self.config.height,
                frame.yaw,
                frame.pitch,
            );
        } else {
            self.panorama.release();
        }
        let view = views.primary().view;
        // The hand's bob and view (`hand_globals`).
        let hand_view = frame.bob * view;
        let sun_angle = frame.sky.sun_angle.to_radians();
        // Celestial bodies rotate around the X axis; angle 0 = noon.
        let sun = Vec3::new(0.0, sun_angle.cos(), -sun_angle.sin());
        let (fog_color, fog) = fog_uniform(frame);
        let sky_visible = sky_open(frame);
        // The window's pixel: a scaled world's is larger, and still far over the raster grid.
        let merged_spread = merged_spread(views.primary().tan_half_fov, self.config.height);
        let globals = Globals {
            view_proj: jittered.to_cols_array_2d(),
            fog_color,
            fog,
            sky_color: [
                frame.sky.sky_color[0],
                frame.sky.sky_color[1],
                frame.sky.sky_color[2],
                1.0,
            ],
            misc: [
                1.0 - frame.sky.sky_light_factor,
                frame.game_time,
                views.primary().aspect,
                views.primary().tan_half_fov,
            ],
            // The sky turns with the view bob and the nausea spin, as the world,
            // the sun and the clouds do. `GameRenderer.renderLevel` puts both into
            // the projection the sky is drawn with; without them the sky stands
            // still while everything else sways.
            inverse_view: views
                .primary()
                .posed_view(pose)
                .inverse()
                .to_cols_array_2d(),
            sunrise: frame.sky.sunrise_color,
            sun: [sun.x, sun.y, sun.z, frame.sky.star_brightness],
            fog_ends: [
                frame.fog.map_or(frame.distance.min(512.0), |f| f.sky_end),
                frame.fog.map_or(2048.0, |f| f.cloud_end),
                if frame.dark_disc { 1.0 } else { 0.0 },
                frame.glint_alpha,
            ],
            end_portal_sprites: frame.end_portal_sprites,
            crumbling_sprite: frame.crumbling_sprite,
            time: [
                frame.shader_game_time,
                f32::from(frame.nether_lighting),
                frame.dynamic_lights.len().min(crate::dynamic_light::MAX) as f32,
                frame.glint_ticks,
            ],
            outline_params: outline_params(self.config.width, self.config.height),
            dynamic_lights: {
                let mut lights = [[0.0; 4]; crate::dynamic_light::MAX];
                for (to, from) in lights.iter_mut().zip(frame.dynamic_lights) {
                    *to = *from;
                }
                lights
            },
            colored_lights: {
                let mut lights = [[[0.0; 4]; 2]; crate::dynamic_light::MAX];
                for (to, from) in lights.iter_mut().zip(frame.colored_lights) {
                    *to = *from;
                }
                lights
            },
            colored_count: [
                frame.colored_lights.len().min(crate::dynamic_light::MAX) as u32,
                // PvP & HUD's hit colour: entity.wgsl's hurt texel, 0 for vanilla's.
                frame.look.hurt_texel,
                // PvP & HUD's glint colour: entity.wgsl's `tinted_glint`, 0 for vanilla's.
                frame.look.glint,
                // Native sky uses the End cube instead of the sky disc on these frames.
                u32::from(frame.end_sky),
            ],
            emissive_layers: {
                let mut layers = [[0; 4]; crate::native_emissive::MAX];
                for (to, from) in layers.iter_mut().zip(frame.emissive_layers) {
                    *to = *from;
                }
                layers
            },
            emissive_count: [
                frame.emissive_layers.len().min(crate::native_emissive::MAX) as u32,
                0,
                0,
                0,
            ],
            sunrise_fan: if frame.sky.sunrise_color[3] > 0.001
                && !frame.celestial_visibility.hide_sunrise
                && !frame.title
                && frame.skybox
                && sky_visible
            {
                sunrise_fan::normals(frame.sky.sunrise_color[3], sun)
            } else {
                [[0.0; 4]; 2 * sunrise_fan::TRIANGLES]
            },
            filtering: filtering_uniform(
                self.texture_filtering,
                self.sprite_textures[0].width(),
                self.mipmaps,
            ),
            hdr_light: [
                // Not HDR's: the anisotropy terrain.wgsl filters distant tiles with.
                f32::from(self.max_anisotropy),
                0.0,
                // HDR output is on.
                if self.hdr.is_some() { 1.0 } else { 0.0 },
                f32::from(u8::from(hdr_gain)),
            ],
            hdr_settings,
            view_origin: [0.0, 0.0, 0.0, merged_spread],
            world_view: [0.0; 4],
            world_warp: WorldWarp::uniform(frame.world_warp),
        };
        self.uploads
            .buffer(&mut encoder, &self.globals, 0, bytemuck::bytes_of(&globals));
        let pack_post = !frame.title && self.pack_post.as_ref().is_some_and(|p| p.1.is_some());
        let pack_draws_hand = pack_post
            && self
                .pack_post
                .as_ref()
                .and_then(|p| p.1.as_ref())
                .is_some_and(|p| p.has_hand());
        // The sunrise fan as sixteen triangles. Its clip positions use the sky's
        // own view (no TAA jitter; the bob and the spin, as `fs_sky`'s `view_ray`),
        // and its apex weight interpolates the barycentric the shader used to
        // compute for every sky pixel.
        if frame.sky.sunrise_color[3] > 0.001
            && !frame.celestial_visibility.hide_sunrise
            && !frame.title
            && frame.skybox
            && sky_visible
        {
            let sky_view_proj = views.primary().view_proj(pose);
            let mut mesh = [[0.0f32; 5]; sunrise_fan::VERTICES];
            for (to, from) in mesh
                .iter_mut()
                .zip(sunrise_fan::mesh(frame.sky.sunrise_color[3], sun))
            {
                let clip = sky_view_proj * glam::Vec4::new(from[0], from[1], from[2], 1.0);
                *to = [clip.x, clip.y, clip.z, clip.w, from[3]];
            }
            self.uploads.buffer(
                &mut encoder,
                &self.sunrise_buffer,
                0,
                bytemuck::cast_slice(&mesh),
            );
        }
        laps.lap("r_targets");
        // GameRenderer.render3dHud: the hand's projection at hudFov, with the
        // bob in its pose rather than the projection (same product).
        let hand_projection = Mat4::from_cols_array(&crate::camera::hand_projection(
            frame.hand_fov_degrees,
            self.config.width as f32,
            self.config.height.max(1) as f32,
            frame.depth_far,
        ));
        let hand_view_proj = hand_projection * frame.bob * view;
        if frame.hand.len() >= 4 && !pack_draws_hand {
            let hand_globals = Globals {
                view_proj: hand_view_proj.to_cols_array_2d(),
                // The hand is drawn in the camera's space, not the world's: never bent.
                world_warp: WorldWarp::uniform(None),
                ..globals
            };
            self.uploads.buffer(
                &mut encoder,
                &self.hand_globals,
                0,
                bytemuck::bytes_of(&hand_globals),
            );
        }
        // GameRenderer.render3dHud: DebugCrosshairRenderer draws with the
        // hand's projection but no bob, and FogMode.NONE (no fog colour).
        if !frame.debug_crosshair.is_empty() {
            let crosshair_globals = Globals {
                view_proj: (hand_projection * view).to_cols_array_2d(),
                fog_color: [0.0; 4],
                world_warp: WorldWarp::uniform(None),
                ..globals
            };
            self.uploads.buffer(
                &mut encoder,
                &self.crosshair_globals,
                0,
                bytemuck::bytes_of(&crosshair_globals),
            );
        }
        // 4x MSAA, unless a classic shader pack runs (a failed or refused one leaves `None`):
        // it and native displacement keep their single-sample pipelines, as does a material
        // whose four-sample layers the driver refused. Nor where its targets ran out of video
        // memory at this size. Decided before culling is, which it switches off: a frame that
        // can't draw it keeps culling.
        let (pack_msaa, pack_surface) = (self.external.as_deref())
            .and_then(|n| n.terrain_layers())
            .map_or((true, false), |layers| {
                (
                    layers.msaa.is_some() && layers.displaced.is_none(),
                    layers.surface.is_some(),
                )
            });
        let msaa_on = self.msaa.wanted()
            && !frame.title
            && self.pack_post.as_ref().is_none_or(|p| p.1.is_none())
            && pack_msaa
            && !self.msaa.failed_at(
                self.world_post.pack_render_size(
                    [self.config.width, self.config.height],
                    self.executor.is_some_and(|c| c.engine_upscale),
                ),
                pack_surface,
            );
        // Frustum culling and camera-relative origins.
        let cull_proj = views.cull().view_proj(pose);
        let view = Frustum::new(frustum(cull_proj)).warped(frame.world_warp);
        let camera = frame.camera;
        let camera_section = camera_section(camera, self.layout.min_y());
        // The water mirror draws the same lists: they take in what its camera sees too
        // (above the screen's top, the far shore, the trees against the sky).
        let mirror_plane = frame
            .water_plane
            .filter(|_| !frame.title && self.wants_water_plane());
        let mirror = mirror_plane.map(|plane| {
            Frustum::new(frustum(view::mirror_view_projection(
                cull_proj,
                plane - frame.camera.y as f32,
            )))
        });
        // Solid quads facing away from the eye are left out: the bob moves
        // the eye off `camera`, so it is found from the projection. With the mirror, those
        // facing its eye are kept too: it sits straight below, at this camera-relative y.
        // Under a world warp the bend turns faces toward the camera that face away from its
        // flat eye, so every side is kept.
        let eye = view::projection_center(cull_proj)
            .filter(|_| self.sides_on && frame.world_warp.is_none());
        let mirror_low = mirror_plane
            .zip(eye)
            .map(|(plane, eye)| 2.0 * (plane - frame.camera.y as f32) - eye.y);
        let culling = !frame.title && frame.cave_culling;
        if culling {
            crate::spans::time("occlusion", || {
                self.start_occlusion(camera, frame.detail_distance)
            });
        }
        // A shader pack's shadow pass draws the sections in its camera's box, all of them (the
        // occlusion graph follows the eye, not the light), within shadowDistanceRenderMul; for
        // an Iris-format pack, only those whose shadow can fall into the camera's view.
        let state = external::FrameState {
            frame,
            output: &output,
        };
        if let Some(pipeline) = self.external.as_mut().filter(|_| !frame.title) {
            pipeline.begin_frame(&state);
        }
        let shadow_view = if frame.title {
            None
        } else {
            self.pack_post
                .as_ref()
                .and_then(|p| p.1.as_ref())
                .and_then(|p| external::ExternalPipeline::shadow_request(p, &state))
                .or_else(|| self.external.as_ref()?.shadow_request(&state))
        };
        // Solid or translucent terrain: a pack may have a program for either alone.
        let pack_terrain = !frame.title
            && self
                .pack_post
                .as_ref()
                .and_then(|p| p.1.as_ref())
                .is_some_and(|p| p.has_terrain() || p.has_water());
        // A pack drawing solid and cutout terrain with programs of their own gets each part's
        // quads in draws of their own, as Metal's two solid passes do (`PackPost::split_terrain`),
        // on the frames it draws terrain itself: those whose draws are flat as its programs
        // read them (`pack_draws_terrain`; a frame with a pack's terrain is flat wherever flat
        // draws are on, unless they find no room). Elsewhere the game's own passes draw these
        // lists, laid out for them.
        let pack_split = pack_terrain
            && (self.flat.is_some() && self.flat_on) == self.pack_terrain_flat
            && self
                .pack_post
                .as_ref()
                .and_then(|p| p.1.as_ref())
                .is_some_and(|p| p.split_terrain());
        // Build split shadow draw groups whenever the pack splits shadow terrain, independent of
        // the preliminary flat-layout match: if `Flat::prepare` later falls back (`flat_frame ==
        // false`) while `pack_terrain_flat == false`, `matching_layout` still matches and the
        // shadow pass expects opaque and cutout groups to stay split.
        let pack_shadow_split = !frame.title
            && shadow_view.is_some()
            && self
                .pack_post
                .as_ref()
                .and_then(|p| p.1.as_ref())
                .is_some_and(|p| p.split_shadow_terrain());
        // `LevelRenderer.extractSectionDrawGroups`' fade-in time, for the instances.
        let fade_ms = self.chunk_fade_millis(frame.chunk_fade);
        // GPU culling's fading sections, decided at `fades.now`: before the gate, the record
        // check and `prepare`, which sends their flags, and no later than the instances' `now`,
        // so a section the pass draws whole is whole there too. Title frames draw no terrain
        // (a loading screen's fade-in time is 0): they leave them as they are.
        let fades = FadeInputs {
            now: Instant::now(),
            fade_ms,
            uploaded: &self.section_uploaded,
            retiring: &self.lod_retiring,
        };
        if !frame.title
            && let Some(gpu) = &mut self.gpu_culling
        {
            let (sections, rows) = (&mut self.sections, self.layout.sections());
            mark_fades(sections, &mut gpu.records, &mut gpu.fades, rows, fades);
        }
        // The near solid sections culled and drawn on the GPU (`gpu_culling`): never where a
        // shader pack's terrain, a shadow pass or the water mirror draws the CPU's lists, nor
        // under a native pack's `[displacement]`, whose grid takes its quads from the walk's
        // `visible`. Decided before the walk, so that a pass whose buffers no longer fit can
        // still switch GPU culling off.
        let radius = (frame.detail_distance / 16.0) as i32;
        let displaced = self.executor.is_some_and(|c| c.displacement);
        // A warped world is culled on the CPU, whose tests bend each box (`Frustum::warped`);
        // GPU culling's boxes stay flat.
        let eligible = self.mesh_terrain.is_none()
            && frame.world_warp.is_none()
            && !msaa_on
            && !frame.title
            && !pack_terrain
            && shadow_view.is_none()
            && mirror_plane.is_none()
            && !displaced
            && !gpu_culling::looks_lose_base_vertex(&self.info, self.terrain_looks);
        self.gpu_baseline =
            eligible && self.gpu_culling.is_none() && self.gpu_culling_offer.reason().is_none();
        let mut gpu_frame = eligible && self.gpu_culling.is_some();
        #[cfg(debug_assertions)]
        if gpu_frame {
            if self.gpu_checks.is_multiple_of(64) {
                self.check_gpu_records(fades);
            }
            self.gpu_checks = self.gpu_checks.wrapping_add(1);
        }
        self.frame_serial += 1;
        let serial = self.frame_serial;
        // GPU frames' statistics come back a frame or a few later (`GpuCulling::collect`).
        if let Some(gpu) = &mut self.gpu_culling
            && let Some((frame, stats)) = gpu.collect(&self.device)
        {
            self.show_stats(frame, stats);
        }
        // The walk reads the graph GPU culling is given (checked after it).
        #[cfg(debug_assertions)]
        let graph_given = self.occlusion.generation();
        if gpu_frame && let Some(gpu) = &mut self.gpu_culling {
            let input = gpu_culling::FrameInputs::new(
                camera,
                self.sections.min_y(),
                self.layout.sections() as i32,
                radius,
                &view,
            )
            .with_reach(self.occlusion.reach().filter(|_| culling))
            .with_eye(eye)
            .with_view_proj(jittered)
            .with_occlude(self.cull_on);
            let prepared = crate::spans::time("gpu culling", || {
                gpu.prepare(
                    &self.device,
                    &self.queue,
                    &mut self.uploads,
                    &mut encoder,
                    &input,
                    self.own_timing.as_mut(),
                )
            });
            // A frame whose planes leave the test's integers (the camera millions of blocks
            // above or below the level), or whose eye is not a number, is the CPU's.
            gpu_frame = prepared == gpu_culling::Prepared::Gpu;
            if prepared == gpu_culling::Prepared::OutOfMemory {
                log::warn!(
                    "Horizon renderer: GPU culling off until the renderer restarts: its buffers do not fit in video memory"
                );
                self.offer_gpu_culling(crate::graphics::GpuCullingOffer::OutOfMemory);
                let _ = self.set_gpu_culling(false);
            }
        }
        self.gpu_frame = gpu_frame;
        let reachable = &self.occlusion;
        let cutout = &self.lod_cutout;
        // Sections fading out (`leave_section`) are past the render distance:
        // drawn there until they have, or they popped out at once.
        self.lod_leaving_scratch.clear();
        self.lod_leaving_scratch
            .extend(self.lod_leaving.iter().map(|&((x, _, z), _)| (x, z)));
        let leaving = &self.lod_leaving_scratch;
        let mut visible = std::mem::take(&mut self.visible);
        visible.clear();
        self.section_view = (!frame.title).then_some((camera, radius, view));
        crate::spans::time("visibility", || {
            // The CPU walk can carry its candidates between frames, both the ordinary
            // one and the marked-only one GPU culling frames take. A mirror, world warp
            // or far terrain needs its own tests.
            if !frame.title
                && mirror.is_none()
                && view.warp.is_none()
                && cutout.is_empty()
                && leaving.is_empty()
            {
                let generation = reachable.reach().filter(|_| culling).map(|g| g.generation);
                self.sections.walk_camera(
                    camera,
                    radius,
                    &view,
                    generation,
                    |k| !culling || reachable.contains(k),
                    gpu_frame,
                    &mut visible,
                );
                return;
            }
            // GPU culling draws the solid quads of the near whole sections it has records of:
            // within the render distance the walk lists only those with translucent quads,
            // without a record or fading (`SectionGpu::listed`).
            self.sections.walk(
                camera,
                radius,
                &Frusta(view, mirror),
                |k| !culling || reachable.contains(k),
                |x, z| {
                    (!cutout.is_empty() && cutout.contains(&(x, z)))
                        || (!leaving.is_empty() && leaving.contains(&(x, z)))
                },
                gpu_frame,
                &mut visible,
            )
        });
        #[cfg(debug_assertions)]
        assert!(
            !gpu_frame || self.occlusion.generation() == graph_given,
            "the walk reads the graph GPU culling was given"
        );
        let now = std::time::Instant::now();
        let mut visible_lods = std::mem::take(&mut self.visible_lods);
        visible_lods.clear();
        if frame.title {
            visible.clear();
        } else if !self.lod_tracker.waiting_for_batch(&self.lods) {
            self.lods.visible(camera, &view, now, &mut visible_lods);
            resident::sort_by_distance(&mut visible_lods, |v| v.distance, |v| v.key);
        }
        let mut shadow_visible = std::mem::take(&mut self.shadow_visible);
        shadow_visible.clear();
        let mut shadow_lods = std::mem::take(&mut self.shadow_lods);
        shadow_lods.clear();
        if let Some(v) = &shadow_view {
            let radius = (frame.detail_distance / 16.0) as i32;
            // Shadow terrain is drawn bent as the view's is: its culls bend each box first too.
            let light = ShadowCull {
                light: shadow_box(v).warped(self.world_warp),
                casters: v
                    .view_casters
                    .then(|| shadow_casters(cull_proj, v.light).map(|f| f.warped(self.world_warp))),
                reach: v.distance,
            };
            let mut boxed = std::mem::take(&mut self.shadow_boxed_scratch);
            let mut seen = std::mem::take(&mut self.shadow_seen_scratch);
            crate::spans::time("shadow visibility", || {
                // Within the unculled distance every section, then those in the light's box.
                if let Some(d) = v.unculled {
                    let all = ShadowCull {
                        light: Frustum::new([glam::Vec4::W; 6]),
                        casters: None,
                        reach: v.distance,
                    };
                    let near = radius.min((d / 16.0).ceil() as i32);
                    self.sections.visible_unsorted(
                        camera,
                        near,
                        &all,
                        |_| true,
                        |_, _| false,
                        &mut shadow_visible,
                    );
                }
                boxed.clear();
                self.sections.visible_unsorted(
                    camera,
                    radius,
                    &light,
                    |_| true,
                    |_, _| false,
                    &mut boxed,
                );
                seen.clear();
                seen.extend(shadow_visible.iter().map(|s| s.key));
                shadow_visible.extend(boxed.drain(..).filter(|s| !seen.contains(&s.key)));
            });
            self.shadow_boxed_scratch = boxed;
            self.shadow_seen_scratch = seen;
            // Nearest the light first. The lists come unsorted: their order by distance from the
            // camera would be undone here.
            sort_shadow_sections(&mut shadow_visible, v.light);
            for v in &shadow_visible {
                self.sort_unseen(&mut encoder, v.slot, v.key, camera);
            }
            // Far tiles cast within the shadow camera's box (the pack's map distance).
            shadow_lods.extend(self.lods.places().filter_map(|(at, &key, tile)| {
                let caster = tile.shadow_caster(key, camera, &light, now)?;
                Some(lod::Visible { at, ..caster })
            }));
            shadow_lods.sort_unstable_by_key(|v| v.key);
        }
        crate::spans::time("world view visibility", || {
            self.walk_world_views(&mut encoder, frame, radius)
        });
        // A `shaders/` pack that draws the terrain, or its shadow, sees it as Iris does.
        let shaders_pack = !frame.title
            && self
                .pack_post
                .as_ref()
                .and_then(|p| p.1.as_ref())
                .is_some_and(pack_post::PackPost::reads_terrain);
        if shaders_pack {
            let from = pack_terrain_camera(camera);
            let lists = self.world_views.sections.sections_mut();
            for v in visible
                .iter_mut()
                .chain(shadow_visible.iter_mut())
                .chain(lists)
            {
                v.origin = resident::origin(v.key, self.sections.min_y(), from)
                    .as_vec3()
                    .to_array();
            }
        }
        if self.animated_textures {
            let cull_inactive = !frame.title && !gpu_frame;
            let has_modes = self.animations.has_modes();
            // On GPU-culled and title frames (`!cull_inactive`), an unculled pass
            // updates every animated layer for `frame.ticks`, so repeated renders
            // of the same tick skip both the visibility walk and `animate`.
            // On CPU-culled frames (`cull_inactive`), we still gather visible
            // layers and skip `animate` only when every visible animated layer was
            // already processed on this tick; a previously culled sprite entering
            // view mid-tick still animates immediately instead of staying stale.
            if has_modes || !self.animated_tick.all_done_for(frame.ticks) {
                if cull_inactive {
                    self.active_animated_layers.fill(0);
                    let lists = self.world_views.sections.sections();
                    for v in visible.iter().chain(&shadow_visible).chain(lists) {
                        let s = self.sections.get(v.slot);
                        for &layer in &*s.animated_layers {
                            let layer = layer as usize;
                            self.active_animated_layers[layer / u64::BITS as usize] |=
                                1_u64 << (layer % u64::BITS as usize);
                        }
                    }
                    for v in visible_lods.iter().chain(shadow_lods.iter()) {
                        let tile = self.lods.listed(v);
                        // The mesh coming in too, while a stand-in is drawn in its place.
                        let (drawn, mesh) = (tile.drawn(), &*tile.mesh);
                        let next = (!std::ptr::eq(drawn, mesh)).then_some(mesh);
                        for s in std::iter::once(drawn).chain(next) {
                            for &layer in &*s.animated_layers {
                                let layer = layer as usize;
                                self.active_animated_layers[layer / u64::BITS as usize] |=
                                    1_u64 << (layer % u64::BITS as usize);
                            }
                        }
                    }
                    // Visibility is collected before terrain draw commands are recorded,
                    // so upload the current mask here and keep animation updates ahead
                    // of every draw in this command buffer.
                    if has_modes
                        || self
                            .animated_tick
                            .needs_culled_pass(frame.ticks, &self.active_animated_layers)
                    {
                        self.animate(&mut encoder, frame.ticks, true);
                    }
                } else {
                    // A GPU frame's walk leaves out the sections GPU culling draws:
                    // every layer animates.
                    self.animate(&mut encoder, frame.ticks, false);
                    if !has_modes {
                        self.animated_tick.mark_all(frame.ticks);
                    }
                }
            }
        }
        let listed = visible.len() + visible_lods.len();
        let shadow_lod_base = listed;
        let shadow_base = listed + shadow_lods.len();
        let viewed = shadow_base + shadow_visible.len();
        let instances = viewed + self.world_views.sections.sections().count();
        // A buffer a frame grows keeps the old one until the new one is made (#13624): without
        // the room for it, the frame is given up and nothing is recorded with what failed.
        if instances as u64 > self.instance_capacity {
            let capacity = (instances as u64).next_power_of_two();
            let usage = wgpu::BufferUsages::VERTEX
                | wgpu::BufferUsages::COPY_DST
                | wgpu::BufferUsages::STORAGE;
            let made = frame_targets::buffer(&self.device, "Section origins", capacity * 16, usage);
            let Some(buffer) = made else {
                return self.abandon_frame(frame_targets::Abandoned::grown(
                    encoder,
                    copies,
                    surface_frame,
                    fg_frames,
                    backstop,
                ));
            };
            self.instance_capacity = capacity;
            self.instances = buffer;
        }
        self.origins.clear();
        let sections = &self.sections;
        laps.lap("r_cameras");
        // `LevelRenderer.extractSectionDrawGroups`: each section's `getVisibility`. Once
        // nothing is fading (the usual frame), every section is whole without a lookup.
        let fading_in = self.sections_fading_in(fade_ms, now);
        let fading_over_lods = self.sections_fading_over_lods(now);
        let fade_code =
            move |section: &SectionGpu,
                  key: &SectionKey,
                  retiring: &crate::fast_hash::FxHashSet<SectionKey>| {
                if fading_over_lods {
                    section.fade(retiring.contains(key))
                } else {
                    0
                }
            };
        let visibility = move |section: &SectionGpu| {
            if !fading_in {
                return 1.0;
            }
            section_visibility(section.uploaded.as_ref(), fade_ms, now)
        };
        self.origins.reserve(
            visible.len()
                + visible_lods.len()
                + shadow_lods.len()
                + shadow_visible.len()
                + self.world_views.sections.sections().size_hint().0,
        );
        let lod_instances = visible_lods
            .iter()
            .chain(&shadow_lods)
            .map(lod::Visible::instance);
        if !fading_in && !fading_over_lods {
            for v in &visible {
                self.origins.push(section_instance(v.origin, 0, 1.0));
            }
            self.origins.extend(lod_instances);
            for v in &shadow_visible {
                self.origins.push(section_instance(v.origin, 0, 1.0));
            }
            for v in self.world_views.sections.sections() {
                self.origins.push(section_instance(v.origin, 0, 1.0));
            }
        } else {
            for (i, v) in visible.iter().enumerate() {
                if let Some(next) = visible.get(i + resident::PREFETCH_AHEAD) {
                    sections.prefetch(next.slot);
                }
                let section = sections.get(v.slot);
                let code = fade_code(section, &v.key, &self.lod_retiring);
                self.origins
                    .push(section_instance(v.origin, code, visibility(section)));
            }
            self.origins.extend(lod_instances);
            for v in &shadow_visible {
                self.origins.push(section_instance(
                    v.origin,
                    0,
                    visibility(sections.get(v.slot)),
                ));
            }
            for v in self.world_views.sections.sections() {
                let section = sections.get(v.slot);
                let code = fade_code(section, &v.key, &self.lod_retiring);
                self.origins
                    .push(section_instance(v.origin, code, visibility(section)));
            }
        }
        if !self.origins.is_empty() {
            self.uploads.buffer(
                &mut encoder,
                &self.instances,
                0,
                bytemuck::cast_slice(&self.origins),
            );
        }
        // `[displacement]`: the visible sections' solid quads, nearest first, for its grid to
        // take those it reaches.
        if let Some(n) = &mut self.external {
            // Visible sections are the first entries in the instance buffer, in draw order.
            let mut sections = visible
                .iter()
                .zip(&self.origins)
                .filter(|_| !frame.title)
                .filter_map(|(v, origin)| {
                    let s = self.sections.get(v.slot);
                    (s.solid > 0).then(|| external::Near {
                        buffer: self.arena.buffer(s.page),
                        looks: self.arena.looks(s.page),
                        base: s.solid_base(),
                        quads: s.solid,
                        origin: v.origin,
                        section_w: origin[3],
                    })
                });
            n.prepare_displacement(external::DisplacementPrepare {
                device: &self.device,
                queue: &self.queue,
                encoder: &mut encoder,
                sections: &mut sections,
                view_proj,
            });
        }
        // Solid sections front to back, then translucent ones back to front,
        // as one list of indirect draws over the section arena.
        self.draws.clear();
        self.draw_pages.clear();
        // Occlusion culling leaves the sections its last result did not see
        // to phase 2, after the others, with instance counts of 0. Whether
        // the frame has draws enough goes by the last one's.
        // A shader pack drawing terrain draws all of it: occlusion culling reads the depth of
        // Horizon's own terrain draw.
        let mesh_oom_backing_off = if self.mesh_oom_fallback_frames > 0 {
            self.mesh_oom_fallback_frames -= 1;
            true
        } else {
            false
        };
        let mesh_frame = surface_setup::mesh_shader::mesh_frame_allowed(
            &surface_setup::mesh_shader::MeshGateInputs {
                has_mesh_terrain: self
                    .mesh_terrain
                    .as_ref()
                    .is_some_and(|terrain| terrain.store.pages_fit_dispatch()),
                mesh_oom_backing_off,
                has_flat: self.flat.is_some(),
                visbuf_pages_fit: self.visbuf.is_none()
                    || self
                        .arena
                        .page_buffers()
                        .all(|(page, _)| page < visbuffer::MAX_PAGES),
                gpu_frame,
                world_warp: frame.world_warp.is_some(),
                msaa_on,
                title: frame.title,
                pack_terrain,
                terrain_looks: self.terrain_looks,
                has_external: self.external.is_some(),
                external_caps: self.executor,
                has_mirror_plane: mirror_plane.is_some(),
                has_shadow_view: shadow_view.is_some(),
                has_lods: !self.lods.is_empty(),
                cull_non_hiz_active: self.cull_on && self.cull_non_hiz_override,
                counters_frame: self.own_timing.as_ref().is_some_and(|t| t.counters_frame()),
            },
        );
        // Decide this frame's path before the tuner asks to cull every section. Flat
        // draws copy the CPU's lists alone, never the GPU culling or mesh shader lists.
        let want_flat = self.flat_on
            && !mesh_frame
            && !gpu_frame
            && self
                .flat
                .as_ref()
                .is_some_and(|f| listed >= f.min_sections || pack_terrain || shadow_view.is_some());
        // A flat camera's solid draws can use the quad culler's indirect index list.
        // Leave direct draws, emulated multi-draws and packs on their usual paths.
        let flat_quads = self.multi_draw_limit != 0
            && self.quad_cull.as_ref().is_some_and(|q| q.flat)
            && self.flat.as_ref().is_some_and(|f| !f.direct)
            && self.external.is_none()
            && !pack_post
            && shadow_view.is_none();
        // GPU culling's frames draw their solid quads in one pass.
        let split_solid = splits_solid(&self.info) && !msaa_on && !gpu_frame;
        // Quads are culled one by one in one pass only.
        let quads_able = !split_solid
            && (!want_flat || flat_quads)
            && self.visbuf.is_none()
            && mirror_plane.is_none()
            && (self.external.as_deref())
                .filter(|_| !frame.title)
                .and_then(|n| n.terrain_layers())
                .is_none();
        if let Some(quads) = &mut self.quad_cull {
            quads.begin_frame();
        }
        let quads_key = tune::Key {
            // The last frame's render size.
            pixels: {
                let [width, height] = self
                    .world_post
                    .size()
                    .unwrap_or([self.config.width, self.config.height]);
                width as f32 * height as f32
            },
            sections: self.sections.len() as f32,
            msaa: false,
        };
        let mut cull = self
            .cull
            .as_mut()
            .filter(|c| {
                // Its test boxes are drawn flat: a warped world would hide what it draws bent.
                self.cull_on
                    && frame.world_warp.is_none()
                    && !msaa_on
                    && !frame.title
                    && !pack_terrain
                    && self.multi_draw
                    // Occlusion is found from the camera, not the mirror's eye: the water
                    // mirror draws phase 2's sections whole, untested (`Flat::mirror_calls`,
                    // and the instance counts `indirect_upload` is given).
                    // It tests the CPU's lists, which leave out GPU culling's and mesh frames' sections.
                    && !gpu_frame
                    && !mesh_frame
                    && visible.len() >= c.min_sections
            })
            .and_then(|cull| {
                // The tuner uses the last frame's render size. Skip the sample when
                // switching between per-section draws and the flat layout.
                let always = quads_able
                    && self.drew_flat == want_flat
                    && cull.hiz_read_layout().is_some()
                    && self.quad_cull.as_mut().is_some_and(|q| {
                        q.tune_layout(want_flat);
                        q.wants(quads_key, Instant::now())
                    });
                cull.begin(&self.device, always).then_some(cull)
            });
        self.phase2_draws.clear();
        self.phase2_pages.clear();
        self.solid_runs.clear();
        self.phase2_runs.clear();
        // With `split_solid`, phase 1 goes the opaque quads of every list,
        // then the cutout ones (`Part`), each solid pass drawing its own:
        // `[..opaque_draws]`, then the rest; phase 2 likewise. A fading list's
        // quads all draw in the cutout pass. A split shader pack's two programs get the
        // same two groups on any GPU, each quad by its part alone, fading or not, and a
        // distant tile's quads in both (`solid_parts`).
        let parts_split = split_solid || pack_split;
        // The pack's two lists end at phase 1 (`TerrainList::SolidOpaque`): its terrain is
        // never occlusion culled.
        debug_assert!(
            !(pack_split && cull.is_some()),
            "a pack's terrain has no phase 2"
        );
        let parts = |fading: bool| solid_parts(parts_split, pack_split, fading, false);
        let (mut opaque_draws, mut phase2_opaque) = (0, 0);
        // In a GPU frame the GPU draws the solid quads of the whole sections within the
        // render distance that have records (`SectionGpu::gpu_draws_solid`), and the walk
        // listed those among them with translucent quads. Here stay those fading in or out
        // (`gpu_fading`), those without a record and those past the distance (far terrain's
        // cutout, and columns leaving).
        let from = resident::camera_column(camera);
        // Listed sections whose solid quads the pass draws: it counts them among the
        // sections it kept.
        let mut gpu_solid = 0;
        // The sections of `visible` with translucent quads, by their place in it: the sorting
        // loop below visits only these, not every visible section a second time.
        let mut translucent = std::mem::take(&mut self.translucent_scratch);
        translucent.clear();
        if mesh_frame {
            translucent.extend(0..visible.len() as u32);
        } else {
            for (i, v) in visible.iter().enumerate() {
                if let Some(next) = visible.get(i + resident::PREFETCH_AHEAD) {
                    self.sections.prefetch(next.slot);
                }
                let s = self.sections.get(v.slot);
                if s.translucent > 0 {
                    translucent.push(i as u32);
                }
                if gpu_frame
                    && s.gpu_draws_solid(crate::streaming::in_view_distance(
                        from, radius, v.key.0, v.key.2,
                    ))
                {
                    gpu_solid += 1;
                    continue;
                }
                let first_phase = cull.as_ref().is_none_or(|c| c.first(v.slot));
                let (draws, pages) = if first_phase {
                    (&mut self.draws, &mut self.draw_pages)
                } else {
                    (&mut self.phase2_draws, &mut self.phase2_pages)
                };
                let instances = u32::from(first_phase);
                let mut indices = 0;
                if !parts_split {
                    let start = draws.len();
                    facing_runs_from(
                        &s.sides,
                        eye,
                        mirror_low,
                        v.origin,
                        Quads::All,
                        |first, quads| {
                            indices += quads * 6;
                            let base = s.solid_base() + first * 4;
                            draws.push([quads * 6, instances, 0, base, i as u32]);
                            pages.push((s.page, None));
                        },
                    );
                    let len = draws.len() - start;
                    if first_phase {
                        opaque_draws += len;
                        self.solid_runs
                            .push_in(0, v.distance, s.page, start, len, [0; 3]);
                        if let Some(c) = &mut cull {
                            c.drawn(
                                i,
                                v.slot,
                                indices,
                                cull::section_box(self.sections.bounds(v.slot)),
                            );
                        }
                    } else if let Some(c) = &mut cull
                        && let Some(test) = c.deferred(
                            i,
                            v.slot,
                            len,
                            indices,
                            cull::section_box(self.sections.bounds(v.slot)),
                        )
                    {
                        phase2_opaque += len;
                        self.phase2_runs
                            .push_in(0, v.distance, s.page, start, len, [test, 0, 0]);
                    }
                    continue;
                }
                let parts = parts(fade_code(s, &v.key, &self.lod_retiring) != 0);
                // Each part's (group, first draw, draws).
                let mut runs = [(0, 0, 0); 2];
                for (run, &(group, part)) in runs.iter_mut().zip(parts) {
                    let start = draws.len();
                    facing_runs_from(&s.sides, eye, mirror_low, v.origin, part, |first, quads| {
                        indices += quads * 6;
                        let base = s.solid_base() + first * 4;
                        draws.push([quads * 6, instances, 0, base, i as u32]);
                        pages.push((s.page, None));
                    });
                    *run = (group, start, draws.len() - start);
                }
                let runs = &runs[..parts.len()];
                if first_phase {
                    for &(group, start, len) in runs {
                        if group == 0 {
                            opaque_draws += len;
                        }
                        self.solid_runs
                            .push_in(group, v.distance, s.page, start, len, [0; 3]);
                    }
                    if let Some(c) = &mut cull {
                        c.drawn(
                            i,
                            v.slot,
                            indices,
                            cull::section_box(self.sections.bounds(v.slot)),
                        );
                    }
                } else if let Some(c) = &mut cull {
                    // One test sees the section's draws in both passes.
                    let total: usize = runs.iter().map(|r| r.2).sum();
                    if let Some(test) = c.deferred(
                        i,
                        v.slot,
                        total,
                        indices,
                        cull::section_box(self.sections.bounds(v.slot)),
                    ) {
                        for &(group, start, len) in runs {
                            if group == 0 {
                                phase2_opaque += len;
                            }
                            let tag = [test, u32::from(group), 0];
                            self.phase2_runs
                                .push_in(group, v.distance, s.page, start, len, tag);
                        }
                    }
                }
            }
        }
        // Distant terrain tiles are occlusion tested as sections are, with their meshes'
        // bounds, but for those fading or with a stand-in (`lod::Tile::cull_bounds`).
        for (i, v) in visible_lods.iter().enumerate() {
            let tile = self.lods.listed(v);
            let s = tile.drawn();
            let index = visible.len() + i;
            let tested = cull.as_ref().and(tile.cull_bounds(v.fade));
            let slot = cull::TILE | tile.cull_slot;
            let first_phase = tested.is_none() || cull.as_ref().is_some_and(|c| c.first(slot));
            let (draws, pages) = if first_phase {
                (&mut self.draws, &mut self.draw_pages)
            } else {
                (&mut self.phase2_draws, &mut self.phase2_pages)
            };
            let instances = u32::from(first_phase);
            let mut indices = 0;
            let parts = solid_parts(parts_split, pack_split, v.fade != 0, true);
            let mut runs = [(0, 0, 0); 2];
            for (run, &(group, part)) in runs.iter_mut().zip(parts) {
                let start = draws.len();
                facing_runs_from(&s.sides, eye, mirror_low, v.origin, part, |first, quads| {
                    indices += quads * 6;
                    let base = s.solid_base() + first * 4;
                    draws.push([quads * 6, instances, 0, base, index as u32]);
                    pages.push((s.page, None));
                });
                *run = (group, start, draws.len() - start);
            }
            let runs = &runs[..parts.len()];
            let (Some(bounds), Some(c)) = (tested, &mut cull) else {
                for &(group, start, len) in runs {
                    if group == 0 {
                        opaque_draws += len;
                    }
                    self.solid_runs
                        .push_in(group, v.distance, s.page, start, len, [0; 3]);
                }
                continue;
            };
            if first_phase {
                for &(group, start, len) in runs {
                    if group == 0 {
                        opaque_draws += len;
                    }
                    self.solid_runs
                        .push_in(group, v.distance, s.page, start, len, [0; 3]);
                }
                c.drawn(index, slot, indices, bounds);
            } else {
                let total: usize = runs.iter().map(|r| r.2).sum();
                if let Some(test) = c.deferred(index, slot, total, indices, bounds) {
                    for &(group, start, len) in runs {
                        if group == 0 {
                            phase2_opaque += len;
                        }
                        let tag = [test, u32::from(group), 0];
                        self.phase2_runs
                            .push_in(group, v.distance, s.page, start, len, tag);
                    }
                }
            }
        }
        // Phase 2's draws are tested where grouping left them.
        let runs = self
            .phase2_runs
            .regroup(&mut self.phase2_draws, &mut self.phase2_pages, 0);
        if let Some(c) = &mut cull {
            for r in runs {
                c.place(r.tag[0], r.tag[1], r.start, r.len);
            }
        }
        self.solid_runs
            .regroup(&mut self.draws, &mut self.draw_pages, 0);
        let phase1_draws = self.draws.len() as u32;
        // Draws `[..opaque_end]` hold opaque quads, `[cutout_start..phase1_draws]` cutout ones.
        let (opaque_end, cutout_start) = if parts_split {
            (opaque_draws, opaque_draws)
        } else {
            (phase1_draws as usize, 0)
        };
        self.draws.extend_from_slice(&self.phase2_draws);
        self.draw_pages.extend_from_slice(&self.phase2_pages);
        let culling = cull.is_some();
        // The water mirror cuts away what lies below the water plane, so a section wholly under
        // it has nothing to show there: by a draw's first instance, its place in `visible`
        // (distant terrain tiles, after the sections, are kept). Wholly by its mesh's top, which
        // a model reaching out of its cell puts above the section; one without bounds is kept.
        let water = mirror_plane.map(|p| p - camera.y as f32);
        // Each visible section's top, camera-relative, read now: the sections change below.
        // Only occlusion culling's draws ask, so only then (none: every section is kept).
        let mut tops = std::mem::take(&mut self.water_tops_scratch);
        tops.clear();
        if water.is_some() && culling {
            tops.extend(visible.iter().map(|v| {
                let top = self
                    .sections
                    .bounds(v.slot)
                    .map_or(f32::INFINITY, |b| b[1].y);
                v.origin[1] + top
            }));
        }
        let above_water =
            |index: u32| water.is_none_or(|w| tops.get(index as usize).is_none_or(|&top| top >= w));
        let solid_draws = self.draws.len() as u32;
        // Phase 2's draws `[phase1_draws..phase2_cutout]` hold opaque quads, the rest
        // cutout ones (without the split, all of them go through one pipeline).
        let phase2_cutout = phase1_draws + phase2_opaque as u32;
        laps.lap("r_section_groups");
        // LevelRenderer: nearby sections each frame, plus a rotating eighth
        // (at least 15) of the visible list. Cached views avoid needless sorts.
        // Under OIT, every stage blends commutatively (Max / Add), so when OIT
        // targets are already fitted and no flat/shadow/mirror consumer reads
        // `sorted_indices`, skip CPU quad sorting and draw with sequential
        // `self.indices` grouped by arena page for single-call multi-draw batching.
        // The size the world target will have this frame, not merely the one
        // it has now: when `prepare` is about to create a scaled target, the
        // current OIT targets do not match it yet, so the unsorted fast path
        // must wait (its fallback would otherwise emit sequential draws).
        let oit_expected_size = self.world_post.incoming_size(
            [self.config.width, self.config.height],
            fg || msaa_on,
            false,
        );
        let oit_unsorted = !frame.title
            && self.improved_transparency_runs()
            && !pack_post
            && self.executor.is_none()
            && mirror.is_none()
            && shadow_view.is_none()
            && !(self.flat.is_some() && self.flat_on && !mesh_frame && !gpu_frame)
            && !self.world_post.will_replace_target(
                [self.config.width, self.config.height],
                fg || msaa_on,
                false,
            )
            && self
                .oit
                .as_ref()
                .is_some_and(|o| o.ready_for(oit_expected_size));
        self.translucent_draws.clear();
        // Under OIT every section is unsorted and draws by page: none needs the shared range.
        let shared_quads = self.shared_quads.filter(|_| !oit_unsorted);
        let mut any_opaque_translucent = false;
        let mut oit_first_page: Option<(u32, Option<u32>)> = None;
        let mut oit_multi_page = false;
        let count = visible.len() + visible_lods.len();
        let budget = (count / 8).max(15).min(count);
        self.translucency_cursor %= count.max(1);
        for (at, &i) in translucent.iter().enumerate().rev() {
            if let Some(next) = at.checked_sub(resident::PREFETCH_AHEAD) {
                self.sections
                    .prefetch(visible[translucent[next] as usize].slot);
            }
            let (i, v) = (i as usize, &visible[i as usize]);
            let s = self.sections.get_mut(v.slot);
            if s.translucent == 0 {
                continue;
            }
            any_opaque_translucent |= s.has_opaque_translucent;
            let (page, first) = (s.translucent_at.0, s.translucent_base());
            if (s.sorted_indices.is_none() || oit_unsorted) && s.translucent <= self.index_quads {
                if oit_unsorted && s.sorted_indices.is_some() {
                    // The cached order goes stale while sorting is skipped:
                    // forget it so the first classic frame after OIT resorts
                    // instead of reusing the pre-OIT order.
                    s.sort.forget();
                }
                let (index_page, index_start) = unsorted_indices(s.translucent, shared_quads);
                let pages = (page, Some(index_page));
                if let Some(first_pages) = oit_first_page {
                    oit_multi_page |= pages != first_pages;
                } else {
                    oit_first_page = Some(pages);
                }
                self.translucent_draws.push((
                    v.distance,
                    i,
                    [s.translucent * 6, 1, index_start, first, i as u32],
                    pages,
                ));
                continue;
            }
            if let Some((index_page, index_start)) = s.sorted_indices {
                let nearby = (v.key.0 - camera_section.0).abs() <= 2
                    && (v.key.1 - camera_section.1).abs() <= 2
                    && (v.key.2 - camera_section.2).abs() <= 2;
                let scheduled = (i + count - self.translucency_cursor) % count < budget;
                let origin = [
                    v.key.0 * 16,
                    self.layout.min_y() + v.key.1 * 16,
                    v.key.2 * 16,
                ];
                if (!s.sort.is_sorted() || nearby || scheduled)
                    && let Some(indices) =
                        s.sort
                            .update(camera.to_array(), origin, &mut self.translucent_sorter)
                {
                    self.uploads.buffer(
                        &mut encoder,
                        self.sorted_indices.buffer(index_page),
                        index_start * 4,
                        bytemuck::cast_slice(indices),
                    );
                }
                let pages = (page, Some(index_page));
                if let Some(first_pages) = oit_first_page {
                    oit_multi_page |= pages != first_pages;
                } else {
                    oit_first_page = Some(pages);
                }
                self.translucent_draws.push((
                    v.distance,
                    i,
                    [s.translucent * 6, 1, index_start as u32, first, i as u32],
                    pages,
                ));
            }
        }
        self.translucent_scratch = translucent;
        // Sections went back to front (`visible` is sorted by distance, then
        // key): tiles' water only needs sorting in when there is some.
        let section_translucent = self.translucent_draws.len();
        for (i, v) in visible_lods.iter().enumerate() {
            let instance = visible.len() + i;
            let s = self.lods.listed_mut(v).drawn_mut();
            if s.translucent == 0 {
                continue;
            }
            any_opaque_translucent |= s.has_opaque_translucent;
            let (page, first) = (s.translucent_at.0, s.translucent_base());
            if (s.sorted_indices.is_none() || oit_unsorted) && s.translucent <= self.index_quads {
                if oit_unsorted && s.sorted_indices.is_some() {
                    // As for sections above: the cached order goes stale
                    // while sorting is skipped under OIT.
                    s.sort.forget();
                }
                let (index_page, index_start) = unsorted_indices(s.translucent, shared_quads);
                let pages = (page, Some(index_page));
                if let Some(first_pages) = oit_first_page {
                    oit_multi_page |= pages != first_pages;
                } else {
                    oit_first_page = Some(pages);
                }
                self.translucent_draws.push((
                    v.distance,
                    instance,
                    [s.translucent * 6, 1, index_start, first, instance as u32],
                    pages,
                ));
                continue;
            }
            if let Some((index_page, index_start)) = s.sorted_indices {
                let scheduled = (instance + count - self.translucency_cursor) % count < budget;
                if (!s.sort.is_sorted() || scheduled)
                    && let Some(indices) = s.sort.update_lod(
                        camera.to_array(),
                        v.key.origin(),
                        &mut self.translucent_sorter,
                    )
                {
                    self.uploads.buffer(
                        &mut encoder,
                        self.sorted_indices.buffer(index_page),
                        index_start * 4,
                        bytemuck::cast_slice(indices),
                    );
                }
                let pages = (page, Some(index_page));
                if let Some(first_pages) = oit_first_page {
                    oit_multi_page |= pages != first_pages;
                } else {
                    oit_first_page = Some(pages);
                }
                self.translucent_draws.push((
                    v.distance,
                    instance,
                    [
                        s.translucent * 6,
                        1,
                        index_start as u32,
                        first,
                        instance as u32,
                    ],
                    pages,
                ));
            }
        }
        if oit_unsorted {
            // Only sort when sections span multiple arena pages; single-page
            // frames already issue in one multi-draw call with zero CPU sort cost.
            if oit_multi_page {
                self.translucent_draws
                    .sort_unstable_by_key(|&(distance, instance, _, pages)| {
                        (pages, distance, instance)
                    });
            }
        } else if self.translucent_draws.len() > section_translucent {
            // Distant water goes after the near chunks', and replaced tiles' after all: each is a
            // hair behind the one before, so depth leaves it only where that one has none. Back to
            // front together, a far tile's water under a near chunk's (one fading in, or brought
            // into view by a longer render distance) blended twice and looked opaque. The cost: far
            // water just behind near water shows no surface of its own there.
            // Sections are back to front already.
            let tiles = &mut self.translucent_draws[section_translucent..];
            lod::water_order(tiles, |instance| visible_lods[instance - visible.len()].old);
        }
        for &(_, _, draw, pages) in &self.translucent_draws {
            self.draws.push(draw);
            self.draw_pages.push(pages);
        }
        self.translucency_cursor += budget;
        let translucent_draws = self.draws.len() as u32 - solid_draws;
        let section_draws = self.draws.len();
        let ShadowRanges {
            shadow_first,
            shadow_opaque_end,
            shadow_solid,
            shadow_translucent,
        } = self.list_shadow_draws(
            shadow_view.as_ref(),
            &shadow_visible,
            &shadow_lods,
            shadow_base,
            shadow_lod_base,
            pack_shadow_split,
        );
        // Each world view's draws after them (`view_sections`).
        let (lists, draws) = (&mut self.world_views.sections, &mut self.draws);
        lists.push_draws(
            &self.sections,
            draws,
            &mut self.draw_pages,
            self.index_quads,
            viewed as u32,
        );
        laps.lap("r_nearby");
        // Metal replays a multi-draw as one draw call per entry.
        let mut section_draw_calls = if self.multi_draw && self.info.backend != wgpu::Backend::Metal
        {
            (0..section_draws)
                .filter(|&i| {
                    i == 0
                        || i == phase1_draws as usize
                        || i == solid_draws as usize
                        || self.draw_pages[i] != self.draw_pages[i - 1]
                })
                .count()
        } else {
            section_draws
        };
        // GPU culling's draw calls, one per page; its draws come back with its statistics
        // (`GpuCulling::copy_stats`).
        if gpu_frame && let Some(gpu) = &self.gpu_culling {
            section_draw_calls += gpu.draw_calls();
        }
        let debug_depth = frame.debug_lines.len() as u32;
        let debug_opaque = frame
            .debug_lines
            .iter()
            .filter(|l| debug_line_opaque(l))
            .count() as u32;
        let debug_top = frame.debug_lines_on_top.len() as u32;
        let crosshair = frame.debug_crosshair.len() as u32;
        if debug_depth + debug_top + crosshair > 0 {
            let needed = u64::from(debug_depth + debug_top + crosshair);
            if needed > self.debug_line_capacity {
                let capacity = needed.next_power_of_two();
                let usage = wgpu::BufferUsages::VERTEX | wgpu::BufferUsages::COPY_DST;
                let made = frame_targets::buffer(&self.device, "Debug lines", 32 * capacity, usage);
                let Some(buffer) = made else {
                    return self.abandon_frame(frame_targets::Abandoned::grown(
                        encoder,
                        copies,
                        surface_frame,
                        fg_frames,
                        backstop,
                    ));
                };
                self.debug_line_capacity = capacity;
                self.debug_line_buffer = buffer;
            }
            let lines = &mut self.debug_lines_scratch;
            lines.clear();
            lines.extend(
                debug_lines_opaque_first(frame.debug_lines)
                    .chain(frame.debug_lines_on_top)
                    .chain(frame.debug_crosshair)
                    .copied(),
            );
            self.uploads.buffer(
                &mut encoder,
                &self.debug_line_buffer,
                0,
                bytemuck::cast_slice(lines),
            );
        }
        self.weather.prepare(
            &self.device,
            &mut encoder,
            &mut self.uploads,
            frame.weather,
            frame.weather_time,
        );
        let pack = self.pack_blocks(frame, fog, globals.fog_ends, &globals);
        // Draw native world primitives with the world’s jittered projection and pixel widths.
        let world_primitives = !frame.title && {
            let (uploads, encoder) = (&mut self.uploads, &mut encoder);
            self.world_primitives
                .set_core_blocks(&pack, views.primary(), pose, jitter, fog_color);
            self.world_primitives
                .set_world_warp(WorldWarp::uniform(frame.world_warp));
            self.world_primitives.prepare(
                &self.device,
                &mut |buffer, offset, bytes| uploads.buffer(encoder, buffer, offset, bytes),
                &frame.world_primitives,
                jittered,
                [self.config.width, self.config.height],
                &self.entity_atlas,
            )
        };
        self.prepare_hand_pipelines(&mut encoder, &frame.world_primitives.pipelines);
        self.write_core_text(&pack, frame.hud, views.primary(), pose, jitter, fog_color);
        let outline_edges = frame.outline.len().min(MAX_OUTLINE_EDGES as usize);
        if outline_edges > 0 {
            // The same per-line colour and pixel width layout as the gizmo lines. A high
            // contrast outline is two strokes: the black one first, the bright one after it.
            outline_vertices_into(
                &frame.outline[..outline_edges],
                camera,
                &mut self.outline_edges_scratch,
            );
            let width = outline_width(self.config.width);
            let edges = &self.outline_edges_scratch;
            let lines = &mut self.outline_lines_scratch;
            lines.clear();
            let stroke = |color: u32, width: f32, lines: &mut Vec<[f32; 8]>| {
                for e in edges {
                    let mut line = [0.0; 8];
                    line[..6].copy_from_slice(e);
                    line[6] = f32::from_bits(color);
                    line[7] = width;
                    lines.push(line);
                }
            };
            // A custom outline (PvP & HUD) takes the bright stroke's colour, scales both widths.
            let (custom, scale) = frame.look.outline.map_or((None, 1.0), |o| (Some(o.0), o.1));
            if frame.outline_high_contrast {
                stroke(0xff00_0000, 7.0 * scale, lines);
                stroke(custom.unwrap_or(0xff57_ffe1), width * scale, lines);
            } else {
                stroke(custom.unwrap_or(0x6600_0000), width * scale, lines);
            }
            self.uploads
                .buffer(&mut encoder, &self.outline, 0, bytemuck::cast_slice(lines));
            if let Some(core) = &self.core_lines {
                let data = core_lines::uniforms(
                    pack.globals,
                    views.primary(),
                    pose,
                    jitter,
                    globals.outline_params[3],
                    fog_color,
                    pack.fog,
                );
                self.uploads.buffer(&mut encoder, core.uniform(), 0, &data);
            }
        }
        // A pack's core/sky and core/stars: the disc with the sky colour, the stars with their
        // brightness, both turned with the camera only (SkyRenderer's model view).
        if let Some(core) = &self.core_sky
            && !frame.title
        {
            let (block, fog) = (pack.globals, pack.fog);
            let view = views.primary();
            // Far enough for the disc's rim, 512 out: the sky draws without a depth test.
            let fov = (2.0 * view.tan_half_fov.atan()).to_degrees();
            let projection = jitter * world_projection(fov, view.aspect, 2048.0) * pose;
            let [r, g, b, ..] = frame.sky.sky_color;
            let sky =
                core_sky::uniforms(block, projection, view.view, [r, g, b, 1.0], fog_color, fog);
            let stars = frame.stars.map(|(rotation, brightness)| {
                let b = brightness.clamp(0.0, 1.0);
                core_sky::uniforms(
                    block,
                    projection,
                    view.view * rotation,
                    [b; 4],
                    fog_color,
                    fog,
                )
            });
            let sunrise_color = frame.sky.sunrise_color;
            let sunrise = (core.draws_sunrise()
                && sunrise_color[3] > 0.001
                && !frame.celestial_visibility.hide_sunrise)
                .then(|| {
                    core_sky::uniforms(
                        block,
                        projection,
                        core_sky::sunrise_model_view(
                            view.view,
                            frame.sky.sun_angle,
                            sunrise_color[3],
                        ),
                        sunrise_color,
                        fog_color,
                        fog,
                    )
                });
            core.prepare(
                &mut self.uploads,
                &mut encoder,
                &sky,
                stars.as_deref(),
                sunrise.as_deref(),
            );
        }
        let skin = frame.skin.filter(|skin| match &mut self.entity_skin {
            Some(skinner) => skinner.register(&self.device, &mut self.uploads, &mut encoder, skin),
            None => false,
        });
        let pack_skin = !frame.title
            && skin.is_some()
            && self
                .pack_post
                .as_ref()
                .and_then(|(_, post)| post.as_ref())
                .is_some_and(|post| post.skins_entities());
        // While a shader pack draws entities, the runs of `entity_spans` its programs draw are
        // left out of Horizon's own entity draw.
        let mut entities = frame.entities;
        let mut pack_entities = false;
        if !frame.title
            && let Some((_, Some(post))) = &mut self.pack_post
            && post.has_entities()
        {
            pack_entities = true;
            post.prepare_entities(
                &self.device,
                &self.queue,
                frame.entities,
                frame.entity_spans,
                frame.crumbling_sprite,
                frame.end_portal_sprites[1],
                &mut self.pack_entity_rest,
                skin.filter(|_| pack_skin),
                (frame.entity_motion, frame.entity_motion_posed),
            );
            entities = &self.pack_entity_rest;
        }
        // The world's targets: the screen, or the scaled target of `post`.
        // One of Horizon's own packs reads the same world target.
        let native_post = !frame.title && self.executor.is_some();
        let pack_reads_world = pack_post || native_post;
        // Before the frame chooses how it draws translucent things: the world's size decides
        // whether improved transparency has the room for its targets.
        let world_window = [self.config.width, self.config.height];
        let world_always = pack_reads_world || fg || msaa_on;
        // Release occlusion culling's retained depth view and Hi-Z pyramid before
        // `world_post.prepare` drops and replaces a scaled target so the old
        // depth texture's memory is freed before allocating the replacement.
        if self
            .world_post
            .will_replace_target(world_window, world_always, pack_post)
            && let Some(cull) = &mut self.cull
        {
            cull.forget_depth();
        }
        let scaled = self
            .world_post
            .prepare(&self.device, world_window, world_always, pack_post);
        // A Java shader pack rebuilds the picture from its own buffers, over whatever the world
        // pass drew: see-through text and mods' primitives (every stage in order) draw over its
        // output instead. A pack that draws no geometry and reads no depth keeps the world pass's
        // picture, and leaves its own depth unwritten: they stay in the world pass then.
        let pack_writes_depth = (self.pack_post.as_ref())
            .and_then(|p| p.1.as_ref())
            .is_some_and(|p| p.writes_depth());
        let pack_redraws_world = pack_post && pack_writes_depth && scaled.is_some();
        let primitives_after_pack = world_primitives && pack_redraws_world;
        let pass_primitives = world_primitives && !primitives_after_pack;
        // The over-pack pass's converted depth outlives frames that draw nothing there, so a name
        // or a mod drawing on some frames only doesn't make it again each time; without a pack
        // writing depth, nothing is kept.
        if let Some(primitives) = &mut self.pack_primitives {
            let pack_depth = pack_post
                && pack_writes_depth
                && (self.pack_post.as_ref())
                    .and_then(|p| p.1.as_ref())
                    .is_some_and(|p| p.depth_texture().is_some());
            if pack_depth {
                primitives.keep_for([target_texture.width(), target_texture.height()]);
            } else {
                primitives.release();
            }
        }
        // GameRenderer.useImprovedTransparency. A shader pack keeps its own
        // path. Without the room for its targets (#13624) this frame draws translucent things
        // the ordinary way.
        let mut oit_on = !frame.title && self.improved_transparency_runs();
        if oit_on {
            let size = self
                .world_post
                .size()
                .filter(|_| scaled.is_some())
                .unwrap_or([self.config.width, self.config.height]);
            let (device, layout, sprites) =
                (&self.device, &self.terrain_layout, self.terrain_sprites);
            let clouds = [0, 1].map(|i| self.cloud_pipeline.get_bind_group_layout(i));
            let format = self.output.frame.format;
            let flat = self
                .flat
                .as_ref()
                .map(|f| f.translucent.get_bind_group_layout(1));
            let features = [
                self.entity_pipeline.get_bind_group_layout(0),
                self.weather.pipeline().get_bind_group_layout(1),
                self.border_pipeline.get_bind_group_layout(0),
            ];
            oit_on = self
                .oit
                .get_or_insert_with(|| {
                    oit::Oit::new(
                        device,
                        layout,
                        flat.as_ref(),
                        [&features[0], &features[1], &features[2]],
                        [&clouds[0], &clouds[1]],
                        sprites,
                        format,
                    )
                })
                .fit(&self.device, size);
        }
        // Off for want of room (#13624): its targets are let go until the size changes.
        if !oit_on
            && let Some(oit) = &mut self.oit
            && oit.no_room
        {
            oit.let_go();
        }
        self.cracks_transparent = oit_on && !hdr_gain;
        // The particle quads the game handed over as records (`stage_particle_quads`) go where
        // their vertices would have been. `expands_particles` kept them vertices where a pack or a
        // native pack's entity runs read the stream; a frame where one started since leaves them
        // out rather than put them anywhere else.
        let particles_placed =
            !self.particle_quads.is_empty() && !pack_entities && self.entity_batch.kinds.is_empty();
        // Their vertices are written on the GPU after the upload (`ParticleExpand`), or by the
        // batch: without the pass, and while the ray scene's entity layer uploads the batch
        // again (`ray_prepare`). The records buffer is grown first: where its allocation
        // fails the batch writes the vertices, so the upload never skips a room no dispatch
        // fills.
        let particle_count = self.particle_quads.len();
        let particles_on_gpu = particles_placed
            && self.particle_expand.is_some()
            && !self.traces_entities()
            && self
                .particle_expand
                .as_mut()
                .is_some_and(|expand| expand.ensure_records(&self.device, particle_count));
        let particle_room = particles_placed.then_some(entity_batch::ParticleRoom {
            quads: &self.particle_quads,
            expand: !particles_on_gpu,
        });
        let [
            entity_quads,
            text_quads,
            crumbling_quads,
            translucent_crumbling_quads,
            water_mask_quads,
            swirl_quads,
            shadow_quads,
            translucent_particle_quads,
            translucent_item_quads,
            oit_entity_quads,
            fluid_quads,
            world_text_quads,
            world_text_offset_quads,
            native_solid_quads,
            native_cutout_quads,
            native_cutout_mipped_quads,
            native_translucent_quads,
            dynamic_opaque_quads,
            dynamic_translucent_quads,
        ] = self.entity_batch.update_with_particles(
            entities,
            frame.additive,
            frame.hand,
            frame.see_through,
            oit_on,
            particle_room,
        );
        let oit_world_text = oit_on
            && self
                .core_text
                .as_ref()
                .is_some_and(core_text::CoreText::routes_normal);
        // A Horizon pack's entity stage lights the first-person hand where Horizon draws it, over
        // the finished frame (`draw_overlay`), with the stage's colour-only pipeline built in the
        // overlays' format. Only where that frame holds vanilla's gamma (no linear blend) and is
        // the real one alone (no HDR output, no made frame of Horizon's): else the hand stays
        // Horizon's.
        let stage_hand = frame.hand.len() >= 4
            && !pack_draws_hand
            && !fg_own
            && self.hdr.is_none()
            && !self.output.frame.linear_light
            && (self.external.as_deref())
                .filter(|_| !frame.title)
                .and_then(|n| n.entity_layers())
                .and_then(|l| l.hand(self.output.frame.overlay_format))
                .is_some();
        let scene_hand = frame.hand.len() >= 4
            && !pack_draws_hand
            && scene_hand_allowed(taa, self.world_post.taa, fg)
            && scaled.is_some()
            && (self.external.as_deref())
                .filter(|_| !frame.title)
                .and_then(|n| n.entity_layers())
                .is_some_and(|l| l.hand_scene.is_some());
        if stage_hand || scene_hand {
            self.entity_batch.stage_hand(&self.hand_materials);
        }
        // The posed models' vertices come first: the ordinary entities' draw takes them in.
        let posed = if pack_skin {
            0
        } else {
            skin.map_or(0, |s| s.vertices)
        };
        let entity_quads = entity_quads + posed / 4;
        let weather_quads = frame.weather.len() as u32 / 4;
        let world_quads = entity_quads
            + text_quads
            + crumbling_quads
            + translucent_crumbling_quads
            + water_mask_quads
            + swirl_quads
            + shadow_quads
            + translucent_particle_quads
            + translucent_item_quads
            + oit_entity_quads
            + fluid_quads
            + world_text_quads
            + world_text_offset_quads
            + native_solid_quads
            + native_cutout_quads
            + native_cutout_mipped_quads
            + native_translucent_quads
            + dynamic_opaque_quads
            + dynamic_translucent_quads;
        laps.lap("r_draw_lists");
        // Where the tail of materials the classic and the improved passes
        // both draw ends: the shadows, particles and items count back from it.
        let base_quads = world_quads
            - oit_entity_quads
            - fluid_quads
            - world_text_quads
            - world_text_offset_quads
            - native_solid_quads
            - native_cutout_quads
            - native_cutout_mipped_quads
            - native_translucent_quads
            - dynamic_opaque_quads
            - dynamic_translucent_quads;
        let counts = QuadCounts {
            entity_quads,
            text_quads,
            crumbling_quads,
            translucent_crumbling_quads,
            water_mask_quads,
            swirl_quads,
            shadow_quads,
            translucent_particle_quads,
            translucent_item_quads,
            oit_entity_quads,
            fluid_quads,
            world_text_quads,
            world_text_offset_quads,
            native_solid_quads,
            native_cutout_quads,
            native_cutout_mipped_quads,
            native_translucent_quads,
            dynamic_opaque_quads,
            dynamic_translucent_quads,
            posed,
            world_quads,
            base_quads,
        };
        let pack_draws_clouds = pack_post
            && self
                .pack_post
                .as_ref()
                .and_then(|p| p.1.as_ref())
                .is_some_and(|p| p.has_clouds());
        // A native mod replacing the clouds (`world_clouds`) draws them itself in the classic
        // pass below, so the vanilla mesh is not prepared or uploaded for it. Under the OIT
        // composite the hook is not called and the vanilla clouds stay, and a shader pack's
        // cloud program still draws the vanilla mesh.
        let mod_clouds = native_render::world_clouds_hooked() && !oit_on && !pack_draws_clouds;
        let Some(PreparedClouds {
            indirect: cloud_draw,
            quads: cloud_quads,
            alpha: cloud_alpha,
            ranges: cloud_range_buf,
            range_count: cloud_range_count,
        }) = self.prepare_clouds(
            &mut encoder,
            frame,
            &view,
            mod_clouds,
            pack_draws_clouds,
            oit_on,
        )
        else {
            return self.abandon_frame(frame_targets::Abandoned::grown(
                encoder,
                copies,
                surface_frame,
                fg_frames,
                backstop,
            ));
        };
        // Taken again: the call above needs all of `self`.
        let entities = if pack_entities {
            &self.pack_entity_rest[..]
        } else {
            frame.entities
        };
        let cloud_ranges = &cloud_range_buf[..cloud_range_count];
        let clouds_in_view = cloud_draw.is_some() || !cloud_ranges.is_empty();
        // OIT clouds are gated on a positive `cloud_alpha` on the CPU so the
        // depth-bounds fragment shader needs no `discard` and keeps Early-Z.
        // Faint positive alpha still runs every stage (its transmittance and
        // colour contribution below 0.01 is preserved, as before).
        let oit_clouds_visible = clouds_in_view && cloud_alpha > 0.0;
        self.lightning.prepare(
            &self.device,
            &mut self.uploads,
            &mut encoder,
            &frame.lightning,
            camera,
        );
        // Frame generation's made frame draws its own hand, halfway, after the others.
        let made_hand_start = self.entity_batch.combined.len();
        let made_hand_vertex = (posed as usize + made_hand_start) as i32;
        if fg_own {
            self.frame_gen
                .halfway_hand(frame.hand, hand_view, &mut self.entity_batch.combined);
            self.frame_gen.track_entities(
                &self.device,
                &self.entity_atlas,
                frame.entities,
                frame.entity_motion,
                frame.camera,
            );
        }
        if !frame.hand.is_empty() && !pack_draws_hand && !stage_hand && !scene_hand {
            self.entity_batch.set_hand_uv_origins(made_hand_start);
        }
        if !frame.title && self.draws_motion_guide() {
            let atlas = &self.entity_atlas;
            let device = &self.device;
            (self
                .motion_guide
                .get_or_insert_with(|| motion_guide::MotionGuide::new(device, atlas)))
            .track(
                frame.entities,
                frame.entity_motion,
                frame.camera,
                self.world_post.has_camera_cut(),
            );
        }
        let hand_quads = (frame.hand.len() / 4) as u32;
        let additive_quads = (frame.additive.len() / 4) as u32 - self.entity_batch.moved_additive;
        let see_through_quads = (frame.see_through.len() / 4) as u32;
        let see_through_after_pack = see_through_quads > 0 && pack_redraws_world;
        // Keep the shadow-only range together after the made frame's hand.
        self.entity_batch.append_shadow_only(frame.shadow_only);
        let mut shadow_only_quads = (frame.shadow_only.len() / 4) as u32;
        // Moving faded models out of the ordinary draw must still let a native pack's
        // entity_shadow decide whether they cast. Its second range ends at outline_base.
        if self.native_entity_shadow()
            && let Some((first, count)) = self.entity_batch.classic_models()
        {
            self.entity_batch
                .combined
                .extend_from_within(first as usize * 4..(first + count) as usize * 4);
            shadow_only_quads += count;
        }
        // The outline pass reads the posed silhouettes after the CPU stream.
        // Standalone skins follow them, in their own texture runs.
        let outline_base = posed + self.entity_batch.combined.len() as u32;
        let outlined = skin.map_or(0, |s| s.outline_vertices);
        let cutouts = skin.map_or(0, |s| s.cutout_vertices());
        let entity_vertices = u64::from(outline_base) + u64::from(outlined) + u64::from(cutouts);
        if entity_vertices > self.entity_capacity {
            let capacity = entity_vertices.next_power_of_two();
            let size = capacity * std::mem::size_of::<Vertex>() as u64;
            let usage = self.entity_usage();
            let made = frame_targets::buffer(&self.device, "Entity vertices", size, usage);
            let Some(buffer) = made else {
                return self.abandon_frame(frame_targets::Abandoned::grown(
                    encoder,
                    copies,
                    surface_frame,
                    fg_frames,
                    backstop,
                ));
            };
            self.entity_capacity = capacity;
            self.entity_buffer = buffer;
        }
        // The pass binds the whole entity buffer and its records as storage. Past the device's
        // limits that is a validation error, so the batch writes the room this frame instead.
        let particles_on_gpu = if particles_on_gpu
            && !particle_expand::binds(
                &self.device.limits(),
                self.entity_buffer.size(),
                self.particle_quads.len(),
            ) {
            self.entity_batch.expand_particle_room(&self.particle_quads);
            false
        } else {
            particles_on_gpu
        };
        let all_entities = &self.entity_batch.combined;
        if !all_entities.is_empty() {
            // The particles' room is left out: the GPU writes it (below).
            let rooms = match particles_on_gpu {
                true => self.entity_batch.particle_room,
                false => [(0, 0); 2],
            };
            let vertex = std::mem::size_of::<Vertex>() as u64;
            let mut from = 0;
            for (first, vertices) in
                rooms.map(|(first, vertices)| (first as usize, vertices as usize))
            {
                if vertices == 0 {
                    continue;
                }
                if first > from {
                    self.uploads.buffer(
                        &mut encoder,
                        &self.entity_buffer,
                        (u64::from(posed) + from as u64) * vertex,
                        bytemuck::cast_slice(&all_entities[from..first]),
                    );
                }
                from = from.max(first + vertices);
            }
            if all_entities.len() > from {
                self.uploads.buffer(
                    &mut encoder,
                    &self.entity_buffer,
                    (u64::from(posed) + from as u64) * vertex,
                    bytemuck::cast_slice(&all_entities[from..]),
                );
            }
        }
        if particles_on_gpu && let Some(expand) = &mut self.particle_expand {
            let rooms = self
                .entity_batch
                .particle_room
                .map(|(first, _)| posed + first);
            expand.dispatch(
                &self.device,
                &mut self.uploads,
                &mut encoder,
                &self.particle_quads,
                rooms,
                &self.entity_buffer,
            );
        }
        if pack_entities {
            // The pack replaced `frame.entities`. A staged cut indexes the original stream,
            // and the game does not stage one while that pack is loaded.
            self.prepared_draws.clear();
        }
        if let Some(models) = self.core_models.as_mut()
            && !pack_entities
            && !pack_skin
            && !frame.title
        {
            let lights = [
                glam::Vec3::new(0.2, 1.0, -0.7).normalize(),
                glam::Vec3::new(-0.2, if frame.nether_lighting { -1.0 } else { 1.0 }, 0.7)
                    .normalize(),
            ];
            let primary = views.primary();
            let uniforms = core_models::Uniforms::new(
                pack.globals,
                jitter * primary.projection * pose,
                primary.view,
                fog_color,
                pack.fog,
                lights,
                self.output.frame.linear_light,
            )
            .with_dynamic_lights(frame.dynamic_lights);
            models.prepare(
                &self.queue,
                &mut encoder,
                &uniforms,
                skin,
                posed,
                &self.entity_batch.combined[..((entity_quads * 4 - posed) as usize)],
            );
        }
        if !self.block_instances.is_empty() && self.block_draws.get().is_none() {
            let _ = self.ensure_block_draws();
        }
        let uploaded = match self.block_draws.get_mut() {
            Some(draws) => draws.upload(
                &self.device,
                &mut self.uploads,
                &mut encoder,
                &mut self.block_instances,
            ),
            None => self.block_instances.is_empty(),
        };
        if !uploaded {
            return self.abandon_frame(frame_targets::Abandoned::grown(
                encoder,
                copies,
                surface_frame,
                fg_frames,
                backstop,
            ));
        }
        let prepared_count = self.prepared_draws.len() as u64;
        let stride = std::mem::size_of::<PreparedModelInstance>() as u64;
        let slots = prepared_model::instance_slot_capacity(
            prepared_count,
            stride,
            self.device.limits().max_buffer_size,
        )?;
        if slots > self.prepared_instance_capacity {
            let usage = wgpu::BufferUsages::VERTEX | wgpu::BufferUsages::COPY_DST;
            let made = frame_targets::buffer(
                &self.device,
                "Prepared model instances",
                slots * stride,
                usage,
            );
            let Some(buffer) = made else {
                return self.abandon_frame(frame_targets::Abandoned::grown(
                    encoder,
                    copies,
                    surface_frame,
                    fg_frames,
                    backstop,
                ));
            };
            self.prepared_instance_buffer = buffer;
            self.prepared_instance_capacity = slots;
        }
        if prepared_count > 0 {
            self.prepared_uploaded.clear();
            self.prepared_uploaded
                .extend(self.prepared_draws.iter().map(|draw| draw.instance));
            self.uploads.buffer(
                &mut encoder,
                &self.prepared_instance_buffer,
                0,
                bytemuck::cast_slice(&self.prepared_uploaded),
            );
        }
        self.prepared_ranges.clear();
        if prepared_count > 0 {
            entity_batch::ordinary_vertices_at_cuts(
                entities,
                self.prepared_draws.iter().map(|draw| draw.cpu_vertices),
                oit_on,
                &mut self.prepared_cuts,
            );
            // A copy drawn after the particles comes after their opaque quads' room too.
            if particles_placed {
                self.particle_quads.shift_cuts(
                    self.prepared_draws.iter().map(|draw| draw.cpu_vertices),
                    &mut self.prepared_cuts,
                );
            }
            prepared_model::fill_instance_ranges(
                entity_quads * 4,
                &self.prepared_draws,
                &self.prepared_cuts,
                posed,
                &mut self.prepared_ranges,
            );
        }
        if let (Some(skinner), Some(skin)) = (&mut self.entity_skin, skin) {
            if pack_skin {
                let target = self
                    .pack_post
                    .as_ref()
                    .and_then(|(_, post)| post.as_ref())
                    .and_then(|post| post.skin_target())
                    .expect("GPU pack entity target");
                skinner.dispatch_pack(
                    &self.device,
                    &mut self.uploads,
                    &mut encoder,
                    skin,
                    target,
                    &self.entity_buffer,
                    outline_base,
                );
            } else {
                skinner.dispatch(
                    &self.device,
                    &mut self.uploads,
                    &mut encoder,
                    skin,
                    &self.entity_buffer,
                    0,
                    outline_base,
                );
            }
        }
        let reads_materials = (self.external.as_deref())
            .filter(|_| !frame.title)
            .and_then(|n| n.entity_layers())
            .is_some_and(|e| e.materials);
        if reads_materials {
            // `dispatch` left the skin's ids for this frame where it ran: a frame without one
            // poses nothing (`posed` 0).
            let skin_ids = self.entity_skin.as_ref().map_or(&[][..], |s| &s.quad_ids);
            self.entity_quads.write(
                &self.device,
                &mut self.uploads,
                &mut encoder,
                (skin_ids, posed / 4),
                &self.entity_batch.quad_ids,
            );
        }
        let Some(static_entity_quads) = self.upload_static_block_entities(&mut encoder, frame)
        else {
            return self.abandon_frame(frame_targets::Abandoned::grown(
                encoder,
                copies,
                surface_frame,
                fg_frames,
                backstop,
            ));
        };
        if !self.upload_still_skulls(&mut encoder, frame.still_skulls) {
            return self.abandon_frame(frame_targets::Abandoned::grown(
                encoder,
                copies,
                surface_frame,
                fg_frames,
                backstop,
            ));
        }
        self.entity_outline.prepare(
            &self.device,
            &mut self.uploads,
            &mut encoder,
            frame.glowing,
            (outline_base, outlined / 4),
            [self.config.width, self.config.height],
        );
        self.custom_sky.prepare(
            &mut self.uploads,
            &mut encoder,
            jittered,
            &self.custom_sky_draws,
            &globals,
        );
        let celestial_vertices = frame.celestial.len().min(2048 * 4);
        // In vanilla frames (no shader pack, custom sky, core/sky, visbuffer,
        // world primitives, MSAA, or GL depth remapping), draw the sky after solid
        // terrain at reversed-Z `z = 0.0` with `CompareFunction::Equal` so
        // early-Z skips shading every sky pixel occluded by opaque terrain.
        // `!pack_post` already gates `pack_draws_sky`, `pack_draws_celestial`, and
        // non-default `pack_sky_visibility`; loosening `!pack_post` here must also
        // check all three so the sky and celestial bodies are never drawn twice or
        // when hidden by `shaders.properties`.
        let defer_sky = should_defer_sky(SkyDeferral {
            title: frame.title,
            msaa_on,
            sky_visible,
            skybox: frame.skybox,
            end_sky: frame.end_sky,
            custom_sky_drawing: self.custom_sky.is_drawing(),
            mod_celestial: self.mod_celestial.is_some() && frame.skybox && !frame.end_sky,
            pack_post,
            external_pack: self.external.is_some(),
            executor_active: self.executor.is_some(),
            visbuf_active: self.visbuf.is_some(),
            world_primitives,
            gl_backend: self.info.backend == wgpu::Backend::Gl,
            has_stars: frame.stars.is_some(),
            core_sky_draws_disc: self.core_sky.as_ref().is_some_and(|c| c.draws_disc()),
            core_sky_draws_stars: self.core_sky.as_ref().is_some_and(|c| c.draws_stars()),
            core_sky_draws_sunrise: frame.sky.sunrise_color[3] > 0.001
                && !frame.celestial_visibility.hide_sunrise
                && self.core_sky.as_ref().is_some_and(|c| c.draws_sunrise()),
        });
        let pack_tilt = self
            .external
            .as_ref()
            .map_or(0.0, |p| p.sun_path_rotation());
        if let Some((rotation, brightness)) = frame.stars {
            self.stars.prepare(
                &mut self.uploads,
                &mut encoder,
                jittered * native_pack::sky_turn(pack_tilt, frame.end_sky) * rotation,
                brightness,
                &globals,
                defer_sky,
            );
        }
        if frame.end_sky && !frame.title {
            self.end_sky.prepare(&self.device, frame.end_sky_sprite);
        }
        if celestial_vertices > 0 {
            let bytes = native_pack::celestial_bytes(
                pack_tilt,
                frame,
                celestial_vertices,
                &mut self.celestial_scratch,
            );
            self.uploads
                .buffer(&mut encoder, &self.celestial_buffer, 0, bytes);
        }
        if defer_sky && (celestial_vertices > 0 || frame.end_sky) {
            let sky_celestial_globals = Globals {
                view_proj: zero_z_row(jittered),
                ..globals
            };
            self.uploads.buffer(
                &mut encoder,
                &self.celestial_after_solid_globals,
                0,
                bytemuck::bytes_of(&sky_celestial_globals),
            );
        }
        let max_quads =
            (world_quads + additive_quads + hand_quads + see_through_quads + shadow_only_quads)
                .max(cloud_quads)
                .max(if frame.lightning.bolts.is_empty() {
                    0
                } else {
                    lightning::QUADS
                })
                .max(weather_quads)
                .max(frame.glowing.len() as u32 / 4)
                .max(outlined / 4)
                // Adjacent CPU and posed copies can use one texture run.
                .max(dynamic_opaque_quads + cutouts / 4);
        if max_quads > self.index_quads {
            let quads = max_quads.next_power_of_two();
            let Some(indices) = Self::grown_quad_indices(&self.device, &self.queue, quads) else {
                return self.abandon_frame(frame_targets::Abandoned::grown(
                    encoder,
                    copies,
                    surface_frame,
                    fg_frames,
                    backstop,
                ));
            };
            self.index_quads = quads;
            self.indices = indices;
        }
        if let Some(b) = &frame.border {
            if b.rebuilt || std::mem::take(&mut self.border_stale) {
                self.uploads.buffer(
                    &mut encoder,
                    &self.border_vertices,
                    0,
                    bytemuck::cast_slice(&b.vertices),
                );
            }
            let t = &b.transforms;
            let uniform = BorderUniform {
                color: t.color,
                offset: [
                    t.model_offset[0],
                    t.model_offset[1],
                    t.model_offset[2],
                    t.texture_offset,
                ],
                warp: WorldWarp::uniform(frame.world_warp),
            };
            self.uploads.buffer(
                &mut encoder,
                &self.border_uniform,
                0,
                bytemuck::bytes_of(&uniform),
            );
        }
        laps.lap("r_materials");
        // Every upload before the frame's first pass: a pass ends wgpu-core's
        // command buffer, so copies between passes would need one more.
        if !frame.screen.is_empty() {
            let vertices = &mut self.screen_vertices_scratch;
            vertices.clear();
            vertices.extend(frame.screen.iter().flat_map(|q| q.vertices));
            if vertices.len() as u64 > self.screen_capacity {
                let capacity = (vertices.len() as u64).next_power_of_two();
                let size =
                    capacity * std::mem::size_of::<crate::screen_effects::ScreenVertex>() as u64;
                let usage = wgpu::BufferUsages::VERTEX | wgpu::BufferUsages::COPY_DST;
                let made =
                    frame_targets::buffer(&self.device, "Screen effect vertices", size, usage);
                let Some(buffer) = made else {
                    return self.abandon_frame(frame_targets::Abandoned::grown(
                        encoder,
                        copies,
                        surface_frame,
                        fg_frames,
                        backstop,
                    ));
                };
                self.screen_capacity = capacity;
                self.screen_buffer = buffer;
            }
            self.uploads.buffer(
                &mut encoder,
                &self.screen_buffer,
                0,
                bytemuck::cast_slice(vertices),
            );
            // The underwater overlay through the pack's `core/position_tex_color`, under
            // `render3dHud`'s projection.
            if let Some(water) = &self.core_water
                && let Some(quad) = frame.screen.iter().find(|q| q.water)
            {
                water.write(
                    &self.queue,
                    quad,
                    pack.globals,
                    hand_projection,
                    (fog_color, pack.fog),
                );
            }
        }
        self.hud.prepare(
            &self.device,
            &mut self.uploads,
            &mut encoder,
            frame.hud,
            [self.config.width, self.config.height],
        );
        self.entity_dynamic.prepare(
            entity_batch::EntityDynamicContext {
                cutouts: skin.map_or(&[], |s| s.cutouts.as_slice()),
                // Runs count from the first dynamic opaque quad. The
                // posed skins lie past the CPU stream and the outlines.
                cutout_start: (outline_base + outlined) / 4
                    - (world_quads - dynamic_opaque_quads - dynamic_translucent_quads),
                device: &self.device,
                entity_bindings: &self.entity_bindings,
                globals: &self.globals,
                hand_globals: &self.hand_globals,
                lightmap_view: &self.lightmap_view,
                lightmap_sampler: &self.lightmap_sampler,
                hud: frame.hud,
            },
            &mut self.uploads,
            &mut encoder,
            &self.entity_batch.combined,
            [
                (world_quads - dynamic_opaque_quads - dynamic_translucent_quads - posed / 4)
                    as usize,
                dynamic_opaque_quads as usize,
                dynamic_translucent_quads as usize,
            ],
            frame.hand,
        );
        let gpu_occluding = gpu_frame && self.gpu_culling.as_ref().is_some_and(|g| g.occluding());
        let camera_water = &self.draws[solid_draws as usize..section_draws];
        let gpu_translucent = gpu_occluding
            && self.multi_draw
            && self.gpu_culling.as_ref().is_some_and(|gpu| {
                gpu.uses_hiz()
                    && gpu.hidden().is_some_and(|(_, share)| {
                        cull::worth_translucent(share, camera_water, visible.len())
                    })
            });
        let mut translucent_phase2 = false;
        if (culling || gpu_translucent)
            && let Some(cull) = &mut self.cull
        {
            // Only the camera's indirect lists. Both paths already exclude pack terrain.
            // A split solid pass uses both draw ranges.
            if !parts_split
                && self.external.is_none()
                && shadow_view.is_none()
                && !want_flat
                && (gpu_translucent || phase1_draws < solid_draws)
                && section_translucent > 0
            {
                if gpu_translucent {
                    cull.clear_tests();
                }
                translucent_phase2 = cull.attach_translucent(
                    &self.device,
                    &mut self.phase2_draws,
                    camera_water,
                    visible.len(),
                    &mut self.translucent_scratch,
                    |i| {
                        let v = &visible[i];
                        let section = self.sections.get(v.slot);
                        // terrain.wgsl's fade_depth can pull a retiring section in front
                        // of its box. Only add tests at the mesh's original depth.
                        if (!gpu_translucent && section.solid != 0)
                            || fade_code(section, &v.key, &self.lod_retiring) != 0
                        {
                            return None;
                        }
                        let bounds = self.sections.bounds(v.slot)?;
                        Some(cull::section_box(Some(bounds)))
                    },
                );
            }
            if (culling || translucent_phase2)
                && !cull.upload(
                    &self.device,
                    &mut self.uploads,
                    &mut encoder,
                    &self.phase2_draws,
                    &self.instances,
                    &self.globals,
                )
            {
                return self.abandon_frame(frame_targets::Abandoned::grown(
                    encoder,
                    copies,
                    surface_frame,
                    fg_frames,
                    backstop,
                ));
            }
        }
        // A `shaders/` pack's shadow pass draws its solid list with indirect multi-draws, as
        // frames without a pack draw theirs, not from the flat list (`pack_shadow_indirect`):
        // only its flat programs read the page as the flat list's calls have them do.
        let shadow_solid_draws = shadow_first as usize..(shadow_first + shadow_solid) as usize;
        let shadow_indirect = self.pack_terrain_flat
            && pack_shadow_indirect(
                pack_shadow_indirect_wanted(),
                self.multi_draw_limit,
                (self.flat.as_ref()).is_some_and(|f| f.min_sections != usize::MAX),
                (self.pack_post.as_ref())
                    .and_then(|p| p.1.as_ref())
                    .is_some_and(|p| p.shadow_solid_flat()),
                &self.draws,
                shadow_solid_draws.clone(),
            )
            // Their arguments need room in the indirect buffer before the flat list leaves them
            // out: where video memory has none for a larger one (#13624), the flat list keeps
            // them this frame rather than the frame being given up.
            && Self::grow_indirect(
                &self.device,
                &mut self.indirect,
                &mut self.indirect_capacity,
                shadow_solid_draws.end,
                frame_targets::Kind::ShadowDraws,
            );
        let shadow_texels = shadow_view.as_ref().and_then(|view| {
            if pack_post || shadow_indirect || shadow_solid == 0 {
                return None;
            }
            flat::shadow::View::new(self.external.as_deref()?, view)
        });
        // Reserve camera solids for the quad culler before building the flat list. The
        // other draws keep their order and the same page tables, including all world views.
        let quads_planned = self.quad_cull.as_mut().is_some_and(|quads| {
            let draws = &self.draws[..solid_draws as usize];
            let count = draws.iter().map(|d| u64::from(d[0] / 6)).sum();
            quads.gate.listed(count)
                && quads_able
                && quads.allowed()
                && culling
                && !split_solid
                && self
                    .cull
                    .as_ref()
                    .is_some_and(|c| c.hiz_read_layout().is_some())
                && quads.plan(
                    draws,
                    &self.draw_pages[..draws.len()],
                    phase1_draws as usize,
                    visible.len(),
                )
        });
        let flat_frame = match &mut self.flat {
            Some(flat) if want_flat && !self.draws.is_empty() => {
                // The visibility buffer's phase 2 IDs need each call's page (`visbuffer`).
                flat.page_instances = self.visbuf.is_some()
                    && !pack_terrain
                    && shadow_view.is_none()
                    && self.executor.is_none_or(|c| !c.material);
                let sections = &self.sections;
                let lods = &self.lods;
                let (sorted, lists) = (&self.sorted_indices, &self.world_views.sections);
                let phase2 = self.cull.as_ref().filter(|_| culling).map(|c| &c.phase2);
                crate::spans::time("flatten", || {
                    flat.prepare(
                        &self.device,
                        &mut encoder,
                        &mut self.uploads,
                        &self.draws,
                        &self.draw_pages,
                        phase1_draws as usize,
                        solid_draws as usize,
                        lists.marks([shadow_first, shadow_opaque_end, shadow_first + shadow_solid]),
                        [opaque_end, cutout_start, phase2_cutout as usize],
                        if quads_planned {
                            0..solid_draws as usize
                        } else if shadow_indirect {
                            shadow_solid_draws.clone()
                        } else {
                            0..0
                        },
                        phase2,
                        mirror
                            .is_some()
                            .then_some(&above_water as &dyn Fn(u32) -> bool),
                        self.translucent_arena.is_some(),
                        visible
                            .iter()
                            .chain(&shadow_visible)
                            .chain(lists.sections())
                            .filter_map(|v| {
                                let section = sections.get(v.slot);
                                let code = fade_code(section, &v.key, &self.lod_retiring);
                                Some((
                                    section.flat_id?,
                                    section_instance(v.origin, code, visibility(section)),
                                ))
                            })
                            .chain(flat::tile_origins(
                                &visible_lods,
                                &shadow_lods,
                                &mut self.translucent_scratch,
                                |v| Some((lods.listed(v).drawn().flat_id?, v.instance())),
                            )),
                        |page| sorted.buffer(page).clone(),
                        &self.indices,
                        pack_terrain || shadow_view.is_some(),
                        shadow_texels.map(|light| (&self.arena, light)),
                        self.own_timing.as_mut(),
                    )
                })
            }
            _ => false,
        };
        if mesh_frame
            && !flat_frame
            && let Some(flat) = &mut self.flat
        {
            let sections = &self.sections;
            // Mesh culling scans every resident meshlet. It needs origin.w == 0
            // for every section outside this frame's visible list.
            flat.forget_origins();
            let written = flat.write_origins(
                &self.device,
                &mut encoder,
                &mut self.uploads,
                visible.iter().filter_map(|v| {
                    let section = sections.get(v.slot);
                    let code = fade_code(section, &v.key, &self.lod_retiring);
                    Some((
                        section.flat_id?,
                        section_instance(v.origin, code, visibility(section)),
                    ))
                }),
            );
            // No room to grow the origins (#13624): the mesh draws would read past them.
            // Back off to the legacy solid path (matching the mesh-page OOM fallback below)
            // so persistent VRAM pressure doesn't hit the consecutive-abandon panic limit.
            if !written {
                self.mesh_oom_fallback_frames = 120;
                return self.abandon_frame(frame_targets::Abandoned::grown(
                    encoder,
                    copies,
                    surface_frame,
                    fg_frames,
                    backstop,
                ));
            }
        }
        // Each page's group binds the page for the solid draws, flat or not.
        if let Some(looks) = &mut self.look_groups {
            looks.refresh(&self.device, &self.arena, self.translucent_arena.as_ref());
        }
        if let Some(flat) = &mut self.flat {
            let arena = &self.arena;
            let translucent = self.translucent_arena.as_ref();
            flat.bind_pages(&self.device, |key| {
                let (arena, page) = match key.checked_sub(flat::TRANSLUCENT_KEYS) {
                    Some(page) => (translucent?, page),
                    None => (arena, key),
                };
                arena.has_page(page).then(|| arena.buffer(page))
            });
            flat.bind_looks(self.look_groups.as_ref());
        }
        self.drew_flat = flat_frame;
        if flat_frame {
            section_draw_calls = self.flat.as_ref().map_or(0, |f| f.shadow_calls[0]);
            if quads_planned && let Some(quads) = &self.quad_cull {
                section_draw_calls += quads.draw_calls(self.multi_draw_limit);
            }
        }
        // The draws the indirect buffer gives (`indirect_upload`).
        // The water mirror draws phase 2's sections whole from the indirect buffer (the camera's
        // phase 2 draws from `cull.phase2`, which `upload` took with instance counts of 0).
        if culling && mirror.is_some() && !flat_frame {
            for d in &mut self.draws[phase1_draws as usize..solid_draws as usize] {
                d[1] = u32::from(above_water(d[4]));
            }
        }
        self.water_tops_scratch = tops;
        let shadow = shadow_indirect.then(|| shadow_solid_draws.clone());
        // With no other views the phase 2 buffer owns the entire tail.
        let end = if translucent_phase2 && mirror.is_none() && self.draws.len() == section_draws {
            phase1_draws as usize
        } else {
            self.draws.len()
        };
        if let Some((offset, range)) =
            indirect_upload(&mut self.draws[..end], flat_frame, shadow, self.multi_draw)
        {
            // A flat frame's shadow draws found their room before the flat list left them out.
            if !Self::grow_indirect(
                &self.device,
                &mut self.indirect,
                &mut self.indirect_capacity,
                range.end,
                frame_targets::Kind::Buffers,
            ) {
                return self.abandon_frame(frame_targets::Abandoned::grown(
                    encoder,
                    copies,
                    surface_frame,
                    fg_frames,
                    backstop,
                ));
            }
            self.uploads.buffer(
                &mut encoder,
                &self.indirect,
                offset,
                bytemuck::cast_slice(&self.draws[range]),
            );
        }
        let mesh_occluding = mesh_frame
            && self.cull_on
            && mirror.is_none()
            && self.mesh_terrain.as_ref().is_some_and(|m| m.uses_hiz())
            && self
                .cull
                .as_ref()
                .is_some_and(|c| c.hiz_read_layout().is_some());
        if mesh_frame && let (Some(mesh_terrain), Some(flat)) = (&mut self.mesh_terrain, &self.flat)
        {
            let eye_xyz = eye.map_or([0.0; 3], |e| e.to_array());
            let low_y = mirror_low.unwrap_or(eye_xyz[1]).min(eye_xyz[1]);
            let depth_size = match &scaled {
                Some((_, depth)) => depth.texture().size(),
                None => self.depth.as_ref().expect(WINDOW_DEPTH).texture().size(),
            };
            let Some(mesh_calls) = mesh_terrain.prepare_gpu_cull_frame(
                &self.device,
                &mut self.uploads,
                &mut encoder,
                flat,
                camera,
                view.planes().map(|p| p.to_array()),
                jittered.to_cols_array_2d(),
                [eye_xyz[0], eye_xyz[1], eye_xyz[2], low_y],
                [depth_size.width as f32, depth_size.height as f32],
                merged_spread,
                eye.is_none(),
                mesh_occluding,
                self.own_timing.as_mut(),
            ) else {
                // Out of GPU memory growing a mesh page's buffers: legacy solid draws were
                // already skipped for this frame, so abandon it instead of presenting with a
                // missing page, and back off to the legacy solid path so redraws continue
                // without hitting the consecutive-abandon panic threshold.
                self.mesh_oom_fallback_frames = 120;
                return self.abandon_frame(frame_targets::Abandoned::grown(
                    encoder,
                    copies,
                    surface_frame,
                    fg_frames,
                    backstop,
                ));
            };
            // When two-phase mesh Hi-Z is active, both the color and visbuffer ID paths issue a
            // second pair of indirect mesh commands per active page (opaque + cutout).
            let phase2_mesh_calls = if mesh_occluding { mesh_calls } else { 0 };
            let lod_solid_calls = if solid_draws == 0 {
                0
            } else if self.multi_draw && self.info.backend != wgpu::Backend::Metal {
                let (first, second) =
                    mesh_lod_solid_ranges(split_solid, opaque_end, cutout_start, solid_draws);
                let runs = |range: std::ops::Range<u32>| {
                    (range.start as usize..range.end as usize)
                        .filter(|&i| {
                            i == range.start as usize
                                || self.draw_pages[i] != self.draw_pages[i - 1]
                        })
                        .count()
                };
                runs(first) + runs(second)
            } else {
                solid_draws as usize
            };
            let translucent_calls = if flat_frame {
                self.flat
                    .as_ref()
                    .map_or(0, |f| f.translucent_calls().len())
            } else if self.multi_draw && self.info.backend != wgpu::Backend::Metal {
                (solid_draws as usize..section_draws)
                    .filter(|&i| {
                        i == solid_draws as usize || self.draw_pages[i] != self.draw_pages[i - 1]
                    })
                    .count()
            } else {
                translucent_draws as usize
            };
            section_draw_calls =
                mesh_calls + phase2_mesh_calls + lod_solid_calls + translucent_calls;
        }
        // The frame draws into whatever `target_texture` gave: the surface's image,
        // a readback stand-in in the frame's format (a 0.2 pack's float frame, with
        // frame generation too), or HDR's own frame. The view is in its format.
        let mut view_target = target_texture.create_view(&wgpu::TextureViewDescriptor {
            format: Some(target_texture.format().remove_srgb_suffix()),
            ..Default::default()
        });
        if let Some(timer) = &mut self.gpu_timer {
            timer.begin(&mut encoder);
        }
        // The frame's statistics (`show_stats`): a CPU frame's at once; a GPU frame's when the
        // pass's counts come back, with the CPU's part of it: the sections the walk listed but
        // those whose solid quads the pass drew (it counts them), its draws and every call.
        let cpu = [listed - gpu_solid, section_draws, section_draw_calls];
        if gpu_frame && let Some(gpu) = &mut self.gpu_culling {
            gpu.dispatch(&mut encoder, self.own_timing.as_mut());
        } else {
            self.show_stats(serial, cpu);
        }
        self.set_up_pack_timing();
        laps.lap("r_uploads");
        self.ray_prepare(&mut encoder, camera, frame);
        // Phase 2 of occlusion culling draws over the depth, and a shader pack or TAA reads it.
        // Post effects (a resource pack's chains, `use_depth_buffer`) read the world's depth
        // after the world pass, as `GameRenderer.render` hands them the main target's.
        // So may a pack's `entity_outline` chain, before the hand.
        let pack_outline = !frame.title && self.entity_outline.packed(frame.post_effects.root);
        let post_reads_depth =
            !frame.title && (pack_outline || !frame.post_effects.effects.is_empty());
        let keep_depth = pack_reads_world
            || post_reads_depth
            || (taa && self.world_post.taa)
            || oit_on
            || native_render::needs().world_depth
            || fg;
        // The pack's program reads the vertices this frame's draws bind.
        let matching_layout = flat_frame == self.pack_terrain_flat;
        let (pack_draws_terrain, pack_draws_water) = pack_terrain_draws(
            pack_terrain && matching_layout,
            self.pack_post
                .as_ref()
                .and_then(|p| p.1.as_ref())
                .map_or((false, false), |p| (p.has_terrain(), p.has_water())),
        );
        // The shadow camera's lists, drawn by the pack's shadow programs.
        let pack_draws_shadow = shadow_view.is_some() && matching_layout;
        let pack_draws_sky = pack_post
            && self
                .pack_post
                .as_ref()
                .and_then(|p| p.1.as_ref())
                .is_some_and(|p| p.has_sky());
        let pack_sky_visibility = self.pack_sky_visibility(pack_post);
        let pack_draws_celestial = pack_post
            && self
                .pack_post
                .as_ref()
                .and_then(|p| p.1.as_ref())
                .is_some_and(|p| p.has_celestial());
        let pack_draws_outline = pack_post
            && self
                .pack_post
                .as_ref()
                .and_then(|p| p.1.as_ref())
                .is_some_and(|p| p.has_lines());
        let pack_draws_weather = pack_post
            && self
                .pack_post
                .as_ref()
                .and_then(|p| p.1.as_ref())
                .is_some_and(|p| p.has_weather());
        let (world_view, world_depth) = match &scaled {
            Some((color, depth)) => (color, depth),
            None => (&view_target, self.depth.as_ref().expect(WINDOW_DEPTH)),
        };
        // GPU culling and mesh occlusion share `cull`'s Hi-Z pyramid.
        if (culling || gpu_occluding || mesh_occluding)
            && let Some(cull) = &mut self.cull
        {
            cull.bind_depth(&self.device, world_depth);
        }
        // The hand draws right after the world, into its targets and over a reset depth, when
        // nothing runs between them (a scaled world's post pass, HDR's world copy, a native
        // mod's `world_drawn`, a pack's outline chain). `HAND_DEPTH_CLEARS_IN_A_PASS` says how the
        // depth is reset.
        let hand_in_world = (frame.hand.len() / 4) > 0
            && !pack_draws_hand
            && scaled.is_none()
            && self.hdr.is_none()
            // Frame generation draws the hand over the real and the made frame after the world.
            && fg_frames.is_none()
            && !pack_outline
            && !native_render::world_drawn_hooked();
        if oit_on && let Some(oit) = &mut self.oit {
            oit.prepare(
                &self.device,
                &mut self.uploads,
                &mut encoder,
                &views.primary().projection,
                !self.fullbright && self.pack_lightmap.is_some(),
                [water_mask_quads > 0, oit_clouds_visible, weather_quads > 0],
            );
        }
        let pack_sky_clear = pack_draws_sky
            .then(|| self.pack_post.as_ref().and_then(|p| p.1.as_ref()))
            .flatten()
            .and_then(|p| p.sky_clear());
        let clear = if let Some([r, g, b, a]) = pack_sky_clear {
            wgpu::Color {
                r: f64::from(r),
                g: f64::from(g),
                b: f64::from(b),
                a: f64::from(a),
            }
        } else if frame.title || (frame.end_sky && !frame.underwater && sky_open(frame)) {
            wgpu::Color::BLACK
        } else {
            wgpu::Color {
                r: f64::from(fog_color[0]),
                g: f64::from(fog_color[1]),
                b: f64::from(fog_color[2]),
                a: 1.0,
            }
        };
        let clear = linear_blend::stored_clear(clear, self.output.frame.linear_light);
        laps.lap("r_world_pass");
        // One of Horizon's own packs: this frame's inputs; in a timed frame its sky draws in a
        // pass of its own, so that it has a time of its own.
        let mut native_sky_pass = false;
        if !frame.title
            && let Some(native) = &mut self.external
        {
            native_sky_pass = native.start_frame(external::FrameStart {
                device: &self.device,
                queue: &self.queue,
                frame,
                size: self
                    .world_post
                    .size()
                    .filter(|_| scaled.is_some())
                    .unwrap_or([self.config.width, self.config.height]),
                projection: views.primary().projection,
                output: &output,
                lights: &self.light_blocks,
                light_revision: self.light_revision,
                min_y: self.layout.min_y(),
                sky_visible,
                scene: self.ray_scene.as_ref(),
                lightmap: &self.lightmap_pixels,
                jitter: self.world_post.jitter_clip(),
            });
        }
        // One of Horizon's own packs: its shadow passes, from the shadow camera's lists.
        if !frame.title
            && let Some(native) = &mut self.external
        {
            let lists = shadow_view.is_some().then(|| external::ShadowLists {
                group: &self.group,
                sections: SectionLists {
                    draws: &self.draws,
                    pages: &self.draw_pages,
                    arena: &self.arena,
                    translucent_arena: self.translucent_arena.as_ref(),
                    sorted_indices: &self.sorted_indices,
                    indices: &self.indices,
                    flat: self.flat.as_ref(),
                    multi_draw: self.multi_draw,
                    looks: self.look_groups.as_ref(),
                },
                flat_frame,
                cache: frame.shadow_cache.then(|| external::ShadowScene {
                    revision: frame.shadow_scene_revision,
                    meshes: (self.sections.insertions(), self.sections.removals()),
                    camera: frame.camera.to_array().map(f64::to_bits),
                    ticks: frame.ticks,
                }),
                instances: &self.instances,
                indirect: &self.indirect,
                draws: [shadow_first, shadow_solid, shadow_translucent],
                entity_group: &self.entity_group,
                entity_vertices: &self.entity_buffer,
                entity_quads,
                shadow_only_quads,
                outline_base,
                // Every retained block-entity section, in view or not: the light sees past the
                // camera's frustum, and sections that aren't resident hold nothing to cast.
                static_entities: external::StaticEntityLists {
                    group: &self.static_entity_group,
                    indices: &self.static_entity_indices,
                    sections: (self.static_entity_sections.values())
                        .filter(|gpu| gpu.vertices / 4 <= self.static_entity_index_quads)
                        .map(|gpu| external::StaticEntitySection {
                            vertices: &gpu.buffer,
                            origin: &gpu.origin_buffer,
                            quads: gpu.vertices / 4,
                        })
                        .collect(),
                },
            });
            native.draw_shadow(external::ShadowDraws {
                device: &self.device,
                encoder: &mut encoder,
                timing: self.own_timing.as_mut(),
                lists,
            });
            let scene = self.ray_scene.as_ref().and_then(|s| s.traced(frame.camera));
            native.before_world(&self.device, &mut encoder, scene.as_ref());
        }
        if native_sky_pass && let Some(native) = &mut self.external {
            native.draw_sky_pass(external::SkyPass {
                device: &self.device,
                encoder: &mut encoder,
                target: (world_view, self.output.frame.format),
                depth: world_depth,
                clear,
                globals: if native.replaces_end_sky() {
                    &self.entity_group
                } else {
                    &self.group
                },
            });
        }
        laps.lap("r_pack_inputs");
        let reflection = self.draw_water_mirror(
            &mut encoder,
            frame,
            &globals,
            mirror_plane,
            scaled.is_some(),
            view_proj,
            jitter,
            clear,
            sky_visible,
            flat_frame,
            solid_draws,
        );
        // Taken again: the call above needs all of `self`.
        let (world_view, world_depth) = match &scaled {
            Some((color, depth)) => (color, depth),
            None => (&view_target, self.depth.as_ref().expect(WINDOW_DEPTH)),
        };
        let oit = self.oit.as_ref().filter(|_| oit_on);
        let cull = self.cull.as_ref().filter(|_| culling && solid_draws > 0);
        // One of Horizon's own packs: the mirror its material reads, and its copies of the world
        // before translucent terrain and its surface target, the size of this frame's targets.
        if let Some(native) = &mut self.external {
            native.prepare_world_targets(external::WorldTargets {
                device: &self.device,
                encoder: &mut encoder,
                reflection,
                title: frame.title,
                depth: world_depth.texture(),
                color: scaled.as_ref().map(|(c, _)| c.texture()),
            });
            if !frame.title {
                native.bind_scene(&self.device, self.ray_scene.as_ref(), frame.camera);
            }
        }
        laps.lap("r_mirror");
        // A pack's solid terrain may draw with or without its depth pre-pass, and an integrated
        // GPU's frames with or without per-quad culling, whichever their GPU times favour
        // (`tune`). Without timestamps a pack keeps the pre-pass, and quads go unculled there.
        if let Some(timer) = &mut self.gpu_timer {
            for (mark, ms) in timer.marked.drain(..) {
                if let Some(native) = &mut self.external {
                    native.prepass_sample(mark, ms);
                }
                if let Some(quads) = &mut self.quad_cull {
                    quads.sample(mark, ms);
                }
            }
            if let Some(native) = &mut self.external
                && !frame.title
            {
                let size = world_depth.texture().size();
                let key = tune::Key {
                    pixels: size.width as f32 * size.height as f32,
                    sections: self.sections.len() as f32,
                    msaa: msaa_on,
                };
                timer.mark(native.tune_prepass(key, Instant::now()));
            }
        }
        // One of Horizon's own packs with a material stage, or an entity stage: terrain draws with
        // its layers, and the entities with its pipelines, which read the pack's frame at group 3.
        let native = (self.external.as_deref()).filter(|_| !frame.title);
        let material = native.and_then(|n| n.terrain_layers());
        let entity_stage = native.and_then(|n| n.entity_layers());
        // 4x MSAA's targets, at the size of the scaled world `msaa_on` asked `world_post` for:
        // its seed samples that colour, which the swapchain can't be. Without them (out of video
        // memory) the terrain draws single-sampled.
        self.msaa.fit(
            &self.device,
            scaled.as_ref().map(|(_, depth)| depth).filter(|_| msaa_on),
            material.is_some_and(|m| m.surface.is_some()),
        );
        let msaa = self.msaa.passes();
        // Without HDR output, the solid shaders without its lighting (`SolidPipeline`).
        let hdr = self.hdr.is_some();
        let solid_pipeline = material.map_or(self.solid.antialiased(hdr, msaa.is_some()), |m| {
            let multisampled = m.msaa.filter(|_| msaa.is_some());
            multisampled.map_or(m.solid, |(solid, _)| solid)
        });
        // Two solid passes only where the shader without a discard saves more than the
        // second pass's draw calls and vertex work cost (`splits_solid`), as the lists
        // were laid out.
        let split_solid = splits_solid(&self.info) && !msaa_on && !self.gpu_frame;
        let translucent_pipeline = material.map_or(&self.translucent, |m| m.translucent);
        let pack_flat = material.and_then(|m| m.flat);
        let pack_flat_msaa = material
            .filter(|_| msaa.is_some())
            .and_then(|m| m.msaa?.1.as_ref());
        // A material's depth pre-pass (`TerrainLayers::depth`): drawn over each solid draw
        // before the material's own pipeline, which then shades the nearest point alone.
        let solid_depth = material.and_then(|m| m.depth);
        let depth_msaa = solid_depth.and_then(|d| d.msaa).filter(|_| msaa.is_some());
        let depth_solid = solid_depth.map(|d| depth_msaa.map_or(d.solid, |(solid, _)| solid));
        let depth_flat = solid_depth.and_then(|d| match depth_msaa {
            Some((_, flat)) => flat.as_ref(),
            None => d.flat,
        });
        // A material stage's translucent pass reads a copy of the depth the solid terrain
        // left: it is stored across the pass that ends before the copy.
        // So does a mod pipeline that reads the scene depth: its copy is taken where
        // `AfterOpaqueBlocks` draws.
        let scene_depth = world_primitives
            && !pack_draws_terrain
            && self.world_primitives.pipelines.wants_scene_depth();
        let keep_depth = keep_depth || material.is_some() || msaa_on || scene_depth;
        let pack_frame = |pass: &mut wgpu::RenderPass<'_>| {
            if let Some(m) = material {
                m.bind(pass);
            }
        };
        // A pack's solid terrain that calls `set_surface` also writes the surface target, in
        // passes of its own between the sky and everything else.
        let surface = material
            .and_then(|m| m.surface)
            .filter(|_| !pack_draws_terrain);
        // `[material] surface_albedo`: the target the solid draws write beside the surface.
        let albedo = material
            .and_then(|m| m.albedo)
            .filter(|_| !pack_draws_terrain);
        // `[material] translucent_surface`: the target the translucent draws write beside the
        // world's colour, in passes of their own around them. A pack's material never meets
        // OIT: `improved_transparency_runs` is off while an executor (any native pack) runs.
        let translucent_surface = material
            .and_then(|m| m.translucent_surface)
            .filter(|_| !pack_draws_terrain);
        // Solid terrain through the visibility buffer (`visbuffer`): flat frames without a
        // pack drawing terrain, a material stage, a surface target or a shadow pass.
        let mut vis_frame = (flat_frame || mesh_frame)
            && mesh_vis_frame_allowed(mesh_frame, self.lods.is_empty())
            && !msaa_on
            && !frame.title
            && !pack_terrain
            && !pack_draws_terrain
            && material.is_none()
            && surface.is_none()
            && shadow_view.is_none()
            && self
                .arena
                .page_buffers()
                .all(|(page, _)| page < visbuffer::MAX_PAGES)
            && self.visbuf.is_some();
        if vis_frame && let (Some(vis), Some(flat)) = (&mut self.visbuf, &self.flat) {
            let depth = world_depth.texture();
            // Without the room for its IDs (#13624) solid terrain draws as without it.
            vis_frame = if mesh_frame && let Some(mesh_terrain) = &self.mesh_terrain {
                vis.fit_pages(
                    &self.device,
                    [depth.width(), depth.height()],
                    mesh_terrain.active_pages(),
                )
            } else {
                vis.fit(&self.device, [depth.width(), depth.height()], flat)
            };
        }
        // Gather geometry only at the main sky pass's admission point. The pack ownership is
        // known now, and the upload must be encoded before opening the pass that reads it.
        let mod_celestial_vertices = if let Some(layer) = &mut self.mod_celestial
            && !frame.title
            && sky_visible
            && frame.skybox
            && !frame.end_sky
            && pack_sky_visibility.sky
            && !pack_draws_sky
            && !pack_draws_celestial
            && !native_sky_pass
            && !self.executor.is_some_and(|pack| pack.replaces_sky)
        {
            layer.prepare(
                &self.device,
                &mut self.uploads,
                &mut encoder,
                jittered,
                frame.sky.star_angle,
            )
        } else {
            0
        };
        {
            let draw_sky =
                !defer_sky && (frame.title || (sky_visible && (frame.skybox || frame.end_sky)));
            let after_sky = pass_primitives && !pack_draws_sky && !pack_draws_terrain;
            // The ordinary sky has no depth and fs_solid_msaa writes alpha one.
            // Keep the seed for any other sky/terrain writer or AfterSky draws.
            let sky = msaa
                .filter(|_| {
                    draw_sky
                        && !after_sky
                        && !native_sky_pass
                        && !pack_post
                        && self.external.is_none()
                        && self.executor.is_none()
                        && self.core_sky.is_none()
                        && !self.custom_sky.is_drawing()
                        && mod_celestial_vertices == 0
                })
                .and_then(|p| p.sky(&self.device));
            let attachments = [Some(wgpu::RenderPassColorAttachment {
                view: sky.map_or(world_view, |s| &s.color),
                resolve_target: None,
                depth_slice: None,
                ops: wgpu::Operations {
                    load: if native_sky_pass {
                        wgpu::LoadOp::Load
                    } else {
                        wgpu::LoadOp::Clear(clear)
                    },
                    store: wgpu::StoreOp::Store,
                },
            })];
            // Per-quad culling of the solid draws, where the frame's test reads a depth pyramid
            // and the solid pass is the usual one.
            let mut quads_culled = false;
            if quads_planned
                && want_flat == flat_frame
                && !pack_draws_terrain
                && material.is_none()
                && let Some(quads) = &mut self.quad_cull
                && let Some(cull) = cull
                && let Some(hiz) = cull.hiz_read_group()
            {
                let depth = world_depth.texture();
                quads.prepare(
                    &self.device,
                    &mut self.uploads,
                    &mut encoder,
                    &mut self.arena,
                    quad_cull::Lists {
                        flat: flat_frame,
                        section_draws: &cull.phase2,
                        origins: &self.instances,
                        globals: &self.globals,
                        size: [depth.width(), depth.height()],
                        hiz,
                    },
                    self.own_timing.as_mut(),
                );
                quads_culled = true;
            }
            debug_assert!(!flat_frame || !quads_planned || quads_culled);
            if let Some(quads) = &mut self.quad_cull {
                // Never the same frame as the pre-pass's: a pack's terrain is not culled by quad.
                if let Some(mark) = quads.end_frame(quads_culled)
                    // Flat allocation can fall back even on the trial's unculled frames.
                    && want_flat == flat_frame
                    && let Some(timer) = &mut self.gpu_timer
                {
                    timer.mark(Some(mark));
                }
            }
            let world_pixels = pixel_count(world_depth);
            let first_pass = encoder.begin_render_pass(&wgpu::RenderPassDescriptor {
                label: Some("Horizon world"),
                timestamp_writes: self.own_timing.as_mut().and_then(|t| t.writes("World")),
                color_attachments: &attachments,
                depth_stencil_attachment: Some(wgpu::RenderPassDepthStencilAttachment {
                    view: world_depth,
                    depth_ops: Some(wgpu::Operations {
                        load: wgpu::LoadOp::Clear(0.0),
                        // The visibility buffer's passes, and those after an occlusion test,
                        // draw on after it.
                        store: if cull.is_some()
                            || gpu_occluding
                            || mesh_occluding
                            || keep_depth
                            || vis_frame
                        {
                            wgpu::StoreOp::Store
                        } else {
                            wgpu::StoreOp::Discard
                        },
                    }),
                    stencil_ops: None,
                }),
                ..Default::default()
            });
            let mut pass = pack_timing::counted(
                self.own_timing.as_mut(),
                first_pass,
                world_pixels,
                "before translucent",
            );
            pass.set_bind_group(0, &self.group, &[]);
            pack_frame(&mut pass);
            if draw_sky {
                pass.stage(self.own_timing.as_mut(), "sky");
                let native_sky = !frame.title
                    && (frame.skybox
                        || (frame.end_sky
                            && self.external.as_ref().is_some_and(|n| n.replaces_end_sky())))
                    && !pack_draws_sky
                    && !native_sky_pass
                    && self.external.as_ref().is_some_and(|n| {
                        if n.replaces_end_sky() {
                            pass.set_bind_group(0, &self.entity_group, &[]);
                        }
                        let drawn = n.draw_sky(&mut pass);
                        if n.replaces_end_sky() {
                            pass.set_bind_group(0, &self.group, &[]);
                        }
                        drawn
                    });
                if native_sky {
                    // The sky binds the frame's own group; a material stage that traces draws
                    // with the scene's.
                    pack_frame(&mut pass);
                }
                if !frame.title
                    && frame.skybox
                    && !pack_draws_sky
                    && !native_sky_pass
                    && !native_sky
                {
                    self.draw_visible_sky_disc(&mut pass, frame, pack_sky_visibility);
                    // OptiFine custom sky layers, over the disc and sunrise and under the
                    // sun, moon and stars.
                    if self.custom_sky.is_drawing() {
                        self.custom_sky.draw(&mut pass);
                        pass.set_bind_group(0, &self.group, &[]);
                    }
                    if mod_celestial_vertices > 0
                        && let Some(layer) = &self.mod_celestial
                    {
                        layer.draw(&mut pass, &self.entity_group, mod_celestial_vertices);
                        pass.set_bind_group(0, &self.group, &[]);
                    }
                }
                if frame.title {
                    self.panorama.draw(&mut pass);
                    pass.set_bind_group(0, &self.group, &[]);
                } else if celestial_vertices > 0 || frame.end_sky {
                    pass.set_pipeline(&self.celestial.added);
                    pass.set_bind_group(0, &self.entity_group, &[]);
                    pass.set_index_buffer(self.indices.slice(..), wgpu::IndexFormat::Uint32);
                    if frame.end_sky {
                        if !native_sky && !native_sky_pass {
                            self.end_sky.draw(&mut pass);
                        }
                        // The End's custom sky layers go over its sky box.
                        if self.custom_sky.is_drawing()
                            && !pack_draws_sky
                            && self.executor.is_none()
                        {
                            self.custom_sky.draw(&mut pass);
                            pass.set_pipeline(&self.celestial.added);
                            pass.set_bind_group(0, &self.entity_group, &[]);
                        }
                    }
                    if celestial_vertices > 0 && !pack_draws_celestial {
                        // The Overworld's bodies are the sun's quad and the moon's
                        // (`Game::celestial_geometry`): a pack sky drawing its own skips
                        // one, and a pack's `sun`/`moon` switch skips it too.
                        let own = |hides: fn(&external::Capabilities) -> bool| {
                            !frame.end_sky && self.executor.as_ref().is_some_and(hides)
                        };
                        // A resource pack's core/sky isn't vanilla's sky times the sky's
                        // lift, which the sun's disc pass assumes: today's add there.
                        let lifted = hdr_gain
                            && self.hdr.as_ref().is_some_and(|h| h.lighting)
                            && !self.core_sky.as_ref().is_some_and(|c| c.draws_disc());
                        let quads = &frame.celestial[..celestial_vertices];
                        let bodies = pack_visibility::visible_bodies(
                            quads,
                            frame.end_sky,
                            (own(|c| c.hides_sun), own(|c| c.hides_moon)),
                            pack_sky_visibility,
                            frame,
                        );
                        pass.set_vertex_buffer(0, self.celestial_buffer.slice(..));
                        self.celestial.draw_bodies(&mut pass, lifted, bodies);
                    }
                    pass.set_bind_group(0, &self.group, &[]);
                }
                let own_stars = self.executor.is_some_and(|c| c.hides_stars);
                if !frame.title
                    && let Some((rotation, brightness)) = frame.stars
                    && brightness > 0.0
                    && !pack_draws_sky
                    && !own_stars
                    && pack_sky_visibility.stars
                {
                    let core = self.core_sky.as_ref().filter(|c| c.draws_stars());
                    if self.stars.draw_stage(
                        &self.device,
                        &mut pass,
                        core,
                        || {
                            if core.is_some() {
                                rotation
                            } else {
                                native_pack::sky_turn(pack_tilt, frame.end_sky) * rotation
                            }
                        },
                        frame.sky.star_angle,
                        brightness,
                    ) {
                        pass.set_bind_group(0, &self.group, &[]);
                    }
                }
                if !frame.title && frame.dark_disc && !pack_draws_sky {
                    self.draw_visible_void(&mut pass, pack_sky_visibility);
                }
            }
            // The next stage of the mods' primitives to draw (`RenderLevelStage`): a stage this
            // route does not draw its part of the world at goes with the next one it reaches.
            let mut primitive_stage = 0;
            // RenderLevelStageEvent.AfterSky: behind every terrain, once this pass drew the sky.
            if after_sky {
                self.world_primitives
                    .draw_through(&mut pass, &mut primitive_stage, 0);
                pass.set_bind_group(0, &self.group, &[]);
                pack_frame(&mut pass);
                pass.set_index_buffer(self.indices.slice(..), wgpu::IndexFormat::Uint32);
            }
            let terrain_pass = |encoder: &mut wgpu::CommandEncoder,
                                surface: &wgpu::TextureView,
                                albedo: Option<&wgpu::TextureView>,
                                clear_surface: bool,
                                clear_albedo: bool,
                                timing: Option<&mut pack_timing::PassTiming>,
                                name: &'static str| {
                // Its lifetime forgotten: a closure cannot tie it to `encoder`'s.
                let writes = timing.and_then(|t| t.writes(name));
                let mut pass = surface_pass(
                    encoder,
                    world_view,
                    surface,
                    albedo,
                    world_depth,
                    clear_surface,
                    clear_albedo,
                    writes,
                )
                .forget_lifetime();
                pass.set_bind_group(0, &self.group, &[]);
                pack_frame(&mut pass);
                pack_timing::CountedPass::plain(pass)
            };
            // The occlusion test's pipeline draws into the world's colour alone.
            let plain_pass = |encoder: &mut wgpu::CommandEncoder| {
                let mut pass = after_culling_pass(encoder, world_view, world_depth, true, None)
                    .forget_lifetime();
                pass.set_bind_group(0, &self.group, &[]);
                pack_frame(&mut pass);
                pack_timing::CountedPass::plain(pass)
            };
            if let Some(msaa) = msaa {
                drop(pass);
                // With the sky blocked or absent, a clear may be all the world pass did.
                // Keep a pack's earlier sky and any AfterSky primitives, including their depth.
                let background = if sky.is_some() {
                    msaa::Background::Clear(wgpu::Color::TRANSPARENT)
                } else if native_sky_pass || draw_sky || after_sky {
                    msaa::Background::World(world_view, world_depth)
                } else {
                    msaa::Background::Clear(clear)
                };
                let mut multisampled = msaa
                    .begin(
                        &self.device,
                        &mut encoder,
                        background,
                        self.own_timing.as_mut(),
                    )
                    .forget_lifetime();
                multisampled.set_bind_group(0, &self.group, &[]);
                pack_frame(&mut multisampled);
                pass = pack_timing::counted(
                    self.own_timing.as_mut(),
                    multisampled,
                    world_pixels,
                    "terrain",
                );
            } else if let Some(surface) = &surface {
                drop(pass);
                pass = terrain_pass(
                    &mut encoder,
                    surface,
                    albedo,
                    true,
                    true,
                    self.own_timing.as_mut(),
                    "World, pack terrain",
                );
            }
            match self
                .flat
                .as_ref()
                .filter(|_| (flat_frame || mesh_frame) && !pack_draws_terrain && !quads_culled)
            {
                _ if pack_draws_terrain => {
                    pass.set_index_buffer(self.indices.slice(..), wgpu::IndexFormat::Uint32);
                }
                // The visibility buffer: the sky stays in the world pass's colour; the solid
                // calls draw their IDs and depth (phase 1, the occlusion test, phase 2), then
                // the resolve shades them, and the world pass goes on over both.
                Some(flat) if vis_frame => {
                    let vis = self.visbuf.as_ref().expect("a visibility buffer frame");
                    drop(pass);
                    let mut ids =
                        vis.id_pass(&mut encoder, world_depth, true, self.own_timing.as_mut());
                    ids.set_bind_group(0, &self.group, &[]);
                    let mesh_pages = if mesh_frame {
                        let mesh_terrain = self.mesh_terrain.as_ref().expect("a mesh shader frame");
                        mesh_terrain.draw_vis_ids(&mut ids, flat);
                        Some(mesh_terrain.active_pages())
                    } else {
                        let vertices = flat_vertices(&self.arena, self.translucent_arena.as_ref());
                        vis.draw_ids(&mut ids, flat, vertices);
                        None
                    };
                    drop(ids);
                    if mesh_frame && mesh_occluding {
                        if let Some(cull) = self.cull.as_ref() {
                            cull.build_hiz(&mut encoder, self.own_timing.as_mut());
                            if let Some(hiz) = cull.hiz_read_group() {
                                let mesh_terrain =
                                    self.mesh_terrain.as_ref().expect("a mesh shader frame");
                                mesh_terrain.run_phase2_hiz(
                                    &mut encoder,
                                    flat,
                                    hiz,
                                    self.own_timing.as_mut(),
                                );
                                let vis = self.visbuf.as_ref().expect("a visibility buffer frame");
                                let mut ids = vis.id_pass(
                                    &mut encoder,
                                    world_depth,
                                    false,
                                    self.own_timing.as_mut(),
                                );
                                ids.set_bind_group(0, &self.group, &[]);
                                mesh_terrain.draw_vis_ids(&mut ids, flat);
                            }
                        }
                    } else if let Some(cull) = cull {
                        if cull.early() {
                            // The test's pipeline draws into the world's colour.
                            let mut test = plain_pass(&mut encoder);
                            cull.test(&mut test);
                        }
                        cull.test_pass(&mut encoder, self.own_timing.as_mut());
                        let vertices = flat_vertices(&self.arena, self.translucent_arena.as_ref());
                        flat.flatten_phase2(&mut encoder, self.own_timing.as_mut());
                        let mut ids =
                            vis.id_pass(&mut encoder, world_depth, false, self.own_timing.as_mut());
                        ids.set_bind_group(0, &self.group, &[]);
                        vis.draw_ids_phase2(&mut ids, flat, vertices);
                    }
                    let vis = self.visbuf.as_mut().expect("a visibility buffer frame");
                    if let Some(pages) = mesh_pages {
                        vis.resolve_pages(
                            &self.device,
                            &mut encoder,
                            world_view,
                            &self.group,
                            flat,
                            &self.arena,
                            pages,
                            self.own_timing.as_mut(),
                        );
                    } else {
                        vis.resolve(
                            &self.device,
                            &mut encoder,
                            world_view,
                            &self.group,
                            flat,
                            &self.arena,
                            self.own_timing.as_mut(),
                        );
                    }
                    pass = world_pass_after_culling(
                        &mut encoder,
                        world_view,
                        world_depth,
                        keep_depth,
                        self.own_timing.as_mut(),
                        "World after visibility buffer",
                        world_pixels,
                    );
                    pass.set_bind_group(0, &self.group, &[]);
                    pack_frame(&mut pass);
                    pass.set_index_buffer(self.indices.slice(..), wgpu::IndexFormat::Uint32);
                }
                Some(flat) if mesh_frame => {
                    let mesh_terrain = self.mesh_terrain.as_ref().expect("a mesh shader frame");
                    let pack_mesh = material.and_then(|m| m.mesh);
                    pass.stage(self.own_timing.as_mut(), "solid terrain");
                    if let Some(pack_mesh) = pack_mesh {
                        pack_frame(&mut pass);
                        mesh_terrain.draw_pack_solid(&mut pass, flat, pack_mesh);
                    } else {
                        mesh_terrain.draw_solid(&mut pass, flat, hdr);
                    }
                    if mesh_occluding && let Some(cull) = self.cull.as_ref() {
                        drop(pass);
                        cull.build_hiz(&mut encoder, self.own_timing.as_mut());
                        if let Some(hiz) = cull.hiz_read_group() {
                            mesh_terrain.run_phase2_hiz(
                                &mut encoder,
                                flat,
                                hiz,
                                self.own_timing.as_mut(),
                            );
                        }
                        pass = match &surface {
                            Some(surface) => terrain_pass(
                                &mut encoder,
                                surface,
                                albedo,
                                false,
                                false,
                                self.own_timing.as_mut(),
                                "World after culling",
                            ),
                            None => world_pass_after_culling(
                                &mut encoder,
                                world_view,
                                world_depth,
                                keep_depth,
                                self.own_timing.as_mut(),
                                "World after culling",
                                world_pixels,
                            ),
                        };
                        pass.set_bind_group(0, &self.group, &[]);
                        pack_frame(&mut pass);
                        pass.stage(self.own_timing.as_mut(), "solid terrain phase 2");
                        if let Some(pack_mesh) = pack_mesh {
                            mesh_terrain.draw_pack_solid(&mut pass, flat, pack_mesh);
                        } else {
                            mesh_terrain.draw_solid(&mut pass, flat, hdr);
                        }
                    }
                    // Far-terrain LOD solid draws run once after the near-section mesh pass(es):
                    // in two-phase Hi-Z frames this keeps LOD depth out of Phase 1's Hi-Z pyramid
                    // (preventing false occlusion during near-section/LOD crossfades) while letting
                    // early-Z reject LOD fragments behind all near terrain.
                    let (lod_first, lod_cutout) =
                        mesh_lod_solid_ranges(split_solid, opaque_end, cutout_start, solid_draws);
                    if !lod_first.is_empty() || !lod_cutout.is_empty() {
                        pass.set_bind_group(0, &self.group, &[]);
                        pass.set_index_buffer(self.indices.slice(..), wgpu::IndexFormat::Uint32);
                        pass.set_vertex_buffer(1, self.instances.slice(..));
                        pass.stage(self.own_timing.as_mut(), "lod solid terrain");
                        if split_solid {
                            if !lod_first.is_empty() {
                                pass.set_pipeline(self.solid_opaque.get(hdr));
                                self.draw_solid_sections(
                                    &mut pass,
                                    &self.indirect,
                                    0,
                                    lod_first.start,
                                    lod_first.len() as u32,
                                );
                            }
                            if !lod_cutout.is_empty() {
                                pass.set_pipeline(self.solid_cutout.get(hdr));
                                self.draw_solid_sections(
                                    &mut pass,
                                    &self.indirect,
                                    0,
                                    lod_cutout.start,
                                    lod_cutout.len() as u32,
                                );
                            }
                        } else {
                            pass.set_pipeline(solid_pipeline);
                            self.draw_solid_sections(
                                &mut pass,
                                &self.indirect,
                                0,
                                lod_first.start,
                                lod_first.len() as u32,
                            );
                        }
                    }
                    pass.set_bind_group(0, &self.group, &[]);
                    pass.set_index_buffer(self.indices.slice(..), wgpu::IndexFormat::Uint32);
                }
                Some(flat) => {
                    let vertices = flat_vertices(&self.arena, self.translucent_arena.as_ref());
                    // Without a pack, on Metal, the opaque pass, then the cutout one
                    // (terrain.wgsl's `opaque_quad`), each over phase 1's and phase 2's
                    // calls with quads for it (phase 2's counted from its first).
                    let [opaque, cutout, phase2_split] = flat.pass_calls;
                    let phase2_split = phase2_split - flat.phase1_calls;
                    let phase2_calls = flat.solid_calls - flat.phase1_calls;
                    type Calls = std::ops::Range<usize>;
                    let passes: &[(&wgpu::RenderPipeline, Calls, Calls)] = match pack_flat {
                        Some(p) => match depth_flat {
                            Some(depth) => &[
                                (depth, 0..flat.phase1_calls, 0..phase2_calls),
                                (
                                    pack_flat_msaa.unwrap_or(&p.0),
                                    0..flat.phase1_calls,
                                    0..phase2_calls,
                                ),
                            ],
                            None => &[(
                                pack_flat_msaa.unwrap_or(&p.0),
                                0..flat.phase1_calls,
                                0..phase2_calls,
                            )],
                        },
                        None if split_solid => &[
                            (flat.solid_opaque.get(hdr), 0..opaque, 0..phase2_split),
                            (
                                flat.solid_cutout.get(hdr),
                                cutout..flat.phase1_calls,
                                phase2_split..phase2_calls,
                            ),
                        ],
                        None => &[(
                            flat.solid.antialiased(hdr, msaa.is_some()),
                            0..flat.phase1_calls,
                            0..phase2_calls,
                        )],
                    };
                    let draw = |pass: &mut wgpu::RenderPass<'_>| {
                        for (pipeline, calls, _) in passes {
                            pass.set_pipeline(pipeline);
                            flat.draw(pass, &flat.calls[calls.clone()], vertices);
                        }
                    };
                    pass.stage(self.own_timing.as_mut(), "solid terrain");
                    match cull {
                        // As below: phase 1, the test, then phase 2's draws
                        // that the test saw, copied after it.
                        Some(cull) => {
                            draw(&mut pass);
                            if cull.early() {
                                if surface.is_some() {
                                    drop(pass);
                                    pass = plain_pass(&mut encoder);
                                }
                                pass.split(self.own_timing.as_mut(), "occlusion boxes");
                                pass.stage(self.own_timing.as_mut(), "occlusion boxes");
                                cull.test(&mut pass);
                            }
                            drop(pass);
                            cull.test_pass(&mut encoder, self.own_timing.as_mut());
                            flat.flatten_phase2(&mut encoder, self.own_timing.as_mut());
                            pass = match &surface {
                                Some(surface) => terrain_pass(
                                    &mut encoder,
                                    surface,
                                    albedo,
                                    false,
                                    false,
                                    self.own_timing.as_mut(),
                                    "World after culling",
                                ),
                                None => world_pass_after_culling(
                                    &mut encoder,
                                    world_view,
                                    world_depth,
                                    keep_depth,
                                    self.own_timing.as_mut(),
                                    "World after culling",
                                    world_pixels,
                                ),
                            };
                            pass.set_bind_group(0, &self.group, &[]);
                            pack_frame(&mut pass);
                            pass.stage(self.own_timing.as_mut(), "solid terrain phase 2");
                            for (pipeline, _, calls) in passes {
                                pass.set_pipeline(pipeline);
                                flat.draw_phase2(&mut pass, calls.clone(), vertices);
                            }
                        }
                        // Without culling, phase 1 is all the solid calls.
                        None => draw(&mut pass),
                    }
                    pass.set_bind_group(0, &self.group, &[]);
                    pass.set_index_buffer(self.indices.slice(..), wgpu::IndexFormat::Uint32);
                }
                None => {
                    // Quad draws use the same commands on both paths. Only the flat shader
                    // can recover each section's origin without an instance attribute.
                    let solid_pipeline = if flat_frame {
                        self.flat.as_ref().expect("flat frame").solid.get(hdr)
                    } else {
                        solid_pipeline
                    };
                    // Without a native material, on Metal, the opaque pass, then the
                    // cutout one (terrain.wgsl's `opaque_quad`), each over phase 1's
                    // and phase 2's lists with quads for it. Lists laid out for a split
                    // pack (`pack_split`) reach here when its flat tables found no room
                    // (`Flat::prepare`): their groups go by part alone, so a fading section's
                    // opaque quads sit in the first one, which the opaque pass would clip. Both
                    // passes then go over all of phase 1 (a pack frame has no phase 2): the
                    // two shaders keep complementary quads, so each still draws once.
                    let (opaque, cutout) =
                        metal_solid_bounds(pack_split, opaque_end, cutout_start, phase1_draws);
                    type Draws = std::ops::Range<u32>;
                    let passes: &[(&wgpu::RenderPipeline, Draws, Draws)] = match material {
                        None if split_solid => &[
                            (
                                self.solid_opaque.get(hdr),
                                0..opaque,
                                phase1_draws..phase2_cutout,
                            ),
                            (
                                self.solid_cutout.get(hdr),
                                cutout..phase1_draws,
                                phase2_cutout..solid_draws,
                            ),
                        ],
                        _ => match depth_solid {
                            Some(depth) => &[
                                (depth, 0..phase1_draws, phase1_draws..solid_draws),
                                (solid_pipeline, 0..phase1_draws, phase1_draws..solid_draws),
                            ],
                            None => &[(solid_pipeline, 0..phase1_draws, phase1_draws..solid_draws)],
                        },
                    };
                    // The solid pipelines, a native material's too, read the page themselves.
                    let pulled = self.flat.is_some();
                    pass.set_index_buffer(self.indices.slice(..), wgpu::IndexFormat::Uint32);
                    if !flat_frame {
                        pass.set_vertex_buffer(1, self.instances.slice(..));
                    }
                    pass.stage(self.own_timing.as_mut(), "solid terrain");
                    match cull {
                        Some(cull) => {
                            // Phase 1 and the boxes against its depth (in
                            // its pass, or one of their own on Metal), then
                            // what they found in sight, in a pass that loads
                            // both targets (it reads the test's results).
                            let quads = self
                                .quad_cull
                                .as_ref()
                                .filter(|_| quads_culled)
                                .zip(self.flat.as_ref());
                            for (pipeline, draws, _) in passes {
                                pass.set_pipeline(pipeline);
                                if let Some((quads, flat)) = quads {
                                    quads.draw(&mut pass, flat, false, self.multi_draw_limit);
                                    pass.set_index_buffer(
                                        self.indices.slice(..),
                                        wgpu::IndexFormat::Uint32,
                                    );
                                    continue;
                                }
                                self.draw_sections_from(
                                    &mut pass,
                                    &self.indirect,
                                    0,
                                    draws.start,
                                    draws.len() as u32,
                                    pulled,
                                );
                            }
                            if cull.early() {
                                if surface.is_some() {
                                    drop(pass);
                                    pass = plain_pass(&mut encoder);
                                }
                                pass.split(self.own_timing.as_mut(), "occlusion boxes");
                                pass.stage(self.own_timing.as_mut(), "occlusion boxes");
                                cull.test(&mut pass);
                            }
                            drop(pass);
                            cull.test_pass(&mut encoder, self.own_timing.as_mut());
                            if let Some((quads, _)) = quads {
                                // With no box to test, nothing built this frame's pyramid.
                                if !cull.tests() {
                                    cull.build_hiz(&mut encoder, self.own_timing.as_mut());
                                }
                                if let Some(hiz) = cull.hiz_read_group() {
                                    quads.test(&mut encoder, hiz, self.own_timing.as_mut());
                                }
                            }
                            pass = match &surface {
                                Some(surface) => terrain_pass(
                                    &mut encoder,
                                    surface,
                                    albedo,
                                    false,
                                    false,
                                    self.own_timing.as_mut(),
                                    "World after culling",
                                ),
                                None => world_pass_after_culling(
                                    &mut encoder,
                                    world_view,
                                    world_depth,
                                    keep_depth,
                                    self.own_timing.as_mut(),
                                    "World after culling",
                                    world_pixels,
                                ),
                            };
                            pass.set_bind_group(0, &self.group, &[]);
                            pack_frame(&mut pass);
                            pass.set_index_buffer(
                                self.indices.slice(..),
                                wgpu::IndexFormat::Uint32,
                            );
                            if !flat_frame {
                                pass.set_vertex_buffer(1, self.instances.slice(..));
                            }
                            pass.stage(self.own_timing.as_mut(), "solid terrain phase 2");
                            for (pipeline, _, draws) in passes {
                                pass.set_pipeline(pipeline);
                                if let Some((quads, flat)) = quads {
                                    quads.draw(&mut pass, flat, true, self.multi_draw_limit);
                                    pass.set_index_buffer(
                                        self.indices.slice(..),
                                        wgpu::IndexFormat::Uint32,
                                    );
                                    continue;
                                }
                                self.draw_sections_from(
                                    &mut pass,
                                    &cull.phase2,
                                    phase1_draws,
                                    draws.start,
                                    draws.len() as u32,
                                    pulled,
                                );
                            }
                        }
                        // Without culling, phase 1 is all the solid draws; GPU culling's
                        // own test (`GpuCulling::occluding`) leaves the CPU's to phase 2.
                        None => {
                            let gpu = self.gpu_culling.as_ref().filter(|_| gpu_frame);
                            let occluding = gpu.is_some_and(|g| g.occluding());
                            let page_group = |page: u32| {
                                pulled
                                    .then(|| self.flat.as_ref()?.page_group(page))
                                    .flatten()
                            };
                            for (pipeline, draws, _) in passes {
                                pass.set_pipeline(pipeline);
                                // GPU culling's draws first, all within the render distance.
                                if let Some(gpu) = gpu {
                                    gpu.draw(
                                        &mut pass,
                                        &self.arena,
                                        page_group,
                                        0,
                                        self.look_groups.as_ref(),
                                    );
                                    pass.set_vertex_buffer(1, self.instances.slice(..));
                                }
                                if !occluding {
                                    self.draw_sections_from(
                                        &mut pass,
                                        &self.indirect,
                                        0,
                                        draws.start,
                                        draws.len() as u32,
                                        pulled,
                                    );
                                }
                            }
                            // As cull.rs's arm: the boxes against phase 1's depth, then
                            // phase 2 and the CPU's draws in a pass that loads both targets.
                            if let Some(gpu) = gpu.filter(|_| occluding) {
                                if gpu.uses_hiz() {
                                    drop(pass);
                                    if let Some(cull) = self.cull.as_ref() {
                                        // Either path builds the pyramid once. When the camera
                                        // has translucent boxes, test them in the same pass.
                                        if translucent_phase2 {
                                            cull.test_pass(&mut encoder, self.own_timing.as_mut());
                                        } else {
                                            cull.build_hiz(&mut encoder, self.own_timing.as_mut());
                                        }
                                        if let Some(hiz) = cull.hiz_read_group() {
                                            gpu.test_hiz(
                                                &mut encoder,
                                                hiz,
                                                self.own_timing.as_mut(),
                                            );
                                        }
                                    }
                                } else {
                                    if surface.is_some() {
                                        drop(pass);
                                        pass = plain_pass(&mut encoder);
                                    }
                                    pass.split(self.own_timing.as_mut(), "occlusion boxes");
                                    pass.stage(self.own_timing.as_mut(), "occlusion boxes");
                                    gpu.test(&mut pass);
                                    drop(pass);
                                }
                                gpu.compact(&mut encoder, self.own_timing.as_mut());
                                pass = match &surface {
                                    Some(surface) => terrain_pass(
                                        &mut encoder,
                                        surface,
                                        albedo,
                                        false,
                                        false,
                                        self.own_timing.as_mut(),
                                        "World after culling",
                                    ),
                                    None => world_pass_after_culling(
                                        &mut encoder,
                                        world_view,
                                        world_depth,
                                        keep_depth,
                                        self.own_timing.as_mut(),
                                        "World after culling",
                                        world_pixels,
                                    ),
                                };
                                pass.set_bind_group(0, &self.group, &[]);
                                pack_frame(&mut pass);
                                pass.set_index_buffer(
                                    self.indices.slice(..),
                                    wgpu::IndexFormat::Uint32,
                                );
                                pass.stage(self.own_timing.as_mut(), "solid terrain phase 2");
                                for (pipeline, draws, _) in passes {
                                    pass.set_pipeline(pipeline);
                                    gpu.draw(
                                        &mut pass,
                                        &self.arena,
                                        page_group,
                                        1,
                                        self.look_groups.as_ref(),
                                    );
                                    pass.set_vertex_buffer(1, self.instances.slice(..));
                                    self.draw_sections_from(
                                        &mut pass,
                                        &self.indirect,
                                        0,
                                        draws.start,
                                        draws.len() as u32,
                                        pulled,
                                    );
                                }
                            }
                        }
                    }
                }
            }
            // `[displacement]`'s grid over the flat quads it took over, writing its depth.
            if let Some(n) = self
                .external
                .as_ref()
                .filter(|_| !frame.title && !pack_draws_terrain)
                && let Some(m) = material.filter(|m| m.displaced.is_some())
            {
                pass.stage(self.own_timing.as_mut(), "displacement");
                pass.set_bind_group(0, &self.group, &[]);
                n.draw_displaced(&mut pass, m);
            }
            if let Some(msaa) = msaa {
                drop(pass);
                msaa.resolve(
                    &mut encoder,
                    world_view,
                    world_depth,
                    surface,
                    sky,
                    self.own_timing.as_mut(),
                );
                pass = plain_pass(&mut encoder);
            } else if surface.is_some() {
                drop(pass);
                pass = plain_pass(&mut encoder);
            }
            if defer_sky {
                pass.stage(self.own_timing.as_mut(), "sky");
                pass.set_bind_group(0, &self.group, &[]);
                if frame.skybox {
                    pass.set_pipeline(&self.sky_base_after_solid);
                    pass.draw(0..3, 0..1);
                    if frame.sky.sunrise_color[3] > 0.001
                        && !frame.celestial_visibility.hide_sunrise
                    {
                        pass.set_pipeline(&self.sunrise_after_solid);
                        pass.set_vertex_buffer(0, self.sunrise_buffer.slice(..));
                        pass.draw(0..sunrise_fan::VERTICES as u32, 0..1);
                    }
                }
                if celestial_vertices > 0 || frame.end_sky {
                    pass.set_pipeline(&self.celestial_after_solid.added);
                    pass.set_bind_group(0, &self.celestial_after_solid_group, &[]);
                    pass.set_index_buffer(self.indices.slice(..), wgpu::IndexFormat::Uint32);
                    if frame.end_sky {
                        self.end_sky.draw(&mut pass);
                    }
                    if celestial_vertices > 0 {
                        let lifted = hdr_gain && self.hdr.as_ref().is_some_and(|h| h.lighting);
                        let quads = &frame.celestial[..celestial_vertices];
                        let bodies = celestial::bodies(
                            quads,
                            !frame.end_sky && frame.celestial_visibility.hide_sun,
                            !frame.end_sky && frame.celestial_visibility.hide_moon,
                        );
                        pass.set_vertex_buffer(0, self.celestial_buffer.slice(..));
                        self.celestial_after_solid
                            .draw_bodies(&mut pass, lifted, bodies);
                    }
                    pass.set_bind_group(0, &self.group, &[]);
                }
                // The deferred route never runs with a pack's core stars (`should_defer_sky`).
                if let Some((rotation, brightness)) = frame.stars
                    && self.stars.draw_stage(
                        &self.device,
                        &mut pass,
                        None,
                        || native_pack::sky_turn(pack_tilt, frame.end_sky) * rotation,
                        frame.sky.star_angle,
                        brightness,
                    )
                {
                    pass.set_bind_group(0, &self.group, &[]);
                }
                if frame.dark_disc {
                    pass.set_pipeline(&self.dark_disc_after_solid);
                    pass.draw(0..3, 0..1);
                }
            }
            // RenderLevelStageEvent.AfterOpaqueBlocks: after solid and cutout terrain, before
            // entities.
            if pass_primitives && !pack_draws_terrain {
                // The opaque world's depth for the mods' pipelines that read it: the pass ends,
                // the depth is copied, and a pass that loads both targets carries on.
                if scene_depth {
                    drop(pass);
                    self.world_primitives.pipelines.copy_scene_depth(
                        &self.device,
                        &mut encoder,
                        world_depth.texture(),
                    );
                    pass = world_pass_after_culling(
                        &mut encoder,
                        world_view,
                        world_depth,
                        keep_depth,
                        self.own_timing.as_mut(),
                        "World after scene depth",
                        world_pixels,
                    );
                    pass.set_bind_group(0, &self.group, &[]);
                    pack_frame(&mut pass);
                }
                self.world_primitives
                    .draw_through(&mut pass, &mut primitive_stage, 1);
                pass.set_bind_group(0, &self.group, &[]);
                pack_frame(&mut pass);
                pass.set_index_buffer(self.indices.slice(..), wgpu::IndexFormat::Uint32);
            }
            // `[entity] surface`: the stage's entities write the surface target too, over the
            // material stage's solid terrain or into a cleared one. The mods' prepared draws
            // are Horizon's own pipeline throughout, which writes the colour alone.
            let entity_surface = entity_stage.and_then(|e| e.surface);
            let entity_albedo = entity_stage.and_then(|e| e.albedo);
            let prepared = !self.prepared_draws.is_empty();
            if let Some(target) = entity_surface {
                drop(pass);
                pass = terrain_pass(
                    &mut encoder,
                    target,
                    entity_albedo,
                    surface.is_none(),
                    albedo.is_none(),
                    self.own_timing.as_mut(),
                    "World, entity surface",
                );
            }
            if static_entity_quads > 0 {
                pass.stage(self.own_timing.as_mut(), "static block entities");
                for (blended, pipeline) in [
                    (false, &self.static_entity_pipeline),
                    (true, &self.static_text_pipeline),
                ] {
                    let mut set = false;
                    for section in frame.visible_static_block_entity_sections {
                        let Some(gpu) = self.static_entity_sections.get(section) else {
                            continue;
                        };
                        let quads = gpu.vertices / 4;
                        if quads == 0 || gpu.blended != blended {
                            continue;
                        }
                        if !set {
                            set = true;
                            external::set_entity_pipeline(
                                &mut pass,
                                entity_stage.map(|stage| stage.for_retained(blended)),
                                pipeline,
                                true,
                                self.entity_quads.group(),
                            );
                            pass.set_bind_group(0, &self.entity_group, &[]);
                            pass.set_bind_group(1, &self.static_entity_group, &[]);
                            pass.set_index_buffer(
                                self.static_entity_indices.slice(..),
                                wgpu::IndexFormat::Uint32,
                            );
                        }
                        pass.set_vertex_buffer(0, gpu.buffer.slice(..));
                        pass.set_vertex_buffer(1, gpu.origin_buffer.slice(..));
                        pass.draw_indexed(0..quads * 6, 0, 0..1);
                    }
                }
                pass.set_bind_group(0, &self.group, &[]);
            }
            if let Some(skulls) = self.skull_draws.as_ref().filter(|s| !s.is_empty()) {
                pass.stage(self.own_timing.as_mut(), "still skulls");
                skulls.draw(
                    &mut pass,
                    &self.entity_group,
                    &self.static_entity_group,
                    &self.indices,
                    false,
                );
                pass.set_bind_group(0, &self.group, &[]);
            }
            if entity_surface.is_some() && prepared {
                drop(pass);
                pass = plain_pass(&mut encoder);
            }
            let model_stage = entity_stage.filter(|e| !prepared || e.surface.is_none());
            pass.set_index_buffer(self.indices.slice(..), wgpu::IndexFormat::Uint32);
            if entity_quads > 0 || prepared {
                pass.stage(self.own_timing.as_mut(), "entities");
                external::set_entity_pipeline(
                    &mut pass,
                    model_stage,
                    &self.entity_pipeline,
                    false,
                    self.entity_quads.group(),
                );
                pass.set_bind_group(0, &self.entity_group, &[]);
                pass.set_vertex_buffer(0, self.entity_buffer.slice(..));
                if self.prepared_draws.is_empty() {
                    if let Some(models) = self.core_models.as_ref()
                        && entity_stage.is_none()
                        && !pack_entities
                        && !pack_skin
                        && !frame.title
                    {
                        models.draw(&mut pass, &self.entity_pipeline, &self.entity_group);
                    } else {
                        pass.draw_indexed(0..entity_quads * 6, 0, 0..1);
                    }
                } else {
                    let core_models =
                        (entity_stage.is_none() && !pack_entities && !pack_skin && !frame.title)
                            .then_some(self.core_models.as_ref())
                            .flatten();
                    prepared_model::draw_ordered(
                        &mut pass,
                        &prepared_model::EntityRangePass {
                            pipeline: &self.entity_pipeline,
                            group: &self.entity_group,
                            core_models,
                            vertices: &self.entity_buffer,
                            indices: &self.indices,
                            blocks: self.block_draws.get(),
                            clipped: false,
                        },
                        self.prepared_models.as_ref(),
                        &self.prepared_instance_buffer,
                        &self.prepared_draws,
                        &self.prepared_ranges,
                    );
                }
                pass.set_bind_group(0, &self.group, &[]);
                pass.set_index_buffer(self.indices.slice(..), wgpu::IndexFormat::Uint32);
            }
            if entity_surface.is_some() && !prepared {
                drop(pass);
                pass = plain_pass(&mut encoder);
                pass.set_index_buffer(self.indices.slice(..), wgpu::IndexFormat::Uint32);
            }
            if entity_stage.is_some() {
                // The entity stage binds the frame's own group; a material stage that traces
                // draws translucent terrain with the scene's.
                pack_frame(&mut pass);
            }
            // The methods borrow all of `self`, so take timing out for the calls.
            let mut own_timing = self.own_timing.take();
            if !oit_on {
                self.draw_text_and_shadows(&mut pass, own_timing.as_mut(), &counts);
            }
            // FeatureRenderDispatcher.PreparedFrame.executeTranslucent: a spectator blends
            // over the opaque displays and shadows, before translucent blocks and items.
            if !oit_on && oit_entity_quads > 0 {
                // A pack's entity stage still stores the frontmost surface and albedo.
                // Load both targets over what the ordinary entities already wrote.
                let target = model_stage.and_then(|e| e.surface);
                if let Some(target) = target {
                    drop(pass);
                    pass = terrain_pass(
                        &mut encoder,
                        target,
                        entity_albedo,
                        false,
                        false,
                        own_timing.as_mut(),
                        "World, translucent model surface",
                    );
                }
                pass.stage(own_timing.as_mut(), "translucent models");
                external::set_entity_pipeline(
                    &mut pass,
                    model_stage,
                    &self.entity_pipeline,
                    false,
                    self.entity_quads.group(),
                );
                pass.set_bind_group(0, &self.entity_group, &[]);
                pass.set_index_buffer(self.indices.slice(..), wgpu::IndexFormat::Uint32);
                pass.set_vertex_buffer(0, self.entity_buffer.slice(..));
                pass.draw_indexed(0..oit_entity_quads * 6, (base_quads * 4) as i32, 0..1);
                if target.is_some() {
                    drop(pass);
                    pass = plain_pass(&mut encoder);
                    pass.set_index_buffer(self.indices.slice(..), wgpu::IndexFormat::Uint32);
                } else {
                    pass.set_bind_group(0, &self.group, &[]);
                    if model_stage.is_some() {
                        pack_frame(&mut pass);
                    }
                }
            }
            self.draw_features(
                &mut pass,
                own_timing.as_mut(),
                frame,
                &counts,
                oit_on,
                entity_stage,
                &pack_frame,
            );
            self.own_timing = own_timing;
            let additive_targets = entity_batch::AdditiveTargets {
                entity_group: &self.entity_group,
                indices: &self.indices,
                entity_buffer: &self.entity_buffer,
                additive_pipeline: &self.additive_pipeline,
                dragon_rays_pipeline: &self.dragon_rays_pipeline,
                world_group: &self.group,
            };
            let has_additive = |p| {
                additive_quads > 0 && !oit_on && entity_batch::has_additive_runs(frame.additive, p)
            };
            if has_additive(false) {
                pass.stage(self.own_timing.as_mut(), "additive entities");
                additive_targets.draw(&mut pass, frame.additive, false, world_quads, false);
            }
            if outline_edges > 0 && !frame.outline_after_terrain && !pack_draws_outline {
                pass.stage(self.own_timing.as_mut(), "block outline");
                self.draw_outline(&mut pass, outline_edges as u32, frame.outline_high_contrast);
            }
            // DrawableGizmoPrimitives' opaque group writes depth, the translucent one does not.
            if debug_opaque > 0 {
                pass.stage(self.own_timing.as_mut(), "debug lines");
                pass.set_pipeline(&self.debug_lines_opaque);
                pass.set_vertex_buffer(0, self.debug_line_buffer.slice(..));
                pass.draw(0..4, 0..debug_opaque);
            }
            if debug_depth > debug_opaque {
                pass.stage(self.own_timing.as_mut(), "debug lines");
                pass.set_pipeline(&self.debug_lines);
                pass.set_vertex_buffer(0, self.debug_line_buffer.slice(..));
                pass.draw(0..4, debug_opaque..debug_depth);
            }
            if debug_top > 0 {
                pass.stage(self.own_timing.as_mut(), "debug lines");
                pass.set_pipeline(&self.debug_lines_on_top);
                pass.set_vertex_buffer(0, self.debug_line_buffer.slice(..));
                pass.draw(0..4, debug_depth..debug_depth + debug_top);
            }
            // One of Horizon's own packs reads the world before translucent terrain
            // (`opaque_depth`, `opaque_color`): the pass ends, the targets are copied, and a
            // pass that loads both carries on.
            // A material pack's translucent terrain drawn per section (no flat draws) gets a
            // pass of its own too, copies or not. Drawn on in the solid world's pass, a pack
            // with `[displacement]` under HDR output lost the Vulkan device (an NVIDIA GPU
            // fault, cause not found); a pass of its own avoids it.
            let reads_opaque = material.is_some_and(|m| m.reads_opaque)
                || native.is_some_and(|p| p.reads_opaque());
            let per_section = material.is_some()
                && !pack_draws_water
                && oit.is_none()
                && !(flat_frame && self.flat.is_some());
            if (reads_opaque || per_section || translucent_surface.is_some())
                && let Some(native) = &self.external
            {
                drop(pass);
                if reads_opaque {
                    native.copy_opaque(external::OpaqueCopy {
                        device: &self.device,
                        encoder: &mut encoder,
                        depth: world_depth.texture(),
                        color: scaled.as_ref().map(|(c, _)| c),
                    });
                }
                // The translucent draws' pass writes the translucent surface, cleared whether
                // anything draws or not: a texel left from an earlier frame could match the
                // depth.
                pass = if let Some(target) = translucent_surface {
                    terrain_pass(
                        &mut encoder,
                        target,
                        None,
                        true,
                        false,
                        self.own_timing.as_mut(),
                        "World, translucent terrain",
                    )
                } else {
                    let mut pass = world_pass_after_culling(
                        &mut encoder,
                        world_view,
                        world_depth,
                        keep_depth,
                        self.own_timing.as_mut(),
                        "World after copy",
                        world_pixels,
                    );
                    pass.set_bind_group(0, &self.group, &[]);
                    pack_frame(&mut pass);
                    pass
                };
            }
            let (water_draws, water_base) = match self.cull.as_ref() {
                Some(cull) if translucent_phase2 => (&cull.phase2, phase1_draws),
                _ => (&self.indirect, 0),
            };
            match self.flat.as_ref().filter(|_| flat_frame) {
                // The pack draws translucent terrain after its deferred programs.
                _ if pack_draws_water => {}
                // LevelRenderer.executeOit in place of the classic blend; the
                // composite and what follows share one world pass (and when no
                // OIT geometry is visible, the current world pass stays open).
                flat if let Some(oit) = oit => {
                    let has_oit_terrain =
                        flat.map_or(translucent_draws > 0, |f| !f.translucent_calls().is_empty());
                    let has_oit_features = oit::FeatureCounts {
                        text_quads: text_quads
                            + if oit_world_text {
                                world_text_quads + world_text_offset_quads
                            } else {
                                0
                            },
                        crumbling_quads: if hdr_gain {
                            0
                        } else {
                            translucent_crumbling_quads
                        },
                        swirl_quads,
                        shadow_quads,
                        particle_quads: translucent_particle_quads,
                        item_quads: translucent_item_quads,
                        entity_quads: oit_entity_quads,
                        additive_quads,
                        lightning_bolts: !frame.lightning.bolts.is_empty(),
                        world_border: frame
                            .border
                            .as_ref()
                            .is_some_and(|b| !frame.title && !b.sides.is_empty()),
                    }
                    .any();
                    let has_oit_weather = weather_quads > 0;
                    if has_oit_terrain || has_oit_features || has_oit_weather || oit_clouds_visible
                    {
                        drop(pass);
                        // The draw closures borrow all of `self`.
                        let mut own_timing = self.own_timing.take();
                        // LevelRenderer.executeOitWaterMask and CloudRenderer.renderOit.
                        let mask = |pass: &mut wgpu::RenderPass<'_>| {
                            self.draw_oit_water_mask(pass, &counts);
                        };
                        let clouds =
                            |pass: &mut wgpu::RenderPass<'_>, pipeline: &wgpu::RenderPipeline| {
                                self.draw_oit_clouds(pass, pipeline, cloud_quads, cloud_ranges);
                            };
                        // "Features, World Border, Weather": what follows the opaque
                        // world in the classic pass, one stage at a time.
                        let features = |pass: &mut wgpu::RenderPass<'_>, stage: oit::Stage| {
                            self.draw_oit_features(
                                pass,
                                stage,
                                oit,
                                frame,
                                &counts,
                                additive_quads,
                                oit_world_text,
                                hdr_gain,
                            );
                        };
                        let weather = |pass: &mut wgpu::RenderPass<'_>, stage: oit::Stage| {
                            pass.set_index_buffer(
                                self.indices.slice(..),
                                wgpu::IndexFormat::Uint32,
                            );
                            self.weather.draw_with(
                                pass,
                                &oit.features().weather[stage as usize],
                                &self.entity_group,
                            );
                        };
                        let extras = oit::Extras {
                            water_mask: (water_mask_quads > 0).then_some(&mask as _),
                            clouds: oit_clouds_visible.then_some(&clouds as _),
                            features: has_oit_features.then_some(&features as _),
                            weather: has_oit_weather.then_some(&weather as _),
                        };
                        oit.run_stages(
                            &mut encoder,
                            world_view,
                            world_depth,
                            has_oit_terrain,
                            any_opaque_translucent
                                || has_oit_features
                                || has_oit_weather
                                || (oit_clouds_visible && cloud_alpha > 0.99),
                            &|pass, stage| {
                                pass.set_bind_group(0, &self.group, &[]);
                                // Flat section draws take the flat pipelines.
                                if let Some((flat, pipeline)) = flat.zip(oit.flat(stage)) {
                                    pass.set_pipeline(pipeline);
                                    flat.draw(
                                        pass,
                                        flat.translucent_calls(),
                                        flat_vertices(&self.arena, self.translucent_arena.as_ref()),
                                    );
                                    return;
                                }
                                pass.set_pipeline(oit.terrain(stage));
                                pass.set_index_buffer(
                                    self.indices.slice(..),
                                    wgpu::IndexFormat::Uint32,
                                );
                                pass.set_vertex_buffer(1, self.instances.slice(..));
                                self.draw_sections_from(
                                    pass,
                                    water_draws,
                                    water_base,
                                    solid_draws,
                                    translucent_draws,
                                    self.translucent_pulled(),
                                );
                            },
                            &extras,
                            own_timing.as_mut(),
                        );
                        self.own_timing = own_timing;
                        pass = world_pass_after_culling(
                            &mut encoder,
                            world_view,
                            world_depth,
                            true,
                            self.own_timing.as_mut(),
                            "OIT composite",
                            world_pixels,
                        );
                        pass.stage(self.own_timing.as_mut(), "OIT composite");
                        oit.draw_composite(&mut pass);
                        pass.split(self.own_timing.as_mut(), "after OIT");
                    }
                    pass.set_bind_group(0, &self.group, &[]);
                    pass.set_index_buffer(self.indices.slice(..), wgpu::IndexFormat::Uint32);
                }
                Some(flat) => {
                    pass.split(self.own_timing.as_mut(), "translucent terrain");
                    pass.stage(self.own_timing.as_mut(), "translucent terrain");
                    pass.set_pipeline(pack_flat.map_or(&flat.translucent, |p| &p.1));
                    flat.draw(
                        &mut pass,
                        flat.translucent_calls(),
                        flat_vertices(&self.arena, self.translucent_arena.as_ref()),
                    );
                    pass.set_bind_group(0, &self.group, &[]);
                    pass.set_index_buffer(self.indices.slice(..), wgpu::IndexFormat::Uint32);
                    pass.split(self.own_timing.as_mut(), "after translucent");
                }
                None => {
                    pass.split(self.own_timing.as_mut(), "translucent terrain");
                    pass.stage(self.own_timing.as_mut(), "translucent terrain");
                    pass.set_pipeline(translucent_pipeline);
                    pass.set_index_buffer(self.indices.slice(..), wgpu::IndexFormat::Uint32);
                    pass.set_vertex_buffer(1, self.instances.slice(..));
                    self.draw_sections_from(
                        &mut pass,
                        water_draws,
                        water_base,
                        solid_draws,
                        translucent_draws,
                        // A shader pack's own translucent pipeline takes the vertex buffer.
                        material.is_none() && self.translucent_pulled(),
                    );
                    pass.split(self.own_timing.as_mut(), "after translucent");
                }
            }
            // What follows draws into the world's colour alone.
            if translucent_surface.is_some() {
                drop(pass);
                pass = world_pass_after_culling(
                    &mut encoder,
                    world_view,
                    world_depth,
                    keep_depth,
                    self.own_timing.as_mut(),
                    "World after translucent",
                    world_pixels,
                );
                pass.set_bind_group(0, &self.group, &[]);
                pack_frame(&mut pass);
                pass.set_index_buffer(self.indices.slice(..), wgpu::IndexFormat::Uint32);
            }
            // RenderLevelStageEvent.AfterTranslucentBlocks: after translucent terrain, here or
            // OIT's.
            if pass_primitives && !pack_draws_water && !pack_draws_terrain {
                self.world_primitives
                    .draw_through(&mut pass, &mut primitive_stage, 2);
                pass.set_bind_group(0, &self.group, &[]);
                pack_frame(&mut pass);
                pass.set_index_buffer(self.indices.slice(..), wgpu::IndexFormat::Uint32);
            }
            let mut own_timing = self.own_timing.take();
            self.draw_features_after_terrain(
                &mut pass,
                own_timing.as_mut(),
                frame,
                &counts,
                oit_on,
                entity_stage,
                &pack_frame,
                has_additive(true).then_some(&additive_targets),
                oit_world_text,
                outline_edges,
                pack_draws_outline,
                hdr_gain,
            );
            self.own_timing = own_timing;
            if mod_clouds && !pack_draws_clouds {
                // A native mod's clouds: it draws into the open world pass where the vanilla
                // clouds would, on the pass's own colour and reversed-depth attachments.
                if let Some(input) = frame.clouds.as_ref() {
                    pass.stage(self.own_timing.as_mut(), "clouds");
                    // The pass attachments' size: smaller than the window when the world
                    // draws at a lower resolution.
                    let pass_size = match &scaled {
                        Some(_) => self.world_post.size().unwrap_or(size),
                        None => size,
                    };
                    let look = pack_uniforms::world_look(
                        frame,
                        (self.pack_post.as_ref())
                            .and_then(|p| p.1.as_ref())
                            .map(|p| (p.sun_path_rotation(), frame.sky.moon_angle))
                            .or_else(|| {
                                (self.external.as_ref())
                                    .map(|p| (p.sun_path_rotation(), p.moon_angle(frame)))
                            }),
                    );
                    native_render::world_clouds(&mut native_render::WorldClouds {
                        device: &self.device,
                        queue: &self.queue,
                        pass: &mut pass,
                        color_format: self.output.frame.format,
                        linear_light: self.output.frame.linear_light,
                        size: pass_size,
                        view_proj,
                        jittered,
                        camera: frame.camera,
                        look,
                        height: input.height,
                        time: input.time,
                        partial_tick: input.partial_tick,
                        color: input.color,
                    });
                    pass.set_bind_group(0, &self.group, &[]);
                    pack_frame(&mut pass);
                    pass.set_index_buffer(self.indices.slice(..), wgpu::IndexFormat::Uint32);
                    // A mod can leave its own viewport or scissor set: put the pass's full
                    // ones back for the draws after it.
                    pass.set_viewport(0.0, 0.0, pass_size[0] as f32, pass_size[1] as f32, 0.0, 1.0);
                    pass.set_scissor_rect(0, 0, pass_size[0], pass_size[1]);
                }
            } else if clouds_in_view && !pack_draws_clouds && !oit_on {
                pass.stage(self.own_timing.as_mut(), "clouds");
                pass.set_pipeline(&self.cloud_pipeline);
                pass.set_bind_group(0, &self.entity_group, &[]);
                pass.set_bind_group(1, &self.cloud_group, &[]);
                // The classic pass blends in submission order over a
                // depth-writing target, so it keeps the mesh's original
                // quad order (the sector ranges would reorder overlapping
                // faces). Sector culling applies under OIT, where every
                // stage blends commutatively; here off-screen sectors are
                // clipped by the rasterizer instead.
                pass.set_index_buffer(self.indices.slice(..), wgpu::IndexFormat::Uint32);
                if let Some(draw) = &cloud_draw {
                    draw.draw(&mut pass);
                } else {
                    pass.set_vertex_buffer(0, self.cloud_instances.slice(..));
                    pass.draw_indexed(0..6, 0, 0..cloud_quads);
                }
            }
            // LevelRenderer.executeClassicTransparency: weather after translucent
            // terrain and clouds, so the water behind the rain is drawn first.
            pass.set_index_buffer(self.indices.slice(..), wgpu::IndexFormat::Uint32);
            if !pack_draws_weather && !oit_on {
                pass.stage(self.own_timing.as_mut(), "weather");
                let native = self.external.as_ref().filter(|_| !frame.title);
                if !native
                    .is_some_and(|n| n.draw_weather(&mut pass, &self.weather, &self.entity_group))
                {
                    if frame.dynamic_lights.is_empty()
                        && frame.colored_lights.is_empty()
                        && frame.world_warp.is_none()
                    {
                        self.weather.draw_streaks(&mut pass, &self.entity_group);
                    } else {
                        self.weather.draw(&mut pass, &self.entity_group);
                    }
                }
                pass.set_bind_group(0, &self.group, &[]);
            }
            // RenderLevelStageEvent.AfterWeather: after the rain and snow this pass drew.
            if pass_primitives && !pack_draws_weather && !oit_on {
                self.world_primitives
                    .draw_through(&mut pass, &mut primitive_stage, 3);
                pass.set_bind_group(0, &self.group, &[]);
                pack_frame(&mut pass);
                pass.set_index_buffer(self.indices.slice(..), wgpu::IndexFormat::Uint32);
            }
            // LevelRenderer: the world border after translucent terrain and weather.
            if let Some(b) = frame.border.as_ref().filter(|_| !frame.title && !oit_on) {
                pass.stage(self.own_timing.as_mut(), "world border");
                pass.set_pipeline(&self.border_pipeline);
                pass.set_bind_group(0, &self.border_group, &[]);
                pass.set_index_buffer(self.indices.slice(..), wgpu::IndexFormat::Uint32);
                pass.set_vertex_buffer(0, self.border_vertices.slice(..));
                for &side in &b.sides {
                    let first = side as u32 * 6;
                    pass.draw_indexed(first..first + 6, 0, 0..1);
                }
                pass.set_bind_group(0, &self.group, &[]);
            }
            // LevelRenderer.executeSeeThrough, after the rest of the world.
            if see_through_quads > 0 && !see_through_after_pack {
                pass.stage(self.own_timing.as_mut(), "see-through");
                pass.set_vertex_buffer(0, self.entity_buffer.slice(..));
                self.draw_world_text(
                    &mut pass,
                    core_text::Mode::SeeThrough,
                    &self.see_through_pipeline,
                    world_quads + additive_quads + hand_quads,
                    see_through_quads,
                    posed,
                );
            }
            // Native mods' primitives: after the entities and the rest of the world, into its
            // targets (its resolution, reversed depth and TAA), before the hand
            // (RenderLevelStageEvent.AfterLevel), with any stage not drawn yet.
            if pass_primitives {
                pass.stage(self.own_timing.as_mut(), "mod primitives");
                self.world_primitives.draw_through(
                    &mut pass,
                    &mut primitive_stage,
                    world_primitives::STAGES - 1,
                );
            }
            if hand_in_world && HAND_DEPTH_CLEARS_IN_A_PASS {
                // The attachment's clear leaves the depth the reset below would write,
                // without filling every pixel.
                drop(pass);
                let hand = encoder.begin_render_pass(&wgpu::RenderPassDescriptor {
                    label: Some("First-person hand"),
                    timestamp_writes: self.own_timing.as_mut().and_then(|t| t.writes("Hand")),
                    color_attachments: &[Some(wgpu::RenderPassColorAttachment {
                        view: world_view,
                        resolve_target: None,
                        depth_slice: None,
                        ops: wgpu::Operations {
                            load: wgpu::LoadOp::Load,
                            store: wgpu::StoreOp::Store,
                        },
                    })],
                    depth_stencil_attachment: Some(wgpu::RenderPassDepthStencilAttachment {
                        view: world_depth,
                        depth_ops: Some(wgpu::Operations {
                            load: wgpu::LoadOp::Clear(0.0),
                            store: match keep_depth {
                                true => wgpu::StoreOp::Store,
                                false => wgpu::StoreOp::Discard,
                            },
                        }),
                        stencil_ops: None,
                    }),
                    ..Default::default()
                });
                let mut hand =
                    pack_timing::counted(self.own_timing.as_mut(), hand, world_pixels, "hand");
                self.draw_hand(&mut hand, hand_quads, world_quads + additive_quads);
            } else if hand_in_world {
                pass.stage(self.own_timing.as_mut(), "hand");
                pass.set_pipeline(&self.depth_reset);
                pass.set_bind_group(0, &self.group, &[]);
                pass.draw(0..3, 0..1);
                self.draw_hand(&mut pass, hand_quads, world_quads + additive_quads);
            }
        }
        // `[entity] hand = "scene"`: draw the first-person hand into the world target with its
        // own projection and dedicated depth (leaving `scene_depth` intact), and mark its pixels
        // in `hand_mask`. Clear the mask on frames without a scene hand. A resource pack's
        // outline chain runs over the world alone, so its frames draw the hand after it.
        let mut scene_hand_drawn = false;
        if let Some((color, _)) = &scaled
            && native_post
            && let Some(layers) = self.external.as_deref().and_then(|n| n.entity_layers())
            && let Some(hand) = layers.hand_scene
        {
            let size = color.texture().size();
            let fits = hand.mask.texture().size() == size && hand.depth.texture().size() == size;
            if scene_hand && fits && !pack_outline {
                let mut pass = encoder.begin_render_pass(&wgpu::RenderPassDescriptor {
                    label: Some("First-person hand (scene)"),
                    color_attachments: &[
                        Some(wgpu::RenderPassColorAttachment {
                            view: color,
                            resolve_target: None,
                            depth_slice: None,
                            ops: wgpu::Operations {
                                load: wgpu::LoadOp::Load,
                                store: wgpu::StoreOp::Store,
                            },
                        }),
                        Some(wgpu::RenderPassColorAttachment {
                            view: hand.mask,
                            resolve_target: None,
                            depth_slice: None,
                            ops: wgpu::Operations {
                                load: wgpu::LoadOp::Clear(wgpu::Color::TRANSPARENT),
                                store: wgpu::StoreOp::Store,
                            },
                        }),
                    ],
                    depth_stencil_attachment: Some(wgpu::RenderPassDepthStencilAttachment {
                        view: hand.depth,
                        depth_ops: Some(wgpu::Operations {
                            load: wgpu::LoadOp::Clear(0.0),
                            store: wgpu::StoreOp::Discard,
                        }),
                        stencil_ops: None,
                    }),
                    ..Default::default()
                });
                pass.set_pipeline(hand.pipeline);
                pass.set_bind_group(horizon_shader_api::stages::GROUP, layers.frame, &[]);
                if layers.materials
                    && let Some(quads) = self.entity_quads.group()
                {
                    pass.set_bind_group(native_entity::QUADS_GROUP, quads, &[]);
                }
                pass.set_index_buffer(self.indices.slice(..), wgpu::IndexFormat::Uint32);
                pass.set_vertex_buffer(0, self.entity_buffer.slice(..));
                self.draw_hand_runs(
                    &mut pass,
                    hand_quads,
                    ((world_quads + additive_quads) * 4) as i32,
                    None,
                );
                scene_hand_drawn = true;
            } else {
                encoder.begin_render_pass(&wgpu::RenderPassDescriptor {
                    label: Some("First-person hand mask clear"),
                    color_attachments: &[Some(wgpu::RenderPassColorAttachment {
                        view: hand.mask,
                        resolve_target: None,
                        depth_slice: None,
                        ops: wgpu::Operations {
                            load: wgpu::LoadOp::Clear(wgpu::Color::TRANSPARENT),
                            store: wgpu::StoreOp::Store,
                        },
                    })],
                    ..Default::default()
                });
            }
        }
        // The `[motion]` pack's guide, at the world's size, before its post passes read it,
        // and the upscaler's per-pixel motion from it.
        let upscale_motion = self.world_post.upscaler_wants_motion() || by_mod;
        let motion_view = match (&scaled, &mut self.motion_guide) {
            (Some((_, depth)), Some(guide)) if native_post || upscale_motion => Some(guide.draw(
                &self.device,
                &self.queue,
                &mut encoder,
                &motion_guide::GuideFrame {
                    depth,
                    size: self.world_post.size().unwrap_or([1, 1]),
                    jittered,
                    view_proj,
                    camera: frame.camera,
                    sky_view_proj: views.primary().view_proj(pose),
                },
            )),
            _ => None,
        };
        let reproject = by_mod
            .then(|| (self.frame_gen).camera_motion(view_proj, frame.camera, None))
            .flatten()
            .filter(|_| !self.world_post.has_camera_cut())
            .map(|(reproject, _)| reproject);
        // Keep tracking the guide across warped frames for the next flat frame, but
        // resolve_upscaler_with skips the external upscaler while either view is bent.
        if (by_mod || (upscale_motion && !self.world_post.warped_motion()))
            && let Some(guide) = &motion_view
        {
            (self.world_post).resolve_motion(
                &self.device,
                &self.queue,
                &mut encoder,
                guide,
                reproject,
            );
        }
        self.frame_gen.mod_input = (scaled.as_ref().filter(|_| by_mod))
            .zip(self.world_post.motion())
            .map(
                |((_, depth), motion)| native_render::frame_generation::World {
                    depth: depth.clone(),
                    motion: motion.clone(),
                    render_size: self.world_post.size().unwrap_or(size),
                    projection: world_projection(
                        frame.fov_degrees,
                        size[0] as f32 / size[1] as f32,
                        frame.depth_far,
                    ),
                    view_proj,
                    camera: frame.camera,
                    reproject,
                    jitter_clip: self.world_post.jitter_clip(),
                    near: NEAR_PLANE,
                    far: frame.depth_far,
                    fov_y: frame.fov_degrees.to_radians(),
                },
            );
        let raw_world = !frame.title && native_render::world_drawn_hooked();
        let msaa_depth = !fg && self.msaa_samples() > 1;
        if let Some((color, depth)) = &scaled
            && pack_post
            && let Some((dimension, Some(mut post))) = self.pack_post.take()
        {
            // A far tile joining or leaving the shadow casters changes the
            // shadow map without any cache-key input moving: hash this
            // frame's casters (sorted by key above) into the key.
            {
                use std::hash::{Hash, Hasher};
                let mut hasher = std::collections::hash_map::DefaultHasher::new();
                for v in &shadow_lods {
                    v.key.x.hash(&mut hasher);
                    v.key.z.hash(&mut hasher);
                    v.key.level.hash(&mut hasher);
                    v.fade.hash(&mut hasher);
                    v.old.hash(&mut hasher);
                }
                post.set_shadow_lods_hash(hasher.finish());
            }
            let size = self.world_post.size().unwrap_or([1, 1]);
            let weather = match &self.hud.atlas_texture {
                Some(atlas) if pack_draws_weather => self
                    .pack_weather
                    .get_or_insert_with(|| pack_weather::PackWeather::new(&self.device))
                    .prepare(
                        &self.device,
                        &mut encoder,
                        &mut self.uploads,
                        atlas,
                        frame.weather,
                        frame.weather_time,
                        &self.indices,
                    ),
                _ => None,
            };
            post.set_weather(weather);
            let routed_in_pack = primitives_after_pack && post.colortex0_blendable();
            if routed_in_pack {
                let (uploads, encoder) = (&mut self.uploads, &mut encoder);
                self.world_primitives.prepare_pack_pass(
                    &self.device,
                    &mut |buffer, offset, bytes| uploads.buffer(encoder, buffer, offset, bytes),
                    post.colortex0_format(),
                    jittered,
                    size,
                    &self.entity_atlas,
                );
            }
            let flat = self.flat.as_ref().filter(|_| flat_frame);
            self.pack_pages.clear();
            if self.pack_terrain_storage
                && (pack_draws_terrain || pack_draws_water || pack_draws_shadow)
            {
                self.pack_pages.extend(
                    self.arena
                        .page_buffers()
                        .map(|(p, b)| (p, b.clone(), self.arena.sources(p).cloned())),
                );
            }
            let pages = &self.pack_pages;
            let mut terrain =
                |rp: &mut wgpu::RenderPass<'_>,
                 list: pack_post::TerrainList,
                 page: &dyn Fn(&mut wgpu::RenderPass<'_>, u32),
                 geometry: Option<(u32, &wgpu::BindGroupLayout)>,
                 geometry_indices: &mut pack_post::GeometryIndicesCache| {
                    use pack_post::TerrainList as L;
                    let shadow = matches!(
                        list,
                        L::ShadowSolid
                            | L::ShadowSolidOpaque
                            | L::ShadowSolidCutout
                            | L::ShadowTranslucent
                    );
                    if !(if shadow {
                        pack_draws_shadow
                    } else if matches!(list, L::Translucent) {
                        pack_draws_water
                    } else {
                        pack_draws_terrain
                    }) {
                        return;
                    }
                    let lists = SectionLists {
                        draws: &self.draws,
                        pages: &self.draw_pages,
                        arena: &self.arena,
                        translucent_arena: self.translucent_arena.as_ref(),
                        sorted_indices: &self.sorted_indices,
                        indices: &self.indices,
                        flat,
                        multi_draw: self.multi_draw,
                        looks: None,
                    };
                    match flat {
                        // The shadow camera's solid draws, which the flat list left out: drawn
                        // with indirect multi-draws, each page's run binding the page as the
                        // flat calls do (`pack_shadow_indirect`).
                        Some(_)
                            if shadow_indirect
                                && matches!(
                                    list,
                                    L::ShadowSolid | L::ShadowSolidOpaque | L::ShadowSolidCutout
                                )
                                && geometry.is_none() =>
                        {
                            let indirect = &self.indirect;
                            let (first, count) = match list {
                                L::ShadowSolid => (shadow_first, shadow_solid),
                                L::ShadowSolidOpaque => {
                                    (shadow_first, shadow_opaque_end - shadow_first)
                                }
                                L::ShadowSolidCutout => (
                                    shadow_opaque_end,
                                    shadow_first + shadow_solid - shadow_opaque_end,
                                ),
                                _ => unreachable!(),
                            };
                            lists.draw_paged(rp, indirect, 0, first, count, true, page);
                        }
                        Some(flat) => {
                            let [shadow, shadow_cutout, shadow_translucent] = flat.shadow_calls;
                            let calls = match list {
                                L::Solid => &flat.calls[..flat.solid_calls],
                                L::SolidOpaque => &flat.calls[..flat.pass_calls[0]],
                                L::SolidCutout => {
                                    &flat.calls[flat.pass_calls[1]..flat.phase1_calls]
                                }
                                L::Translucent => flat.translucent_calls(),
                                L::ShadowSolid => &flat.calls[shadow..shadow_translucent],
                                L::ShadowSolidOpaque => &flat.calls[shadow..shadow_cutout],
                                L::ShadowSolidCutout => {
                                    &flat.calls[shadow_cutout..shadow_translucent]
                                }
                                L::ShadowTranslucent => flat.shadow_translucent_calls(),
                            };
                            match geometry {
                                Some((instances, layout)) => {
                                    let indices = geometry_indices.get_or_create(
                                        &self.device,
                                        &flat.indices,
                                        layout,
                                    );
                                    rp.set_bind_group(5, indices, &[]);
                                    let vertices =
                                        flat_vertices(&self.arena, self.translucent_arena.as_ref());
                                    flat.draw_geometry(rp, calls, vertices, page, instances);
                                }
                                None => flat.draw_with(
                                    rp,
                                    calls,
                                    flat_vertices(&self.arena, self.translucent_arena.as_ref()),
                                    page,
                                ),
                            }
                        }
                        // A geometry stage reads flat draws' indices; without them it draws nothing.
                        None if geometry.is_some() => {}
                        None => {
                            rp.set_index_buffer(self.indices.slice(..), wgpu::IndexFormat::Uint32);
                            rp.set_vertex_buffer(1, self.instances.slice(..));
                            let (first, count) = match list {
                                L::Solid => (0, solid_draws),
                                L::SolidOpaque => (0, opaque_end as u32),
                                L::SolidCutout => {
                                    (cutout_start as u32, phase1_draws - cutout_start as u32)
                                }
                                L::Translucent => (solid_draws, translucent_draws),
                                L::ShadowSolid => (shadow_first, shadow_solid),
                                L::ShadowSolidOpaque => {
                                    (shadow_first, shadow_opaque_end - shadow_first)
                                }
                                L::ShadowSolidCutout => (
                                    shadow_opaque_end,
                                    shadow_first + shadow_solid - shadow_opaque_end,
                                ),
                                L::ShadowTranslucent => {
                                    (shadow_first + shadow_solid, shadow_translucent)
                                }
                            };
                            let arena = match list {
                                L::Solid
                                | L::SolidOpaque
                                | L::SolidCutout
                                | L::ShadowSolid
                                | L::ShadowSolidOpaque
                                | L::ShadowSolidCutout => &self.arena,
                                L::Translucent | L::ShadowTranslucent => {
                                    self.translucent_arena.as_ref().unwrap_or(&self.arena)
                                }
                            };
                            lists.draw_paged(
                                rp,
                                &self.indirect,
                                0,
                                first,
                                count,
                                false,
                                &|pass, p| {
                                    if arena.attributes() {
                                        pass.set_vertex_buffer(
                                            2,
                                            arena.sources(p).expect("attribute page").slice(..),
                                        );
                                    } else {
                                        page(pass, p);
                                    }
                                },
                            );
                        }
                    }
                };
            // Both strokes of a high contrast outline, the black one first.
            post.set_lines(pack_draws_outline.then(|| pack_post::Lines {
                edges: self.outline.clone(),
                count: outline_edges as u32 * if frame.outline_high_contrast { 2 } else { 1 },
            }));
            let pack_clouds = self.cloud_vertices.clone().filter(|_| pack_draws_clouds);
            post.set_clouds(pack_clouds.map(|vertices| pack_post::Clouds {
                vertices,
                group: self.cloud_group.clone(),
                indices: self.indices.clone(),
                quads: cloud_quads,
            }));
            let drawn = post.run_with_mod_geometry(
                (&self.device, &self.queue, &mut encoder),
                (color, depth, &view_target),
                (frame, &frame.pack),
                (size, [self.config.width, self.config.height]),
                (pages, &mut terrain),
                pack_post::ModFrame {
                    primitives: routed_in_pack.then_some(&self.world_primitives),
                    uniforms: frame.world_primitives.pack_uniforms,
                    // Only the raw hook and MSAA post chains (post_depth) can read scaled
                    // depth here. Text and primitives below convert depthtex0 separately.
                    skip_depth_export: !(raw_world || msaa_depth && post_reads_depth),
                },
            );
            // Keep the capacity, not the buffers: a page the arena frees must not stay alive
            // here until the next shader-pack frame (or forever once the pack is off).
            self.pack_pages.clear();
            self.pack_post = Some((dimension, Some(post)));
            // No room for what the pack draws into (#13624): it kept nothing that failed, and
            // makes it on the next frame.
            if !drawn {
                return self.abandon_frame(frame_targets::Abandoned::grown(
                    encoder,
                    copies,
                    surface_frame,
                    fg_frames,
                    backstop,
                ));
            }
            // See-through text, then native mods' primitives, over the pack's picture as after the
            // world: the primitives depth tested against the pack's depth, before the hand
            // (RenderLevelStageEvent.AfterLevel), the text behind a hand the pack drew.
            let pack_depth = (self.pack_post.as_ref())
                .and_then(|p| p.1.as_ref())
                .and_then(|p| p.depth_texture());
            if (primitives_after_pack || see_through_after_pack)
                && let Some(pack_depth) = pack_depth
            {
                let depth = (self.pack_primitives)
                    .get_or_insert_with(|| pack_primitives::PackPrimitives::new(&self.device))
                    .depth(
                        &self.device,
                        &mut encoder,
                        pack_depth,
                        [target_texture.width(), target_texture.height()],
                    );
                let mut pass = encoder.begin_render_pass(&wgpu::RenderPassDescriptor {
                    label: Some("See-through text and mod primitives over the shader pack"),
                    color_attachments: &[Some(wgpu::RenderPassColorAttachment {
                        view: &view_target,
                        depth_slice: None,
                        resolve_target: None,
                        ops: wgpu::Operations {
                            load: wgpu::LoadOp::Load,
                            store: wgpu::StoreOp::Store,
                        },
                    })],
                    depth_stencil_attachment: Some(wgpu::RenderPassDepthStencilAttachment {
                        view: depth,
                        depth_ops: Some(wgpu::Operations {
                            load: wgpu::LoadOp::Load,
                            store: wgpu::StoreOp::Discard,
                        }),
                        stencil_ops: None,
                    }),
                    ..Default::default()
                });
                if see_through_after_pack {
                    let (width, height) = (
                        target_texture.width() as f32,
                        target_texture.height() as f32,
                    );
                    let depth = pack_primitives::SEE_THROUGH_DEPTH;
                    pass.set_viewport(0.0, 0.0, width, height, depth, depth);
                    pass.set_index_buffer(self.indices.slice(..), wgpu::IndexFormat::Uint32);
                    pass.set_vertex_buffer(0, self.entity_buffer.slice(..));
                    self.draw_world_text(
                        &mut pass,
                        core_text::Mode::SeeThrough,
                        &self.see_through_over_pack_pipeline,
                        world_quads + additive_quads + hand_quads,
                        see_through_quads,
                        posed,
                    );
                    pass.set_viewport(0.0, 0.0, width, height, 0.0, 1.0);
                }
                if primitives_after_pack {
                    // When stages 0..=3 were already routed through the pack's colortex0 + depthtex0
                    // targets, only AfterLevel (the final stage) draws here over the finished picture.
                    let first_stage = if routed_in_pack {
                        world_primitives::STAGES - 1
                    } else {
                        0
                    };
                    let mut next = first_stage;
                    for stage in first_stage..world_primitives::STAGES {
                        self.world_primitives
                            .draw_through(&mut pass, &mut next, stage);
                    }
                }
            }
        } else if let Some((color, depth)) = &scaled
            && native_post
            && !fg_own // frame generation's branch runs the chain itself
            && self.external.is_some()
        {
            self.run_native_post(
                &mut encoder,
                (color, depth),
                [target_texture.width(), target_texture.height()],
                frame.camera,
                motion_view.as_ref(),
            );
            // The engine's resolve of the pack's world goes here, between its chain and its
            // output (#16126), where no chain draws the picture: the player's TAA, whose
            // history the output reads straight, or FXAA onto a target of the world's size.
            // Where TAA upscales (`Capabilities::engine_upscale`), it sharpens the history
            // at the history's size, in the frame's encoding, before the decode and the
            // `[tonemap]`; elsewhere its upscaling is held (`hold_upscale`).
            let engine_resolve = self.executor.is_some_and(|c| c.engine_resolve);
            let taa_resolved = engine_resolve
                .then(|| {
                    (self.world_post).resolve_taa_staged(
                        &self.device,
                        &self.queue,
                        &mut self.uploads,
                        &mut encoder,
                        self.own_timing.as_mut(),
                    )
                })
                .flatten();
            let resolved = taa_resolved.or_else(|| {
                let fxaa = (engine_resolve && self.world_post.antialias)
                    .then(|| self.world_post.resolved(&self.device))
                    .flatten()?;
                self.world_post.finish(
                    &self.device,
                    &self.queue,
                    &mut self.uploads,
                    &mut encoder,
                    &fxaa,
                    self.own_timing.as_mut(),
                );
                Some(fxaa)
            });
            let native = self.external.as_mut().expect("checked above");
            native.run_output(external::WorldOutput {
                device: &self.device,
                encoder: &mut encoder,
                screen: &view_target,
                resolved: resolved.as_ref(),
            });
        } else if let (Some(frames), Some((color, depth))) =
            (fg_frames.as_ref().filter(|_| fg_own), &scaled)
        {
            // Frame generation owns this frame; the branch above (the ordinary native
            // one) is skipped for it. A native pack's post chain runs here as without
            // frame generation, and its output is composed by draw_generated: onto the
            // readback stand-in at the frame's format, finished onto the real frame.
            if native_post {
                self.run_native_post(
                    &mut encoder,
                    (color, depth),
                    [target_texture.width(), target_texture.height()],
                    frame.camera,
                    motion_view.as_ref(),
                );
            }
            let camera = frame_gen::Camera {
                jittered,
                view_proj,
                depth: depth.clone(),
                render_size: self.world_post.size().unwrap_or(size),
                jitter: self.world_post.jitter_pixels(),
                reproject: self
                    .frame_gen
                    .camera_motion(view_proj, frame.camera, frame.world_warp),
                near: NEAR_PLANE,
                far: frame.depth_far,
                fov_y: frame.fov_degrees.to_radians(),
                world_warp: WorldWarp::uniform(frame.world_warp),
            };
            let overlay = Overlay {
                pack_outline,
                hand_quads: hand_quads * u32::from(!pack_draws_hand),
                stage_hand: false,
                first_hand_vertex: made_hand_vertex,
                crosshair,
                first_crosshair: debug_depth + debug_top,
                world_depth: false,
                msaa_depth: false,
                real: false,
                hand_drawn: !pack_draws_hand,
                hand_view_proj,
            };
            let onto = (&mut view_target, &mut target_texture, &frames.made[0]);
            fg_made = self
                .draw_generated(&mut encoder, frame, &camera, &overlay, onto)
                .into();
        } else if scaled.is_some() {
            self.world_post.finish(
                &self.device,
                &self.queue,
                &mut self.uploads,
                &mut encoder,
                &view_target,
                self.own_timing.as_mut(),
            );
        }
        if !frame.title {
            self.draw_world_views(&mut encoder, frame, globals, flat_frame, entity_quads);
            if raw_world {
                let (depth, depth_size) = match &scaled {
                    Some((_, depth)) => (depth, self.world_post.size().unwrap_or(size)),
                    None => (self.depth.as_ref().expect(WINDOW_DEPTH), size),
                };
                let look = pack_uniforms::world_look(
                    frame,
                    (self.pack_post.as_ref())
                        .and_then(|p| p.1.as_ref())
                        .map(|p| (p.sun_path_rotation(), frame.sky.moon_angle))
                        .or_else(|| {
                            (self.external.as_ref())
                                .map(|p| (p.sun_path_rotation(), p.moon_angle(frame)))
                        }),
                );
                native_render::world_drawn(&mut native_render::WorldDrawn {
                    device: &self.device,
                    queue: &self.queue,
                    encoder: &mut encoder,
                    color: &target_texture,
                    color_view: &view_target,
                    color_format: self.output.frame.overlay_format,
                    size,
                    depth,
                    depth_size,
                    view_proj,
                    jittered,
                    camera: frame.camera,
                    entities: frame.entities,
                    spans: frame.entity_spans,
                    motion: frame.entity_motion,
                    atlas: self.hud.atlas_texture.as_ref(),
                    quad_indices: &self.indices,
                    block_sprites: native_render::BlockSpriteArrays {
                        views: &self.sprite_views,
                        split: self.sprite_split,
                        size: self.sprite_textures[0].width(),
                        nearest: &self.sprite_nearest,
                        filtered: &self.sprite_sampler,
                    },
                    look,
                    shader_pack_active: self.shader_pack_kind().is_some(),
                });
            }
        }
        let overlay = Overlay {
            pack_outline,
            hand_quads: hand_quads
                * u32::from(!pack_draws_hand && !hand_in_world && !scene_hand_drawn),
            stage_hand: stage_hand && !hand_in_world && !scene_hand_drawn,
            first_hand_vertex: match fg_made > 0
                && frame_gen::generated_only()
                && self.hdr.is_some()
            {
                true => made_hand_vertex,
                false => ((world_quads + additive_quads) * 4) as i32,
            },
            crosshair,
            first_crosshair: debug_depth + debug_top,
            world_depth: scaled.is_none(),
            msaa_depth,
            real: true,
            hand_drawn: !pack_draws_hand,
            hand_view_proj,
        };
        self.present_frame(PresentFrame {
            frame,
            overlay,
            target_texture,
            view_target,
            encoder,
            copies,
            surface_frame,
            reconfigure,
            fg_frames,
            fg_made,
            checks,
            backstop,
            started,
            laps,
            world: Some(DrawnWorld {
                visible,
                visible_lods,
                shadow_lods,
                shadow_visible,
                culling,
                gpu_stats: gpu_frame.then_some((serial, cpu)),
            }),
        })
    }

    fn present_frame(&mut self, present: PresentFrame<'_, '_>) -> Result<bool> {
        let PresentFrame {
            frame,
            overlay,
            target_texture,
            view_target,
            mut encoder,
            mut copies,
            surface_frame,
            reconfigure,
            fg_frames,
            mut fg_made,
            checks,
            backstop,
            started,
            mut laps,
            world,
        } = present;
        let by_mod = fg_frames.as_ref().filter(|f| f.by_mod);
        // A 0.2 pack in SDR: its picture finishes on 8 bits before the hand, the camera overlays
        // and the HUD draw over it (`overlay_format`). With frame generation the finish lands
        // on its real frame, whose format is the surface's.
        let finished = (self.output.frame.overlay_format != self.output.frame.format)
            .then(|| {
                let image = surface_frame.as_ref().map(|f| &f.texture);
                image
                    .or(fg_frames.as_ref().map(|f| &f.real.texture))
                    .or(self.offscreen.as_ref())
            })
            .flatten()
            .and_then(|image| {
                let screenshot = self.screenshot.is_some();
                self.readback
                    .finish(&self.device, &mut encoder, image, screenshot)
            });
        let (mut target_texture, mut view_target, overlay_format) = match finished {
            Some(texture) => {
                let view = texture.create_view(&wgpu::TextureViewDescriptor {
                    format: Some(self.output.frame.overlay_format),
                    ..Default::default()
                });
                (texture, view, self.output.frame.overlay_format)
            }
            None => (target_texture, view_target, self.output.frame.format),
        };
        if let Some(frames) = by_mod {
            (self.frame_gen).keep_world(&mut encoder, &frames.real.texture);
        }
        let readback = self.draw_overlay(
            &mut encoder,
            frame,
            &mut view_target,
            &mut target_texture,
            &overlay,
        );
        if let Some(frames) = by_mod {
            fg_made = self.generate_by_mod(&mut encoder, frames);
        }
        if let Some(world) = &world {
            if world.culling
                && let Some(cull) = &mut self.cull
            {
                cull.end(&self.device, &mut encoder);
            }
            // GPU culling's counts once its world passes are done (phase 2's too).
            if let Some((serial, cpu)) = world.gpu_stats
                && let Some(gpu) = &mut self.gpu_culling
            {
                gpu.copy_stats(&mut encoder, serial, cpu);
            }
        }
        if let Some(timer) = &mut self.gpu_timer {
            timer.end(&self.device, &mut encoder, (&view_target, overlay_format));
        }
        laps.lap("r_passes");
        // The clipped picture for offscreen SDR presentation. Layered screenshots reconstruct
        // their SDR picture in take_readback without changing this or the HDR display targets.
        let sdr_texture = self
            .hdr
            .as_ref()
            .and_then(|h| h.hud())
            .cloned()
            .unwrap_or_else(|| target_texture.clone());
        // Under `HORIZON_FRAMEGEN_DEBUG=generated` a screenshot is the made frame.
        let shown_texture = match &fg_frames {
            Some(frames) if fg_made > 0 && frame_gen::generated_only() => &frames.made[0].texture,
            _ => &sdr_texture,
        };
        let readback = readback.or_else(|| {
            self.screenshot
                .take_if(|request| !frame.gui_only || request.size.is_none())
                .and_then(|request| self.take_readback(request, &mut encoder, shown_texture))
        });
        let exporting = self
            .frame_export
            .as_ref()
            .is_some_and(frame_export::Readbacks::armed);
        let mut export_result = Ok(());
        if exporting {
            let source = self.sdr_capture_source(&mut encoder, shown_texture, false);
            export_result = self
                .frame_export
                .as_mut()
                .unwrap()
                .copy(&mut encoder, &source);
        }
        if let Some(image) = surface_frame
            .as_ref()
            .map(|f| &f.texture)
            .or(self.offscreen.as_ref())
        {
            self.readback.present(&self.device, &mut encoder, image);
        }
        // With frame generation on a window, its real frame.
        let shown = surface_frame.as_ref().map(|f| &f.texture);
        let shown = shown.or(fg_frames
            .as_ref()
            .filter(|_| self.surface.is_some())
            .map(|f| &f.real.texture));
        match (&self.hdr, shown) {
            (Some(hdr), Some(texture)) => hdr.present_staged(
                &mut self.uploads,
                &mut encoder,
                texture,
                self.own_timing.as_mut(),
            ),
            // Offscreen nothing shows HDR: the target gets the frame as SDR shows it, for
            // splitscreen's compositor.
            (Some(_), None) => {
                if let Some(image) = &self.offscreen {
                    self.readback
                        .draw_onto(&self.device, &mut encoder, &sdr_texture, image);
                }
            }
            (None, _) => {}
        }
        // With HDR on, a full-frame screenshot gets an HDR10 copy beside it.
        let hdr_readback = readback
            .as_ref()
            .filter(|(request, _)| request.size.is_none())
            .zip(self.hdr.as_ref())
            .and_then(|(_, hdr)| {
                let texture = hdr.capture(&self.device, &self.queue, &mut encoder)?;
                let size = [self.config.width, self.config.height];
                Some(copy_frame(&self.device, &mut encoder, &texture, size))
            });
        if let Some(backstop) = backstop {
            let (memory, validation) = backstop.errors();
            if frame_targets::frame_lost(memory, validation) {
                return self.abandon_frame(frame_targets::Abandoned {
                    encoder: None,
                    copies,
                    surface: surface_frame,
                    generated: fg_frames,
                    screenshot: readback.map(|(request, _)| request),
                    backstop: None,
                });
            }
        }
        // After everything the frame makes and its scopes' verdict: a frame given up drops its
        // encoder, and the belt's chunks would not come back from it.
        self.uploads.finish(&encoder);
        let first_frame = self.first_frame == FirstFrame::Submit;
        // Finished, submitted and presented on the submit thread when nothing after the
        // submission needs this one: screenshots' readbacks, the error scopes (one per
        // thread), the first frame's startup log, VSync's frame callback, a reconfigure.
        // Frame generation presents its own frames (`frame_gen.present` below).
        // A `screenshot-sequence` frame is submitted here, so it can wait for it to
        // finish.
        // Background screenshots read back on an earlier frame are collected on every frame:
        // below, a frame without a readback of its own goes to the submit thread and returns
        // before the collection after the submission, so a finished screenshot waited for the
        // next screenshot's frame (#19213).
        if self.screenshot_result.is_none() {
            self.screenshot_result = self.screenshot_readbacks.poll();
        }
        // What an external upscaler runs ahead of the encoder's rest.
        let mut head = self.world_post.take_head();
        let (encoder, surface_frame, after) = if !exporting
            && readback.is_none()
            && !self.cube.has_drawn()
            && frame.pack.frame_timing.is_none()
            && fg_frames.is_none()
            && hdr_readback.is_none()
            && checks.is_none()
            && !first_frame
            && !reconfigure
            && self.hdr_marker.is_none()
            && (surface_frame.is_none() || self.config.present_mode != wgpu::PresentMode::Fifo)
        {
            let offscreen = surface_frame.is_none();
            // Occlusion culling's results, GPU culling's statistics and a shader pack's centre
            // depth are read back as soon as the frame is submitted, as here.
            let culling = self.after_submit();
            let center = match &mut self.pack_post {
                Some((_, Some(post))) => post.submitted(),
                _ => None,
            };
            let after = (culling.is_some() || center.is_some()).then(|| {
                Box::new(move || {
                    if let Some(read) = culling {
                        read();
                    }
                    if let Some(read) = center {
                        read();
                    }
                }) as submit::AfterSubmit
            });
            let job = submit::Job {
                head: std::mem::take(&mut head),
                encoder,
                surface: surface_frame,
                after,
            };
            // The section copies are submitted ahead of the frame on the submit thread.
            match self
                .queue
                .submit_frame(job, copies.take(), Some(&self.device))
            {
                Ok(()) => {
                    self.deferred = Some(offscreen || self.unpaced());
                    self.handed_off = true;
                    self.handed_patches.clone_from(&frame.hud.patches);
                    // The frame's waits for the previous one on the submit thread.
                    self.last_wait += self.queue.take_waited();
                    self.last_encode = started.elapsed().saturating_sub(self.last_wait);
                    self.restore_drawn_world(world);
                    // no face was drawn in this frame (`has_drawn`): reads those drawn before
                    self.cube_submitted();
                    return Ok(true);
                }
                Err((back, first)) => {
                    copies = first;
                    head = back.head;
                    (back.encoder, back.surface, back.after)
                }
            }
        } else {
            (encoder, surface_frame, None)
        };
        // Finishing the commands can run out of memory too (#13624); a screenshot's frame has
        // its own scopes (`checks`) still open.
        let finishing = checks.is_none().then(|| GpuChecks::push(&self.device));
        let commands = crate::spans::time("encode", || encoder.finish());
        if let Some(finishing) = finishing {
            let (memory, validation) = finishing.errors();
            if frame_targets::frame_lost(memory, validation) {
                // The belt's chunks closed on the dropped commands are freed, not recalled.
                // Readbacks taken for the submit thread start all the same, as there: one
                // never started would hold its slot for good.
                if let Some(read) = after {
                    read();
                }
                return self.abandon_frame(frame_targets::Abandoned {
                    encoder: None,
                    copies,
                    surface: surface_frame,
                    generated: fg_frames,
                    screenshot: readback.map(|(request, _)| request),
                    backstop: None,
                });
            }
        }
        if first_frame {
            startup_step(format_args!("submitting the first frame"));
            self.first_frame = FirstFrame::Drawn;
        }
        let submission = crate::spans::time("submit", || {
            self.queue
                .submit(copies.into_iter().chain(head).chain([commands]))
        });
        if exporting && export_result.is_ok() {
            export_result = self
                .frame_export
                .as_mut()
                .unwrap()
                .submitted(submission.clone());
        }
        if let Some(read) = after.or_else(|| self.after_submit()) {
            read();
        }
        self.cube_submitted();
        if let Some(timer) = &mut self.gpu_timer {
            timer.submitted(&self.queue);
            timer.collect(&self.device, &mut self.gpu_times);
        }
        self.pack_timing_submitted();
        if let Some(timer) = &mut self.own_timing {
            timer.submitted(&self.queue);
        }
        if let Some((_, Some(post))) = &mut self.pack_post {
            let read = post.submitted();
            let copied_depth = read.is_some();
            if let Some(read) = read {
                read();
            }
            if exporting && copied_depth {
                post.await_export_center_depth();
            }
        }
        if checks.is_none() {
            self.given_up = 0;
        }
        let screenshot = checks.is_some();
        let failed = checks.and_then(GpuChecks::pop);
        // A pack's image or storage buffer of a size of its own, made in this frame without
        // scopes of its own, stays invalid where the frame's scopes failed (#13624).
        if screenshot && let Some((_, Some(post))) = &mut self.pack_post {
            post.screenshot_checked(failed.is_some());
        }
        let accepted = failed.is_none();
        if !accepted {
            self.refusal = Some(NotDrawn::ScreenshotNoMemory);
            // A scaled screenshot's encoder hit a GPU error and may have been rejected:
            // invalidate incremental caches and re-upload on the next frame.
            self.frame_lost = true;
            // The block pipelines and instance buffer have their own error scopes.
            // The skull draws may have been made under the screenshot's scopes.
            self.skull_draws = None;
            if let Some(vis) = &mut self.visbuf {
                vis.forget();
            }
            if let Some(mesh_terrain) = &mut self.mesh_terrain {
                mesh_terrain.forget_uploads();
            }
        }
        if let Some((request, buffer)) = readback {
            // Out of memory on the way: the PNG would be black; taken again at half the size.
            if let Some(e) = failed {
                log::warn!(
                    "Horizon renderer: a {}x{} screenshot failed ({e}); trying half the size",
                    self.config.width,
                    self.config.height
                );
                self.screenshot_halvings += 1;
                self.screenshot = Some(request);
            } else {
                self.screenshot_halvings = 0;
                let reader = screenshot_readback::Reader {
                    device: self.device.clone(),
                    config: self.config.clone(),
                    submission: submission.clone(),
                };
                if request.background {
                    if let Err(error) =
                        self.screenshot_readbacks
                            .start(reader, request, buffer, hdr_readback)
                    {
                        self.screenshot_result = Some(Err(error.to_string()));
                    }
                } else {
                    self.screenshot_result = Some(
                        reader
                            .read_screenshot(&request, &buffer, hdr_readback.as_ref())
                            .map_err(|e| e.to_string()),
                    );
                }
            }
        }
        if self.screenshot_result.is_none() {
            self.screenshot_result = self.screenshot_readbacks.poll();
        }
        // The frame's own waits for the submit thread (its queue writes and passes).
        self.last_wait += self.queue.take_waited();
        let present = Instant::now();
        if let Some(surface_frame) = surface_frame {
            self.pre_present();
            if first_frame {
                startup_step(format_args!("presenting the first frame"));
                device::log_presenting(&self.instance, &self.info, self.config.present_mode);
            }
            self.queue.present(surface_frame);
            if self.hdr.is_some()
                && let Some(marker) = self.hdr_marker.take()
            {
                let _ = std::fs::remove_file(marker);
                log::info!("Horizon renderer: HDR output presented its first frame");
            }
            if reconfigure {
                self.configure_surface();
            }
        } else if let Some(frames) = fg_frames {
            self.present_generated(frames, fg_made, submission.clone());
        }
        if self.surface.is_none() || self.unpaced() {
            // No swapchain paces these frames: keep two on the GPU at most.
            if let Some(submission) = submission {
                self.in_flight.push_back(submission);
            }
            if !self.paced_elsewhere {
                self.wait_in_flight();
            }
        }
        self.last_wait += present.elapsed();
        // Inside the present's time already.
        self.queue.take_waited();
        self.last_encode = started.elapsed().saturating_sub(self.last_wait);
        let _ = self.started;
        self.restore_drawn_world(world);
        export_result.map(|()| accepted)
    }

    fn restore_drawn_world(&mut self, world: Option<DrawnWorld>) {
        if let Some(world) = world {
            self.visible = world.visible;
            self.visible_lods = world.visible_lods;
            self.shadow_lods = world.shadow_lods;
            self.shadow_visible = world.shadow_visible;
        }
    }
}
impl Renderer {
    /// Draws `range` of the HUD batch, blurring at each [`HudBatch::blur_region`] in it what
    /// was drawn before it.
    ///
    /// [`HudBatch::blur_region`]: crate::hud::HudBatch::blur_region
    fn draw_hud_range(
        &mut self,
        encoder: &mut wgpu::CommandEncoder,
        surfaces: &HudSurfaces<'_>,
        range: std::ops::Range<u32>,
        mut timing: Option<&mut pack_timing::PassTiming>,
    ) {
        let hud = surfaces.hud;
        let size = [self.config.width, self.config.height];
        let mut drawn = range.start;
        for (run, strength) in hud.blur_regions(range.clone()) {
            self.hud.draw_range(
                encoder,
                surfaces.hud_target,
                surfaces.coverage,
                self.depth.as_ref().expect(WINDOW_DEPTH),
                hud,
                size,
                drawn..run.start,
                timing.as_deref_mut(),
            );
            drawn = run.end;
            if !self.config.usage.contains(wgpu::TextureUsages::COPY_SRC) {
                continue;
            }
            let (vertices, zoom) = self.hud.prepared_vertices();
            let pixels_per_gui = hud.scale * zoom;
            let bounds = hud.vertices[run.start as usize..run.end as usize]
                .iter()
                .fold(
                    [f32::MAX, f32::MAX, f32::MIN, f32::MIN],
                    |[x0, y0, x1, y1], v| {
                        let [x, y] = v.pos.map(|p| p * pixels_per_gui);
                        [x0.min(x), y0.min(y), x1.max(x), y1.max(y)]
                    },
                );
            // An offscreen region cannot affect a pixel, so do not composite or allocate.
            if bounds[2] <= 0.0
                || bounds[3] <= 0.0
                || bounds[0] >= size[0] as f32
                || bounds[1] >= size[1] as f32
            {
                continue;
            }
            let format = self.output.frame.overlay_format;
            let device = &self.device;
            let half = blur_at_half_size(&self.info);
            let blur = self
                .region_blur
                .get_or_insert_with(|| crate::menu_blur::MenuBlur::new(device, format, half));
            // No room for the targets (#13624): the panel draws over a sharp frame.
            if !blur.ready(device, size) {
                continue;
            }
            let region = crate::menu_blur::Region {
                target: surfaces.view_target,
                size,
                bounds,
                strength,
                vertices,
                range: run,
                pixels_per_gui,
            };
            match self.hdr.as_ref().filter(|_| surfaces.layered) {
                // As the menu blur: the picture so far, the HUD over the world's light,
                // becomes the world, and the HUD starts again over it.
                Some(hdr) => {
                    let (_, source) = blur.source(device, size);
                    hdr.composite(encoder, &source, timing.as_deref_mut());
                    blur.copy_source(device, &self.queue, encoder, surfaces.view_target, size);
                    blur.region(device, &self.queue, encoder, &region, timing.as_deref_mut());
                    hdr.hud_backdrop(encoder, timing.as_deref_mut());
                    if let Some(view) = surfaces.coverage {
                        hud_coverage::clear(encoder, view);
                    }
                }
                None => {
                    blur.copy_region(device, encoder, surfaces.target_texture, &region);
                    blur.region(device, &self.queue, encoder, &region, timing.as_deref_mut());
                }
            }
        }
        self.hud.draw_range(
            encoder,
            surfaces.hud_target,
            surfaces.coverage,
            self.depth.as_ref().expect(WINDOW_DEPTH),
            hud,
            size,
            drawn..range.end,
            timing,
        );
    }
    /// The world's depth for the post chains: the window's, or 4x MSAA's resolved one where it
    /// drew at the window's size (100% scale); a smaller one doesn't fit the frame.
    fn post_depth(&self, overlay: &Overlay) -> Option<&wgpu::TextureView> {
        if overlay.world_depth {
            return Some(self.depth.as_ref().expect(WINDOW_DEPTH));
        }
        self.world_post
            .depth_at([self.config.width, self.config.height])
            .filter(|_| overlay.msaa_depth)
    }

    /// Runs a resource pack's own `entity_outline` chain over the world and the silhouettes.
    /// Returns false while it compiles, or when it failed to.
    fn pack_outline(
        &mut self,
        encoder: &mut wgpu::CommandEncoder,
        frame: &Frame,
        (target_texture, view_target): (&wgpu::Texture, &wgpu::TextureView),
        overlay: &Overlay,
        mut timing: Option<&mut pack_timing::PassTiming>,
    ) -> bool {
        let mut post = self
            .post_effects
            .take()
            .unwrap_or_else(|| crate::post_chain::PostEffects::new(&self.device));
        post.preload(
            &self.device,
            &self.queue,
            frame.post_effects.root,
            std::iter::once(crate::post_chain::OUTLINE).chain(crate::spectator_shaders::chains()),
            frame.post_effects.extras,
            target_texture.format(),
        );
        let outline = self.entity_outline.silhouettes(
            encoder,
            &self.entity_group,
            &self.indices,
            &self.entity_buffer,
            timing.as_deref_mut(),
        );
        let ran = outline.is_some_and(|outline| {
            post.apply_outline(
                &self.device,
                &self.queue,
                encoder,
                (target_texture, view_target),
                [self.config.width, self.config.height],
                self.post_depth(overlay),
                outline,
                &frame.post_effects,
                timing,
            )
        });
        self.post_effects = Some(post);
        ran
    }
    /// What draws over the world, on the real frame and frame generation's made one:
    /// the hand, entity outlines, post effects, screen effects, the debug crosshair and
    /// the HUD. Returns the world icon's readback, taken on the real frame.
    fn draw_overlay(
        &mut self,
        encoder: &mut wgpu::CommandEncoder,
        frame: &Frame,
        view_target: &mut wgpu::TextureView,
        target_texture: &mut wgpu::Texture,
        overlay: &Overlay,
    ) -> Option<(ScreenshotRequest, wgpu::Buffer)> {
        // Horizon's own pass timings (#5887) time the real frame's overlay only: a made frame's
        // would count the same passes twice.
        let mut timing = if overlay.real {
            self.own_timing.take()
        } else {
            None
        };
        // HDR output's layered frame takes the hand and the camera overlays as light, with the
        // world (`Hdr::layered`).
        let layered = self.hdr.as_ref().is_some_and(|h| h.layered());
        let world = !frame.title && !frame.gui_only;
        if let Some(hdr) = &self.hdr {
            hdr.begin_staged(&mut self.uploads, encoder, world);
        }
        // LevelRenderer.render: a pack's `entity_outline` chain, after the main pass and before
        // the hand. Until it has compiled, vanilla's own draws below.
        let packed_outline = world
            && target_texture
                .usage()
                .contains(wgpu::TextureUsages::COPY_SRC)
            && overlay.pack_outline
            && self.pack_outline(
                encoder,
                frame,
                (target_texture, view_target),
                overlay,
                timing.as_mut(),
            );
        if overlay.hand_quads > 0 {
            let attachments = [Some(wgpu::RenderPassColorAttachment {
                view: view_target,
                resolve_target: None,
                depth_slice: None,
                ops: wgpu::Operations {
                    load: wgpu::LoadOp::Load,
                    store: wgpu::StoreOp::Store,
                },
            })];
            let mut pass = encoder.begin_render_pass(&wgpu::RenderPassDescriptor {
                label: Some("First-person hand"),
                timestamp_writes: timing.as_mut().and_then(|t| t.writes("Hand")),
                color_attachments: &attachments,
                depth_stencil_attachment: Some(wgpu::RenderPassDepthStencilAttachment {
                    view: self.depth.as_ref().expect(WINDOW_DEPTH),
                    depth_ops: Some(wgpu::Operations {
                        load: wgpu::LoadOp::Clear(0.0),
                        store: hand_depth_store(layered),
                    }),
                    stencil_ops: None,
                }),
                ..Default::default()
            });
            let own = self.overlay_hand.as_ref().unwrap_or(&self.entity_pipeline);
            let stage = (self.external.as_deref())
                .filter(|_| overlay.stage_hand)
                .and_then(|n| n.entity_layers());
            let stage = stage.and_then(|l| l.hand(self.output.frame.overlay_format));
            external::set_entity_pipeline(&mut pass, stage, own, false, self.entity_quads.group());
            pass.set_index_buffer(self.indices.slice(..), wgpu::IndexFormat::Uint32);
            pass.set_vertex_buffer(0, self.entity_buffer.slice(..));
            let shade = stage
                .is_none()
                .then_some((own, hand_pipelines::Target::Overlay));
            self.draw_hand_runs(
                &mut pass,
                overlay.hand_quads,
                overlay.first_hand_vertex,
                shade,
            );
        }
        // A native mod's turn after the hand, on the real frame only.
        if overlay.real && world && native_render::hand_drawn_hooked() {
            native_render::hand_drawn(&mut native_render::HandDrawn {
                device: &self.device,
                queue: &self.queue,
                encoder: &mut *encoder,
                color: target_texture,
                color_view: view_target,
                color_format: self.output.frame.overlay_format,
                size: [self.config.width, self.config.height],
                hand: if overlay.hand_drawn { frame.hand } else { &[] },
                view_proj: overlay.hand_view_proj,
                camera: frame.camera,
                atlas: self.hud.atlas_texture.as_ref(),
                quad_indices: &self.indices,
            });
        }
        // GameRenderer.render: LevelRenderer.blitEntityOutline after the level and the hand.
        if !frame.gui_only {
            self.entity_outline.draw(
                encoder,
                view_target,
                &self.entity_group,
                &self.indices,
                &self.entity_buffer,
                (self.post_effects.as_ref())
                    .filter(|_| packed_outline)
                    .and_then(|post| Some((&self.device, post.outline()?))),
                timing.as_mut(),
            );
        }
        // The world icon grabs here: after the level and the hand, before
        // the effects and the HUD draw over them (`tryTakeScreenshotIfNeeded`
        // runs right after `renderLevel`).
        let readback = self
            .screenshot
            .take_if(|request| !frame.gui_only && overlay.real && request.size.is_some())
            .and_then(|request| self.take_readback(request, encoder, target_texture));
        // GameRenderer.render: applyPostEffects, after the level and before the GUI.
        if world
            && !frame.post_effects.effects.is_empty()
            && target_texture
                .usage()
                .contains(wgpu::TextureUsages::COPY_SRC)
        {
            let device = &self.device;
            let mut post = self
                .post_effects
                .take()
                .unwrap_or_else(|| crate::post_chain::PostEffects::new(device));
            // The chains a spectated mob applies compile in the background from the
            // first frame in a world, not in the frame that first needs one.
            post.preload(
                &self.device,
                &self.queue,
                frame.post_effects.root,
                crate::spectator_shaders::chains(),
                frame.post_effects.extras,
                target_texture.format(),
            );
            let window = [self.config.width, self.config.height];
            post.apply(
                &self.device,
                &self.queue,
                encoder,
                target_texture,
                view_target,
                window,
                self.post_depth(overlay),
                &frame.post_effects,
                timing.as_mut(),
            );
            self.post_effects = Some(post);
        }
        // The layered frame's light eases into the peak, before the camera overlays draw on it,
        // unless a 0.2 pack's own `[tonemap]` did. `tonemap` swaps the ping-pong frame targets,
        // so refresh both handles for every subsequent pass and caller.
        let pack_tonemap = self.executor.is_some_and(|c| c.tone_curve);
        if horizon_tone_curve(layered, world, pack_tonemap)
            && let Some(hdr) = &mut self.hdr
            && let Some((texture, view)) = hdr.tonemap(encoder, timing.as_mut())
        {
            *target_texture = texture;
            *view_target = view;
        }
        if !frame.screen.is_empty() {
            let attachments = [Some(wgpu::RenderPassColorAttachment {
                view: view_target,
                resolve_target: None,
                depth_slice: None,
                ops: wgpu::Operations {
                    load: wgpu::LoadOp::Load,
                    store: wgpu::StoreOp::Store,
                },
            })];
            let mut pass = encoder.begin_render_pass(&wgpu::RenderPassDescriptor {
                label: Some("Screen effects"),
                timestamp_writes: timing.as_mut().and_then(|t| t.writes("Screen effects")),
                color_attachments: &attachments,
                ..Default::default()
            });
            pass.set_bind_group(0, &self.entity_group, &[]);
            pass.set_index_buffer(self.indices.slice(..), wgpu::IndexFormat::Uint32);
            pass.set_vertex_buffer(0, self.screen_buffer.slice(..));
            for (i, quad) in frame.screen.iter().enumerate() {
                if quad.water
                    && let Some(water) = &self.core_water
                {
                    water.draw(&mut pass);
                    pass.set_bind_group(0, &self.entity_group, &[]);
                    pass.set_vertex_buffer(0, self.screen_buffer.slice(..));
                    continue;
                }
                let pipeline = quad.blend as usize * 4 + (quad.sampling & 3) as usize;
                pass.set_pipeline(&self.screen_pipelines[pipeline]);
                pass.draw_indexed(0..6, (i * 4) as i32, 0..1);
            }
        }
        if let Some(hdr) = &self.hdr {
            hdr.hud_backdrop(encoder, timing.as_mut());
        }
        // What the HUD and menus draw on: the layered frame's HUD target, else the frame.
        let hud = self
            .hdr
            .as_ref()
            .and_then(|h| h.hud())
            .map(|t| t.create_view(&Default::default()));
        let hud_target = hud.as_ref().unwrap_or(view_target);
        let coverage = self.hdr.as_ref().and_then(|h| h.coverage_view());
        if let Some(view) = &coverage {
            hud_coverage::clear(encoder, view);
        }
        // GameRenderer.render3dHud: the debug crosshair after the hand and
        // the screen effects.
        if overlay.crosshair > 0 {
            let mut attachments: [Option<wgpu::RenderPassColorAttachment<'_>>; 2] = [
                Some(wgpu::RenderPassColorAttachment {
                    view: hud_target,
                    resolve_target: None,
                    depth_slice: None,
                    ops: wgpu::Operations {
                        load: wgpu::LoadOp::Load,
                        store: wgpu::StoreOp::Store,
                    },
                }),
                None,
            ];
            let attachment_len = if let Some(view) = &coverage {
                attachments[1] = Some(hud_coverage::attachment(view));
                2
            } else {
                1
            };
            let mut pass = encoder.begin_render_pass(&wgpu::RenderPassDescriptor {
                label: Some("3d crosshair"),
                timestamp_writes: timing.as_mut().and_then(|t| t.writes("Crosshair")),
                color_attachments: &attachments[..attachment_len],
                depth_stencil_attachment: Some(wgpu::RenderPassDepthStencilAttachment {
                    view: self.depth.as_ref().expect(WINDOW_DEPTH),
                    depth_ops: Some(wgpu::Operations {
                        load: wgpu::LoadOp::Clear(0.0),
                        store: wgpu::StoreOp::Discard,
                    }),
                    stencil_ops: None,
                }),
                ..Default::default()
            });
            pass.set_pipeline(match &coverage {
                Some(_) => self.debug_crosshair.as_ref().unwrap(),
                None => self
                    .overlay_crosshair
                    .as_ref()
                    .unwrap_or(&self.debug_lines_on_top),
            });
            pass.set_bind_group(0, &self.crosshair_group, &[]);
            pass.set_vertex_buffer(0, self.debug_line_buffer.slice(..));
            let first = overlay.first_crosshair;
            pass.draw(0..4, first..first + overlay.crosshair);
        }
        let wants_blur = frame
            .menu_blur
            .filter(|_| self.config.usage.contains(wgpu::TextureUsages::COPY_SRC));
        // Without the room for its targets (#13624) the menu draws over the frame unblurred;
        // the next screen that blurs tries again.
        let mut menu_blur = wants_blur;
        if menu_blur.is_some() {
            let format = self.output.frame.overlay_format;
            let device = &self.device;
            let half = blur_at_half_size(&self.info);
            let size = [self.config.width, self.config.height];
            let blur = self
                .menu_blur
                .get_or_insert_with(|| crate::menu_blur::MenuBlur::new(device, format, half));
            if !blur.ready(device, size) {
                menu_blur = None;
            }
        }
        let blur_at = menu_blur.map_or(0, |_| frame.hud.blur_at);
        let surfaces = HudSurfaces {
            hud: frame.hud,
            hud_target,
            coverage: coverage.as_ref(),
            view_target,
            target_texture,
            layered,
        };
        if let Some(blur) = &mut self.region_blur {
            blur.begin_regions();
        }
        self.draw_hud_range(encoder, &surfaces, 0..blur_at, timing.as_mut());
        if let Some(radius) = menu_blur {
            let format = self.output.frame.overlay_format;
            let device = &self.device;
            let half = blur_at_half_size(&self.info);
            let blur = self
                .menu_blur
                .get_or_insert_with(|| crate::menu_blur::MenuBlur::new(device, format, half));
            let size = [self.config.width, self.config.height];
            match self.hdr.as_ref().filter(|_| layered) {
                // The blur keeps light above white: it blurs the picture so far, the HUD over
                // the world's light, which becomes the world the menu draws over.
                Some(hdr) => {
                    let (_, source) = blur.source(device, size);
                    hdr.composite(encoder, &source, timing.as_mut());
                    blur.blur(
                        device,
                        &self.queue,
                        encoder,
                        view_target,
                        size,
                        radius,
                        timing.as_mut(),
                    );
                    hdr.hud_backdrop(encoder, timing.as_mut());
                }
                None => blur.apply(
                    device,
                    &self.queue,
                    encoder,
                    target_texture,
                    view_target,
                    size,
                    radius,
                    timing.as_mut(),
                ),
            }
            if let Some(view) = &coverage {
                hud_coverage::clear(encoder, view);
            }
        } else if wants_blur.is_none()
            && let Some(blur) = &mut self.menu_blur
        {
            blur.release();
        }
        if frame.hud.blur_regions(0..u32::MAX).next().is_none()
            && let Some(blur) = &mut self.region_blur
        {
            blur.release();
        }
        let rest = blur_at..frame.hud.vertices.len() as u32;
        self.draw_hud_range(encoder, &surfaces, rest, timing.as_mut());
        if overlay.real {
            self.own_timing = timing;
        }
        readback
    }
}
/// Whether the blur is slow enough on this adapter to run at half size (`menu_blur`).
fn blur_at_half_size(info: &wgpu::AdapterInfo) -> bool {
    is_software(info.device_type)
        || (info.device_type == wgpu::DeviceType::IntegratedGpu
            && !(info.backend == wgpu::Backend::Metal && info.name.starts_with("Apple")))
}
/// Where [`Renderer::draw_hud_range`] draws, and what its region blurs read.
struct HudSurfaces<'a> {
    hud: &'a crate::hud::HudBatch,
    hud_target: &'a wgpu::TextureView,
    coverage: Option<&'a wgpu::TextureView>,
    view_target: &'a wgpu::TextureView,
    target_texture: &'a wgpu::Texture,
    layered: bool,
}
/// Window frames are drawn only once their depth is made (`remake_depth`).
const WINDOW_DEPTH: &str = "the window's depth is made before its frames";
/// Window frames given up in a row for want of video memory before the game ends (#13624):
/// about two seconds.
const GIVEN_UP_LIMIT: u32 = 120;
/// Out-of-memory and validation error scopes, popped together: the first error either caught.
struct GpuChecks {
    // Dropped (popped) in this order, the reverse of `push`'s: wgpu panics on any other.
    validation: wgpu::ErrorScopeGuard,
    memory: wgpu::ErrorScopeGuard,
}
impl GpuChecks {
    fn push(device: &wgpu::Device) -> Self {
        let memory = device.push_error_scope(wgpu::ErrorFilter::OutOfMemory);
        let validation = device.push_error_scope(wgpu::ErrorFilter::Validation);
        Self { memory, validation }
    }
    fn pop(self) -> Option<wgpu::Error> {
        let (memory, validation) = self.errors();
        memory.or(validation)
    }
    /// The out-of-memory scope's error and the validation scope's.
    fn errors(self) -> (Option<wgpu::Error>, Option<wgpu::Error>) {
        let validation = pollster::block_on(self.validation.pop());
        let memory = pollster::block_on(self.memory.pop());
        (memory, validation)
    }
}
/// How many times the window's size a scaled screenshot is: the Resolution Scale
/// `world_scale` when above 1, times `quality`, as far as a side fits in
/// `max_side` pixels and the readback in `max_buffer` bytes.
fn scaled_screenshot_factor(
    [width, height]: [u32; 2],
    world_scale: f32,
    quality: u32,
    max_side: u32,
    max_buffer: u64,
) -> f32 {
    let wanted = world_scale.max(1.0) * quality.max(1) as f32;
    let (w, h) = (f64::from(width.max(1)), f64::from(height.max(1)));
    let side = f64::from(max_side) / w.max(h);
    // padded_row(w * f) * h * f <= (4 * w * f + 256) * h * f <= max_buffer.
    let (a, b) = (4.0 * w * h, 256.0 * h);
    let buffer = ((b * b + 4.0 * a * max_buffer as f64).sqrt() - b) / (2.0 * a);
    wanted.min(side.min(buffer) as f32)
}
/// Bytes per row of a `width`-pixel frame read back at 4 bytes a pixel.
fn padded_row(width: u32) -> u32 {
    (width * 4).next_multiple_of(wgpu::COPY_BYTES_PER_ROW_ALIGNMENT)
}
/// Encodes the copy of `texture`'s `size` pixels into a mappable buffer.
pub(crate) fn copy_frame(
    device: &wgpu::Device,
    encoder: &mut wgpu::CommandEncoder,
    texture: &wgpu::Texture,
    [width, height]: [u32; 2],
) -> wgpu::Buffer {
    let buffer = device.create_buffer(&wgpu::BufferDescriptor {
        label: Some("Horizon screenshot"),
        size: u64::from(padded_row(width)) * u64::from(height),
        usage: wgpu::BufferUsages::COPY_DST | wgpu::BufferUsages::MAP_READ,
        mapped_at_creation: false,
    });
    copy_frame_into(encoder, texture, &buffer, [width, height]);
    buffer
}

fn copy_frame_into(
    encoder: &mut wgpu::CommandEncoder,
    texture: &wgpu::Texture,
    buffer: &wgpu::Buffer,
    [width, height]: [u32; 2],
) {
    encoder.copy_texture_to_buffer(
        texture.as_image_copy(),
        wgpu::TexelCopyBufferInfo {
            buffer,
            layout: wgpu::TexelCopyBufferLayout {
                offset: 0,
                bytes_per_row: Some(padded_row(width)),
                rows_per_image: None,
            },
        },
        wgpu::Extent3d {
            width,
            height,
            depth_or_array_layers: 1,
        },
    );
}
/// `screenshots/2026-10-28_12.00.00.png` -> `screenshots/2026-10-28_12.00.00-hdr.png`.
fn hdr_screenshot_path(path: &std::path::Path) -> PathBuf {
    let stem = path.file_stem().unwrap_or_default().to_string_lossy();
    path.with_file_name(format!("{stem}-hdr.png"))
}
/// `Rgb10a2Unorm` pixels as 16-bit RGB, big-endian as PNG stores it: each 10-bit value
/// with its top bits repeated below, so 0 stays 0 and 1023 becomes 65535.
fn hdr10_to_rgb16(pixels: &[[u8; 4]]) -> Vec<u8> {
    let mut out = Vec::with_capacity(pixels.len() * 6);
    for &px in pixels {
        let v = u32::from_le_bytes(px);
        for shift in [0, 10, 20] {
            let c = (v >> shift & 0x3ff) as u16;
            out.extend_from_slice(&(c << 6 | c >> 4).to_be_bytes());
        }
    }
    out
}
/// Centre-crop the frame to a square and average it down to `size`.
pub(crate) fn square_downscale(pixels: &[u8], width: u32, height: u32, size: [u32; 2]) -> Vec<u8> {
    let (side, cx, cy) = if width > height {
        (height, (width - height) / 2, 0)
    } else {
        (width, 0, (height - width) / 2)
    };
    let [tw, th] = size;
    let mut out = vec![0u8; (tw * th * 4) as usize];
    for ty in 0..th {
        let y0 = cy + ty * side / th;
        let y1 = cy + (ty + 1) * side / th;
        for tx in 0..tw {
            let x0 = cx + tx * side / tw;
            let x1 = cx + (tx + 1) * side / tw;
            let (mut r, mut g, mut b) = (0u32, 0u32, 0u32);
            for y in y0..y1 {
                for x in x0..x1 {
                    let p = ((y * width + x) * 4) as usize;
                    r += u32::from(pixels[p]);
                    g += u32::from(pixels[p + 1]);
                    b += u32::from(pixels[p + 2]);
                }
            }
            let count = (x1 - x0) * (y1 - y0);
            let o = ((ty * tw + tx) * 4) as usize;
            out[o..o + 4].copy_from_slice(&[
                (r / count) as u8,
                (g / count) as u8,
                (b / count) as u8,
                255,
            ]);
        }
    }
    out
}
mod view_frustum;
#[doc(hidden)]
pub use resident::{Resident, Visible as ResidentVisible};
pub use view_frustum::{AabbBatch, Frustum};

#[cfg(feature = "test-support")]
pub fn test_frustum(planes: [Vec4; 6]) -> JoinedFrusta {
    JoinedFrusta::new(Frustum::new(planes), [])
}
/// Vanilla's `Projection`: reversed depth (near maps to 1, far to 0, tests
/// are GREATER_THAN_OR_EQUAL), which keeps far faces a hair apart, like
/// fire_side's 0.01 pixel in front of its block, from z-fighting.
/// The section the camera is in.
fn camera_section(camera: DVec3, min_y: i32) -> SectionKey {
    (
        (camera.x.floor() as i32) >> 4,
        (camera.y.floor() as i32 - min_y) >> 4,
        (camera.z.floor() as i32) >> 4,
    )
}

/// The near plane of the world's projection, in blocks.
const NEAR_PLANE: f32 = 0.05;

/// The inputs shared by world and GUI-only frames after preparing their color target.
struct PresentFrame<'frame, 'data> {
    frame: &'frame Frame<'data>,
    overlay: Overlay,
    target_texture: wgpu::Texture,
    view_target: wgpu::TextureView,
    encoder: wgpu::CommandEncoder,
    copies: Option<wgpu::CommandBuffer>,
    surface_frame: Option<wgpu::SurfaceTexture>,
    reconfigure: bool,
    fg_frames: Option<frame_gen::Frames>,
    fg_made: usize,
    checks: Option<GpuChecks>,
    backstop: Option<GpuChecks>,
    started: Instant,
    laps: crate::spans::Laps,
    world: Option<DrawnWorld>,
}

struct DrawnWorld {
    visible: Vec<resident::Visible>,
    visible_lods: Vec<lod::Visible>,
    shadow_lods: Vec<lod::Visible>,
    shadow_visible: Vec<resident::Visible>,
    culling: bool,
    gpu_stats: Option<(u64, [usize; 3])>,
}

/// Counts and offsets `Renderer::draw_overlay` draws from this frame's buffers.
#[derive(Default)]
struct Overlay {
    /// A resource pack's `entity_outline` chain runs before the hand (`pack_outline`).
    pack_outline: bool,
    /// Zero when a shader pack draws the hand.
    hand_quads: u32,
    /// The hand is lit by a Horizon pack's entity stage (`EntityBatch::stage_hand`).
    stage_hand: bool,
    first_hand_vertex: i32,
    crosshair: u32,
    first_crosshair: u32,
    /// The world drew into `depth` (post effects may read it), not a scaled target's.
    world_depth: bool,
    /// 4x MSAA drew the world, resolved into the scaled target at the window's size, without
    /// frame generation: post effects read that target's depth. A frame-generation pair keeps
    /// none, as its made frame has no depth of its own and an effect would flicker.
    msaa_depth: bool,
    /// The real frame, not frame generation's made one: the world icon grabs it.
    real: bool,
    /// The game drew the first-person hand, in its own pass or at the end of the world's
    /// (`hand_in_world`), not a shader pack.
    hand_drawn: bool,
    /// Camera-relative world to clip space for the hand: its own field of view and the bob.
    hand_view_proj: Mat4,
}

pub(crate) fn world_projection(fov_degrees: f32, aspect: f32, far: f32) -> Mat4 {
    Mat4::perspective_rh(fov_degrees.to_radians(), aspect, far, NEAR_PLANE)
}

/// Calls `draw(first, quads)` for each run of a mesh's solid quads that can
/// face `eye` (`view::projection_center`), the mesh at the camera-relative
/// `origin`; all of them when there is no eye.
fn facing_runs(sides: &Sides, eye: Option<Vec3>, origin: [f32; 3], draw: impl FnMut(u32, u32)) {
    facing_runs_from(sides, eye, None, origin, Quads::All, draw)
}
/// `facing_runs` for the eye and, with `low`, every eye straight below it down to that
/// camera-relative height (the water mirror's eye).
#[inline]
fn facing_runs_from(
    sides: &Sides,
    eye: Option<Vec3>,
    low: Option<f32>,
    origin: [f32; 3],
    part: Quads,
    draw: impl FnMut(u32, u32),
) {
    match eye {
        Some(eye) => {
            let eye = eye - Vec3::from(origin);
            let low = low.map_or(eye.y, |y| (y - origin[1]).min(eye.y));
            sides.visible_from(eye.to_array(), low, part, draw)
        }
        None => sides.every(part, draw),
    }
}

#[cfg(test)]
mod frame_policy_tests;
#[cfg(test)]
mod solid_parts_tests;

fn want_packed_layout(
    has_flat: bool,
    has_pack: bool,
    pack_terrain_flat: bool,
    packed_on: bool,
) -> bool {
    has_flat && (!has_pack || pack_terrain_flat) && packed_on
}

/// A Windows display change can reject both HDR and SDR for several frames.
/// Give each surface its own interval of uninterrupted failures.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum SurfaceRetry {
    Idle,
    Original(Instant),
    Replacement(Instant),
    Failed,
}

impl SurfaceRetry {
    fn failed(self, now: Instant, drawable: bool) -> Self {
        const GRACE: Duration = Duration::from_secs(2);
        if !drawable {
            return Self::Idle;
        }
        match self {
            Self::Idle => Self::Original(now),
            Self::Original(start) if now - start >= GRACE => Self::Replacement(now),
            Self::Replacement(start) if now - start >= GRACE => Self::Failed,
            _ => self,
        }
    }
}

/// Whether [`Renderer::resize`] has to reconfigure the surface (or rebuild the offscreen
/// target) and its depth/shader buffers. Same-size resizes on an already-configured target
/// (e.g. restoring from minimize) return early; acquire still handles `Outdated`/`Lost`.
fn resize_needs_reconfigure(
    current: [u32; 2],
    next: [u32; 2],
    surface_unconfigured: bool,
    has_target: bool,
) -> bool {
    current != next || surface_unconfigured || !has_target
}

#[cfg(any(target_os = "android", test))]
fn drop_android_surfaces<T, U>(
    active: &mut Option<T>,
    spare: &mut Option<U>,
    finish: impl FnOnce(),
) {
    if active.is_some() || spare.is_some() {
        finish();
        *active = None;
        *spare = None;
    }
}

/// 1x1 transparent RGBA8 texel used when an optional texture exceeds the device limit.
const FALLBACK_TEXEL: &[u8] = &[0; 4];

fn texture_within_limit(label: &str, width: u32, height: u32, limit: u32) -> bool {
    if width > 0 && height > 0 && width <= limit && height <= limit {
        true
    } else {
        log::warn!(
            "Horizon: {label} texture {width}x{height} exceeds device limit {limit}px or is empty; using 1x1 fallback"
        );
        false
    }
}

#[cfg(test)]
mod tests;

#[cfg(test)]
mod sprite_upload_tests;

#[cfg(test)]
mod shadow_face_tests;

#[cfg(test)]
mod shadow_caster_tests;

type PackBuildResult =
    std::result::Result<std::result::Result<pack_post::PackPost, pack_post::Refused>, String>;

/// A `shaders/` pack building on its own thread (`Renderer::load_shader_pack`): the dimension it
/// is for, the thread (a panic in it contained), and what the game named it with and when.
/// Retiring it (another pack, none, or another dimension) cancels the build and keeps its
/// `JoinHandle` in [`RetiredPackBuilds`] so teardown can wait for the thread to exit.
struct PackLoading {
    dimension: i32,
    /// Held to be dropped on retire: that cancels the build.
    _cancel: CancelOnDrop,
    thread: std::thread::JoinHandle<PackBuildResult>,
    label: String,
    started: std::time::Instant,
}

/// Retired classic shader pack build threads whose results are no longer needed, kept so
/// renderer teardown joins them before dropping GPU resources and reaped opportunistically
/// as they finish.
#[derive(Default)]
struct RetiredPackBuilds {
    handles: Vec<std::thread::JoinHandle<PackBuildResult>>,
}

impl RetiredPackBuilds {
    /// Cancels `loading`, discards its result, and tracks its thread until it exits.
    fn retire(&mut self, loading: PackLoading) {
        self.reap_finished();
        let PackLoading {
            _cancel, thread, ..
        } = loading;
        drop(_cancel);
        if thread.is_finished() {
            let _ = thread.join();
        } else {
            self.handles.push(thread);
        }
    }

    /// Joins and removes any retired threads that have already finished, discarding results
    /// and ignoring panics.
    fn reap_finished(&mut self) {
        let mut i = 0;
        while i < self.handles.len() {
            if self.handles[i].is_finished() {
                let _ = self.handles.swap_remove(i).join();
            } else {
                i += 1;
            }
        }
    }

    /// Blocks until every retired build thread has exited, discarding results and ignoring panics.
    fn join_all(&mut self) {
        for handle in self.handles.drain(..) {
            let _ = handle.join();
        }
    }
}

impl Drop for RetiredPackBuilds {
    fn drop(&mut self) {
        self.join_all();
    }
}

/// Sets its flag when dropped: `PackLoading`'s cancel, which `PackPost::new` checks per program.
struct CancelOnDrop(std::sync::Arc<std::sync::atomic::AtomicBool>);

impl Drop for CancelOnDrop {
    fn drop(&mut self) {
        self.0.store(true, std::sync::atomic::Ordering::Relaxed);
    }
}

type BlockEntityBlock = ([i32; 3], u32);

#[derive(Clone, Copy)]
enum SectionVisibility {
    Inside,
    TestBlocks,
    CacheOnly,
}

fn select_block_entity_sections<'a>(
    sections: impl Iterator<Item = (&'a SectionKey, &'a Vec<BlockEntityBlock>)> + 'a,
    shown: impl Fn(&SectionKey) -> bool + 'a,
    min_y: i32,
    camera: DVec3,
    frustum: Option<JoinedFrusta>,
    section_marks: impl Fn(&SectionKey, &[BlockEntityBlock]) -> u8 + 'a,
    warm_cache: bool,
) -> impl Iterator<Item = (&'a [BlockEntityBlock], bool, SectionVisibility)> + 'a {
    sections.filter_map(move |(key, blocks)| {
        // Include the same one-block margin as the per-block test.
        let min = (DVec3::new(
            f64::from(key.0 * 16 - 1),
            f64::from(min_y + key.1 * 16 - 1),
            f64::from(key.2 * 16 - 1),
        ) - camera)
            .as_vec3();
        let max = min + Vec3::splat(18.0);
        let distance_squared = Vec3::ZERO.max(min).min(max).length_squared();
        let nearby = distance_squared <= 64.0 * 64.0;
        let mut flags = None;
        let mut flags = || *flags.get_or_insert_with(|| section_marks(key, blocks));
        if !(nearby || (distance_squared <= 256.0 * 256.0 && flags() & 2 != 0)) {
            return None;
        }
        let visibility = match &frustum {
            None => SectionVisibility::Inside,
            Some(v) if v.contains(min, max) => SectionVisibility::Inside,
            Some(v) if v.intersects(min, max) || flags() & 1 != 0 => SectionVisibility::TestBlocks,
            _ if warm_cache && nearby => SectionVisibility::CacheOnly,
            _ => return None,
        };
        shown(key).then_some((blocks.as_slice(), nearby, visibility))
    })
}

fn camera_section_blocks(
    (blocks, _, visibility): (&[BlockEntityBlock], bool, SectionVisibility),
) -> impl Iterator<Item = (&BlockEntityBlock, bool)> {
    let inside = matches!(visibility, SectionVisibility::Inside);
    blocks.iter().map(move |block| (block, inside))
}

/// A section on a frustum edge, or retained for an off-screen renderer,
/// still needs the individual model bounds tested.
pub fn block_entity_in_view(
    (pos, state): BlockEntityBlock,
    camera: DVec3,
    frustum: Option<&JoinedFrusta>,
    marks: &[u8],
) -> bool {
    marks
        .get(state as usize)
        .is_some_and(|flags| flags & 1 != 0)
        || frustum.is_none_or(|v| {
            let o = (DVec3::from_array(pos.map(f64::from)) - camera).as_vec3();
            v.intersects(o - Vec3::ONE, o + Vec3::splat(2.0))
        })
}

fn collect_block_entities<'a>(
    sections: impl Iterator<Item = (&'a [BlockEntityBlock], bool, SectionVisibility)>,
    camera: DVec3,
    frustum: Option<&JoinedFrusta>,
    marks: &[u8],
    live: impl Fn([i32; 3], u32) -> bool,
) -> (Vec<&'a BlockEntityBlock>, Vec<&'a BlockEntityBlock>) {
    let mut candidates = Vec::new();
    let mut visible = Vec::new();
    for (blocks, nearby, visibility) in sections {
        for block in blocks {
            if !live(block.0, block.1) {
                continue;
            }
            if nearby {
                candidates.push(block);
            }
            let draw = match visibility {
                SectionVisibility::Inside => true,
                SectionVisibility::CacheOnly => false,
                SectionVisibility::TestBlocks => {
                    block_entity_in_view(*block, camera, frustum, marks)
                }
            };
            if draw {
                visible.push(block);
            }
        }
    }
    (visible, candidates)
}

/// `Renderer::block_entity_marks`: the immutable marks table they were worked out for and each
/// section's (membership revision, marks). Keeping the allocation alive prevents address reuse.
#[derive(Default)]
struct BlockEntityMarks {
    table: Option<Arc<[u8]>>,
    sections: FxHashMap<SectionKey, (u64, u8)>,
}

/// The OR of `marks` over `blocks`, remembered while `key`'s membership revision is unchanged.
fn cached_section_mark(
    cache: &std::cell::RefCell<BlockEntityMarks>,
    revisions: &FxHashMap<SectionKey, u64>,
    section_count: usize,
    key: &SectionKey,
    blocks: &[([i32; 3], u32)],
    marks: Option<&Arc<[u8]>>,
) -> u8 {
    let Some(marks) = marks else {
        return 0;
    };
    if marks.is_empty() {
        return 0;
    }
    let worked = || {
        blocks.iter().fold(0u8, |all, (_, state)| {
            all | marks.get(*state as usize).copied().unwrap_or(0)
        })
    };
    let Some(&revision) = revisions.get(key) else {
        return worked();
    };
    let mut cache = cache.borrow_mut();
    if !cache
        .table
        .as_ref()
        .is_some_and(|table| Arc::ptr_eq(table, marks))
        || cache.sections.len() > 2 * section_count + 64
    {
        cache.table = Some(marks.clone());
        cache.sections.clear();
    }
    match cache.sections.get(key) {
        Some(&(kept, mark)) if kept == revision => mark,
        _ => {
            let mark = worked();
            cache.sections.insert(*key, (revision, mark));
            mark
        }
    }
}

#[cfg(test)]
mod block_entity_mark_tests;

#[cfg(test)]
mod pack_loading_tests;

#[cfg(test)]
mod shader_game_time_tests;
