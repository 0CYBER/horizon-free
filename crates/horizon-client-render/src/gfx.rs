//! GPU renderer: terrain, sky, block outline and HUD. Camera-relative section origins keep world coordinates precise.
use crate::{
    Result,
    block_entity_render::{StaticCacheFrameStats, StaticSectionRevision, StaticSectionSnapshot},
    environment::Sky,
    fast_hash::FxHashMap,
    graphics::GraphicsApi,
    hud::{HudBatch, HudRenderer},
    mesher::{Part as Quads, SectionMesh, Sides, TerrainVertex, Vertex, packed},
    section_mask::SectionMask,
    sprites::SpriteAnimation,
};
use display_watch::{
    DISPLAY_POLL, DisplayWatch, flush_display_log, log_os_reported, window_on_wayland,
};
#[cfg(test)]
use display_watch::{macos_hdr, os_reported};
#[cfg(any(test, feature = "test-support"))]
use glam::Vec4;
use glam::{DVec3, Mat4, Vec3};
use pack_atlas::TerrainInput;
use std::{
    collections::HashMap,
    path::PathBuf,
    sync::Arc,
    time::{Duration, Instant},
};
use wgpu::util::DeviceExt;
use winit::window::Window;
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
fn entity_shader() -> String {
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
    !title && !shaders_pack && executor.is_none_or(|c| c.engine_resolve)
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
    world_warp::with_warp(&(wgsl_prefix::HDR_LIGHT.to_owned() + &terrain))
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

struct EntityPipelineOptions<'a> {
    label: &'a str,
    cull_mode: Option<wgpu::Face>,
    depth_write: bool,
    compare: wgpu::CompareFunction,
    bias: wgpu::DepthBiasState,
    blend: wgpu::BlendState,
    clouds: bool,
    /// `vs_entity` for the entity vertex layout. Clouds still enter at `vs_cloud`.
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
                buffers: entity_vertex,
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
                entry_point: Some(fragment),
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

#[cfg(test)]
mod crumbling_tests;
mod entity_batch;
mod entity_outline;
#[cfg(any(test, feature = "test-support"))]
#[doc(hidden)]
pub mod entity_pixel_test;
mod fluid;
mod prepared_model;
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
    ADDITIVE_PARTICLE_OVERLAY, ARMOR_GLINT_ONLY_OVERLAY, BANNER_PATTERN, DISSOLVE_OVERLAY,
    DRAGON_RAYS_OVERLAY, DYNAMIC_OPAQUE_OVERLAY, DYNAMIC_TRANSLUCENT_OVERLAY, ENERGY_SWIRL_OVERLAY,
    FADED_GLINT_ITEM_OVERLAY, FLUID_OVERLAY, OIT_ENTITY, SHADOW_OVERLAY,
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

/// Whether Translucent Batching is offered (`graphics::offer_translucent_batching`): where
/// indirect multi-draws (`multi_draw`) take its batches, but not OpenGL's, which loop over
/// their entries on the CPU (and without them every section is a call of its own anyway).
/// Frames drawn flat (Metal, Intel Gen11/Gen12's Vulkan driver) take it too: their
/// translucent calls then come one per page of its arena rather than about one per section.
fn translucent_batchable(info: &wgpu::AdapterInfo, multi_draw: bool) -> bool {
    multi_draw && info.backend != wgpu::Backend::Gl
}

/// Whether the per-section translucent draws read their vertices from the arena page
/// (`vs_section`), as the solid ones do: on OpenGL without indirect multi-draws, where the
/// device has flat page groups. There each section is a draw of its own with its
/// `first_instance`, which wgpu emulates by binding the origins again at an offset, and AMD's
/// last driver for the Radeon HD 5000 series (15.200) drew water and glass with the vertex
/// buffer's attributes other than the position read from the wrong place, in every section
/// but the nearest, instance 0 (#18478; the driver's defect itself is not confirmed). The
/// solid draws, which read the page, were right. Translucent Batching is never offered there
/// (`translucent_batchable`), so the quads are in the section arena, whose pages the groups
/// bind.
fn translucent_pulled(info: &wgpu::AdapterInfo, multi_draw: bool, flat_page_groups: bool) -> bool {
    info.backend == wgpu::Backend::Gl && !multi_draw && flat_page_groups
}

/// The parts of a mesh's solid quads that its draws hold, each with its group: group 0's draws
/// come first (`[..opaque_end]`), then group 1's (`[cutout_start..]`). Without `split`, one
/// group of every quad. Metal's two solid passes (`tiled_solid_gpu`) put a fading mesh's quads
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

/// Whether the adapter is one of Apple's tiled GPUs: the only ones where a
/// discard costs hidden-surface removal enough to split solid terrain into
/// opaque and cutout passes. Metal is just the API on a Mac — Intel and AMD
/// Macs use it too, with no tiled-memory discard penalty. Metal reports no PCI
/// vendor, so the name is what tells Apple's GPUs apart.
fn tiled_solid_gpu(info: &wgpu::AdapterInfo) -> bool {
    info.backend == wgpu::Backend::Metal && info.name.starts_with("Apple")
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

/// Sentinel `index_page` in `draw_pages` for order-independent translucent draws
/// (OIT): vertices still come from `translucent_arena`, while indices come from
/// the shared sequential quad index buffer `self.indices` (no CPU sort or
/// `sorted_indices` page switches).
const UNSORTED_TRANSLUCENT_INDEX: u32 = u32::MAX;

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
            // The page's group, for draws whose quads are in the section arena: the solid
            // ones, and the translucent ones without an arena of their own.
            if pulled
                && (index_page.is_none() || self.translucent_arena.is_none())
                && let Some(group) = self.flat.and_then(|f| f.page_group(page))
            {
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
/// are on (`flat_draws`), for a `shaders/` pack's terrain programs (`terrain`) or a shadow
/// pass (`shadow`: a `shaders/` pack's, or the `[shadow]` of one of Horizon's own).
fn translucent_split(batching: bool, flat_draws: bool, terrain: bool, shadow: bool) -> bool {
    batching && !(flat_draws && (terrain || shadow))
}

/// The compact layout of solid quads, unless `HORIZON_PACKED_QUADS=0` (A/B checks).
fn packed_wanted() -> bool {
    std::env::var("HORIZON_PACKED_QUADS").as_deref() != Ok("0")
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
/// `vkCmdDrawIndexedIndirect` a draw; none under OpenGL and Metal. wgpu reports none of it.
fn native_multi_draw_limit(adapter: &wgpu::Adapter, multi_draw: bool) -> u32 {
    match adapter.get_info().backend {
        _ if !multi_draw => 0,
        wgpu::Backend::Dx12 => u32::MAX,
        #[cfg(not(target_os = "macos"))]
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
mod arena;
pub mod capture;
mod celestial;
mod census;
pub mod compositor;
pub(crate) mod core_lightmap;
pub(crate) mod core_lines;
pub(crate) mod core_models;
pub(crate) mod core_sky;
pub(crate) mod core_text;
mod cull;
mod display_watch;
mod dx12_compiler;
mod end_sky;
pub mod entity_skin;
pub mod external;
mod flat;
mod frame_export;
mod frame_gen;
#[cfg(any(test, feature = "test-support"))]
mod lightmap_test_support;
pub use frame_export::{ExportFrame, FRAME_EXPORT_STALL_TIMEOUT};
pub(crate) mod frame_targets;
mod frustum;
mod gpu_culling;
mod hdr;
mod hdr_icc;
mod hdr_start;
mod hdr_stats;
pub(crate) mod hud_coverage;
mod in_flight;
mod material_animate;
#[cfg(test)]
mod material_animation_tests;
pub mod safe_start;
pub use hdr::{Calibration as HdrCalibration, Output as HdrOutput};
pub use output::{DisplayReading, EffectiveOutput, FrameConfiguration, FrameRequest};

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
mod native_post;
use crate::render_slots as native_render;
mod native_shadow;
mod native_sky;
mod occlusion;
mod oit;
mod oit_features;
pub(crate) mod output;
mod output_apply;
mod pack_atlas;
mod pack_center_depth;
pub mod pack_draw;
mod pack_entities;
mod pack_hand;
mod pack_images;
mod pack_lines;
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
use pass_timing_api::{after_culling_pass, pixel_count, world_pass_after_culling};
mod not_drawn;
pub use not_drawn::NotDrawn;
mod page_runs;
pub mod panorama;
mod readback;
mod resident;
mod reuse;
mod rt;
mod screenshot;
pub use screenshot::{PendingScreenshot, ScreenshotSave};
mod screenshot_readback;
#[doc(hidden)]
pub mod stars;
mod surface_setup;
use surface_setup::{AdapterChoice, AdapterFailure, open_adapter, pick_adapter, set_up_surface};
mod off_page;
use off_page::move_off_page;
pub mod submit;
mod sunrise_fan;
mod timing;
pub mod translucency;
pub(crate) mod upload;
mod upload_retry;
use upload_retry::UploadRetries;
pub mod cube_capture;
mod view;
mod view_sections;
mod visbuffer;
mod wgsl_prefix;
mod world_handover;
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
/// `albedo` target where the pack has one (`[material] surface_albedo`).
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
    /// The camera-relative eye fog is measured from: zero but in a mod's world view.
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
/// What a section's mesh brings with it besides its quads (`Renderer::upload`): placed with
/// the mesh.
struct MeshFacts<'a> {
    visibility: u64,
    block_entities: &'a [([i32; 3], u32)],
    lights: &'a [([i32; 3], u32)],
    bounds: Option<[glam::Vec3; 2]>,
    /// It has no quads at all: that is its mesh.
    empty: bool,
}
impl<'a> MeshFacts<'a> {
    fn of(mesh: &'a SectionMesh) -> Self {
        Self {
            visibility: mesh.visibility,
            block_entities: &mesh.block_entities,
            lights: &mesh.lights,
            bounds: mesh.bounds,
            empty: mesh.solid.is_empty() && mesh.translucent.is_empty(),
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
    /// Where the solid quads' buckets by facing side end (`mesher::Sides`).
    sides: Sides,
    translucent: u32,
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
            let vertices = self.solid_slots + u64::from(self.translucent) * 4;
            return (Some((self.page, self.start, vertices)), None);
        }
        let (page, start) = self.translucent_at;
        (
            (self.solid > 0).then_some((self.page, self.start, self.solid_slots)),
            (self.translucent > 0).then(|| (page, start, u64::from(self.translucent) * 4)),
        )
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
/// the page from ever emptying.
fn begin_shrink<'a>(
    arena: &mut arena::Arena,
    device: &wgpu::Device,
    meshes: impl Iterator<Item = &'a mut SectionGpu>,
    part: Part,
    pick: fn(&arena::Arena) -> Option<(u32, u64)>,
) -> Option<bool> {
    let (page, capacity) = pick(arena)?;
    let held: u64 = meshes
        .filter_map(|s| part.of(s).filter(|r| r.0 == page))
        .map(|(.., n)| arena::Arena::span(n))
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
    /// GPU frame times (ms) read back since the caller last drained them.
    pub gpu_times: Vec<f32>,
    /// The last lightmap written, RGBA rows of sky level by block level
    /// (F3+4 shows it).
    pub lightmap_pixels: [u8; 16 * 16 * 4],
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
    window: Arc<Window>,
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
    /// The near solid sections culled and drawn on the GPU (`gpu_culling`): its pass,
    /// records and fades while it is on, where it is offered (`gpu_culling_offer`, mirrored
    /// for the settings in `graphics::gpu_culling_offer`), and whether the last frame drew
    /// them so (`gpu_frame`).
    gpu_culling: Option<gpu_culling::GpuCulling>,
    gpu_culling_offer: crate::graphics::GpuCullingOffer,
    gpu_frame: bool,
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
    /// same pass (`hand_in_world`), as the hand's own pass would clear it.
    depth_reset: wgpu::RenderPipeline,
    lines: wgpu::RenderPipeline,
    lines_secondary: wgpu::RenderPipeline,
    /// A resource pack's `core/rendertype_lines`, which draws the block outline in their place.
    core_lines: Option<core_lines::CoreLines>,
    core_text: Option<core_text::CoreText>,
    core_models: Option<core_models::World>,
    /// The packs' `core/sky` and `core/stars`, drawn in place of the native sky and stars.
    core_sky: Option<core_sky::CoreSky>,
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
    cloud_buffer: wgpu::Buffer,
    cloud_capacity: u64,
    cloud_index_buffer: wgpu::Buffer,
    cloud_index_capacity: u64,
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
    /// Screen effects: alpha-blended, then vignette (`dst * (1 - src)`)
    /// pipelines, each for every sampling (index `blend * 4 + sampling`).
    screen_pipelines: [wgpu::RenderPipeline; 8],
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
    static_entity_pool: StaticEntityBufferPool,
    static_entity_indices: wgpu::Buffer,
    static_entity_index_quads: u32,
    entity_batch: EntityBatch,
    /// Ordinary entity models posed on the GPU; `None` without compute shaders.
    entity_skin: Option<entity_skin::EntitySkin>,
    /// This frame's particle quads as records (`stage_particle_quads`), and where they go.
    particle_quads: ParticleQuads,
    /// Writes the records' vertices on the GPU; `None` without `HORIZON_PARTICLES_GPU` or
    /// compute shaders (`EntityBatch` writes them then).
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
    /// Translucent Batching (`Graphics::translucent_batching`, read when a renderer
    /// is made), where it is offered (`graphics::offer_translucent_batching`).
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
    section_uploaded: FxHashMap<SectionKey, std::time::Instant>,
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
    /// Lava's sprite layers, which a pack's solid terrain draws (`pack_atlas::game_terrain`).
    pack_lava_layers: Vec<u16>,
    pub hud: HudRenderer,
    /// Vanilla's menu background blur, made on first use.
    menu_blur: Option<crate::menu_blur::MenuBlur>,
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
fn sampler_anisotropy(bit: i32) -> u16 {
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
#[allow(clippy::too_many_arguments)]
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
        }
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

    pub async fn new(
        window: Arc<Window>,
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
        translucent_batching: bool,
        (shader_pack, pack_starts_wide): (bool, bool),
        // The settings and the pack's `request` pick the frame (`output::resolve_frame`),
        // with what this window's display reported to the renderer before (`display`).
        settings: &crate::graphics::Graphics,
        request: output::FrameRequest,
        display: output::DisplayReading,
    ) -> Result<Self> {
        shader_loop_proofs();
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
                    surface: if offscreen {
                        None
                    } else {
                        let spare = renderer
                            .spare_surface
                            .lock()
                            .unwrap_or_else(std::sync::PoisonError::into_inner)
                            .take();
                        Some(match spare {
                            Some(surface) => surface,
                            None => renderer.instance.create_surface(window.clone())?,
                        })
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
                    &window,
                    offscreen,
                    api,
                    request.needs(layers, settings.ray_tracing, settings.terrain_pipeline),
                )
                .await?
            }
        };
        // A device that is already lost, one `previous` handed over included, makes every
        // resource built below invalid, so building them is work nobody can use (#15464).
        // Report the loss, which the game answers with a renderer on a new device.
        if device_lost.load(std::sync::atomic::Ordering::Relaxed) {
            return Err("the graphics device was lost".into());
        }
        // The shared atlas is laid out for this device's texture limit from
        // now on, noted before the adapter wait below wakes a load beside
        // this renderer, so that load reads it.
        crate::hud::note_atlas_limit(device.limits().max_texture_dimension_2d);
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
        let size = window.inner_size();
        let max_side = device.limits().max_texture_dimension_2d;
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
                window_on_wayland(&window),
                previous.is_none(),
            )?),
            (None, _) => None,
        };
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
            let view_formats = if adapter
                .get_downlevel_capabilities()
                .flags
                .contains(wgpu::DownlevelFlags::VIEW_FORMATS)
            {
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
            device.limits().max_color_attachments,
            adapter.get_downlevel_capabilities().flags,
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
        let pipelines_step = crate::spans::startup::step("renderer.pipelines_textures");
        let terrain_step = crate::spans::startup::step("renderer.terrain_pipelines");
        let gpu_timer = timing::GpuTimer::new(&device, &queue);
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
        let solid_mirror = front("Terrain solid (mirrored)", "fs_solid_mirror", None);
        let flipped = solid_in(
            &layout,
            "Terrain solid (flipped)",
            "vs_terrain",
            "fs_solid",
            &terrain_buffers,
            wgpu::Face::Front,
        );
        let alpha = Some(alpha_blend);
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
        let sky_base_after_solid =
            sky_depth_equal("Sky base (after solid)", "vs_sky", "fs_sky_base", &[], None);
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
        let debug_crosshair = hud_coverage.then(|| crosshair(true));
        let overlay_crosshair =
            (overlay_format != frame_format || linear_light).then(|| crosshair(false));
        drop(terrain_step);
        let globals = device.create_buffer(&wgpu::BufferDescriptor {
            label: Some("Horizon globals"),
            size: std::mem::size_of::<Globals>() as u64,
            usage: wgpu::BufferUsages::UNIFORM | wgpu::BufferUsages::COPY_DST,
            mapped_at_creation: false,
        });
        let hand_globals = device.create_buffer(&wgpu::BufferDescriptor {
            label: Some("First-person hand globals"),
            size: std::mem::size_of::<Globals>() as u64,
            usage: wgpu::BufferUsages::UNIFORM | wgpu::BufferUsages::COPY_DST,
            mapped_at_creation: false,
        });
        let celestial_after_solid_globals = device.create_buffer(&wgpu::BufferDescriptor {
            label: Some("Sky celestial globals"),
            size: std::mem::size_of::<Globals>() as u64,
            usage: wgpu::BufferUsages::UNIFORM | wgpu::BufferUsages::COPY_DST,
            mapped_at_creation: false,
        });
        let crosshair_globals = device.create_buffer(&wgpu::BufferDescriptor {
            label: Some("Debug crosshair globals"),
            size: std::mem::size_of::<Globals>() as u64,
            usage: wgpu::BufferUsages::UNIFORM | wgpu::BufferUsages::COPY_DST,
            mapped_at_creation: false,
        });
        let mirror_globals = device.create_buffer(&wgpu::BufferDescriptor {
            label: Some("Water mirror globals"),
            size: std::mem::size_of::<Globals>() as u64,
            usage: wgpu::BufferUsages::UNIFORM | wgpu::BufferUsages::COPY_DST,
            mapped_at_creation: false,
        });
        let prepared = match prepared {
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
        let mut mip_levels = 1;
        let gl = adapter.get_info().backend == wgpu::Backend::Gl;
        // Keep every colour layer's companion, split by the same device limit. Native
        // material stages read the first array; terrain packs stitch all of them.
        let pbr_maps = prepared
            .pbr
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
                                    &device,
                                    &queue,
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
        let sprite_textures: Vec<wgpu::Texture> = prepared
            .sprites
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
                    &device,
                    &queue,
                    &wgpu::TextureDescriptor {
                        label: Some("Block sprites"),
                        size: wgpu::Extent3d {
                            width: sprite_size,
                            height: sprite_size,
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
            animate::SpriteAnimator::compute(&adapter, &device),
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
        let emission_stats =
            hdr_stats::EmissionStats::new(&device, split, sprite_textures.len() as u32);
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
        let prepared_instance_buffer = device.create_buffer(&wgpu::BufferDescriptor {
            label: Some("Prepared model instances"),
            size: prepared_instance_capacity * std::mem::size_of::<PreparedModelInstance>() as u64,
            usage: wgpu::BufferUsages::VERTEX | wgpu::BufferUsages::COPY_DST,
            mapped_at_creation: false,
        });
        let outline = device.create_buffer(&wgpu::BufferDescriptor {
            label: Some("Outline"),
            size: 32 * 2 * MAX_OUTLINE_EDGES,
            usage: wgpu::BufferUsages::VERTEX | wgpu::BufferUsages::COPY_DST,
            mapped_at_creation: false,
        });
        let debug_line_buffer = device.create_buffer(&wgpu::BufferDescriptor {
            label: Some("Debug lines"),
            size: 32 * 4096,
            usage: wgpu::BufferUsages::VERTEX | wgpu::BufferUsages::COPY_DST,
            mapped_at_creation: false,
        });
        let (atlas_pixels, atlas_width, atlas_height) = hud_atlas;
        let limit = device.limits().max_texture_dimension_2d;
        if atlas_width.max(atlas_height) > limit {
            return Err(format!(
                "the shared atlas is {atlas_width}x{atlas_height}; this GPU allows {limit}x{limit}"
            )
            .into());
        }
        let atlas = upload::create_texture_with_data(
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
                // COPY_SRC: a shader pack's weather copies the rain and snow sprites out.
                usage: wgpu::TextureUsages::TEXTURE_BINDING
                    | wgpu::TextureUsages::COPY_DST
                    | wgpu::TextureUsages::COPY_SRC,
                view_formats: &[],
                texture_binding_view_dimension: None,
            },
            atlas_pixels,
        );
        let atlas_view = atlas.create_view(&Default::default());
        // vanilla's `GlintSampler`: enchanted_glint_item as its own texture,
        // repeated per pixel (`clamp: false`), linear without mipmaps
        // (`blur: true`).
        let (glint_pixels, glint_width, glint_height) =
            if texture_within_limit("Enchanted glint", glint.1, glint.2, limit) {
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
        let (glint_armor_pixels, glint_armor_width, glint_armor_height) =
            if texture_within_limit("Enchanted armor glint", glint_armor.1, glint_armor.2, limit) {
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
        let mut hud = HudRenderer::new(
            &device,
            overlay_format,
            &atlas_view,
            &glint_view,
            &glint_armor_view,
            &glint_sampler,
            hud_coverage,
        )?;
        hud.atlas_texture = Some(atlas.clone());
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
        let weather = weather::Weather::new(
            &device,
            (frame_format, linear_light),
            &entity_bindings,
            &entity_shader,
        );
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
        let cloud_buffer = device.create_buffer(&wgpu::BufferDescriptor {
            label: Some("Cloud vertices"),
            size: 4 * std::mem::size_of::<Vertex>() as u64,
            usage: wgpu::BufferUsages::VERTEX | wgpu::BufferUsages::COPY_DST,
            mapped_at_creation: false,
        });
        let cloud_index_buffer = device.create_buffer(&wgpu::BufferDescriptor {
            label: Some("Cloud tile indices"),
            size: 6 * std::mem::size_of::<u32>() as u64,
            usage: wgpu::BufferUsages::INDEX | wgpu::BufferUsages::COPY_DST,
            mapped_at_creation: false,
        });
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
        // RenderPipelines.ENTITY_SOLID: a surface of an entity that is coplanar with
        // terrain wins the tie in vanilla (the boat's floor over the trapdoor on the
        // ground it is stopped by, #5950). Terrain and entities are separate draw
        // paths here, so their fp32 depths of the same plane differ by a few dozen
        // ulps and the tie came out either way, as a jagged strip of the trapdoor
        // through the hull's floor. The same constant as the shadows' covers that
        // spread; a model's feet sit 0.001 above the ground, far beyond it.
        let entity_bias = wgpu::DepthBiasState {
            constant: 128,
            slope_scale: 0.0,
            clamp: 0.0,
        };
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
        let static_entity_pipeline =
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
                    entry_point: Some("fs_entity_unmarked"),
                    compilation_options: wgpu::PipelineCompilationOptions {
                        constants: &linear_blend::frame_constants(frame_format, linear_light),
                        ..Default::default()
                    },
                    targets: &[Some(wgpu::ColorTargetState {
                        format: frame_format,
                        // fs_entity's discard handles binary cutout alpha. Any
                        // sprite with fractional alpha stays on the blended
                        // dynamic entity path.
                        blend: None,
                        write_mask: wgpu::ColorWrites::ALL,
                    })],
                }),
                multiview_mask: None,
                cache: None,
            });
        // RenderPipelines.ENERGY_SWIRL: BlendFunction.ADDITIVE (one, one), no culling; no depth
        // writes either: vanilla sorts the quads far to near, so every face passes the test.
        let one_one = wgpu::BlendComponent {
            src_factor: wgpu::BlendFactor::One,
            dst_factor: wgpu::BlendFactor::One,
            operation: wgpu::BlendOperation::Add,
        };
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
            ..additive_descriptor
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
        let mod_celestial =
            mod_celestial::Layer::listened(&entity_layout, (frame_format, linear_light));
        drop(entity_step);
        // WorldBorderRenderer: misc/forcefield.png as a MipmappedTexture
        // (repeat, linear minification with mipmaps, nearest magnification).
        let (forcefield_mips, forcefield_levels) = prepared.forcefield;
        let (forcefield_size, forcefield_levels, forcefield_data): (u32, u32, &[u8]) =
            if texture_within_limit("Forcefield", forcefield.1, forcefield.1, limit) {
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
        let border_vertices = device.create_buffer(&wgpu::BufferDescriptor {
            label: Some("World border vertices"),
            size: 16 * std::mem::size_of::<crate::border_render::BorderVertex>() as u64,
            usage: wgpu::BufferUsages::VERTEX | wgpu::BufferUsages::COPY_DST,
            mapped_at_creation: false,
        });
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
        let vignette_blend = wgpu::BlendState {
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
        };
        // One per blend and `.png.mcmeta` sampling (screen_effects::SAMPLE_*):
        // the shader is specialised, so a pixel pays for none of the others.
        let screen_pipelines: [wgpu::RenderPipeline; 8] = std::array::from_fn(|i| {
            let blur = i as u32 & crate::screen_effects::SAMPLE_BLUR != 0;
            let (entry, blend) = match (i & 4 == 0, blur) {
                (true, false) => ("fs_screen", alpha_blend),
                (true, true) => ("fs_screen_blur", alpha_blend),
                (false, false) => ("fs_vignette", vignette_blend),
                (false, true) => ("fs_vignette_blur", vignette_blend),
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
                        blend: Some(blend),
                        write_mask: wgpu::ColorWrites::ALL,
                    })],
                }),
                multiview_mask: None,
                cache: None,
            })
        });
        let screen_capacity = 64;
        let screen_buffer = device.create_buffer(&wgpu::BufferDescriptor {
            label: Some("Screen effect vertices"),
            size: screen_capacity
                * std::mem::size_of::<crate::screen_effects::ScreenVertex>() as u64,
            usage: wgpu::BufferUsages::VERTEX | wgpu::BufferUsages::COPY_DST,
            mapped_at_creation: false,
        });
        let celestial_buffer = device.create_buffer(&wgpu::BufferDescriptor {
            label: Some("Celestial vertices"),
            size: 2048 * 4 * std::mem::size_of::<Vertex>() as u64,
            usage: wgpu::BufferUsages::VERTEX | wgpu::BufferUsages::COPY_DST,
            mapped_at_creation: false,
        });
        let sunrise_buffer = device.create_buffer(&wgpu::BufferDescriptor {
            label: Some("Sunrise fan vertices"),
            size: (sunrise_fan::VERTICES * 5 * std::mem::size_of::<f32>()) as u64,
            usage: wgpu::BufferUsages::VERTEX | wgpu::BufferUsages::COPY_DST,
            mapped_at_creation: false,
        });
        let entity_capacity = 1 << 14;
        let compute = animate::SpriteAnimator::compute(&adapter, &device);
        let entity_skin = entity_skin::EntitySkin::new(&device, compute);
        let particle_expand = particle_expand::ParticleExpand::new(&device, compute);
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
        let indirect_execution = adapter
            .get_downlevel_capabilities()
            .flags
            .contains(wgpu::DownlevelFlags::INDIRECT_EXECUTION);
        let flat_wanted = flat::wanted(&adapter, &device);
        // Apple's tiled GPUs draw solid terrain in two passes (`split_solid`):
        // meshes put all their opaque quads first, so each pass draws its part
        // in a run or two. Other Metal devices (Intel, AMD) draw one pass.
        crate::mesher::group_parts(tiled_solid_gpu(&adapter.get_info()));
        // Section draws can read the same page even without flat-list compute support.
        let mut arena = arena::Arena::new(
            &device,
            std::mem::size_of::<TerrainVertex>() as u64,
            1 << 20,
            flat_wanted || TerrainInput::can_pull(&adapter, &device),
        );
        {
            let info = adapter.get_info();
            if info.device_type == wgpu::DeviceType::IntegratedGpu
                || info.device_type == wgpu::DeviceType::Cpu
                || info.backend == wgpu::Backend::Gl
            {
                arena.set_compact_min_free(arena::COMPACT_MIN_FREE_LOW_VRAM);
            }
        }
        // Sections as one index list per frame where multi-draw is emulated.
        let mut flat = if flat_wanted {
            let buffers = [Some(wgpu::VertexBufferLayout {
                array_stride: std::mem::size_of::<TerrainVertex>() as u64,
                step_mode: wgpu::VertexStepMode::Vertex,
                attributes: &TERRAIN_ATTRIBUTES,
            })];
            let info = adapter.get_info();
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
                arena.page_vertices(),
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
        } else {
            None
        };
        // With flat draws' page groups the per-section solid draws read their vertices from
        // the page too (`Flat::page_group`), in either layout of the solid quads
        // (`mesher::packed`): only the origins stay a vertex buffer, at slot 1.
        let (solid, solid_opaque, solid_cutout, solid_mirror, flipped) = match &flat {
            Some(f) => {
                let pulled_layout = kept.create_pipeline_layout(&wgpu::PipelineLayoutDescriptor {
                    label: Some("Horizon terrain layout (pulled)"),
                    bind_group_layouts: &[Some(&bindings), Some(&f.draw_layout)],
                    ..Default::default()
                });
                let origins = [None, terrain_buffers[1].clone()];
                let solid = |label: &str, vertex: &str, fragment: &str, cull| {
                    solid_in(&pulled_layout, label, vertex, fragment, &origins, cull)
                };
                let (back, front) = (wgpu::Face::Back, wgpu::Face::Front);
                (
                    solid("Terrain solid", "vs_section", "fs_solid", back),
                    solid(
                        "Terrain solid opaque",
                        "vs_section_opaque",
                        "fs_opaque",
                        back,
                    ),
                    solid(
                        "Terrain solid cutout",
                        "vs_section_cutout",
                        "fs_solid",
                        back,
                    ),
                    pipeline_in(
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
                    ),
                    solid("Terrain solid (flipped)", "vs_section", "fs_solid", front),
                )
            }
            None => (solid, solid_opaque, solid_cutout, solid_mirror, flipped),
        };
        // The solid quads in the compact layout where every pass reads it; the first world
        // frames settle it for the picked pack (`follow_packed_layout`).
        let packed_quads = flat.is_some() && !pack_starts_wide && packed_wanted();
        packed::pack_quads(packed_quads);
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
        let translucent = match &flat {
            Some(f) if translucent_pulled(&adapter.get_info(), multi_draw, true) => {
                let layout = kept.create_pipeline_layout(&wgpu::PipelineLayoutDescriptor {
                    label: Some("Horizon terrain layout (pulled)"),
                    bind_group_layouts: &[Some(&bindings), Some(&f.draw_layout)],
                    ..Default::default()
                });
                pipeline_in(
                    &layout,
                    "Terrain translucent (pulled)",
                    "vs_section",
                    "fs_translucent",
                    &[None, terrain_buffers[1].clone()],
                    tri,
                    Some(wgpu::Face::Back),
                    true,
                    true,
                    Some(alpha_blend),
                )
            }
            _ => translucent,
        };
        let batchable = translucent_batchable(&adapter.get_info(), multi_draw);
        crate::graphics::offer_translucent_batching(batchable);
        crate::graphics::offer_flat_pipeline(flat.is_some());
        let translucent_batching = batchable && translucent_batching;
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
        // HORIZON_GPU_CULL=0 turns occlusion culling off, `all` culls every
        // frame however few its draws and little it hides, `shader` tests in
        // the fragment shader (`InShader`), `early` forces early-depth box
        // rasterization (`Early`), `compute` forces Hi-Z compute (`Compute`).
        let cull_env = std::env::var("HORIZON_GPU_CULL");
        let cull_non_hiz_override = matches!(cull_env.as_deref(), Ok("shader" | "early"));
        let adapter_info = adapter.get_info();
        let mut cull = cull::Cull::supported(&adapter, &device)
            .filter(|_| occlusion_culling_requested(&adapter_info, cull_env.as_deref().ok()))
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
                if !cull.always && tiled_solid_gpu(&adapter_info) {
                    cull.min_sections = cull::TILED_MIN_SECTIONS;
                }
                Some(cull)
            });
        let mesh_mode = surface_setup::mesh_shader::switch_with(settings.terrain_pipeline);
        let (mesh_terrain, auto_backend) = match flat.as_ref() {
            Some(f) => surface_setup::mesh_shader::MeshTerrain::new_autotuned(
                &device,
                &queue,
                &adapter_info,
                &bindings,
                &f.draw_layout,
                Some(solid_opaque.get(false)),
                Some(f.solid_opaque.get(false)),
                multi_draw,
                cull.as_mut(),
                (frame_format, linear_light),
                &sprite_constants,
                hdr_output.is_some(),
                mesh_mode,
            ),
            None => (None, None),
        };
        // Apply player `TerrainPipelineMode::Flat` or autotuned `Auto (Flat)` on the default path
        // (unless `HORIZON_FLAT_DRAWS=0` explicitly disabled flat draws).
        if let Some(f) = &mut flat
            && std::env::var("HORIZON_FLAT_DRAWS").as_deref() != Ok("0")
        {
            let want_flat = settings.terrain_pipeline == crate::graphics::TerrainPipelineMode::Flat
                || (mesh_mode == surface_setup::mesh_shader::Switch::Auto
                    && auto_backend == Some(surface_setup::mesh_autotune::TerrainBackend::Flat));
            if want_flat {
                f.min_sections = 0;
            }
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
        // Compute GPU Culling offer after Flat threshold selection so Flat / Auto (Flat)
        // does not publish GPU Culling as available and conflict with flat_frame.
        let gpu_culling_offer = gpu_culling::offer(
            &adapter_info,
            gpu_culling::supported(
                &adapter_info,
                device.features(),
                adapter.get_downlevel_capabilities().flags,
                &device.limits(),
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
        let world_post = world_post::Post::new(&device, frame_format);
        let uploads = upload::Uploads::new(&device);
        let section_uploads = upload::Uploads::with_chunk(&device, SECTION_UPLOAD_CHUNK);
        let stars = stars::Stars::new(&device, (frame_format, linear_light));
        let custom_sky = custom_sky::CustomSky::new(&device, (frame_format, linear_light));
        let entity_outline = entity_outline::EntityOutline::new(
            &device,
            (&entity_shader, &entity_layout, &entity_vertex),
            overlay_format,
        );
        let panorama = panorama::Panorama::new(&device, frame_format, panorama_faces);
        drop(pipelines_step);
        reuse.finish(generation);
        if previous.is_some() {
            log::info!(
                "Horizon renderer: rebuilt on the same device ({} shader modules, layouts and pipelines kept)",
                reuse.len()
            );
        }
        if previous.is_none() {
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
        let mut world_primitives =
            world_primitives::WorldPrimitives::new(&device, (frame_format, linear_light));
        world_primitives.reserve(
            &device,
            &mut |buffer, offset, bytes| queue.write_buffer(buffer, offset, bytes),
            world_primitives::DEFAULT_CAPACITY,
            world_primitives::DEFAULT_CAPACITY,
        );
        let views = world_views::Kept::new(flipped, translucent_flipped, entity_pipeline_with);
        bound.kept = true;
        let submit_thread = submit::wanted_for(adapter.get_info().backend);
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
            gpu_times: Vec::new(),
            lightmap_pixels: [0; 16 * 16 * 4],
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
            terrain_looks: false,
            ray_looks: false,
            look_groups: None,
            world_held: false,
            packed_on: packed_wanted(),
            cull_on: cull.is_some(),
            sides_on: true,
            gpu_culling: None,
            gpu_culling_offer,
            gpu_frame: false,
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
            weather,
            crumbling_pipeline,
            shadow_blob_pipeline,
            translucent_item_pipeline,
            water_mask_pipeline,
            cloud_pipeline,
            cloud_mesh: Default::default(),
            cloud_buffer,
            cloud_capacity: 4,
            cloud_index_buffer,
            cloud_index_capacity: 6,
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
            multi_draw_limit,
            visible: Vec::new(),
            visible_lods: Vec::new(),
            shadow_lods: Vec::new(),
            shadow_visible: Vec::new(),
            translucent_draws: Vec::new(),
            origins: Vec::new(),
            draws: Vec::new(),
            draw_pages: Vec::new(),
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
            pack_lava_layers: Vec::new(),
            hud,
            menu_blur: None,
            post_effects: None,
            readback: readback::Readback::default(),
            info,
            suspended: !drawable_size(size.width, size.height, max_side),
            not_drawn: None,
            refusal: None,
            acquire_validation_failures: 0,
            surface_unconfigured: false,
            configure_failed: false,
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
    /// The first-person hand's quads, which follow `first` quads of the entity buffer.
    fn draw_hand(&self, pass: &mut wgpu::RenderPass<'_>, quads: u32, first: u32) {
        pass.set_pipeline(&self.entity_pipeline);
        pass.set_index_buffer(self.indices.slice(..), wgpu::IndexFormat::Uint32);
        pass.set_vertex_buffer(0, self.entity_buffer.slice(..));
        self.draw_hand_runs(pass, quads, (first * 4) as i32);
    }

    fn draw_hand_runs(&self, pass: &mut wgpu::RenderPass<'_>, quads: u32, first_vertex: i32) {
        if self.entity_dynamic.hand_runs.is_empty() {
            pass.set_bind_group(0, &self.hand_group, &[]);
            pass.draw_indexed(0..quads * 6, first_vertex, 0..1);
            return;
        }
        for (handle, range) in &self.entity_dynamic.hand_runs {
            let group = handle
                .and_then(|h| self.entity_dynamic.hand_group(h))
                .unwrap_or(&self.hand_group);
            pass.set_bind_group(0, group, &[]);
            let count = range.end - range.start;
            pass.draw_indexed(0..count * 6, first_vertex + (range.start * 4) as i32, 0..1);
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
        item_sheet: &std::collections::HashMap<String, crate::hud::Rect>,
        gui_lights: [[glam::Vec3; 2]; 2],
    ) -> std::collections::HashMap<String, crate::hud::Rect> {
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
                item_sheet,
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
        self.cloud_mesh.forget();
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
        if let Some(vis) = &mut self.visbuf {
            vis.forget();
        }
        if let Some(mesh_terrain) = &mut self.mesh_terrain {
            mesh_terrain.forget_uploads();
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
        self.frame_gen.stop();
        self.stop_display_reader();
        self.queue.wait();
        *self
            .spare_surface
            .get_mut()
            .unwrap_or_else(std::sync::PoisonError::into_inner) =
            self.surface.take().and_then(|s| Arc::try_unwrap(s).ok());
    }
    /// Reattach a window after surface loss or a failed renderer replacement.
    pub fn recreate_surface(&mut self) -> Result<()> {
        self.queue.wait();
        if self.offscreen.is_some() {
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
        self.frame_gen.stop_to_configure();
        self.stop_display_reader();
        self.surface = None;
        let surface = match spare {
            Some(surface) => surface,
            None => self.instance.create_surface(self.window.clone())?,
        };
        let configured = Self::configure(
            &self.device,
            &surface,
            &self.surface_config(),
            self.hdr.as_ref(),
            window_on_wayland(&self.window),
            &self.device_lost,
        );
        if let Err(e) = &configured {
            log::warn!(
                "Horizon renderer: the new window surface did not configure ({e}); retrying"
            );
        }
        self.surface_unconfigured = configured.is_err();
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

    pub fn has_section(&self, key: SectionKey) -> bool {
        self.sections.contains(key)
    }
    /// Bring the cave culling graph up to date for `camera` without waiting:
    /// a search this starts runs on its worker while the frame is prepared,
    /// and `render` takes it if it has finished.
    pub fn start_occlusion(&mut self, camera: DVec3, distance: f32) {
        self.occlusion.update(camera, (distance / 16.0) as i32 + 2);
    }
    /// Whether the camera's current section graph knows this section is
    /// reachable. `None` means the graph cannot safely answer for this camera
    /// or section, so callers should keep the geometry.
    pub fn section_occlusion_visible(
        &self,
        key: SectionKey,
        camera_section: SectionKey,
    ) -> Option<bool> {
        self.occlusion.visible_for_camera(key, camera_section)
    }
    /// Section `key`'s quads in, from `mesh`; whether the section has them now, a section
    /// with no quads counting (there is nothing to draw). False when the arena had no room
    /// for them: the mesh is gone once the game frees it, so the section is remembered here
    /// (`queue_upload_retries`) and meshed again once memory allows.
    pub fn upload(&mut self, key: SectionKey, mesh: &SectionMesh) -> bool {
        if let Some(copies) = &mut self.capture_copies {
            copies.section(key, mesh);
        }
        let facts = MeshFacts::of(mesh);
        let fading = self.before_mesh(key, &facts);
        let mut section = self.upload_mesh(mesh, crate::mesher::UV_STEPS as u16);
        if let Some(s) = section.as_mut().filter(|_| self.ray_looks) {
            s.ray_looks = [&mesh.solid_looks, &mesh.translucent_looks].map(|l| l[..].into());
        }
        if let (Some(mesh_terrain), Some(s)) = (&mut self.mesh_terrain, section.as_ref())
            && s.solid > 0
        {
            mesh_terrain.insert_section_mesh(
                s.page,
                s.solid_base(),
                [key.0, key.1, key.2],
                s.packed,
                &s.sides,
                mesh,
            );
        }
        let drawn = section.is_some() || facts.empty;
        if drawn {
            self.upload_retries.uploaded(key);
        } else {
            let quads = ((mesh.solid.len() + mesh.translucent.len()) / 4) as u32;
            self.upload_retries.refused(key, Instant::now(), quads);
        }
        self.after_mesh(key, &facts, section, fading);
        drawn
    }
    /// Puts the sections whose retry is due (`upload`) back in the mesh queue `dirty`
    /// (`World::dirty_sections`), as an edit puts a changed section there: the game meshes
    /// them again, and the next upload of them finds out whether the arena takes their
    /// quads. How many went back.
    pub fn queue_upload_retries(
        &mut self,
        dirty: &mut crate::world::DirtySections,
        now: Instant,
    ) -> usize {
        self.upload_retries.queue_due(dirty, now)
    }
    /// Section `key`'s new mesh drawn from now on, its quads uploaded (`section`: none when it
    /// has none, or the arena had no room).
    fn after_mesh(
        &mut self,
        key: SectionKey,
        mesh: &MeshFacts,
        section: Option<SectionGpu>,
        fading: Option<Instant>,
    ) {
        self.ray_mark(key);
        let section = section.map(|section| SectionGpu {
            uploaded: self.section_uploaded.get(&key).copied(),
            fading,
            ..section
        });
        self.set_detail(key, section.is_some() || mesh.empty);
        if let Some(mut section) = section {
            let sections = self.layout.sections();
            if let Some(gpu) = &mut self.gpu_culling
                && section.gpu_recorded(key, sections)
            {
                // A fade starts with its section: flagged from the first frame that
                // draws it, once a frame has decided the flags (`mark_fades`).
                if let Some(fade_ms) = gpu.fades.fade_ms {
                    let f = FadeInputs {
                        now: Instant::now(),
                        fade_ms,
                        uploaded: &self.section_uploaded,
                        retiring: &self.lod_retiring,
                    };
                    section.gpu_fading = decide_fade(&section, key, &mut gpu.fades, f);
                }
                section.gpu_id = Some(gpu.records.insert(section.record(key, mesh.bounds)));
            }
            let marked = section.listed(key, sections);
            self.sections
                .insert_marked(key, section, mesh.bounds, marked);
        }
    }
    fn upload_mesh(&mut self, mesh: &SectionMesh, uv_steps: u16) -> Option<SectionGpu> {
        let solid = (mesh.solid.len() / 4) as u32;
        let translucent = (mesh.translucent.len() / 4) as u32;
        if solid + translucent == 0 {
            return None;
        }
        let max = solid.max(translucent);
        // A device that would not take the bigger buffer leaves the section undrawn, as
        // one out of video memory does; `render` reports the loss that causes it.
        if max > self.index_quads {
            let quads = max.next_power_of_two();
            self.indices = Self::quad_indices(&self.device, quads)?;
            self.index_quads = quads;
        }
        let encoder = self.section_copies.get_or_insert_with(|| {
            self.device
                .create_command_encoder(&wgpu::CommandEncoderDescriptor {
                    label: Some("Section uploads"),
                })
        });
        // The solid quads, and the translucent ones after them unless they have
        // an arena of their own. With video and system memory both full, the
        // section is not drawn. The solid ones in the compact layout where the
        // mesher made it and the passes read it (`packed_quads`).
        let packed = self.packed_quads && !mesh.packed.is_empty() && solid > 0;
        let solid_slots = if packed {
            mesh.packed.len() as u64
        } else {
            mesh.solid.len() as u64
        };
        let split = self.translucent_arena.is_some();
        let main = if split {
            solid_slots
        } else {
            solid_slots + mesh.translucent.len() as u64
        };
        let (page, start) = if main > 0 {
            self.arena.alloc(&self.device, encoder, main)?
        } else {
            (0, 0)
        };
        let release_main = |arena: &mut arena::Arena| {
            if main > 0 {
                arena.release(page, start, main);
            }
        };
        let translucent_vertices = mesh.translucent.len() as u64;
        let translucent_at = match &mut self.translucent_arena {
            Some(arena) if translucent > 0 => {
                match arena.alloc(&self.device, encoder, translucent_vertices) {
                    Some(at) => at,
                    None => {
                        release_main(&mut self.arena);
                        return None;
                    }
                }
            }
            _ => (page, start + solid_slots),
        };
        let sorted_indices = if translucent > 0 {
            let indices =
                self.sorted_indices
                    .alloc(&self.device, encoder, u64::from(translucent) * 6);
            if indices.is_none() {
                release_main(&mut self.arena);
                if let Some(arena) = &mut self.translucent_arena {
                    arena.release(translucent_at.0, translucent_at.1, translucent_vertices);
                }
                return None;
            }
            indices
        } else {
            None
        };
        // Flat draws name the blocks of its ranges by its id: its range in `arena` and,
        // split, its translucent quads' in `translucent_arena` (`flat::TRANSLUCENT_KEYS`).
        let translucent_key = (split && translucent > 0)
            .then(|| (translucent_at.0 + flat::TRANSLUCENT_KEYS, translucent_at.1));
        let flat_id = self.flat.as_mut().and_then(|f| {
            let ranges = [(main > 0).then_some((page, start, main))]
                .into_iter()
                .chain([translucent_key.map(|(key, first)| (key, first, translucent_vertices))]);
            let mut id = None;
            for (key, first, vertices) in ranges.flatten() {
                let uploads = &mut self.section_uploads;
                match id {
                    None => id = Some(f.add(&self.device, encoder, uploads, key, first, vertices)),
                    Some(id) => f.place(&self.device, encoder, uploads, id, key, first, vertices),
                }
            }
            id
        });
        let stride = std::mem::size_of::<TerrainVertex>() as u64;
        let attributes = self
            .pack_post
            .as_ref()
            .and_then(|(_, p)| p.as_ref()?.attribute_ids.as_deref());
        if let Some(ids) = attributes {
            debug_assert!(!packed);
            for (arena, (p, first), vertices, sources) in [
                (&self.arena, (page, start), &mesh.solid, &mesh.solid_sources),
                (
                    self.translucent_arena.as_ref().unwrap_or(&self.arena),
                    translucent_at,
                    &mesh.translucent,
                    &mesh.translucent_sources,
                ),
            ] {
                if !vertices.is_empty() {
                    let bytes = vertices.len() as u64 * pack_atlas::Face::STRIDE;
                    self.uploaded_bytes += bytes;
                    self.section_copy_bytes += bytes;
                    pack_atlas::Face::upload(
                        &mut self.section_uploads,
                        encoder,
                        arena.sources(p).expect("attribute page"),
                        first,
                        vertices,
                        sources,
                        ids,
                        uv_steps,
                    );
                }
            }
        } else if solid_slots > 0 {
            let expanded_sources;
            let solid_sources = if packed {
                expanded_sources = arena::expand_packed_sources(&mesh.packed, &mesh.solid_sources);
                expanded_sources.as_slice()
            } else {
                &mesh.solid_sources
            };
            self.arena.write_sources(
                &self.device,
                encoder,
                &mut self.section_uploads,
                page,
                start,
                solid_slots,
                solid_sources,
            );
        }
        if attributes.is_none() && translucent_vertices > 0 {
            self.translucent_arena
                .as_mut()
                .unwrap_or(&mut self.arena)
                .write_sources(
                    &self.device,
                    encoder,
                    &mut self.section_uploads,
                    translucent_at.0,
                    translucent_at.1,
                    translucent_vertices,
                    &mesh.translucent_sources,
                );
        }
        if self.terrain_looks {
            let slots = looks::per_slot;
            let uploads = &mut self.section_uploads;
            let looks = slots(&mesh.solid_looks, packed, solid_slots);
            (self.arena).write_looks(encoder, uploads, page, start, solid_slots, &looks);
            let looks = slots(&mesh.translucent_looks, false, translucent_vertices);
            let (at_page, at) = translucent_at;
            (self.translucent_arena.as_ref().unwrap_or(&self.arena)).write_looks(
                encoder,
                uploads,
                at_page,
                at,
                translucent_vertices,
                &looks,
            );
        }
        let translucent_arena = self.translucent_arena.as_ref().unwrap_or(&self.arena);
        let solid_bytes: &[u8] = if packed {
            bytemuck::cast_slice(&mesh.packed)
        } else {
            bytemuck::cast_slice(&mesh.solid)
        };
        for (bytes, arena, (part_page, first)) in [
            (solid_bytes, &self.arena, (page, start)),
            (
                bytemuck::cast_slice(&mesh.translucent),
                translucent_arena,
                translucent_at,
            ),
        ] {
            if !bytes.is_empty() {
                self.uploaded_bytes += bytes.len() as u64;
                self.section_copy_bytes += bytes.len() as u64;
                self.section_uploads.buffer(
                    encoder,
                    arena.buffer(part_page),
                    first * stride,
                    bytes,
                );
            }
        }
        if self.section_copy_bytes >= SECTION_COPY_LIMIT
            && let Some(copies) = self.take_section_copies()
        {
            self.queue.submit([copies]);
        }
        let has_opaque_translucent = mesh.translucent.as_chunks::<4>().0.iter().any(|q| {
            let layer = (q[0].layer & 0x7fff) as usize;
            self.sprite_has_opaque_alpha
                .get(layer)
                .copied()
                .unwrap_or(true)
        });
        let animated_layers =
            collect_animated_layers(mesh, |layer| self.animations.is_animated(layer));
        Some(SectionGpu {
            page,
            start,
            translucent_at,
            solid,
            solid_slots,
            packed,
            packed_far: packed && mesh.packed_far,
            sides: if mesh.sides.quads() == solid {
                mesh.sides
            } else {
                Sides::unsorted(solid)
            },
            translucent,
            has_opaque_translucent,
            sort: translucency::SortState::from_quads(mesh.translucent.as_chunks::<4>().0, |v| {
                v.pos
            }),
            sorted_indices,
            flat_id,
            gpu_id: None,
            gpu_fading: false,
            uploaded: None,
            fading: None,
            leaving: None,
            animated_layers,
            ray_looks: Default::default(),
        })
    }
    /// The section copies recorded since the last submission, closed.
    fn take_section_copies(&mut self) -> Option<wgpu::CommandBuffer> {
        let encoder = self.section_copies.take()?;
        self.section_copy_bytes = 0;
        self.section_uploads.finish(&encoder);
        Some(encoder.finish())
    }
    /// Draws `count` section draws from `first` with the arenas and section
    /// origins bound: one indirect multi-draw, or a loop without it.
    /// Consecutive draws in one arena page share a vertex buffer binding,
    /// keeping the list's order (translucent sections go back to front).
    /// `indirect` holds the list's draws from `base`. Leaves the quad
    /// indices bound, as the draws after it expect.
    fn draw_sections(
        &self,
        pass: &mut wgpu::RenderPass<'_>,
        indirect: &wgpu::Buffer,
        base: u32,
        first: u32,
        count: u32,
    ) {
        self.draw_sections_from(pass, indirect, base, first, count, false);
    }
    /// `draw_sections` through the solid pipelines that read the arena page themselves
    /// (`vs_section`): each page's group is bound as their group 1.
    fn draw_solid_sections(
        &self,
        pass: &mut wgpu::RenderPass<'_>,
        indirect: &wgpu::Buffer,
        base: u32,
        first: u32,
        count: u32,
    ) {
        self.draw_sections_from(pass, indirect, base, first, count, self.flat.is_some());
    }
    /// Whether `translucent` reads the arena page itself (`translucent_pulled`): its draws
    /// then bind each page's group, as `draw_solid_sections` does.
    fn translucent_pulled(&self) -> bool {
        translucent_pulled(&self.info, self.multi_draw, self.flat.is_some())
    }
    fn draw_sections_from(
        &self,
        pass: &mut wgpu::RenderPass<'_>,
        indirect: &wgpu::Buffer,
        base: u32,
        first: u32,
        count: u32,
        pulled: bool,
    ) {
        let lists = SectionLists {
            draws: &self.draws,
            pages: &self.draw_pages,
            arena: &self.arena,
            translucent_arena: self.translucent_arena.as_ref(),
            sorted_indices: &self.sorted_indices,
            indices: &self.indices,
            flat: self.flat.as_ref(),
            multi_draw: self.multi_draw,
            looks: self.look_groups.as_ref(),
        };
        lists.draw(pass, indirect, base, first, count, pulled);
    }
    fn release_section(&mut self, key: SectionKey) {
        if let Some(s) = self.sections.remove(key) {
            self.release_mesh(s);
        }
    }
    fn release_mesh(&mut self, s: SectionGpu) {
        if let (Some(flat), Some(id)) = (&mut self.flat, s.flat_id) {
            flat.remove(id);
        }
        if let (Some(gpu), Some(id)) = (&mut self.gpu_culling, s.gpu_id) {
            gpu.records.remove(id);
        }
        if let Some(mesh_terrain) = &mut self.mesh_terrain
            && s.solid > 0
        {
            mesh_terrain.store.remove_section(s.page, s.solid_base());
        }
        if let Some((page, start)) = s.sorted_indices {
            self.sorted_indices
                .release(page, start, u64::from(s.translucent) * 6);
        }
        let (main, translucent) = s.vertex_ranges(self.translucent_arena.is_some());
        if let Some((page, start, vertices)) = main {
            self.arena.release(page, start, vertices);
        }
        if let (Some(arena), Some((page, start, vertices))) =
            (&mut self.translucent_arena, translucent)
        {
            arena.release(page, start, vertices);
        }
    }
    /// Reclaims video memory held by partly used section pages: moves meshes
    /// off one page at a time, a few MiB a frame, and `Arena::trim` returns the
    /// page once it is empty. While terrain is loading, compact only when at
    /// least half of the arena is free; after it settles, also reclaim a page
    /// whose ranges fit in the free space elsewhere, or else move a page travel
    /// grew far past its ranges into a new one of their size (#24131). The large
    /// pages of the translucent arena and sorted indices are `shrink_translucent`'s.
    /// Returns what is left of the frame's `COMPACT_BUDGET`.
    fn compact_arena(&mut self) -> u64 {
        let mut budget = COMPACT_BUDGET;
        if self.arena.closing().is_none() {
            let now = Instant::now();
            let settled = self.shrink_gate.may_start(now, budget);
            let page = if settled {
                self.arena
                    .sparsest_after_settle()
                    .or_else(|| self.arena.sparsest())
            } else {
                self.arena.sparsest()
            };
            if let Some(page) = page {
                self.arena.close(page);
            } else if settled {
                let meshes = self
                    .sections
                    .values_mut()
                    .chain(self.lods.values_mut().flat_map(|tile| tile.meshes_mut()));
                let split = self.translucent_arena.is_some();
                let part = Part::Section { split };
                let pick = arena::Arena::settled_oversized;
                if begin_shrink(&mut self.arena, &self.device, meshes, part, pick) == Some(false) {
                    // No video memory for the new page: try again later, not every frame.
                    self.shrink_gate.wait(now, SHRINK_RETRY);
                }
            }
        }
        let Some(page) = self.arena.closing() else {
            return budget;
        };
        let encoder = self.section_copies.get_or_insert_with(|| {
            self.device
                .create_command_encoder(&wgpu::CommandEncoderDescriptor {
                    label: Some("Section uploads"),
                })
        });
        let meshes = self
            .sections
            .values_mut()
            .chain(self.lods.values_mut().flat_map(|tile| tile.meshes_mut()));
        let flat = self
            .flat
            .as_mut()
            .map(|f| (f, &self.device, &mut self.section_uploads));
        // GPU culling's records move with the sections.
        let gpu = self.gpu_culling.as_mut().map(|g| &mut g.records);
        let meshlets = self.mesh_terrain.as_mut().map(|m| &mut m.store);
        let split = self.translucent_arena.is_some();
        let (arena, part) = (&mut self.arena, Part::Section { split });
        if !off_page::move_off_page_with_meshlets(
            arena,
            encoder,
            flat,
            gpu,
            meshlets,
            meshes,
            page,
            part,
            &mut budget,
        ) {
            // The other pages have no room after all.
            arena.reopen();
        }
        // With every mesh moved off, the page stays closed so this frame's
        // uploads can't refill it: `trim` returns it and clears `closing`.
        budget
    }
    /// Shrinks the large pages of the translucent arena and the sorted indices
    /// once terrain has settled (`set_terrain_loading`): one far larger than what
    /// it holds moves into a new page of their size (`begin_shrink`), through
    /// `move_off_page` with what `compact_arena` left of the frame's budget
    /// (`left`), and `trim` returns it once empty. One page at a time, vertices
    /// first; only starts wait, a move under way finishes even if terrain comes
    /// again (stopped, the page would stay closed while the new one fills).
    fn shrink_translucent(&mut self, left: u64) {
        let Some(vertices) = self.translucent_arena.as_mut() else {
            return; // split off: nothing to shrink
        };
        let now = Instant::now();
        let mut arenas = [
            (vertices, Part::Translucent),
            (&mut self.sorted_indices, Part::Indices),
        ];
        if arenas.iter().all(|(arena, _)| arena.closing().is_none()) {
            if !self.shrink_gate.may_start(now, left) {
                return;
            }
            // The next start in a second, or `SHRINK_RETRY` after a try found no room.
            let mut wait = SHRINK_SETTLE;
            for (arena, part) in &mut arenas {
                let meshes = self
                    .sections
                    .values_mut()
                    .chain(self.lods.values_mut().flat_map(|tile| tile.meshes_mut()));
                match begin_shrink(arena, &self.device, meshes, *part, arena::Arena::oversized) {
                    Some(true) => break,
                    Some(false) => wait = SHRINK_RETRY, // the other arena may still go
                    None => {}
                }
            }
            self.shrink_gate.wait(now, wait);
        }
        let Some((arena, part, page)) = arenas.into_iter().find_map(|(arena, part)| {
            let page = arena.closing()?;
            Some((arena, part, page))
        }) else {
            return;
        };
        let encoder = self.section_copies.get_or_insert_with(|| {
            self.device
                .create_command_encoder(&wgpu::CommandEncoderDescriptor {
                    label: Some("Section uploads"),
                })
        });
        let meshes = self
            .sections
            .values_mut()
            .chain(self.lods.values_mut().flat_map(|tile| tile.meshes_mut()));
        // As many quads a frame either way: a quad's indices are a quarter of its bytes.
        let cap = match part {
            Part::Indices => COMPACT_BUDGET / 4,
            _ => COMPACT_BUDGET,
        };
        let mut budget = left.min(cap);
        // Flat draws name translucent quads' blocks by their section's id; indices have none.
        let flat = match part {
            Part::Translucent => self.flat.as_mut(),
            _ => None,
        }
        .map(|f| (f, &self.device, &mut self.section_uploads));
        // GPU culling's records follow the section arena alone.
        if !move_off_page(arena, encoder, flat, None, meshes, page, part, &mut budget) {
            // New ranges took the room: both pages stay, drawn, until a later try.
            arena.reopen();
            self.shrink_gate.wait(now, SHRINK_RETRY);
        }
    }
    /// Block-entity blocks of every meshed section (see `SectionMesh::block_entities`).
    pub fn block_entities(&self) -> impl Iterator<Item = &([i32; 3], u32)> {
        self.block_entities.values().flatten()
    }
    /// `block_entities` of the sections far enough into their fade-in to draw them
    /// (`LevelExtractor.extractVisibleBlockEntities`: `getVisibility(now, fade) >= 0.3`).
    pub fn visible_block_entities(
        &self,
        fade_seconds: f32,
    ) -> impl Iterator<Item = &([i32; 3], u32)> {
        let fade = self.chunk_fade_millis(fade_seconds);
        let now = std::time::Instant::now();
        let all = !self.sections_fading_in(fade, now);
        self.block_entities
            .iter()
            .filter(move |(key, _)| {
                all || chunk_visibility(self.section_elapsed_ms(**key, now), fade)
                    >= CHUNK_VISIBILITY_THRESHOLD
            })
            .flat_map(|(_, blocks)| blocks)
    }
    fn chunk_fade_millis(&self, fade_seconds: f32) -> u64 {
        // Uploads follow worker timing. During export, newly resident
        // sections and their block entities become visible together.
        if self.frame_export.is_some() {
            0
        } else {
            fade_millis(fade_seconds)
        }
    }
    /// Whether a section may still be fading in over `fade_ms` (vanilla's chunk fade): one was
    /// uploaded more recently than that. Otherwise every section is whole.
    fn sections_fading_in(&self, fade_ms: u64, now: std::time::Instant) -> bool {
        fade_ms > 0
            && self
                .newest_upload
                .is_some_and(|t| (now.saturating_duration_since(t).as_millis() as u64) < fade_ms)
    }
    /// Whether a section may be fading in or out over far terrain (`SectionGpu::fade`):
    /// otherwise every section's code is 0.
    fn sections_fading_over_lods(&self, now: std::time::Instant) -> bool {
        !self.lod_retiring.is_empty()
            || !self.lod_leaving.is_empty()
            || self
                .newest_lod_fade
                .is_some_and(|t| now.saturating_duration_since(t) < lod::FADE)
    }
    /// Block entities in sections which can intersect the camera frustum.
    /// The section bounds include the same one-block margin as the per-block
    /// check in the game. Sections wholly inside the frustum skip that finer
    /// check; sections outside it are kept only when a renderer needs to draw
    /// geometry extending beyond its block (beacon beams, gateways, outlines).
    ///
    /// `marks` holds each state's flags: 1, drawn off screen (a section holding one is kept
    /// wherever it is); 2, drawn as far as 256 blocks (a section holding one is kept that far).
    /// States past its end have none. An empty or absent table keeps nothing for either.
    /// The cache retains the immutable allocation, so editing with `Arc::make_mut` or replacing
    /// the table always changes its identity; a dropped table's address cannot be reused.
    pub fn visible_block_entities_in_frustum<'a>(
        &'a self,
        fade_seconds: f32,
        camera: DVec3,
        frustum: Option<JoinedFrusta>,
        marks: Option<&'a Arc<[u8]>>,
    ) -> impl Iterator<Item = (&'a ([i32; 3], u32), bool)> + 'a {
        self.block_entity_sections(fade_seconds, camera, frustum, marks, false)
            .flat_map(camera_section_blocks)
    }

    /// The GPU cache warms nearby sections even behind the camera. Long-range
    /// renderers can draw beyond that radius without warming their sections.
    pub fn block_entities_for_gpu_cache<'a>(
        &'a self,
        fade_seconds: f32,
        camera: DVec3,
        frustum: Option<JoinedFrusta>,
        marks: &'a Arc<[u8]>,
        live: impl Fn([i32; 3], u32) -> bool,
    ) -> (Vec<&'a BlockEntityBlock>, Vec<&'a BlockEntityBlock>) {
        let sections = self.block_entity_sections(fade_seconds, camera, frustum, Some(marks), true);
        collect_block_entities(sections, camera, frustum.as_ref(), marks, live)
    }

    fn block_entity_sections<'a>(
        &'a self,
        fade_seconds: f32,
        camera: DVec3,
        frustum: Option<JoinedFrusta>,
        marks: Option<&'a Arc<[u8]>>,
        warm_cache: bool,
    ) -> impl Iterator<Item = (&'a [BlockEntityBlock], bool, SectionVisibility)> + 'a {
        let section_count = self.block_entities.len();
        let marks_cache = &self.block_entity_marks;
        let revisions = &self.block_entity_membership_revisions;
        let section_marks = move |key: &SectionKey, blocks: &[([i32; 3], u32)]| -> u8 {
            cached_section_mark(marks_cache, revisions, section_count, key, blocks, marks)
        };
        let fade = self.chunk_fade_millis(fade_seconds);
        let now = Instant::now();
        // No section uploaded within the fade: all are whole, none is looked up.
        let all = !self.sections_fading_in(fade, now);
        let sections = self.block_entities.iter().filter(move |(key, _)| {
            all || chunk_visibility(self.section_elapsed_ms(**key, now), fade)
                >= CHUNK_VISIBILITY_THRESHOLD
        });
        select_block_entity_sections(
            sections,
            self.layout.min_y(),
            camera,
            frustum,
            section_marks,
            warm_cache,
        )
    }
    /// The block entities of the sections a shader pack's shadow pass drew in the last frame
    /// (`shadow_visible`), within the normal 64-block reach.
    /// Our probe packs' Iris 1.11.7 shadow maps hold a block entity wherever the shadow pass
    /// draws its section's terrain, whether or not the camera's view takes it in (#8464).
    pub fn shadow_pass_block_entities(
        &self,
        camera: DVec3,
    ) -> impl Iterator<Item = &([i32; 3], u32)> + '_ {
        block_entities_within_reach(
            self.shadow_visible.iter().map(|v| v.key),
            &self.block_entities,
            camera,
            self.layout.min_y(),
        )
    }
    /// Whether a shader pack's shadow pass drew the section holding block `pos` in the last
    /// frame (`shadow_pass_block_entities`).
    pub fn shadow_pass_drew(&self, pos: [i32; 3]) -> bool {
        let key = (
            pos[0] >> 4,
            (pos[1] - self.layout.min_y()) >> 4,
            pos[2] >> 4,
        );
        self.shadow_visible.iter().any(|v| v.key == key)
    }
    /// Milliseconds since `key` was uploaded; a section not in `section_uploaded` is old.
    fn section_elapsed_ms(&self, key: SectionKey, now: std::time::Instant) -> u64 {
        self.section_uploaded.get(&key).map_or(u64::MAX, |t| {
            now.saturating_duration_since(*t).as_millis() as u64
        })
    }
    /// A value that changes whenever `block_entities` gives something else.
    pub fn block_entity_revision(&self) -> u64 {
        self.block_entity_revision
    }
    /// Both mesh/light and block-entity membership revisions for a section
    /// key (`x`, section-y relative to the dimension's minimum, `z`).
    pub fn block_entity_section_revision(
        &self,
        section: [i32; 3],
    ) -> Option<StaticSectionRevision> {
        let key = (section[0], section[1], section[2]);
        Some(StaticSectionRevision {
            mesh: *self.block_entity_section_revisions.get(&key)?,
            block_entities: *self.block_entity_membership_revisions.get(&key)?,
        })
    }
    /// Block-entity cache work and upload volume from the last rendered frame.
    pub fn static_block_entity_frame_stats(&self) -> StaticCacheFrameStats {
        self.static_entity_frame_stats
    }
    /// Drops every section, for a level whose chunks hold `layout`.
    pub fn clear_sections(&mut self, layout: crate::chunk::ColumnLayout) {
        if let Some(copies) = &mut self.capture_copies {
            *copies = capture::Copies::default();
        }
        self.block_entities.clear();
        self.block_entity_section_revisions.clear();
        self.block_entity_membership_revisions.clear();
        self.block_entity_marks.borrow_mut().sections.clear();
        self.section_uploaded.clear();
        // A world close or section reload (`all_sections_changed`) leaves these
        // maps holding the peak view's capacity; give it back now, the reload
        // refills them at the current size (#19332).
        self.block_entities.shrink_to_fit();
        self.block_entity_section_revisions.shrink_to_fit();
        self.block_entity_membership_revisions.shrink_to_fit();
        self.section_uploaded.shrink_to_fit();
        // Per-frame scratch keeps the peak view's room between frames; the
        // next frame refills it at the new size.
        self.visible.clear();
        self.visible.shrink_to_fit();
        self.visible_lods.clear();
        self.visible_lods.shrink_to_fit();
        self.shadow_lods.clear();
        self.shadow_lods.shrink_to_fit();
        self.shadow_visible.clear();
        self.shadow_visible.shrink_to_fit();
        self.translucent_draws.clear();
        self.translucent_draws.shrink_to_fit();
        self.origins.clear();
        self.origins.shrink_to_fit();
        self.draws.clear();
        self.draws.shrink_to_fit();
        self.draw_pages.clear();
        self.draw_pages.shrink_to_fit();
        self.phase2_draws.clear();
        self.phase2_draws.shrink_to_fit();
        self.phase2_pages.clear();
        self.phase2_pages.shrink_to_fit();
        self.water_tops_scratch.clear();
        self.water_tops_scratch.shrink_to_fit();
        self.solid_runs.shrink_to_fit();
        self.phase2_runs.shrink_to_fit();
        self.shadow_runs.shrink_to_fit();
        self.newest_upload = None;
        self.newest_lod_fade = None;
        self.block_entity_revision = next_block_entity_revision();
        self.light_blocks.clear();
        self.light_blocks.shrink_to_fit();
        self.light_revision += 1;
        self.sections.clear();
        self.sections.shrink_to_fit();
        self.ray_clear();
        self.lods = lod::Tiles::default();
        self.lod_cutout.clear();
        self.lod_retiring.clear();
        self.lod_leaving.clear();
        self.lod_pending = None;
        self.lod_tracker.clear();
        self.detail_columns.clear();
        self.detail_columns.shrink_to_fit();
        self.detail_revision += 1;
        self.upload_retries.clear();
        // A dimension change drops every page at once: freed later, off this thread.
        self.graveyard.add(self.arena.clear());
        if let Some(gpu) = &mut self.gpu_culling {
            gpu.records.clear();
            // The chunk fade-in time they were decided with stays.
            gpu.fades.clear();
        }
        if let Some(arena) = &mut self.translucent_arena {
            self.graveyard.add(arena.clear());
        }
        if let Some(flat) = &mut self.flat {
            flat.clear();
        }
        if let Some(vis) = &mut self.visbuf {
            vis.clear();
        }
        if let Some(mesh_terrain) = &mut self.mesh_terrain {
            mesh_terrain.store.clear();
        }
        self.graveyard.add(self.sorted_indices.clear());
        self.translucency_cursor = 0;
        if layout == self.layout {
            self.occlusion.clear();
            self.occlusion.shrink_to_fit();
        } else {
            self.layout = layout;
            self.occlusion = occlusion::Occlusion::new(layout.min_y(), layout.sections() as i32);
            self.sections.set_min_y(layout.min_y());
        }
    }
    /// A world was closed and the title draws next with this same renderer: what only
    /// its world held is given back (#19332). A dimension change runs `clear_sections`
    /// alone: the world stays, and every buffer it fills again keeps its room.
    pub fn release_world_memory(&mut self, layout: crate::chunk::ColumnLayout) {
        self.clear_sections(layout);
        // `Occlusion::clear` parks the graph it dropped in `spare`, and `shrink_to_fit`
        // leaves that and the queue at the peak view's size: a world that left has
        // neither. `clear_sections` replaces it this way only on a layout change.
        self.occlusion = occlusion::Occlusion::new(layout.min_y(), layout.sections() as i32);
        // The clouds grew to the tallest layer drawn; a new renderer makes four vertices
        // and a fresh mesh, whose vertex, cell and mask room starts empty.
        self.cloud_mesh = Default::default();
        let cloud_usage = wgpu::BufferUsages::VERTEX | wgpu::BufferUsages::COPY_DST;
        let cloud_size = 4 * std::mem::size_of::<Vertex>() as u64;
        if let Some(buffer) =
            frame_targets::buffer(&self.device, "Cloud vertices", cloud_size, cloud_usage)
        {
            self.cloud_buffer = buffer;
            self.cloud_capacity = 4;
        }
        // The Hi-Z pyramid and the depth it bound are the window's: the next world's
        // first `bind_depth` makes them again. The test and phase 2 buffers the world
        // grew, and the bind group that held its origins, go with it (#19332).
        if let Some(cull) = &mut self.cull {
            cull.release(&self.device);
        }
        // The visibility buffer's IDs and block tables were sized by a world's pages.
        if let Some(vis) = &mut self.visbuf {
            vis.release();
        }
        // The frame's flat buffers grew to the world's peak view, and so did the scratch
        // behind them: the next world's frames fill and grow them at its own (#19332).
        if let Some(flat) = &mut self.flat {
            flat.release(&self.device);
        }
        if let Some(gpu) = &mut self.gpu_culling {
            gpu.release(&self.device);
        }
        // The staging buffers the world's load and meshing filled go now: `trim_idle` waits
        // out a burst chunk `IDLE_OVERSIZED_FINISHES`, and the title writes little.
        self.uploads.release_world();
        self.section_uploads.release_world();
        // Far tiles' maps and sets kept the peak's room.
        self.lod_cutout.shrink_to_fit();
        self.lod_retiring.shrink_to_fit();
        self.lod_leaving.shrink_to_fit();
        self.lod_cull_free.shrink_to_fit();
        self.static_entity_sections.clear();
        self.static_entity_sections.shrink_to_fit();
        self.static_entity_pool.clear();
        self.static_entity_pool.shrink_to_fit();
        self.reset_world_buffers();
        // The skin's bind group still holds the entity buffer `reset_world_buffers` replaced;
        // its model and parts/jobs buffers grew to the world's peak too (#19332).
        if let Some(skin) = &mut self.entity_skin {
            skin.release();
        }
    }
    /// The buffers a world grew back to the sizes `Renderer::new` makes; a world that
    /// left fills them again at its own (#19332). One the device has no room for keeps
    /// the buffer it had: the next frame grows it as before.
    fn reset_world_buffers(&mut self) {
        let instance_capacity = 4096;
        let vertex_usage =
            wgpu::BufferUsages::VERTEX | wgpu::BufferUsages::COPY_DST | wgpu::BufferUsages::STORAGE;
        if self.instance_capacity > instance_capacity
            && let Some(buffer) = frame_targets::buffer(
                &self.device,
                "Section origins",
                instance_capacity * 16,
                vertex_usage,
            )
        {
            self.instances = buffer;
            self.instance_capacity = instance_capacity;
        }
        let prepared_capacity = 64;
        let prepared_usage = wgpu::BufferUsages::VERTEX | wgpu::BufferUsages::COPY_DST;
        if self.prepared_instance_capacity > prepared_capacity
            && let Some(buffer) = frame_targets::buffer(
                &self.device,
                "Prepared model instances",
                prepared_capacity * std::mem::size_of::<PreparedModelInstance>() as u64,
                prepared_usage,
            )
        {
            self.prepared_instance_buffer = buffer;
            self.prepared_instance_capacity = prepared_capacity;
        }
        let entity_capacity = 1 << 14;
        let entity_usage = self.entity_usage();
        if self.entity_capacity > entity_capacity
            && let Some(buffer) = frame_targets::buffer(
                &self.device,
                "Entity vertices",
                entity_capacity * std::mem::size_of::<Vertex>() as u64,
                entity_usage,
            )
        {
            self.entity_buffer = buffer;
            self.entity_capacity = entity_capacity;
        }
        let debug_line_capacity = 4096;
        if self.debug_line_capacity > debug_line_capacity
            && let Some(buffer) = frame_targets::buffer(
                &self.device,
                "Debug lines",
                32 * debug_line_capacity,
                prepared_usage,
            )
        {
            self.debug_line_buffer = buffer;
            self.debug_line_capacity = debug_line_capacity;
        }
        let screen_capacity = 64;
        if self.screen_capacity > screen_capacity
            && let Some(buffer) = frame_targets::buffer(
                &self.device,
                "Screen effect vertices",
                screen_capacity * std::mem::size_of::<crate::screen_effects::ScreenVertex>() as u64,
                prepared_usage,
            )
        {
            self.screen_buffer = buffer;
            self.screen_capacity = screen_capacity;
        }
        let indirect_capacity = 1024;
        if self.indirect_capacity > indirect_capacity {
            let usage = if self.multi_draw {
                wgpu::BufferUsages::INDIRECT | wgpu::BufferUsages::COPY_DST
            } else {
                wgpu::BufferUsages::COPY_DST
            };
            if let Some(buffer) =
                frame_targets::buffer(&self.device, "Section draws", indirect_capacity * 20, usage)
            {
                self.indirect = buffer;
                self.indirect_capacity = indirect_capacity;
            }
        }
        let index_quads = 1 << 16;
        if self.index_quads > index_quads
            && let Some(buffer) = Self::quad_indices(&self.device, index_quads)
        {
            self.indices = buffer;
            self.index_quads = index_quads;
        }
        let static_index_quads = 1 << 14;
        if self.static_entity_index_quads > static_index_quads
            && let Some(buffer) = Self::quad_indices(&self.device, static_index_quads)
        {
            self.static_entity_indices = buffer;
            self.static_entity_index_quads = static_index_quads;
        }
    }

    /// Lays the sections out as `translucent_split` says for the shader pack that
    /// runs, before a world frame draws them. A change drops every section and far
    /// tile, as a new renderer has none, and changes the sorted indices' arena with
    /// them (large pages beside the translucent arena, else pages flat draws bind):
    /// the game meshes them again (`take_dropped_sections`).
    fn follow_translucent_layout(&mut self) {
        if self.world_held {
            return;
        }
        let pack = self.pack_post.as_ref().and_then(|p| p.1.as_ref());
        let split = translucent_split(
            self.translucent_batching,
            (self.flat.is_some() && self.flat_on)
                || (pack.is_some() && self.pack_terrain_input() == TerrainInput::Section),
            pack.is_some_and(pack_post::PackPost::has_terrain),
            // One of Horizon's own packs with `[shadow]` draws from the same lists (`shadow_view`).
            pack.is_some_and(pack_post::PackPost::has_shadow) || self.native_shadow(),
        );
        if split == self.translucent_arena.is_some() {
            return;
        }
        self.sections_dropped |=
            self.sections.len() > 0 || !self.lods.is_empty() || self.lod_pending.is_some();
        self.clear_sections(self.layout);
        (self.sorted_indices, self.translucent_arena) = arena::Arena::translucent_arenas(
            &self.device,
            std::mem::size_of::<TerrainVertex>() as u64,
            self.flat.is_some(),
            split,
            self.terrain_looks,
        );
        if let Some(arena) = &mut self.translucent_arena {
            arena.set_attributes(self.arena.attributes());
        }
        if let (Some(flat), Some(arena)) = (&mut self.flat, &self.translucent_arena) {
            flat.set_translucent_page_vertices(arena.page_vertices());
        }
    }
    /// Uploads solid quads in the compact layout (`packed_quads`) unless a pack reads the
    /// arena's vertices as `TerrainVertex`es: a `shaders/` pack's terrain and shadow
    /// programs outside flat draws (flat ones unpack the records via `pack_atlas::PULL_FLAT`
    /// and read per-slot `solid_sources`).
    /// Leaving it drops every section and far tile for the game to mesh again.
    fn follow_packed_layout(&mut self) {
        if self.world_held {
            return;
        }
        let pack = self.pack_post.as_ref().and_then(|p| p.1.as_ref()).is_some();
        let want = want_packed_layout(
            self.flat.is_some(),
            pack,
            self.pack_terrain_flat,
            self.packed_on,
        );
        if want == self.packed_quads {
            return;
        }
        log::info!(
            "Horizon: compact solid terrain {}",
            if want { "on" } else { "off" }
        );
        self.packed_quads = want;
        packed::pack_quads(want);
        crate::mesher::meshlet::pack_meshlets(self.mesh_terrain.is_some());
        let laid_out = self.sections.values().any(|s| s.packed)
            || self.lods.values().any(|t| t.holds_packed());
        if !want && laid_out {
            self.sections_dropped = true;
            self.clear_sections(self.layout);
        }
    }
    /// Allows the compact layout of solid quads or not, for A/B checks: every section and far
    /// tile is meshed again in the layout that follows. Replies whether sections now use it.
    pub fn set_packed_layout(&mut self, on: bool) -> bool {
        if on != self.packed_on {
            self.packed_on = on;
            self.follow_packed_layout();
            self.sections_dropped = true;
            self.clear_sections(self.layout);
        }
        self.packed_quads
    }
    /// Whether every section and far tile was dropped since the last call, to be
    /// laid out again (`follow_translucent_layout`): the game meshes them again,
    /// as for a new renderer.
    pub fn take_dropped_sections(&mut self) -> bool {
        std::mem::take(&mut self.sections_dropped)
    }
    /// Whether terrain is on its way (the view not all in, events, chunks or
    /// uploads still waiting, far tiles sampled): section-page compaction and
    /// large translucent page shrinking can reclaim settled-view memory after
    /// new sections (`upload`) and far tiles (`upload_lods`) have been over for
    /// `SHRINK_SETTLE`, not at the low point between a view's columns leaving
    /// and the next one's arriving, after which it would grow back by whole copies.
    pub fn set_terrain_loading(&mut self, loading: bool) {
        if loading {
            self.shrink_gate.wait(Instant::now(), SHRINK_SETTLE);
        }
    }
    /// A column whose every section has its mesh (`lod_detail_columns`).
    fn complete_column(&self) -> SectionMask {
        SectionMask::below(self.layout.sections())
    }
    pub fn lod_detail_columns(&self) -> impl Iterator<Item = (i32, i32)> + '_ {
        let complete = self.complete_column();
        self.detail_columns
            .iter()
            .filter_map(move |(&column, &mask)| (mask == complete).then_some(column))
    }
    /// Changes whenever `lod_detail_columns` does.
    pub fn lod_detail_revision(&self) -> u64 {
        self.detail_revision
    }
    /// Whether the section at `key` has its mesh, for `lod_detail_columns`.
    fn set_detail(&mut self, key: SectionKey, meshed: bool) {
        let column = (key.0, key.2);
        let mask = self
            .detail_columns
            .get(&column)
            .copied()
            .unwrap_or_default();
        let mut next = mask;
        if meshed {
            next.insert(key.1 as usize);
        } else {
            next.remove(key.1 as usize);
        }
        let complete = self.complete_column();
        if (mask == complete) != (next == complete) {
            self.detail_revision += 1;
        }
        if next.is_empty() {
            self.detail_columns.remove(&column);
        } else {
            self.detail_columns.insert(column, next);
        }
    }
    /// Every section of these columns goes: one lookup per column where the
    /// tables are by column, and the meshes' ranges freed in one batch. A
    /// teleport removes a few thousand columns in one frame.
    /// A section whose column far terrain now draws fades out over it, chunk by
    /// chunk as it came, and is released once it has (`release_left`): taken
    /// away at once, the column's detail dropped to the far terrain's in one
    /// frame.
    fn leave_section(&mut self, key: SectionKey) {
        let now = std::time::Instant::now();
        if let Some(section) = self.sections.find_mut(key)
            && section.leaving.is_none()
        {
            section.leaving = Some(now);
            self.lod_leaving.push((key, now));
            if let Some(gpu) = &mut self.gpu_culling {
                hold_fading(&mut self.sections, &mut gpu.records, key);
            }
        }
    }
    /// Releases the sections that have faded out (`leave_section`).
    fn release_left(&mut self, now: std::time::Instant) {
        let mut done = Vec::new();
        self.lod_leaving.retain(|&(key, since)| {
            let left = now.saturating_duration_since(since) >= lod::FADE;
            if left {
                done.push((key, since));
            }
            !left
        });
        for (key, since) in done {
            // Meshed again since (the player came back): it stays.
            if self
                .sections
                .find(key)
                .is_some_and(|s| s.leaving == Some(since))
            {
                self.release_section(key);
            }
        }
    }
    pub fn remove_columns(&mut self, columns: impl IntoIterator<Item = (i32, i32)>) {
        let columns: Vec<(i32, i32)> = columns.into_iter().collect();
        if let Some(copies) = &mut self.capture_copies {
            copies.remove_columns(&columns);
        }
        if !self.upload_retries.is_empty() && !columns.is_empty() {
            // Nothing meshes a section of a column that left the view: the retry would
            // only fill the queue for a chunk that is gone.
            let dropped: crate::fast_hash::FxHashSet<_> = columns.iter().copied().collect();
            self.upload_retries
                .retain_columns(|x, z| !dropped.contains(&(x, z)));
        }
        // Most of the view at once (a teleport at render distance 32 drops some 3700
        // columns): a pass over each store instead of a lookup per section key, which
        // took 10 ms of one frame. Far terrain fades the sections out instead.
        let keys = columns.len() * self.layout.sections();
        if self.lods.is_empty()
            && self.lod_cutout.is_empty()
            && keys >= self.sections.len().max(BULK_REMOVAL_KEYS)
        {
            self.remove_columns_at_once(&columns);
            return;
        }
        let mut released = Vec::new();
        let mut block_entities = false;
        for (x, z) in columns {
            if self.detail_columns.remove(&(x, z)) == Some(self.complete_column()) {
                self.detail_revision += 1;
            }
            self.occlusion.remove_column(x, z);
            let retiring = !self.lod_cutout.is_empty() && self.lod_cutout.contains(&(x, z));
            for sy in 0..self.layout.sections() as i32 {
                let key = (x, sy, z);
                block_entities |= self.block_entities.remove(&key).is_some();
                self.block_entity_section_revisions.remove(&key);
                self.block_entity_membership_revisions.remove(&key);
                self.block_entity_marks.borrow_mut().sections.remove(&key);
                if self.light_blocks.remove(&key).is_some() {
                    self.light_revision += 1;
                }
                self.section_uploaded.remove(&key);
                // A column retained over far terrain no longer fades in.
                if (retiring || !self.lods.is_empty())
                    && let Some(section) = self.sections.find_mut(key)
                {
                    section.uploaded = None;
                }
                if retiring {
                    // Distant tiles still leave its column out: drawn until they don't.
                    self.lod_retiring.insert(key);
                    if let Some(gpu) = &mut self.gpu_culling {
                        hold_fading(&mut self.sections, &mut gpu.records, key);
                    }
                } else if !self.lods.is_empty() && self.sections.contains(key) {
                    // Far terrain draws the column: it fades out over it.
                    self.leave_section(key);
                } else if let Some(section) = self.sections.remove(key) {
                    released.push(section);
                }
            }
        }
        if block_entities {
            self.block_entity_revision = next_block_entity_revision();
        }
        self.release_meshes(released);
    }
    /// `remove_columns` for a large share of the resident sections: each store filtered
    /// once by column.
    fn remove_columns_at_once(&mut self, columns: &[(i32, i32)]) {
        let gone: crate::fast_hash::FxHashSet<(i32, i32)> = columns.iter().copied().collect();
        let complete = self.complete_column();
        for &(x, z) in columns {
            if self.detail_columns.remove(&(x, z)) == Some(complete) {
                self.detail_revision += 1;
            }
        }
        self.occlusion.remove_columns(&gone);
        let kept = |key: &SectionKey| !gone.contains(&(key.0, key.2));
        let before = self.block_entities.len();
        self.block_entities.retain(|key, _| kept(key));
        if self.block_entities.len() != before {
            self.block_entity_revision = next_block_entity_revision();
        }
        let before = self.light_blocks.len();
        self.light_blocks.retain(|key, _| kept(key));
        self.light_revision += (before - self.light_blocks.len()) as u64;
        self.section_uploaded.retain(|key, _| kept(key));
        let released = self.sections.remove_columns(&gone);
        self.release_meshes(released);
    }
    /// Gives the removed sections' quads back to their arenas; the sections themselves
    /// (their sort centres) drop on a thread of their own when there are many.
    fn release_meshes(&mut self, released: Vec<SectionGpu>) {
        if let Some(flat) = &mut self.flat {
            for id in released.iter().filter_map(|s| s.flat_id) {
                flat.remove(id);
            }
        }
        if let Some(gpu) = &mut self.gpu_culling {
            gpu.records
                .remove_all(released.iter().filter_map(|s| s.gpu_id));
        }
        if let Some(mesh_terrain) = &mut self.mesh_terrain {
            for s in released.iter().filter(|s| s.solid > 0) {
                mesh_terrain.store.remove_section(s.page, s.solid_base());
            }
        }
        self.sorted_indices
            .release_all(released.iter().filter_map(|s| {
                let (page, start) = s.sorted_indices?;
                Some((page, start, u64::from(s.translucent) * 6))
            }));
        let split = self.translucent_arena.is_some();
        self.arena
            .release_all(released.iter().filter_map(|s| s.vertex_ranges(split).0));
        if let Some(arena) = &mut self.translucent_arena {
            arena.release_all(released.iter().filter_map(|s| s.vertex_ranges(true).1));
        }
        if released.len() >= BULK_REMOVAL_KEYS {
            arena::free_later(released);
        }
    }
    /// The view shrank and has settled (`update_world`'s release, #19332):
    /// the stores the peak view filled keep its capacity after their entries
    /// leave (`remove_columns` removes, never shrinks), so shrink each to the
    /// resident view's size. Output is unchanged: entries, ids and draws stay,
    /// only spare capacity goes; the next frame refills at the new size. A
    /// world close runs `clear_sections` instead, which empties these.
    pub fn release_settled_memory(&mut self) {
        self.sections.shrink_to_fit();
        self.lods.shrink_to_fit();
        self.lod_tracker.shrink_to_fit();
        self.lod_cutout.shrink_to_fit();
        self.lod_retiring.shrink_to_fit();
        self.lod_leaving.shrink_to_fit();
        self.lod_cull_free.shrink_to_fit();
        self.detail_columns.shrink_to_fit();
        self.upload_retries.shrink_to_fit();
        for blocks in self.block_entities.values_mut() {
            blocks.shrink_to_fit();
        }
        self.block_entities.shrink_to_fit();
        self.block_entity_section_revisions.shrink_to_fit();
        self.block_entity_membership_revisions.shrink_to_fit();
        self.section_uploaded.shrink_to_fit();
        self.light_blocks.shrink_to_fit();
        self.occlusion.shrink_to_fit();
        if let Some(gpu) = &mut self.gpu_culling {
            gpu.records.shrink_to_fit();
        }
        self.solid_runs.shrink_to_fit();
        self.phase2_runs.shrink_to_fit();
        self.shadow_runs.shrink_to_fit();
        self.visible.shrink_to_fit();
        self.visible_lods.shrink_to_fit();
        self.shadow_lods.shrink_to_fit();
        self.shadow_visible.shrink_to_fit();
        self.translucent_draws.shrink_to_fit();
        self.origins.shrink_to_fit();
        self.draws.shrink_to_fit();
        self.draw_pages.shrink_to_fit();
        self.phase2_draws.shrink_to_fit();
        self.phase2_pages.shrink_to_fit();
        self.water_tops_scratch.shrink_to_fit();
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
    /// Configures the window surface again. One that fails is still the one
    /// wgpu configured before, which acquisition reports as a validation error.
    fn configure_surface(&mut self) {
        self.frame_gen.stop_to_configure();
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
            window_on_wayland(&self.window),
            &self.device_lost,
        );
        self.configure_failed = configured.is_err();
        if let Err(e) = configured {
            log::warn!("Horizon renderer: the window surface did not configure ({e})");
            self.frame_gen.refused = true;
            self.surface_refused();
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
            msaa: self.msaa_offered(),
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
        match self.info.backend {
            wgpu::Backend::Vulkan => Some(GraphicsApi::Vulkan),
            wgpu::Backend::Dx12 => Some(GraphicsApi::Dx12),
            wgpu::Backend::Gl => Some(GraphicsApi::OpenGl),
            _ => None,
        }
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
            && entity_skin::poses(
                self.frame_gen.on,
                (self.pack_post.as_ref())
                    .map(|(_, p)| p.as_ref().is_some_and(|p| p.skins_entities())),
                self.executor.is_some(),
                || native_render::needs().entity_spans,
            )
    }

    /// Whether this frame's particle quads may come as records (`stage_particle_quads`) instead
    /// of vertices in `Frame::entities`: `HORIZON_PARTICLES_GPU=1`, and nothing reads the stream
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

    /// Whether the layers tagged `OIT_ENTITY` (the eyes render type's, horse
    /// markings, a slime's outer cube) may be posed on the GPU too
    /// (`mobs::skin::SkinModels::tagged`): only with improved transparency off,
    /// where they are ordinary entity quads. On, `EntityBatch` sorts them into
    /// its stages by the CPU vertices' `OIT_ENTITY` tag.
    pub fn skins_tagged(&self) -> bool {
        self.skins_entities() && !self.improved_transparency && self.pack_post.is_none()
    }

    pub fn frame_generation_share(&self) -> Option<f32> {
        self.frame_gen.made_share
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
    /// Runs `post` over the world from now on (`None`: no pack), for the dimension `dimension`;
    /// `block_ids` gives each source state its model and fluid material ids (two values
    /// per state); emission and ownership come from the mesher's quad records.
    /// Returns the programs that run and the notes of loading them, or why the pack can't run:
    /// the dimension then runs without a pack.
    pub fn set_shader_pack(
        &mut self,
        dimension: i32,
        pack: Option<horizon_shaders::Post>,
        block_ids: &[i32],
    ) -> std::result::Result<Option<(Vec<String>, Vec<String>)>, pack_post::Refused> {
        if pack.is_none() {
            self.pack_atlases.release();
        }
        let input = self.pack_terrain_input();
        let sprite_rects = self
            .pack_atlases
            .colour
            .as_ref()
            .filter(|_| input != TerrainInput::Attributes)
            .map_or_else(Vec::new, |a| a.rects_table());
        let post = pack.map(|post| {
            let world = pack_post::World {
                atlas: self
                    .pack_atlases
                    .colour
                    .as_ref()
                    .map(|a| (a.view.clone(), a.size())),
                sprite_rects: &sprite_rects,
                material_maps: self
                    .pack_atlases
                    .materials
                    .as_ref()
                    .map(|a| [a[0].view.clone(), a[1].view.clone()]),
                lightmap: self.lightmap_view.clone(),
                gui_size: self
                    .hud
                    .atlas_texture
                    .as_ref()
                    .map_or([1, 1], |t| [t.width(), t.height()]),
                terrain: self
                    .pack_atlases
                    .colour
                    .as_ref()
                    .map(|_| pack_post::Geometry {
                        buffers: input.buffers(),
                        table: self
                            .flat
                            .as_ref()
                            .filter(|_| input == TerrainInput::Flat)
                            .map(|f| &f.draw_layout),
                        depth_write: true,
                        atlas: None,
                        material_maps: true,
                        ids: None,
                        cull: true,
                    }),
                block_ids,
                celestial: self
                    .hud
                    .atlas_texture
                    .as_ref()
                    .map(|t| t.create_view(&Default::default())),
                clouds: Some(&self.cloud_bindings),
                weather: true,
                hand: true,
            };
            pack_post::PackPost::new(
                &self.device,
                &self.queue,
                &self.adapter,
                post,
                self.output.frame.format,
                world,
                &std::sync::atomic::AtomicBool::new(false),
            )
            .map(|p| p.with_attribute_ids(|| block_ids.to_vec()))
        });
        self.retire_pack_loading();
        self.install_shader_pack(dimension, post.transpose())
    }
    /// Runs the pack `set_shader_pack` or `load_shader_pack` built (`None`: no pack), or none when
    /// it can't run, for the dimension `dimension`; the programs that run and their notes.
    fn install_shader_pack(
        &mut self,
        dimension: i32,
        post: std::result::Result<Option<pack_post::PackPost>, pack_post::Refused>,
    ) -> std::result::Result<Option<(Vec<String>, Vec<String>)>, pack_post::Refused> {
        let mut post = match post {
            Ok(post) => post,
            Err(e) => {
                self.replace_pack_post(Some((dimension, None)));
                self.pack_atlases.release();
                return Err(e);
            }
        };
        if let Some(post) = post.as_mut() {
            post.set_paged_maps(
                (self.shared_material_maps.each_ref())
                    .map(|t| t.as_ref().map(|t| t.create_view(&Default::default()))),
            );
            // A pack built on its own thread, or before the option changed, starts with the
            // atlas sampler the player's anisotropic filtering asks for (#23294).
            post.set_texture_filtering(&self.device, self.texture_filtering, self.max_anisotropy);
        }
        let report = post.as_ref().map(|p| {
            let programs = p.programs().into_iter().map(str::to_owned).collect();
            (programs, p.notes.clone())
        });
        self.replace_pack_post(Some((dimension, post)));
        if self.pack_post.as_ref().is_some_and(|p| p.1.is_some()) {
            self.replace_executor(None);
        }
        Ok(report)
    }

    /// The attribute stream replaces the source records and its resolved ids belong to
    /// one pack. Rebuild on entry, replacement and exit, before any more tile uploads.
    fn replace_pack_post(&mut self, post: Option<(i32, Option<pack_post::PackPost>)>) {
        self.pack_post = post;
        let attributes = self
            .pack_post
            .as_ref()
            .is_some_and(|(_, p)| p.as_ref().is_some_and(|p| p.attribute_ids.is_some()));
        if !attributes && !self.arena.attributes() {
            return;
        }
        self.sections_dropped |=
            self.sections.len() > 0 || !self.lods.is_empty() || self.lod_pending.is_some();
        self.clear_sections(self.layout);
        if attributes {
            self.packed_quads = false;
            packed::pack_quads(false);
        }
        self.arena.set_attributes(attributes);
        if let Some(arena) = &mut self.translucent_arena {
            arena.set_attributes(attributes);
        }
    }

    /// Sets the external shader pipeline world frames call (`external`), or none. Why it was
    /// refused, if it was (`ExternalPipeline::take_over`): then the one that ran keeps running,
    /// unless it can't.
    pub fn set_external_pipeline(
        &mut self,
        pipeline: Option<Box<dyn external::ExternalPipeline>>,
    ) -> Option<String> {
        self.replace_executor(pipeline)
    }
    /// Makes the running shader pack, of either kind, forget what it kept from earlier frames:
    /// the next frame draws as a freshly loaded pack's first. Nothing to do without a pack.
    pub fn reset_shader_pack_history(&mut self) {
        // A frame still on the submit thread uses the targets and readbacks replaced
        // here.
        self.land_frame();
        if let Some(pipeline) = &mut self.external {
            pipeline.reset_history();
        }
        if let Some((_, Some(post))) = &mut self.pack_post {
            post.reset_history(&self.device);
        }
        // `[frame] jitter` advances TAA's Halton phase: a restarted pack starts it again.
        self.world_post.reset_temporal_sequence();
    }
    /// Whether the running Horizon pack moves the world by TAA's offset under its own post
    /// chain (`[frame] jitter`), the player's TAA on or off.
    pub fn pack_jitters(&self) -> bool {
        self.executor.is_some_and(|c| c.jitter)
    }
    /// The running shader pack's kind: `iris` (a `shaders/` pack) or `native` (one of
    /// Horizon's own).
    pub fn shader_pack_kind(&self) -> Option<&'static str> {
        match (&self.pack_post, self.executor) {
            (Some((_, Some(_))), _) => Some("iris"),
            (_, Some(_)) => Some("native"),
            _ => None,
        }
    }
    /// Whether the running Horizon pack's terrain takes the quads' looks (`looks::wanted`).
    fn native_looks(&self) -> bool {
        self.executor.is_some_and(|c| c.looks)
    }
    /// Whether sections carry their quads' looks: the game meshes the world again when it
    /// changes. Their buffers are made empty or dropped only then; a renderer that takes the
    /// world (`take_world`) takes them with it, and one that doesn't starts without looks, with
    /// every section meshed again.
    pub fn terrain_looks(&self) -> bool {
        self.terrain_looks
    }
    /// Before a world frame, the arenas' looks follow the pack that runs: a pack replaced by
    /// another that takes them too (the picker drops one and loads the other in a frame) leaves
    /// them as they are.
    fn follow_terrain_looks(&mut self) {
        if self.world_held {
            return;
        }
        let want = self.native_looks();
        if want != self.terrain_looks {
            self.set_terrain_looks(want);
        }
        let rays = self.ray_scene.is_some() && self.executor.is_some_and(|c| c.ray_looks);
        if rays != self.ray_looks {
            // Off: the sections' copies go now, not each with its next mesh.
            let mut dropped = 0;
            for (_, s, _) in self.sections.iter_mut().filter(|_| !rays) {
                dropped += s.ray_looks.iter().map(|l| size_of_val(&**l)).sum::<usize>();
                s.ray_looks = Default::default();
            }
            log::info!(
                "Horizon renderer: ray scene looks {}",
                if rays {
                    "on".to_owned()
                } else {
                    format!("off, {dropped} bytes of section copies dropped")
                }
            );
            self.ray_looks = rays;
        }
    }
    /// Whether the ray scene keeps the terrain's looks (`ray_looks`): the game meshes the world
    /// again when it changes, as for `terrain_looks`.
    pub fn ray_looks(&self) -> bool {
        self.ray_looks
    }
    /// Sections uploaded from now on carry their quads' looks (`on`), or none; the arenas'
    /// pages get or lose their buffers of looks. The game meshes the world again. Where an
    /// arena's pages no longer hold (`Arena::set_looks`: their most changes, as a translucent
    /// page's does with looks, or a page got no looks), every section goes now, as on a change
    /// of layout, and new pages keep to the limit. So do they when looks turn on: a resident
    /// section's looks are the new buffers' zeros (face 0, down), and this frame draws before the
    /// game meshes the world again.
    fn set_terrain_looks(&mut self, on: bool) {
        log::info!(
            "Horizon renderer: terrain quad looks {}",
            if on { "on" } else { "off" }
        );
        self.terrain_looks = on;
        self.look_groups = (self.looks_layout.clone())
            .filter(|_| on)
            .map(|layout| looks::LookGroups::new(&self.device, layout));
        let mut holds = self.arena.set_looks(&self.device, on);
        if let Some(arena) = &mut self.translucent_arena {
            holds &= arena.set_looks(&self.device, on);
        }
        if !holds || on {
            self.sections_dropped |=
                self.sections.len() > 0 || !self.lods.is_empty() || self.lod_pending.is_some();
            self.clear_sections(self.layout);
            // Flat draws size a translucent page's table by it when they make the table: it
            // changes with `clear_sections`, which drops the tables.
            if let (Some(flat), Some(arena)) = (&mut self.flat, &self.translucent_arena) {
                flat.set_translucent_page_vertices(arena.page_vertices());
            }
        }
    }
    /// The running Horizon pack's name, from its manifest.
    pub fn native_pack_name(&self) -> Option<&str> {
        self.pack_metadata.as_ref().map(|pack| pack.name.as_str())
    }
    /// The running Horizon pack's `[[entity_materials]]` id for `name` as what `kind` draws (an
    /// entity type, a block entity's block, an item); 0 without one.
    pub fn native_entity_material(&self, name: &str, kind: native_entity::EntityKind) -> u32 {
        self.pack_metadata.as_ref().map_or(0, |pack| {
            let materials = &pack.entity_materials;
            horizon_shader_api::manifest::entity_material(materials, name, kind as u32)
        })
    }
    /// The running Horizon pack names block entities in `[[entity_materials]]`: they are drawn
    /// one by one each frame then, for their ids, rather than kept on the GPU.
    pub fn native_block_entity_materials(&self) -> bool {
        (self.pack_metadata.as_ref()).is_some_and(|pack| {
            pack.entity_materials
                .iter()
                .any(|m| !m.block_entities.is_empty())
        })
    }
    /// `screenshot-sequence`: waits (30 seconds at most) for the frame just drawn to finish on
    /// the GPU, and takes the centre depth a `shaders/` pack copied in it, which its next frame
    /// reads: that frame's, or an error, never an older one. The last frame's PNG has already
    /// waited for it, without a limit, as `screenshot` does.
    pub fn finish_sequence_frame(&mut self) -> Result<()> {
        self.device
            .poll(wgpu::PollType::Wait {
                submission_index: None,
                timeout: Some(std::time::Duration::from_secs(30)),
            })
            .map_err(|e| format!("the frame didn't finish on the GPU: {e}"))?;
        if self.device_lost() {
            return Err("the graphics device was lost".into());
        }
        if let Some((_, Some(post))) = &mut self.pack_post {
            post.take_center_depth(&self.device)?;
        }
        Ok(())
    }
    /// As `set_shader_pack` with a pack, but its pipelines build on a thread of their own while
    /// the game keeps drawing without one: the driver compiles a big pack's programs for seconds.
    /// `poll_shader_pack` runs it once they are built. `label` and `started` come back with it.
    pub fn load_shader_pack(
        &mut self,
        dimension: i32,
        pack: horizon_shaders::Post,
        block_ids: Vec<i32>,
        label: String,
        started: std::time::Instant,
    ) {
        let device = self.device.clone();
        let queue = self.queue.clone();
        let adapter = self.adapter.clone();
        let format = self.output.frame.format;
        let atlas = self
            .pack_atlases
            .colour
            .as_ref()
            .map(|a| (a.view.clone(), a.size()));
        let input = self.pack_terrain_input();
        let sprite_rects = self
            .pack_atlases
            .colour
            .as_ref()
            .filter(|_| input != TerrainInput::Attributes)
            .map_or_else(Vec::new, |a| a.rects_table());
        let material_maps = self
            .pack_atlases
            .materials
            .as_ref()
            .map(|a| [a[0].view.clone(), a[1].view.clone()]);
        let lightmap = self.lightmap_view.clone();
        let gui_size = self
            .hud
            .atlas_texture
            .as_ref()
            .map_or([1, 1], |t| [t.width(), t.height()]);
        let celestial = self
            .hud
            .atlas_texture
            .as_ref()
            .map(|t| t.create_view(&Default::default()));
        let table = (self.flat.as_ref())
            .filter(|_| input == TerrainInput::Flat)
            .map(|f| f.draw_layout.clone());
        let terrain = self.pack_atlases.colour.is_some();
        let clouds = self.cloud_bindings.clone();
        let cancel = std::sync::Arc::new(std::sync::atomic::AtomicBool::new(false));
        let cancelled = cancel.clone();
        let build = move || {
            let world = pack_post::World {
                atlas,
                sprite_rects: &sprite_rects,
                material_maps,
                lightmap,
                gui_size,
                terrain: terrain.then(|| pack_post::Geometry {
                    buffers: input.buffers(),
                    table: table.as_ref(),
                    depth_write: true,
                    atlas: None,
                    material_maps: true,
                    ids: None,
                    cull: true,
                }),
                block_ids: &block_ids,
                celestial,
                clouds: Some(&clouds),
                weather: true,
                hand: true,
            };
            pack_post::PackPost::new(&device, &queue, &adapter, pack, format, world, &cancelled)
                .map(|p| p.with_attribute_ids(|| block_ids))
        };
        // A pack is not the game's code: a panic building it turns the pack off (#3525).
        // Video memory running out under it is neither's fault, whatever else failed after it:
        // nothing it built is kept (error scopes are each thread's own).
        let scoped = self.device.clone();
        let build = move || {
            let memory = scoped.push_error_scope(wgpu::ErrorFilter::OutOfMemory);
            let built = crate::crash::contain(build);
            match pollster::block_on(memory.pop()) {
                Some(_) => Ok(Err(pack_post::Refused::no_room())),
                None => built,
            }
        };
        self.retire_pack_loading();
        // wgpu validates each of the pack's modules again, and runs its backend, on this thread.
        #[cfg(feature = "test-support")]
        let fail = FAIL_CLASSIC_PACK_THREAD.with(|flag| flag.replace(false));
        #[cfg(not(feature = "test-support"))]
        let fail = false;
        let thread = if fail {
            Err(std::io::Error::other("injected shader pack thread failure"))
        } else {
            horizon_shaders::spawn_on_glsl_stack("Shader pack", build)
        };
        match thread {
            Ok(thread) => {
                // The last pack doesn't draw this dimension meanwhile.
                self.replace_pack_post(None);
                self.pack_loading = Some(PackLoading {
                    dimension,
                    thread,
                    label,
                    started,
                    _cancel: CancelOnDrop(cancel),
                });
            }
            Err(e) => {
                log::error!("shader pack {label}: no thread to build it on: {e}");
                // Off for this dimension, as a pack that fails, not tried again every frame.
                self.replace_pack_post(Some((dimension, None)));
            }
        }
    }
    /// The pack `load_shader_pack` builds, once its thread is done: it runs from now on, as
    /// `set_shader_pack` would run it. Its dimension, label, start and what `set_shader_pack`
    /// returns.
    #[allow(clippy::type_complexity)]
    pub fn poll_shader_pack(
        &mut self,
    ) -> Option<(
        i32,
        String,
        std::time::Instant,
        std::result::Result<Option<(Vec<String>, Vec<String>)>, pack_post::Refused>,
    )> {
        self.retired_pack_builds.reap_finished();
        if !self.pack_loading.as_ref()?.thread.is_finished() {
            return None;
        }
        let loading = self.pack_loading.take()?;
        let built = match loading.thread.join() {
            Ok(Ok(built)) => built,
            Ok(Err(panic)) => Err(pack_post::Refused {
                reason: format!("building it panicked: {panic}"),
                notes: Vec::new(),
            }),
            Err(_) => Err(pack_post::Refused {
                reason: "its thread panicked".into(),
                notes: Vec::new(),
            }),
        };
        let report = self.install_shader_pack(loading.dimension, built.map(Some));
        Some((loading.dimension, loading.label, loading.started, report))
    }
    /// Whether a shader pack (either `shaders/` or Horizon native) is still building in the
    /// background.
    pub fn shader_pack_loading(&self) -> bool {
        self.pack_loading.is_some() || self.native_pack_loader.is_loading()
    }
    /// Whether the classic shader pack has a running build.
    pub fn classic_shader_pack_loading(&self) -> bool {
        self.pack_loading.is_some()
    }
    /// Whether a Horizon native shader pack is still building in the background
    /// (`load_native_shader_pack`).
    pub fn native_pack_loading(&self) -> bool {
        self.native_pack_loader.is_loading()
    }
    /// Cancels any queued or in-flight background build of a Horizon native shader pack.
    pub fn cancel_native_shader_pack(&mut self) {
        self.native_pack_loader.cancel();
    }
    /// The finalized classic pack's material-map demand, even while no maps are loaded.
    pub fn shader_pack_material_maps(&self) -> bool {
        self.pack_post
            .as_ref()
            .and_then(|(_, post)| post.as_ref())
            .is_some_and(pack_post::PackPost::needs_material_maps)
    }
    /// The game won't give this renderer the pack whose world it holds (`world_held`): its
    /// load failed. Unless a pack of Horizon's runs, the world follows no pack again.
    pub fn release_world(&mut self) {
        if self.external.is_none() {
            self.world_held = false;
        }
    }
    /// Drops the running shader pack, of either kind.
    pub fn drop_shader_packs(&mut self) {
        self.unload_shader_pack();
        self.pack_atlases.release();
    }
    /// Moves any active classic pack build into `retired_pack_builds`, cancelling it without
    /// detaching its thread.
    fn retire_pack_loading(&mut self) {
        if let Some(loading) = self.pack_loading.take() {
            self.retired_pack_builds.retire(loading);
        }
    }
    /// Cancels and joins all active or retired shader pack build threads (classic and native)
    /// before tearing down the renderer's GPU queue, surface, and device.
    pub(super) fn join_pack_builds(&mut self) {
        self.retire_pack_loading();
        self.retired_pack_builds.join_all();
        self.native_pack_loader.shutdown();
    }
    /// Drops the running shader pack for its `shaders/` pack to be loaded again (its options or
    /// the tags its ids read changed). The block atlases stay: they are made from the game's
    /// sprites, not from the pack, and `pack_inputs` makes them again only where those changed.
    pub fn unload_shader_pack(&mut self) {
        self.world_held = false;
        self.retire_pack_loading();
        self.native_pack_loader.cancel();
        self.replace_pack_post(None);
        self.replace_executor(None);
        self.separate_ao = false;
    }
    /// Drops the running `shaders/` pack for the next frame to load it again with atlases made
    /// for the current options, without cancelling a Horizon pack's background build or its
    /// running pipeline (#23294).
    fn unload_classic_shader_pack(&mut self) {
        self.world_held = false;
        self.retire_pack_loading();
        self.pack_post = None;
        self.separate_ao = false;
    }
    /// Sets whether shader pack terrain inputs pass vertex alpha to `hz_Color.a` (`separateAo=true`).
    pub fn set_separate_ao(&mut self, separate_ao: bool) {
        if self.separate_ao != separate_ao {
            self.separate_ao = separate_ao;
            if let Some(atlas) = &mut self.pack_atlases.colour {
                atlas.separate_ao = separate_ao;
            }
        }
    }
    /// Lava's sprite layers (still and flowing), whose faces a pack's solid terrain draws.
    pub fn set_pack_lava_layers(&mut self, layers: Vec<u16>) {
        self.pack_lava_layers = layers;
    }
    /// Builds one of Horizon's own shader packs on a background worker thread while the
    /// currently running pack (if any) keeps drawing. A newer call supersedes and cancels any
    /// earlier in-flight build (latest-wins).
    ///
    /// `prepare` runs on the worker thread and produces the checked pack data plus caller metadata
    /// `M`, or `Err(problems)`. Poll with [`Self::poll_native_shader_pack`] or block
    /// deterministically with [`Self::wait_native_shader_pack`].
    pub fn load_native_shader_pack<C, M, F>(
        &mut self,
        context: C,
        prepare: F,
    ) -> std::result::Result<(), (C, String)>
    where
        C: Send + 'static,
        M: Send + 'static,
        F: FnOnce(
                &std::sync::atomic::AtomicBool,
            ) -> std::result::Result<(NativePackData, M), Vec<String>>
            + Send
            + 'static,
    {
        let device = self.device.clone();
        let queue = self.queue.clone();
        let adapter = self.adapter.clone();
        let native_pbr = self.native_pbr_maps();
        let owned = native_pack_async::OwnedTerrainShape {
            globals: self.terrain_layout.clone(),
            flat: self.flat.as_ref().map(|f| f.draw_layout.clone()),
            sprites: self.terrain_sprites,
            sprite_views: self.sprite_views.clone(),
            format: self.output.frame.format,
            linear: self.output.frame.linear_light,
            overlay: self.output.frame.overlay_format,
            msaa: self.msaa.built(),
            entities: self.entity_bindings.clone(),
            retained_entities: self.static_entity_pipeline.get_bind_group_layout(1),
            weather_groups: [
                self.weather.entity_layout.clone(),
                self.weather.time_layout.clone(),
            ],
            pbr: native_pbr,
            entity_maps: self.shared_material_maps.clone(),
            looks_layout: self.looks_layout.clone(),
            mesh: self
                .mesh_terrain
                .as_ref()
                .map(|m| m.mesh_shape(&self.device)),
        };
        let snapshot = self.native_build_snapshot();
        self.native_pack_loader
            .submit(context, move |cancel| {
                use std::sync::atomic::Ordering;
                if cancel.load(Ordering::Relaxed) {
                    return native_pack_async::WorkerOutcome::Cancelled;
                }
                let ((report, constants, sprite_tags, sprite_materials, lights), meta) =
                    match prepare(cancel) {
                        Ok(prepared) => prepared,
                        Err(_) if cancel.load(Ordering::Relaxed) => {
                            return native_pack_async::WorkerOutcome::Cancelled;
                        }
                        Err(problems) => {
                            return native_pack_async::WorkerOutcome::Refused(problems);
                        }
                    };
                if cancel.load(Ordering::Relaxed) {
                    return native_pack_async::WorkerOutcome::Cancelled;
                }
                let terrain_looks = match looks::wanted(&adapter, report.looks()) {
                    Ok(wanted) => wanted,
                    Err(why) => return native_pack_async::WorkerOutcome::Refused(vec![why]),
                };
                let looks_layout = terrain_looks.then(|| {
                    owned
                        .looks_layout
                        .clone()
                        .unwrap_or_else(|| looks::layout(&device))
                });
                let metadata = native_pack::Metadata::of(&report);
                let terrain =
                    owned.as_shape(&sprite_tags, &sprite_materials, looks_layout.as_ref());
                match native_pack::NativePack::new_cancellable(
                    &device, &queue, &terrain, report, &constants, lights, cancel,
                ) {
                    Ok((pack, labels)) => native_pack_async::WorkerOutcome::Ready {
                        built: Box::new(native_pack_async::BuiltNativePack {
                            pack,
                            labels,
                            metadata,
                            looks_layout,
                            snapshot,
                        }),
                        meta: Box::new(meta),
                    },
                    Err(native_pack::BuildError::Cancelled) => {
                        native_pack_async::WorkerOutcome::Cancelled
                    }
                    Err(native_pack::BuildError::Refused(why)) => {
                        native_pack_async::WorkerOutcome::Refused(vec![why])
                    }
                }
            })
            .map_err(|(context, e)| (context, format!("no thread to build shader pack on: {e}")))
    }
    fn native_build_snapshot(&self) -> native_pack_async::BuildSnapshot {
        native_pack_async::BuildSnapshot {
            format: self.output.frame.format,
            linear: self.output.frame.linear_light,
            sprite_views_generation: self.sprite_views_generation,
        }
    }
    /// Non-blocking poll for a finished background native shader pack build. Installs the pack
    /// into the renderer when ready.
    pub fn poll_native_shader_pack<C: 'static, M: 'static>(
        &mut self,
    ) -> Option<NativePackOutcome<C, M>> {
        let done = self.native_pack_loader.poll()?;
        Some(self.finish_native_shader_pack(done))
    }
    /// Waits for any in-flight background native shader pack build to finish and installs it.
    /// Returns `None` if no native pack build is in flight.
    pub fn wait_native_shader_pack<C: 'static, M: 'static>(
        &mut self,
    ) -> Option<NativePackOutcome<C, M>> {
        let done = self.native_pack_loader.wait()?;
        Some(self.finish_native_shader_pack(done))
    }
    fn finish_native_shader_pack<C: 'static, M: 'static>(
        &mut self,
        done: native_pack_async::CompletedJob,
    ) -> NativePackOutcome<C, M> {
        let context = *done
            .context
            .downcast::<C>()
            .expect("native shader pack context type");
        let outcome = match done.outcome {
            Ok(outcome) => outcome,
            Err(panic) => {
                return NativePackOutcome::Refused {
                    context,
                    problems: vec![format!("building it panicked: {panic}")],
                };
            }
        };
        match outcome {
            native_pack_async::WorkerOutcome::Cancelled => NativePackOutcome::Cancelled,
            native_pack_async::WorkerOutcome::Refused(problems) => {
                NativePackOutcome::Refused { context, problems }
            }
            native_pack_async::WorkerOutcome::Ready { built, meta } => {
                let meta = *meta
                    .downcast::<M>()
                    .expect("native shader pack metadata type");
                if built.snapshot != self.native_build_snapshot() {
                    return NativePackOutcome::Stale;
                }
                self.world_held = false;
                if self.output.frame.format != LINEAR_FRAME
                    && !std::mem::replace(&mut self.frame_kept_logged, true)
                {
                    log::info!(
                        "Horizon renderer: the {:?} frame stays until the renderer is made again; a shader pack picked or dropped since runs on it",
                        self.output.frame.format
                    );
                }
                if let Some(layout) = built.looks_layout {
                    self.looks_layout.get_or_insert(layout);
                }
                if let Some(refused) = self.replace_executor(Some(Box::new(built.pack))) {
                    return NativePackOutcome::Refused {
                        context,
                        problems: vec![refused],
                    };
                }
                self.pack_metadata = Some(built.metadata);
                self.replace_pack_post(None);
                self.pack_atlases.release();
                NativePackOutcome::Installed {
                    context,
                    labels: built.labels,
                    meta,
                }
            }
        }
    }
    /// Runs the sky, material and post stages of one of Horizon's own shader packs from now
    /// on (`None`: no pack), with its options' values; replaces a `shaders/` pack. Returns the
    /// stages' labels; on an error the pack that ran keeps running.
    pub fn set_native_shader_pack(
        &mut self,
        pack: Option<NativePackData>,
    ) -> std::result::Result<Vec<String>, String> {
        self.native_pack_loader.cancel();
        self.world_held = false;
        let linear = pack.is_some();
        if (linear || self.output.frame.format == LINEAR_FRAME)
            && linear != (self.output.frame.format == LINEAR_FRAME)
            && !std::mem::replace(&mut self.frame_kept_logged, true)
        {
            log::info!(
                "Horizon renderer: the {:?} frame stays until the renderer is made again; a shader pack picked or dropped since runs on it",
                self.output.frame.format
            );
        }
        let Some((report, constants, sprite_tags, sprite_materials, lights)) = pack else {
            self.replace_executor(None);
            return Ok(Vec::new());
        };
        let terrain_looks = looks::wanted(&self.adapter, report.looks())?;
        if terrain_looks && self.looks_layout.is_none() {
            self.looks_layout = Some(looks::layout(&self.device));
        }
        let native_pbr = self.native_pbr_maps();
        let mesh_shape = self
            .mesh_terrain
            .as_ref()
            .map(|m| m.mesh_shape(&self.device));
        let terrain = native_material::TerrainShape {
            globals: &self.terrain_layout,
            flat: self.flat.as_ref().map(|f| &f.draw_layout),
            sprites: self.terrain_sprites,
            sprite_views: &self.sprite_views,
            format: self.output.frame.format,
            linear: self.output.frame.linear_light,
            overlay: self.output.frame.overlay_format,
            msaa: self.msaa.built(),
            sprite_tags: &sprite_tags,
            sprite_materials: &sprite_materials,
            entities: &self.entity_bindings,
            retained_entities: &self.static_entity_pipeline.get_bind_group_layout(1),
            weather_groups: [&self.weather.entity_layout, &self.weather.time_layout],
            pbr: native_pbr.as_ref(),
            entity_maps: self.shared_material_maps.each_ref().map(Option::as_ref),
            looks: self.looks_layout.as_ref().filter(|_| terrain_looks),
            mesh: mesh_shape.as_ref(),
        };
        let metadata = native_pack::Metadata::of(&report);
        let (pack, labels) = native_pack::NativePack::new(
            &self.device,
            &self.queue,
            &terrain,
            report,
            &constants,
            lights,
        )?;
        if let Some(refused) = self.replace_executor(Some(Box::new(pack))) {
            return Err(refused);
        }
        self.pack_metadata = Some(metadata);
        self.replace_pack_post(None);
        self.pack_atlases.release();
        Ok(labels)
    }

    fn pack_terrain_input(&self) -> TerrainInput {
        if self.pack_terrain_flat {
            TerrainInput::Flat
        } else if self.pack_terrain_storage {
            TerrainInput::Section
        } else {
            TerrainInput::Attributes
        }
    }

    /// Translate against the geometry the renderer can actually bind. A pack that
    /// fills the vertex storage budget with its own buffers needs attribute inputs.
    pub fn translate_pack(
        &mut self,
        pack: &horizon_shaders::Pack,
        folder: &str,
        properties: &horizon_shaders::Properties,
        macros: &horizon_shaders::Macros,
    ) -> std::result::Result<horizon_shaders::Post, pack_post::Refused> {
        let translate =
            |inputs: &_| horizon_shaders::load_post(pack, folder, properties, macros, inputs);
        let post = translate(&self.pack_inputs()?);
        if self.pack_terrain_input() == TerrainInput::Section
            && self
                .device
                .features()
                .contains(wgpu::Features::VERTEX_WRITABLE_STORAGE)
            && !TerrainInput::fits(
                &post,
                self.device.limits().max_storage_buffers_per_shader_stage,
            )
        {
            drop(post);
            self.pack_terrain_storage = false;
            let terrain = self
                .pack_atlases
                .colour
                .as_ref()
                .map(|atlas| atlas.terrain_inputs(TerrainInput::Attributes));
            return Ok(translate(&self.pack_program_inputs(terrain)));
        }
        Ok(post)
    }

    /// What a shader pack's gbuffers programs read from Horizon's geometry: the sky's, and
    /// terrain's in the pack's block atlas (made here when missing; none when it does not fit).
    /// Refused where video memory has no room for the atlas: none is kept then.
    /// Use `translate_pack` to also account for the pack's own storage bindings.
    pub fn pack_inputs(
        &mut self,
    ) -> std::result::Result<horizon_shaders::GameInputs, pack_post::Refused> {
        let terrain = self.pack_terrain_inputs()?;
        Ok(self.pack_program_inputs(terrain))
    }

    fn pack_program_inputs(
        &self,
        terrain: Option<horizon_shaders::GbuffersInputs>,
    ) -> horizon_shaders::GameInputs {
        // A geometry stage reads flat draws' vertices itself, through their index buffer.
        let terrain_geometry = terrain
            .as_ref()
            .filter(|_| self.pack_terrain_flat)
            .cloned()
            .map(|mut inputs| {
                inputs.declarations.push_str(
                    "layout(set = 5, binding = 0) readonly buffer HzIndices { uint hz_indices[]; };\n",
                );
                horizon_shaders::GeometryInputs {
                    inputs,
                    // Flat terrain inputs pull their own vertex (`PULL_FLAT`, `gl_VertexIndex` → `hz_vertex_index`).
                    pull: String::new(),
                    index: "hz_indices[@]".to_owned(),
                }
            });
        horizon_shaders::GameInputs {
            split_terrain_parts: tiled_solid_gpu(&self.info),
            terrain_geometry,
            entity_geometry: Some(pack_entities::geometry_inputs()),
            sky: Some(pack_sky::inputs()),
            celestial: Some(pack_sky::celestial_inputs()),
            entities: Some(pack_entities::inputs()),
            clouds: Some(pack_entities::cloud_inputs()),
            weather: Some(pack_weather::inputs()),
            lines: Some(pack_lines::inputs()),
            hand: Some(pack_hand::inputs()),
            ..pack_atlas::game_terrain(terrain, &self.pack_lava_layers, true)
        }
    }

    fn pack_terrain_inputs(
        &mut self,
    ) -> std::result::Result<Option<horizon_shaders::GbuffersInputs>, pack_post::Refused> {
        let flat = self.flat.is_some() && self.flat_on;
        // Vanilla's padding counts the anisotropy bit only with anisotropic filtering.
        let anisotropy_bit = pack_anisotropy_bit(self.texture_filtering, self.max_anisotropy);
        let sprites = pack_atlas::Sprites {
            arrays: &self.sprite_textures,
            split: self.sprite_split,
            native: &self.sprite_native,
            maps: self.pbr_maps.as_deref(),
            flat,
            mip_option: self.mipmap_option,
            anisotropy_bit,
        };
        // The queue first waits for the frame on the submit thread, so the device can be
        // waited for.
        let queue: &wgpu::Queue = &self.queue;
        if !self.pack_atlases.ready(&self.device, queue, &sprites) {
            return Err(pack_post::Refused::no_room());
        }
        self.pack_terrain_flat = flat;
        self.pack_terrain_storage = flat || TerrainInput::can_pull(&self.adapter, &self.device);
        let input = self.pack_terrain_input();
        let separate_ao = self.separate_ao;
        Ok(self.pack_atlases.colour.as_mut().map(|atlas| {
            atlas.separate_ao = separate_ao;
            atlas.terrain_inputs(input)
        }))
    }
    /// The macros this renderer gives shader packs: the GL extensions this device has
    /// (subgroups, when it has them), and the vendor, renderer and mipmap levels
    /// (`Macros::define_renderer`).
    pub fn define_pack_macros(&self, macros: &mut horizon_shaders::Macros) {
        macros.define_renderer(self.mipmaps);
        if self.device.features().contains(wgpu::Features::SUBGROUP) {
            for ext in [
                "basic",
                "vote",
                "arithmetic",
                "ballot",
                "shuffle",
                "shuffle_relative",
            ] {
                macros.define(format!("MC_GL_KHR_shader_subgroup_{ext}"), "");
            }
        }
    }

    /// The running `shaders/` pack has found no room in video memory for what it draws into for
    /// too many frames in a row (`PackPost::out_of_room`): the game turns it off
    /// (`set_shader_pack` without a pack), which frees what it holds, before the frames given
    /// up end the game (`frame_given_up`).
    pub fn shader_pack_out_of_room(&self) -> bool {
        matches!(&self.pack_post, Some((_, Some(post))) if post.out_of_room())
    }
    /// The dimension the shader pack was last set for.
    pub fn shader_pack_dimension(&self) -> Option<i32> {
        let loading = self.pack_loading.as_ref().map(|l| l.dimension);
        loading.or_else(|| self.pack_post.as_ref().map(|p| p.0))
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
                            depth_stencil_attachment: None,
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
    #[horizon_mod_api_macros::replaceable]
    pub fn render(&mut self, frame: &Frame) -> Result<bool> {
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
        if !matches!(rendered, Ok(true)) && !frame.hud.patches.is_empty() {
            let section_copies = self.section_copies.take();
            let has_section_copies = section_copies.is_some();
            let mut encoder = section_copies.unwrap_or_else(|| {
                self.device
                    .create_command_encoder(&wgpu::CommandEncoderDescriptor {
                        label: Some("Horizon atlas patches"),
                    })
            });
            self.hud
                .upload_patches(&mut self.uploads, &mut encoder, &frame.hud.patches);
            self.uploads.finish(&encoder);
            if has_section_copies {
                self.section_copy_bytes = 0;
                self.section_uploads.finish(&encoder);
            }
            self.queue.submit([encoder.finish()]);
        } else if let Some(copies) = self.take_section_copies() {
            self.queue.submit([copies]);
        }
        // A scaled screenshot's frame never reached the window.
        rendered.map(|drawn| drawn && scaled.is_none())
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
        self.hud.zoom = 1.0;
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
        let landing = Instant::now();
        self.land_frame();
        // Waiting for the previous frame (offscreen: at most two on the GPU), not work.
        let landed = landing.elapsed();
        self.queue.take_waited();
        // The last frame, landed now, given up on the submit thread or not (#13624).
        if self.queue.copies_lost() {
            panic!(
                "Horizon renderer: video memory is full: the section copies could not be                  submitted, and their terrain cannot be drawn again (#13624)"
            );
        }
        let lost_there = self.queue.take_lost();
        if std::mem::take(&mut self.handed_off) && !lost_there {
            self.given_up = 0;
        }
        if lost_there {
            self.upload_handed_patches();
            self.frame_lost = true;
            self.frame_given_up();
        }
        if std::mem::take(&mut self.frame_lost) {
            self.upload_again();
        }
        // A GUI-only interval interrupts world history even if the surface refuses its frame.
        if frame.gui_only && !self.gui_only {
            self.world_post.reset_temporal_sequence();
            self.reset_shader_pack_history();
        }
        self.gui_only = frame.gui_only;
        // World frames alone follow the shader pack: the game loads the picked one
        // before it draws one. Title frames draw no terrain and keep the layout
        // through a pack dropped (Shader Options) or not loaded yet (`Renderer::new`),
        // so the next world's sections, which the level loading screen uploads, stay.
        if !frame.title && !frame.gui_only {
            self.follow_terrain_looks();
            self.follow_translucent_layout();
            self.follow_packed_layout();
        }
        let released = self.arena.trim();
        self.graveyard.add(released);
        let left = self.compact_arena();
        if let Some(arena) = &mut self.translucent_arena {
            self.graveyard.add(arena.trim());
        }
        self.graveyard.add(self.sorted_indices.trim());
        arena::free_later(self.graveyard.advance());
        self.shrink_translucent(left);
        if let Some(flat) = &mut self.flat {
            let translucent = self.translucent_arena.as_ref();
            flat.trim(|key| match key.checked_sub(flat::TRANSLUCENT_KEYS) {
                Some(page) => translucent.is_some_and(|a| a.has_page(page)),
                None => self.arena.has_page(key),
            });
        }
        if let Some(vis) = &mut self.visbuf {
            vis.trim(|page| self.arena.has_page(page));
        }
        if let Some(mesh_terrain) = &mut self.mesh_terrain {
            mesh_terrain.store.trim(|page| self.arena.has_page(page));
        }
        if self.suspended {
            return self.refuse(NotDrawn::Suspended);
        }
        // A window frame without the room for a target it draws into is skipped before it takes
        // a swapchain image, and tried again on the next (#13624). A scaled screenshot's frame
        // is under its own scopes (`checks`), which take it again at half the size.
        if checks.is_none() {
            frame_targets::begin_frame();
            if self.depth.is_none() && !self.remake_depth() {
                // The over-pack depth is window-sized too: let go of it before trying again.
                if let Some(primitives) = &mut self.pack_primitives {
                    primitives.release();
                }
                self.frame_given_up();
                return self.refuse(NotDrawn::NoRoom);
            }
            let size = [self.config.width, self.config.height];
            if let Some(hdr) = &mut self.hdr
                && !hdr.ready(&self.device, size)
            {
                self.frame_given_up();
                return self.refuse(NotDrawn::NoRoom);
            }
            // Without HDR, the texture a float frame or a screenshot of a swapchain that can't
            // be copied from is drawn into, for the image the swapchain was configured to give.
            let image = match &self.offscreen {
                _ if self.surface.is_some() => Some(readback::Image {
                    size: wgpu::Extent3d {
                        width: self.config.width,
                        height: self.config.height,
                        depth_or_array_layers: 1,
                    },
                    format: self.config.format,
                    usage: self.config.usage,
                }),
                Some(offscreen) => Some(readback::Image {
                    size: offscreen.size(),
                    format: offscreen.format(),
                    usage: offscreen.usage(),
                }),
                None => None,
            };
            let (format, screenshot) = (self.output.frame.format, self.screenshot.is_some());
            if self.hdr.is_none()
                && let Some(image) = image
                && !self.readback.ready(&self.device, image, format, screenshot)
            {
                self.frame_given_up();
                return self.refuse(NotDrawn::NoRoom);
            }
        }
        let started = Instant::now();
        if self.first_frame == FirstFrame::Acquire {
            // Once: a minimized window acquires nothing for a while.
            startup_step(format_args!("acquiring the first frame"));
            self.first_frame = FirstFrame::Submit;
        }
        if self.surface_unconfigured
            && let Some(surface) = &self.surface
        {
            // Acquiring from it would panic: configure it again, or skip the
            // frame. A lost device never configures it.
            if self.device_lost.load(std::sync::atomic::Ordering::Relaxed) {
                return Err("the graphics device was lost".into());
            }
            self.frame_gen.stop_to_configure();
            if Self::configure(
                &self.device,
                surface,
                &self.surface_config(),
                self.hdr.as_ref(),
                window_on_wayland(&self.window),
                &self.device_lost,
            )
            .is_err()
            {
                return self.refuse(NotDrawn::Unconfigured);
            }
            self.surface_unconfigured = false;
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
            && self.frame_gen.on
            && self.frame_gen.supported
            && !(self.frame_gen.paused || self.frame_gen.refused || self.frame_gen.no_room)
            // Without HDR, the frame is the surface's format, except a native pack's float
            // frame, which draws through a readback stand-in.
            && (self.hdr.as_ref()).map_or(
                self.executor.is_some()
                    || self.output.frame.format == self.config.format.remove_srgb_suffix(),
                hdr::Hdr::layered,
            )
            && !frame.title
            && frame.menu_blur.is_none()
            && self.pack_post.as_ref().is_none_or(|p| p.1.is_none())
            && (self.executor.is_none() || frame_gen::native_pack_allowed())
            && (self.surface.is_none()
                || self.config.usage.contains(wgpu::TextureUsages::COPY_DST));
        // Why frame generation stayed off while the player asked for it, once per
        // condition change: a wrong-looking refusal is otherwise invisible.
        if !fg && self.frame_gen.on && self.frame_export.is_none() && !frame.title {
            let reason = if !self.frame_gen.supported {
                Some("this GPU/backend does not support frame generation compute")
            } else if self.frame_gen.paused || self.frame_gen.refused || self.frame_gen.no_room {
                None // Its own state; it said so when it changed.
            } else if self.hdr.as_ref().is_some_and(|h| !h.layered()) {
                Some("HDR output without the HUD's layer")
            } else if self.hdr.is_none()
                && self.executor.is_none()
                && self.output.frame.format != self.config.format.remove_srgb_suffix()
            {
                Some("the float frame HDR was started with")
            } else if frame.menu_blur.is_some() {
                None // Transient: the pause menu's blur.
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
        // for them (#13624) frame generation is off until the surface is configured again.
        let fg_frames = if fg {
            let config = self.surface_config();
            // The world target takes the frame's format: a pack's output pass draws
            // its composed picture onto it directly, and the engine's resolve does
            // the same without a pack.
            let format = self.output.frame.format;
            let (device, frame_gen) = (&self.device, &mut self.frame_gen);
            let made = frame_targets::made(device, frame_targets::Kind::FrameGeneration, || {
                let frames = frame_gen.frames(
                    device,
                    &self.queue,
                    self.surface.as_ref(),
                    self.offscreen.as_ref(),
                    &self.window,
                    &config,
                );
                if frames.is_some() {
                    frame_gen.world(device, &config, format);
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
        // The present thread failed: this frame acquires as without frame generation.
        let fg = fg_frames.is_some();
        let mut fg_made = false;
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
        let target_texture = match (&surface_frame, &mut self.hdr) {
            (_, Some(hdr)) => hdr.frame(&self.device, size),
            _ if let Some((real, _)) = &fg_frames => self
                .readback
                .target(&self.device, real, self.output.frame.format, false)
                .unwrap_or_else(|| real.clone()),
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
                0,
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
                0.0,
                0.0,
                // HDR output is on.
                if self.hdr.is_some() { 1.0 } else { 0.0 },
                f32::from(u8::from(hdr_gain)),
            ],
            hdr_settings,
            view_origin: [0.0; 4],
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
        let pack_terrain = !frame.title
            && self
                .pack_post
                .as_ref()
                .and_then(|p| p.1.as_ref())
                .is_some_and(|p| p.has_terrain());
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
        let mut gpu_frame = self.gpu_culling.is_some()
            && self.mesh_terrain.is_none()
            && frame.world_warp.is_none()
            && !msaa_on
            && !frame.title
            && !pack_terrain
            && shadow_view.is_none()
            && mirror_plane.is_none()
            && !displaced
            && !gpu_culling::looks_lose_base_vertex(&self.info, self.terrain_looks);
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
                    "Horizon renderer: GPU culling off until the next start: its buffers do not fit in video memory"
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
        crate::spans::time("visibility", || {
            // The ordinary CPU walk can carry its candidates between frames. A mirror,
            // world warp, far terrain or a marked-only GPU walk needs its own tests.
            if !gpu_frame
                && !frame.title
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
            visible_lods.sort_unstable_by_key(|v| (v.distance, v.key));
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
            shadow_lods.extend(
                self.lods
                    .iter()
                    .filter_map(|(&key, tile)| tile.shadow_caster(key, camera, &light, now)),
            );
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
                .is_some_and(|p| p.has_terrain() || p.has_shadow());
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
                        if let Some(tile) = self.lods.get(&v.key) {
                            for &layer in &*tile.drawn().animated_layers {
                                let layer = layer as usize;
                                self.active_animated_layers[layer / u64::BITS as usize] |=
                                    1_u64 << (layer % u64::BITS as usize);
                            }
                            for &layer in &*tile.mesh.animated_layers {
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
        let (sections, retiring) = (&self.sections, &self.lod_retiring);
        laps.lap("r_cameras");
        // `LevelRenderer.extractSectionDrawGroups`: each section's `getVisibility`. Once
        // nothing is fading (the usual frame), every section is whole without a lookup.
        let fading_in = self.sections_fading_in(fade_ms, now);
        let fading_over_lods = self.sections_fading_over_lods(now);
        let fade_code = move |section: &SectionGpu, key: &SectionKey| {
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
        if !fading_in && !fading_over_lods {
            for v in &visible {
                self.origins.push(section_instance(v.origin, 0, 1.0));
            }
            for v in &visible_lods {
                self.origins.push(lod::instance(v.origin, v.fade));
            }
            for v in &shadow_lods {
                self.origins.push(lod::instance(v.origin, v.fade));
            }
            for v in &shadow_visible {
                self.origins.push(section_instance(v.origin, 0, 1.0));
            }
            for v in self.world_views.sections.sections() {
                self.origins.push(section_instance(v.origin, 0, 1.0));
            }
        } else {
            for v in &visible {
                let section = sections.get(v.slot);
                let code = fade_code(section, &v.key);
                self.origins
                    .push(section_instance(v.origin, code, visibility(section)));
            }
            for v in &visible_lods {
                self.origins.push(lod::instance(v.origin, v.fade));
            }
            for v in &shadow_lods {
                self.origins.push(lod::instance(v.origin, v.fade));
            }
            for v in &shadow_visible {
                self.origins.push(section_instance(
                    v.origin,
                    0,
                    visibility(sections.get(v.slot)),
                ));
            }
            for v in self.world_views.sections.sections() {
                let section = sections.get(v.slot);
                let code = fade_code(section, &v.key);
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
            let mut sections = visible.iter().filter(|_| !frame.title).filter_map(|v| {
                let s = self.sections.get(v.slot);
                (s.solid > 0).then(|| external::Near {
                    buffer: self.arena.buffer(s.page),
                    looks: self.arena.looks(s.page),
                    base: s.solid_base(),
                    quads: s.solid,
                    origin: v.origin,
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
            .and_then(|cull| cull.begin(&self.device).then_some(cull));
        self.phase2_draws.clear();
        self.phase2_pages.clear();
        self.solid_runs.clear();
        self.phase2_runs.clear();
        // On Apple's tiled GPUs, phase 1 goes the opaque quads of every list,
        // then the cutout ones (`Part`), each solid pass drawing its own:
        // `[..opaque_draws]`, then the rest; phase 2 likewise. A fading list's
        // quads all draw in the cutout pass. A split shader pack's two programs get the
        // same two groups on any GPU, each quad by its part alone, fading or not, and a
        // distant tile's quads in both (`solid_parts`).
        let split_solid = tiled_solid_gpu(&self.info) && !msaa_on;
        let parts_split = split_solid || pack_split;
        // The pack's two lists end at phase 1 (`TerrainList::SolidOpaque`): its terrain is
        // never occlusion culled.
        debug_assert!(
            !(pack_split && cull.is_some()),
            "a pack's terrain has no phase 2"
        );
        let parts = |fading: bool| solid_parts(parts_split, pack_split, fading, false);
        let (mut opaque_draws, mut phase2_opaque) = (0, 0);
        debug_assert!(
            !(split_solid && gpu_frame),
            "GPU culling is never offered on Metal"
        );
        // In a GPU frame the GPU draws the solid quads of the whole sections within the
        // render distance that have records (`SectionGpu::gpu_draws_solid`), and the walk
        // listed those among them with translucent quads. Here stay those fading in or out
        // (`gpu_fading`), those without a record and those past the distance (far terrain's
        // cutout, and columns leaving).
        let from = resident::camera_column(camera);
        // Listed sections whose solid quads the pass draws: it counts them among the
        // sections it kept.
        let mut gpu_solid = 0;
        if !mesh_frame {
            for (i, v) in visible.iter().enumerate() {
                let s = self.sections.get(v.slot);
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
                let parts = parts(fade_code(s, &v.key) != 0);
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
            let tile = &self.lods[&v.key];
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
        let mut any_opaque_translucent = false;
        let mut oit_first_page: Option<(u32, Option<u32>)> = None;
        let mut oit_multi_page = false;
        let count = visible.len() + visible_lods.len();
        let budget = (count / 8).max(15).min(count);
        self.translucency_cursor %= count.max(1);
        for (i, v) in visible.iter().enumerate().rev() {
            let s = self.sections.get_mut(v.slot);
            if let Some((index_page, index_start)) = s.sorted_indices {
                any_opaque_translucent |= s.has_opaque_translucent;
                let (page, first) = s.translucent_at;
                if oit_unsorted && s.translucent <= self.index_quads {
                    // The cached order goes stale while sorting is skipped:
                    // forget it so the first classic frame after OIT resorts
                    // instead of reusing the pre-OIT order.
                    s.sort.forget();
                    let pages = (page, Some(UNSORTED_TRANSLUCENT_INDEX));
                    if let Some(first_pages) = oit_first_page {
                        oit_multi_page |= pages != first_pages;
                    } else {
                        oit_first_page = Some(pages);
                    }
                    self.translucent_draws.push((
                        v.distance,
                        i,
                        [s.translucent * 6, 1, 0, first as u32, i as u32],
                        pages,
                    ));
                    continue;
                }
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
                    [
                        s.translucent * 6,
                        1,
                        index_start as u32,
                        first as u32,
                        i as u32,
                    ],
                    pages,
                ));
            }
        }
        // Sections went back to front (`visible` is sorted by distance, then
        // key): tiles' water only needs sorting in when there is some.
        let section_translucent = self.translucent_draws.len();
        for (i, v) in visible_lods.iter().enumerate() {
            let instance = visible.len() + i;
            let tile = self.lods.get_mut(&v.key).expect("visible resident tile");
            let s = tile.drawn_mut();
            if let Some((index_page, index_start)) = s.sorted_indices {
                any_opaque_translucent |= s.has_opaque_translucent;
                let (page, first) = s.translucent_at;
                if oit_unsorted && s.translucent <= self.index_quads {
                    // As for sections above: the cached order goes stale
                    // while sorting is skipped under OIT.
                    s.sort.forget();
                    let pages = (page, Some(UNSORTED_TRANSLUCENT_INDEX));
                    if let Some(first_pages) = oit_first_page {
                        oit_multi_page |= pages != first_pages;
                    } else {
                        oit_first_page = Some(pages);
                    }
                    self.translucent_draws.push((
                        v.distance,
                        instance,
                        [s.translucent * 6, 1, 0, first as u32, instance as u32],
                        pages,
                    ));
                    continue;
                }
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
                        first as u32,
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
            let tier = |instance: usize| match instance.checked_sub(visible.len()) {
                None => 0,
                Some(tile) if visible_lods[tile].old => 2,
                Some(_) => 1,
            };
            self.translucent_draws
                .sort_unstable_by_key(|&(distance, instance, ..)| {
                    (
                        tier(instance),
                        std::cmp::Reverse(distance),
                        std::cmp::Reverse(instance),
                    )
                });
        }
        for &(_, _, draw, pages) in &self.translucent_draws {
            self.draws.push(draw);
            self.draw_pages.push(pages);
        }
        self.translucency_cursor += budget;
        let translucent_draws = self.draws.len() as u32 - solid_draws;
        let section_draws = self.draws.len();
        // The shadow camera's sections after the camera's: quads that can face the light (all of
        // them for `every_face`), then translucent ones (in their last sorted order; depth
        // decides there).
        let shadow_first = self.draws.len() as u32;
        let mut shadow_translucent = std::mem::take(&mut self.shadow_translucent_scratch);
        shadow_translucent.clear();
        self.shadow_runs.clear();
        if let Some(view) = &shadow_view {
            let base = shadow_base;
            // How far below the nearest section to the light (squared, as bits, as `PageRuns`
            // takes distances): each band's draws go by page, a call per page and band.
            let height = |v: &resident::Visible| glam::Vec3::from(v.origin).dot(view.light);
            let top = shadow_visible.first().map_or(0.0, height);
            for (k, v) in shadow_visible.iter().enumerate() {
                let s = self.sections.get(v.slot);
                let instance = (base + k) as u32;
                let depth = f64::from(top - height(v)).max(0.0);
                let distance = (depth * depth).to_bits();
                let before = self.draws.len();
                shadow_runs(&s.sides, view, v.origin, |first, quads| {
                    let start = s.solid_base() + first * 4;
                    self.draws.push([quads * 6, 1, 0, start, instance]);
                    self.draw_pages.push((s.page, None));
                });
                let len = self.draws.len() - before;
                self.shadow_runs.push(distance, s.page, before, len, [0; 3]);
                if let Some((index_page, index_start)) = s.sorted_indices {
                    let (page, start) = s.translucent_at;
                    shadow_translucent.push((
                        distance,
                        [
                            s.translucent * 6,
                            1,
                            index_start as u32,
                            start as u32,
                            instance,
                        ],
                        (page, Some(index_page)),
                    ));
                }
            }
            for (j, v) in shadow_lods.iter().enumerate() {
                let s = self.lods[&v.key].drawn();
                let instance = (shadow_lod_base + j) as u32;
                let height = glam::Vec3::from(v.origin).dot(view.light);
                let depth = f64::from(top - height).max(0.0);
                let distance = (depth * depth).to_bits();
                let before = self.draws.len();
                shadow_runs(&s.sides, view, v.origin, |first, quads| {
                    let start = s.solid_base() + first * 4;
                    self.draws.push([quads * 6, 1, 0, start, instance]);
                    self.draw_pages.push((s.page, None));
                });
                let len = self.draws.len() - before;
                self.shadow_runs.push(distance, s.page, before, len, [0; 3]);
            }
        }
        let shadow_solid = self.draws.len() as u32 - shadow_first;
        self.shadow_runs
            .regroup(&mut self.draws, &mut self.draw_pages, shadow_first as usize);
        self.shadow_runs.clear();
        for (distance, draw, pages) in shadow_translucent.drain(..) {
            self.shadow_runs
                .push(distance, pages.0, self.draws.len(), 1, [0; 3]);
            self.draws.push(draw);
            self.draw_pages.push(pages);
        }
        self.shadow_translucent_scratch = shadow_translucent;
        self.shadow_runs.regroup(
            &mut self.draws,
            &mut self.draw_pages,
            (shadow_first + shadow_solid) as usize,
        );
        let shadow_translucent = self.draws.len() as u32 - shadow_first - shadow_solid;
        // Each world view's draws after them (`view_sections`).
        let (lists, draws) = (&mut self.world_views.sections, &mut self.draws);
        lists.push_draws(&self.sections, draws, &mut self.draw_pages, viewed as u32);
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
        // the real one alone (no HDR output, no frame generation): else the hand stays Horizon's.
        let stage_hand = frame.hand.len() >= 4
            && !pack_draws_hand
            && fg_frames.is_none()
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
        self.entity_batch.append_shadow_only(frame.shadow_only);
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
        let native_clouds = self.executor.is_none_or(|c| !c.hides_clouds) && !mod_clouds;
        let (cloud_quads, cloud_offset, cloud_alpha) = if let Some(input) =
            frame.clouds.as_ref().filter(|_| native_clouds)
        {
            let (rebuilt, uniform) =
                crate::spans::time("clouds", || self.cloud_mesh.prepare(input));
            let vertices = self.cloud_mesh.vertices.len() as u64;
            if rebuilt && vertices > 0 {
                if vertices > self.cloud_capacity {
                    let capacity = vertices.next_power_of_two();
                    let size = capacity * std::mem::size_of::<Vertex>() as u64;
                    let usage = wgpu::BufferUsages::VERTEX | wgpu::BufferUsages::COPY_DST;
                    let made = frame_targets::buffer(&self.device, "Cloud vertices", size, usage);
                    let Some(buffer) = made else {
                        // The mesh is uploaded again once there is room.
                        self.cloud_mesh.forget();
                        return self.abandon_frame(frame_targets::Abandoned::grown(
                            encoder,
                            copies,
                            surface_frame,
                            fg_frames,
                            backstop,
                        ));
                    };
                    self.cloud_capacity = capacity;
                    self.cloud_buffer = buffer;
                }
                let tile_indices = self.cloud_mesh.tile_indices.len() as u64;
                if tile_indices > self.cloud_index_capacity {
                    let capacity = tile_indices.next_power_of_two();
                    let size = capacity * std::mem::size_of::<u32>() as u64;
                    let usage = wgpu::BufferUsages::INDEX | wgpu::BufferUsages::COPY_DST;
                    let made =
                        frame_targets::buffer(&self.device, "Cloud tile indices", size, usage);
                    let Some(buffer) = made else {
                        self.cloud_mesh.forget();
                        return self.abandon_frame(frame_targets::Abandoned::grown(
                            encoder,
                            copies,
                            surface_frame,
                            fg_frames,
                            backstop,
                        ));
                    };
                    self.cloud_index_capacity = capacity;
                    self.cloud_index_buffer = buffer;
                }
                self.uploads.buffer(
                    &mut encoder,
                    &self.cloud_buffer,
                    0,
                    bytemuck::cast_slice(&self.cloud_mesh.vertices),
                );
                self.uploads.buffer(
                    &mut encoder,
                    &self.cloud_index_buffer,
                    0,
                    bytemuck::cast_slice(&self.cloud_mesh.tile_indices),
                );
            }
            self.uploads.buffer(
                &mut encoder,
                &self.cloud_uniform,
                0,
                bytemuck::bytes_of(&uniform),
            );
            ((vertices / 4) as u32, uniform.offset(), uniform.alpha())
        } else {
            (0, [0.0; 3], 0.0)
        };
        // Cull the 16 angular cloud sectors against the camera frustum on the
        // stack (zero heap allocation, coalescing into 1–2 draw calls per pass).
        let mut cloud_range_buf: [std::ops::Range<u32>; 16] = std::array::from_fn(|_| 0..0);
        let mut cloud_range_count = 0usize;
        if cloud_quads > 0 {
            let top_y = self.cloud_mesh.tile_top();
            let [ox, oy, oz] = cloud_offset;
            let pad = Vec3::splat(0.5);
            for tile in self.cloud_mesh.tiles() {
                let min = Vec3::new(ox + tile.min_x, oy, oz + tile.min_z) - pad;
                let max = Vec3::new(ox + tile.max_x, oy + top_y, oz + tile.max_z) + pad;
                if view.intersects(min, max) {
                    let start = tile.first_index;
                    let end = start + tile.index_count;
                    if cloud_range_count > 0 && cloud_range_buf[cloud_range_count - 1].end == start
                    {
                        cloud_range_buf[cloud_range_count - 1].end = end;
                    } else if cloud_range_count < cloud_range_buf.len() {
                        cloud_range_buf[cloud_range_count] = start..end;
                        cloud_range_count += 1;
                    }
                }
            }
        }
        let cloud_ranges = &cloud_range_buf[..cloud_range_count];
        let clouds_in_view = !cloud_ranges.is_empty();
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
        let made_hand_vertex = (posed as usize + self.entity_batch.combined.len()) as i32;
        if fg {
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
        let hand_quads = (frame.hand.len() / 4) as u32;
        let additive_quads = (frame.additive.len() / 4) as u32 - self.entity_batch.moved_additive;
        let see_through_quads = (frame.see_through.len() / 4) as u32;
        let see_through_after_pack = see_through_quads > 0 && pack_redraws_world;
        let shadow_only_quads = (frame.shadow_only.len() / 4) as u32;
        // Glowing entities' silhouettes posed on the GPU go last, past every
        // material (the outline pass draws them from there).
        let outline_base = posed + self.entity_batch.combined.len() as u32;
        let outlined = skin.map_or(0, |s| s.outline_vertices);
        let entity_vertices = u64::from(outline_base) + u64::from(outlined);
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
            );
            models.prepare(
                &self.queue,
                &uniforms,
                skin,
                posed,
                &self.entity_batch.combined[..((entity_quads * 4 - posed) as usize)],
            );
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
        let static_sections = frame.static_block_entities;
        let mut static_bytes_uploaded = 0;
        let catalog_revision = frame.static_block_entity_stats.snapshot_revision;
        if catalog_revision != self.static_entity_catalog_revision {
            let mut evicted = Vec::new();
            self.static_entity_sections.retain(|section, _| {
                let keep = static_sections
                    .binary_search_by_key(section, |snapshot| snapshot.section)
                    .is_ok();
                if !keep {
                    evicted.push(*section);
                }
                true
            });
            for section in evicted {
                if let Some(gpu) = self.static_entity_sections.remove(&section) {
                    self.static_entity_pool.put_vertex(gpu.capacity, gpu.buffer);
                    self.static_entity_pool.put_origin(gpu.origin_buffer);
                }
            }
            // A section without the room for its buffers (#13624) keeps what it had and is
            // uploaded again on a later frame: the catalog's revision waits for it.
            let mut missed = false;
            // Unmapped and written through the queue: a buffer mapped at creation that found no
            // room panics instead of reporting it.
            let origin = |pool: &mut StaticEntityBufferPool,
                          device: &wgpu::Device,
                          queue: &submit::Queue,
                          origin: &[i32; 3]| {
                let buffer = pool.take_origin().or_else(|| {
                    frame_targets::made(device, frame_targets::Kind::Buffers, || {
                        device.create_buffer(&wgpu::BufferDescriptor {
                            label: Some("Static block-entity section origin"),
                            size: std::mem::size_of_val(origin) as u64,
                            usage: wgpu::BufferUsages::VERTEX | wgpu::BufferUsages::COPY_DST,
                            mapped_at_creation: false,
                        })
                    })
                })?;
                queue.write_buffer(&buffer, 0, bytemuck::bytes_of(origin));
                Some(buffer)
            };
            let vertex_buffer =
                |pool: &mut StaticEntityBufferPool, device: &wgpu::Device, needed: u64| {
                    if let Some(reused) = pool.take_vertex(needed) {
                        return Some(reused);
                    }
                    let capacity = needed.next_power_of_two().max(4);
                    let buffer = frame_targets::buffer(
                        device,
                        "Static block-entity section vertices",
                        capacity * std::mem::size_of::<Vertex>() as u64,
                        wgpu::BufferUsages::VERTEX | wgpu::BufferUsages::COPY_DST,
                    )?;
                    Some((capacity, buffer))
                };
            for snapshot in static_sections {
                let vertices = snapshot.vertices.len() as u64;
                if !self.static_entity_sections.contains_key(&snapshot.section) {
                    let Some(origin_buffer) = origin(
                        &mut self.static_entity_pool,
                        &self.device,
                        &self.queue,
                        &snapshot.origin,
                    ) else {
                        missed = true;
                        continue;
                    };
                    let Some((capacity, buffer)) =
                        vertex_buffer(&mut self.static_entity_pool, &self.device, vertices)
                    else {
                        self.static_entity_pool.put_origin(origin_buffer);
                        missed = true;
                        continue;
                    };
                    static_bytes_uploaded += std::mem::size_of_val(&snapshot.origin) as u64;
                    self.static_entity_sections.insert(
                        snapshot.section,
                        GpuStaticEntitySection {
                            buffer,
                            origin_buffer,
                            origin: Some(snapshot.origin),
                            capacity,
                            revision: 0,
                            vertices: 0,
                        },
                    );
                }
                let gpu = self
                    .static_entity_sections
                    .get_mut(&snapshot.section)
                    .expect("made above");
                if gpu.origin != Some(snapshot.origin) {
                    self.queue.write_buffer(
                        &gpu.origin_buffer,
                        0,
                        bytemuck::bytes_of(&snapshot.origin),
                    );
                    gpu.origin = Some(snapshot.origin);
                    static_bytes_uploaded += std::mem::size_of_val(&snapshot.origin) as u64;
                }
                if gpu.revision == snapshot.revision {
                    continue;
                }
                if vertices > gpu.capacity {
                    let Some((capacity, buffer)) =
                        vertex_buffer(&mut self.static_entity_pool, &self.device, vertices)
                    else {
                        missed = true;
                        continue;
                    };
                    let old_capacity = std::mem::replace(&mut gpu.capacity, capacity);
                    let old_buffer = std::mem::replace(&mut gpu.buffer, buffer);
                    self.static_entity_pool.put_vertex(old_capacity, old_buffer);
                }
                self.uploads.buffer(
                    &mut encoder,
                    &gpu.buffer,
                    0,
                    bytemuck::cast_slice(&snapshot.vertices),
                );
                static_bytes_uploaded += vertices * std::mem::size_of::<Vertex>() as u64;
                gpu.revision = snapshot.revision;
                gpu.vertices = vertices as u32;
            }
            if missed {
                self.static_entity_pool.clear();
            } else {
                self.static_entity_catalog_revision = catalog_revision;
            }
        }
        let static_entity_quads = frame
            .visible_static_block_entity_sections
            .iter()
            .filter_map(|section| self.static_entity_sections.get(section))
            .map(|section| section.vertices / 4)
            .sum::<u32>();
        let max_static_section_quads = frame
            .visible_static_block_entity_sections
            .iter()
            .filter_map(|section| self.static_entity_sections.get(section))
            .map(|section| section.vertices / 4)
            .max()
            .unwrap_or(0);
        if max_static_section_quads > self.static_entity_index_quads {
            let quads = max_static_section_quads.next_power_of_two();
            let Some(indices) = Self::grown_quad_indices(&self.device, &self.queue, quads) else {
                return self.abandon_frame(frame_targets::Abandoned::grown(
                    encoder,
                    copies,
                    surface_frame,
                    fg_frames,
                    backstop,
                ));
            };
            self.static_entity_index_quads = quads;
            self.static_entity_indices = indices;
        }
        // A Horizon pack's shadow pass draws every retained section, not only those in view.
        // Those are extra casters: when the indices can't grow for them, the frame goes on and
        // the shadow pass leaves out the sections that don't fit.
        if self.native_entity_shadow() {
            let max_resident_quads = (self.static_entity_sections.values())
                .map(|section| section.vertices / 4)
                .max()
                .unwrap_or(0);
            if max_resident_quads > self.static_entity_index_quads {
                let quads = max_resident_quads.next_power_of_two();
                if let Some(indices) = Self::grown_quad_indices(&self.device, &self.queue, quads) {
                    self.static_entity_index_quads = quads;
                    self.static_entity_indices = indices;
                }
            }
        }
        // A Horizon pack's shadow pass places every resident section, in view or not.
        let placed = !frame.visible_static_block_entity_sections.is_empty()
            || (self.native_entity_shadow() && !self.static_entity_sections.is_empty());
        if placed && self.static_entity_camera != Some(frame.camera) {
            let camera_floor = [
                frame.camera.x.floor() as i32,
                frame.camera.y.floor() as i32,
                frame.camera.z.floor() as i32,
            ];
            let transform = StaticEntityUniform {
                camera_block: [camera_floor[0], camera_floor[1], camera_floor[2], 0],
                camera_fraction: [
                    (frame.camera.x - f64::from(camera_floor[0])) as f32,
                    (frame.camera.y - f64::from(camera_floor[1])) as f32,
                    (frame.camera.z - f64::from(camera_floor[2])) as f32,
                    0.0,
                ],
            };
            self.uploads.buffer(
                &mut encoder,
                &self.static_entity_transform,
                0,
                bytemuck::bytes_of(&transform),
            );
            static_bytes_uploaded += std::mem::size_of::<StaticEntityUniform>() as u64;
            self.static_entity_camera = Some(frame.camera);
        }
        self.static_entity_frame_stats = frame.static_block_entity_stats;
        self.static_entity_frame_stats.static_bytes_uploaded = static_bytes_uploaded;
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
                .max(outlined / 4);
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
        if culling && let Some(cull) = &mut self.cull {
            cull.upload(
                &self.device,
                &mut self.uploads,
                &mut encoder,
                &self.draws[phase1_draws as usize..solid_draws as usize],
                &self.instances,
                &self.globals,
            );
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
        let flat_frame = match &mut self.flat {
            Some(flat)
                if self.flat_on
                    && !mesh_frame
                    // They copy the CPU's lists alone (GPU culling is never offered
                    // where vanilla frames draw flat).
                    && !gpu_frame
                    && !self.draws.is_empty()
                    && (listed >= flat.min_sections
                        || pack_terrain
                        || shadow_view.is_some()) =>
            {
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
                        lists.marks([shadow_first, shadow_first + shadow_solid]),
                        [opaque_end, cutout_start, phase2_cutout as usize],
                        if shadow_indirect {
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
                                let code = fade_code(section, &v.key);
                                Some((
                                    section.flat_id?,
                                    section_instance(v.origin, code, visibility(section)),
                                ))
                            })
                            .chain(visible_lods.iter().filter_map(|v| {
                                let id = lods[&v.key].drawn().flat_id?;
                                Some((id, lod::instance(v.origin, v.fade)))
                            }))
                            .chain(shadow_lods.iter().filter_map(|v| {
                                let id = lods[&v.key].drawn().flat_id?;
                                Some((id, lod::instance(v.origin, v.fade)))
                            })),
                        |page| sorted.buffer(page).clone(),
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
            let written = flat.write_origins(
                &self.device,
                &mut encoder,
                &mut self.uploads,
                visible.iter().filter_map(|v| {
                    let section = sections.get(v.slot);
                    let code = fade_code(section, &v.key);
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
            flat.bind_pages(&self.device, |page| {
                arena.has_page(page).then(|| arena.buffer(page))
            });
            flat.bind_looks(self.look_groups.as_ref());
        }
        if flat_frame {
            section_draw_calls = self.flat.as_ref().map_or(0, |f| f.shadow_calls[0]);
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
        if let Some((offset, range)) =
            indirect_upload(&mut self.draws, flat_frame, shadow, self.multi_draw)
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
        let view_target = target_texture.create_view(&wgpu::TextureViewDescriptor {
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
        let post_reads_depth = !frame.title && !frame.post_effects.effects.is_empty();
        let keep_depth = pack_reads_world
            || post_reads_depth
            || (taa && self.world_post.taa)
            || oit_on
            || native_render::needs().world_depth
            || fg;
        // The pack's program reads the vertices this frame's draws bind.
        let matching_layout = flat_frame == self.pack_terrain_flat;
        let pack_draws_terrain = pack_terrain && matching_layout;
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
        let pack_draws_water = pack_draws_terrain
            && self
                .pack_post
                .as_ref()
                .and_then(|p| p.1.as_ref())
                .is_some_and(|p| p.has_water());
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
        let gpu_occluding = gpu_frame && self.gpu_culling.as_ref().is_some_and(|g| g.occluding());
        if (culling || gpu_occluding || mesh_occluding)
            && let Some(cull) = &mut self.cull
        {
            cull.bind_depth(&self.device, world_depth);
        }
        // The hand draws at the end of the world pass, after a depth reset, when nothing runs
        // between them (a scaled world's post pass, HDR's world copy, a native mod's
        // `world_drawn`): one render pass fewer, ~10 µs of wgpu's encoding a frame.
        let hand_in_world = (frame.hand.len() / 4) > 0
            && !pack_draws_hand
            && scaled.is_none()
            && self.hdr.is_none()
            // Frame generation draws the hand over the real and the made frame after the world.
            && fg_frames.is_none()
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
        let oit = self.oit.as_ref().filter(|_| oit_on);
        let cull = self.cull.as_ref().filter(|_| culling && solid_draws > 0);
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
                globals: &self.group,
            });
        }
        laps.lap("r_pack_inputs");
        // The water mirror, for one of Horizon's own packs that reads it: the world as a
        // camera mirrored about the water plane sees it, into a target the material stage
        // samples as `reflection` (half resolution by default, full under `[reflection] scale = 1`).
        let mut reflection = None;
        if let Some(plane) = mirror_plane {
            let world = self
                .world_post
                .size()
                .filter(|_| scaled.is_some())
                .unwrap_or([self.config.width, self.config.height]);
            let full = self.executor.is_some_and(|c| c.reflection_full);
            let size = native_post::reflection_size(
                world,
                full,
                self.device.limits().max_texture_dimension_2d,
            );
            // Without the room for its targets (#13624) water draws without the reflection;
            // the old ones go first, and that size is not tried again.
            if self.mirror.as_ref().is_none_or(|m| m.size != size)
                && self.mirror_no_room != Some(size)
            {
                self.mirror = None;
                let target = |label: &'static str, format, usage| {
                    self.device
                        .create_texture(&wgpu::TextureDescriptor {
                            label: Some(label),
                            size: wgpu::Extent3d {
                                width: size[0],
                                height: size[1],
                                depth_or_array_layers: 1,
                            },
                            mip_level_count: 1,
                            sample_count: 1,
                            dimension: wgpu::TextureDimension::D2,
                            format,
                            usage,
                            view_formats: &[],
                            texture_binding_view_dimension: None,
                        })
                        .create_view(&Default::default())
                };
                self.mirror =
                    frame_targets::made(&self.device, frame_targets::Kind::Mirror, || {
                        MirrorTarget {
                            size,
                            color: target(
                                "Water mirror",
                                self.output.frame.format,
                                wgpu::TextureUsages::RENDER_ATTACHMENT
                                    | wgpu::TextureUsages::TEXTURE_BINDING,
                            ),
                            depth: target(
                                "Water mirror depth",
                                wgpu::TextureFormat::Depth32Float,
                                wgpu::TextureUsages::RENDER_ATTACHMENT,
                            ),
                        }
                    });
                self.mirror_no_room = self.mirror.is_none().then_some(size);
            }
            if let Some(mirror) = &self.mirror {
                // Mirrored about y = `plane` (camera-relative).
                let plane = plane - frame.camera.y as f32;
                let inverse_view = view::mirror_inverse_view(globals.inverse_view, plane);
                // fog_ends.w: the plane, below which fs_solid_mirror cuts the world away
                // (only entity.wgsl reads the glint strength there, and no entity draws here).
                let mut fog_ends = globals.fog_ends;
                fog_ends[3] = plane;
                // Water samples the mirror at its jittered screen position: the mirror takes the
                // world's jitter (TAA's or the pack's; identity while the world is still).
                let mirrored = jitter * view::mirror_view_projection(view_proj, plane);
                let mirror_globals = Globals {
                    view_proj: mirrored.to_cols_array_2d(),
                    inverse_view,
                    fog_ends,
                    hdr_light: [0.0, 0.0, globals.hdr_light[2], 0.0],
                    sunrise: if frame.celestial_visibility.hide_sunrise {
                        [0.0; 4]
                    } else {
                        globals.sunrise
                    },
                    ..globals
                };
                self.uploads.buffer(
                    &mut encoder,
                    &self.mirror_globals,
                    0,
                    bytemuck::bytes_of(&mirror_globals),
                );
                // The fog colour with alpha 0: the sky drawn over it keeps the alpha and terrain
                // writes 1, so `reflection`'s alpha is 0 where only sky shows, its colour as before.
                let mirror_clear = wgpu::Color { a: 0.0, ..clear };
                let mut pass = encoder.begin_render_pass(&wgpu::RenderPassDescriptor {
                    label: Some("Water mirror"),
                    timestamp_writes: self
                        .own_timing
                        .as_mut()
                        .and_then(|t| t.writes("Water mirror")),
                    color_attachments: &[Some(wgpu::RenderPassColorAttachment {
                        view: &mirror.color,
                        resolve_target: None,
                        depth_slice: None,
                        ops: wgpu::Operations {
                            load: wgpu::LoadOp::Clear(mirror_clear),
                            store: wgpu::StoreOp::Store,
                        },
                    })],
                    depth_stencil_attachment: Some(wgpu::RenderPassDepthStencilAttachment {
                        view: &mirror.depth,
                        depth_ops: Some(wgpu::Operations {
                            load: wgpu::LoadOp::Clear(0.0),
                            store: wgpu::StoreOp::Discard,
                        }),
                        stencil_ops: None,
                    }),
                    ..Default::default()
                });
                pass.set_bind_group(0, &self.mirror_group, &[]);
                if sky_visible && frame.skybox {
                    pass.set_pipeline(&self.sky);
                    pass.draw(0..3, 0..1);
                }
                // The solid terrain: phase 1 plus phase 2's mirror copy (above the water plane),
                // drawn whole before the camera's occlusion test (later, and from the camera).
                if flat_frame && let Some(flat) = &self.flat {
                    pass.set_pipeline(&flat.solid_mirror);
                    let vertices = flat_vertices(&self.arena, self.translucent_arena.as_ref());
                    // Never phase 2's own calls: their rooms hold what the test copies later
                    // (without phase 2, phase1_calls is solid_calls).
                    flat.draw(&mut pass, &flat.calls[..flat.phase1_calls], vertices);
                    flat.draw(&mut pass, &flat.mirror_calls, vertices);
                } else {
                    pass.set_pipeline(&self.solid_mirror);
                    pass.set_index_buffer(self.indices.slice(..), wgpu::IndexFormat::Uint32);
                    pass.set_vertex_buffer(1, self.instances.slice(..));
                    self.draw_solid_sections(&mut pass, &self.indirect, 0, 0, solid_draws);
                }
                drop(pass);
                reflection = Some(mirror.color.clone());
            }
        }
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
        // Two solid passes only where a discard costs the GPU its hidden surface
        // removal: Apple's tiled GPUs, behind Metal. Elsewhere the second pass
        // would double the solid draw calls and vertex work for nothing.
        let split_solid = tiled_solid_gpu(&self.info) && !msaa_on;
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
            let attachments = [Some(wgpu::RenderPassColorAttachment {
                view: world_view,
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
            if !defer_sky && (frame.title || (sky_visible && (frame.skybox || frame.end_sky))) {
                pass.stage(self.own_timing.as_mut(), "sky");
                let native_sky = !frame.title
                    && frame.skybox
                    && !pack_draws_sky
                    && !native_sky_pass
                    && (self.external.as_ref()).is_some_and(|n| n.draw_sky(&mut pass));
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
                        self.end_sky.draw(&mut pass);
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
            if pass_primitives && !pack_draws_sky && !pack_draws_terrain {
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
                msaa.seed(&self.device, &mut encoder, world_view, world_depth);
                let mut multisampled = msaa.begin(&mut encoder).forget_lifetime();
                multisampled.set_bind_group(0, &self.group, &[]);
                pack_frame(&mut multisampled);
                pass = pack_timing::CountedPass::plain(multisampled);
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
                .filter(|_| (flat_frame || mesh_frame) && !pack_draws_terrain)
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
                    pass.set_vertex_buffer(1, self.instances.slice(..));
                    pass.stage(self.own_timing.as_mut(), "solid terrain");
                    match cull {
                        Some(cull) => {
                            // Phase 1 and the boxes against its depth (in
                            // its pass, or one of their own on Metal), then
                            // what they found in sight, in a pass that loads
                            // both targets (it reads the test's results).
                            for (pipeline, draws, _) in passes {
                                pass.set_pipeline(pipeline);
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
                            pass.set_vertex_buffer(1, self.instances.slice(..));
                            pass.stage(self.own_timing.as_mut(), "solid terrain phase 2");
                            for (pipeline, _, draws) in passes {
                                pass.set_pipeline(pipeline);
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
                                        cull.build_hiz(&mut encoder, self.own_timing.as_mut());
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
                msaa.resolve(&mut encoder, world_view, world_depth, surface);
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
                external::set_entity_pipeline(
                    &mut pass,
                    entity_stage,
                    &self.static_entity_pipeline,
                    true,
                    self.entity_quads.group(),
                );
                pass.set_bind_group(0, &self.entity_group, &[]);
                pass.set_bind_group(1, &self.static_entity_group, &[]);
                pass.set_index_buffer(
                    self.static_entity_indices.slice(..),
                    wgpu::IndexFormat::Uint32,
                );
                for section in frame.visible_static_block_entity_sections {
                    let Some(gpu) = self.static_entity_sections.get(section) else {
                        continue;
                    };
                    let quads = gpu.vertices / 4;
                    if quads == 0 {
                        continue;
                    }
                    pass.set_vertex_buffer(0, gpu.buffer.slice(..));
                    pass.set_vertex_buffer(1, gpu.origin_buffer.slice(..));
                    pass.draw_indexed(0..quads * 6, 0, 0..1);
                }
                pass.set_bind_group(0, &self.group, &[]);
            }
            if entity_surface.is_some() && prepared {
                drop(pass);
                pass = plain_pass(&mut encoder);
            }
            pass.set_index_buffer(self.indices.slice(..), wgpu::IndexFormat::Uint32);
            if entity_quads > 0 || prepared {
                pass.stage(self.own_timing.as_mut(), "entities");
                external::set_entity_pipeline(
                    &mut pass,
                    entity_stage.filter(|e| !prepared || e.surface.is_none()),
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
            if text_quads > 0 && !oit_on {
                pass.stage(self.own_timing.as_mut(), "entity text");
                pass.set_vertex_buffer(0, self.entity_buffer.slice(..));
                self.draw_world_text(
                    &mut pass,
                    core_text::Mode::PolygonOffset,
                    &self.text_polygon_offset_pipeline,
                    entity_quads,
                    text_quads,
                    posed,
                );
                pass.set_bind_group(0, &self.group, &[]);
            }
            // FeatureRenderDispatcher.PreparedFrame.executeTranslucent: the shadows
            // come before the translucent items, which then cover them (#7026).
            if shadow_quads > 0 && !oit_on {
                pass.stage(self.own_timing.as_mut(), "shadows");
                pass.set_pipeline(&self.shadow_blob_pipeline);
                pass.set_bind_group(0, &self.entity_group, &[]);
                pass.set_vertex_buffer(0, self.entity_buffer.slice(..));
                pass.draw_indexed(
                    0..shadow_quads * 6,
                    ((base_quads
                        - translucent_item_quads
                        - translucent_particle_quads
                        - shadow_quads)
                        * 4) as i32,
                    0..1,
                );
                pass.set_bind_group(0, &self.group, &[]);
            }
            if translucent_item_quads > 0 && !oit_on {
                pass.stage(self.own_timing.as_mut(), "translucent items");
                // The entity stage draws them too (blended, depth writing, as Horizon's own
                // pipeline for them), writing the colour alone.
                let translucent_stage = entity_stage.map(external::EntityLayers::colour_only);
                external::set_entity_pipeline(
                    &mut pass,
                    translucent_stage,
                    &self.translucent_item_pipeline,
                    false,
                    self.entity_quads.group(),
                );
                pass.set_bind_group(0, &self.entity_group, &[]);
                pass.set_vertex_buffer(0, self.entity_buffer.slice(..));
                pass.draw_indexed(
                    0..translucent_item_quads * 6,
                    ((base_quads - translucent_item_quads) * 4) as i32,
                    0..1,
                );
                pass.set_bind_group(0, &self.group, &[]);
                if translucent_stage.is_some() {
                    pack_frame(&mut pass);
                }
            }
            // Native terrain models use the block sprite arrays with their own
            // alpha/mipmap policies and depth writes. Translucent copies draw after
            // opaque terrain models and before fluid boxes, sorted far to near.
            let mut first = world_quads
                - native_solid_quads
                - native_cutout_quads
                - native_cutout_mipped_quads
                - native_translucent_quads
                - dynamic_opaque_quads
                - dynamic_translucent_quads;
            for (i, count) in [
                native_solid_quads,
                native_cutout_quads,
                native_cutout_mipped_quads,
                native_translucent_quads,
            ]
            .into_iter()
            .enumerate()
            {
                if count > 0 {
                    pass.stage(self.own_timing.as_mut(), "terrain models");
                    pass.set_pipeline(&self.terrain_model_pipelines[i]);
                    pass.set_bind_group(0, &self.terrain_model_group, &[]);
                    pass.set_vertex_buffer(0, self.entity_buffer.slice(..));
                    pass.draw_indexed(0..count * 6, (first * 4) as i32, 0..1);
                }
                first += count;
            }
            if dynamic_opaque_quads > 0 {
                pass.stage(self.own_timing.as_mut(), "dynamic entity quads");
                pass.set_pipeline(&self.entity_pipeline);
                pass.set_vertex_buffer(0, self.entity_buffer.slice(..));
                for (handle, range) in &self.entity_dynamic.opaque_runs {
                    let group = self
                        .entity_dynamic
                        .group(*handle)
                        .unwrap_or(&self.entity_group);
                    pass.set_bind_group(0, group, &[]);
                    let count = range.end - range.start;
                    pass.draw_indexed(0..count * 6, ((first + range.start) * 4) as i32, 0..1);
                }
            }
            first += dynamic_opaque_quads;
            if dynamic_translucent_quads > 0 {
                pass.stage(self.own_timing.as_mut(), "dynamic translucent entity quads");
                pass.set_pipeline(&self.entity_pipeline);
                pass.set_vertex_buffer(0, self.entity_buffer.slice(..));
                for (handle, range) in &self.entity_dynamic.translucent_runs {
                    let group = self
                        .entity_dynamic
                        .group(*handle)
                        .unwrap_or(&self.entity_group);
                    pass.set_bind_group(0, group, &[]);
                    let count = range.end - range.start;
                    pass.draw_indexed(0..count * 6, ((first + range.start) * 4) as i32, 0..1);
                }
            }
            pass.set_bind_group(0, &self.group, &[]);
            // Still-fluid block entities draw as their own ordinary sorted
            // translucent material, before terrain transparency. This material
            // always writes depth and never joins the improved-transparency queues.
            if fluid_quads > 0 {
                pass.stage(self.own_timing.as_mut(), "fluid block entities");
                pass.set_pipeline(&self.fluid_pipeline);
                pass.set_bind_group(0, &self.fluid_group, &[]);
                pass.set_vertex_buffer(0, self.entity_buffer.slice(..));
                pass.draw_indexed(
                    0..fluid_quads * 6,
                    ((base_quads + oit_entity_quads) * 4) as i32,
                    0..1,
                );
                pass.set_bind_group(0, &self.group, &[]);
            }
            // A solid block's crack is classic whatever the setting (`DESTROY_TYPES`, solid phase).
            if crumbling_quads > 0 {
                pass.stage(self.own_timing.as_mut(), "block breaking");
                pass.set_pipeline(&self.crumbling_pipeline);
                pass.set_bind_group(0, &self.entity_group, &[]);
                pass.set_vertex_buffer(0, self.entity_buffer.slice(..));
                pass.draw_indexed(
                    0..crumbling_quads * 6,
                    ((entity_quads + text_quads) * 4) as i32,
                    0..1,
                );
                pass.set_bind_group(0, &self.group, &[]);
            }
            // BoatRenderer's water patch (RenderTypes.waterMask): depth only,
            // before translucent terrain, so no water shows inside the boat.
            if water_mask_quads > 0 && !oit_on {
                pass.stage(self.own_timing.as_mut(), "boat water mask");
                pass.set_pipeline(&self.water_mask_pipeline);
                pass.set_bind_group(0, &self.entity_group, &[]);
                pass.set_vertex_buffer(0, self.entity_buffer.slice(..));
                pass.draw_indexed(
                    0..water_mask_quads * 6,
                    ((entity_quads + text_quads + crumbling_quads + translucent_crumbling_quads)
                        * 4) as i32,
                    0..1,
                );
                pass.set_bind_group(0, &self.group, &[]);
            }
            if !frame.lightning.bolts.is_empty() && !oit_on {
                pass.stage(self.own_timing.as_mut(), "lightning");
                pass.set_pipeline(&self.lightning_pipeline);
                pass.set_bind_group(0, &self.entity_group, &[]);
                self.lightning.draw(&mut pass, &frame.lightning);
                pass.set_bind_group(0, &self.group, &[]);
            }
            if swirl_quads > 0 && !oit_on {
                pass.stage(self.own_timing.as_mut(), "energy swirl");
                pass.set_pipeline(&self.energy_swirl_pipeline);
                pass.set_bind_group(0, &self.entity_group, &[]);
                pass.set_vertex_buffer(0, self.entity_buffer.slice(..));
                pass.draw_indexed(
                    0..swirl_quads * 6,
                    ((entity_quads
                        + text_quads
                        + crumbling_quads
                        + translucent_crumbling_quads
                        + water_mask_quads)
                        * 4) as i32,
                    0..1,
                );
                pass.set_bind_group(0, &self.group, &[]);
            }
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
            if (reads_opaque || per_section)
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
                pass = world_pass_after_culling(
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
            }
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
                        // LevelRenderer.executeOitWaterMask and CloudRenderer.renderOit.
                        let mask = |pass: &mut wgpu::RenderPass<'_>| {
                            pass.set_pipeline(&self.water_mask_pipeline);
                            pass.set_bind_group(0, &self.entity_group, &[]);
                            pass.set_index_buffer(
                                self.indices.slice(..),
                                wgpu::IndexFormat::Uint32,
                            );
                            pass.set_vertex_buffer(0, self.entity_buffer.slice(..));
                            pass.draw_indexed(
                                0..water_mask_quads * 6,
                                ((entity_quads
                                    + text_quads
                                    + crumbling_quads
                                    + translucent_crumbling_quads)
                                    * 4) as i32,
                                0..1,
                            );
                        };
                        let clouds =
                            |pass: &mut wgpu::RenderPass<'_>, pipeline: &wgpu::RenderPipeline| {
                                pass.set_pipeline(pipeline);
                                pass.set_bind_group(0, &self.entity_group, &[]);
                                pass.set_bind_group(1, &self.cloud_group, &[]);
                                pass.set_index_buffer(
                                    self.cloud_index_buffer.slice(..),
                                    wgpu::IndexFormat::Uint32,
                                );
                                pass.set_vertex_buffer(0, self.cloud_buffer.slice(..));
                                for range in cloud_ranges {
                                    pass.draw_indexed(range.clone(), 0, 0..1);
                                }
                            };
                        // Both draw closures borrow all of `self`.
                        let mut own_timing = self.own_timing.take();
                        // "Features, World Border, Weather": what follows the opaque
                        // world in the classic pass, one stage at a time.
                        let features = |pass: &mut wgpu::RenderPass<'_>, stage: oit::Stage| {
                            let f = oit.features();
                            let s = stage as usize;
                            pass.set_index_buffer(
                                self.indices.slice(..),
                                wgpu::IndexFormat::Uint32,
                            );
                            pass.set_bind_group(0, &self.entity_group, &[]);
                            pass.set_vertex_buffer(0, self.entity_buffer.slice(..));
                            // Quads of a material, `first` quads into the buffer.
                            let quads = |pass: &mut wgpu::RenderPass<'_>,
                                         pipeline: &wgpu::RenderPipeline,
                                         count: u32,
                                         first: u32| {
                                if count > 0 {
                                    pass.set_pipeline(pipeline);
                                    pass.draw_indexed(0..count * 6, (first * 4) as i32, 0..1);
                                }
                            };
                            if text_quads > 0 {
                                self.draw_world_text(
                                    pass,
                                    core_text::Mode::Oit(stage, true),
                                    &f.text[s],
                                    entity_quads,
                                    text_quads,
                                    posed,
                                );
                            }
                            if oit_world_text {
                                let first = base_quads + oit_entity_quads + fluid_quads;
                                if world_text_quads > 0 {
                                    self.draw_world_text(
                                        pass,
                                        core_text::Mode::Oit(stage, false),
                                        &f.normal_text[s],
                                        first,
                                        world_text_quads,
                                        posed,
                                    );
                                }
                                if world_text_offset_quads > 0 {
                                    self.draw_world_text(
                                        pass,
                                        core_text::Mode::Oit(stage, true),
                                        &f.text[s],
                                        first + world_text_quads,
                                        world_text_offset_quads,
                                        posed,
                                    );
                                }
                            }
                            pass.set_bind_group(0, &self.entity_group, &[]);
                            if !hdr_gain {
                                quads(
                                    pass,
                                    &f.crumbling[s],
                                    translucent_crumbling_quads,
                                    entity_quads + text_quads + crumbling_quads,
                                );
                            }
                            if stage != oit::Stage::Transmittance {
                                quads(
                                    pass,
                                    &f.swirl[s],
                                    swirl_quads,
                                    entity_quads
                                        + text_quads
                                        + crumbling_quads
                                        + translucent_crumbling_quads
                                        + water_mask_quads,
                                );
                            }
                            quads(
                                pass,
                                &f.shadow[s],
                                shadow_quads,
                                base_quads
                                    - translucent_item_quads
                                    - translucent_particle_quads
                                    - shadow_quads,
                            );
                            quads(
                                pass,
                                &f.entity[s],
                                translucent_particle_quads,
                                base_quads - translucent_item_quads - translucent_particle_quads,
                            );
                            quads(
                                pass,
                                &f.entity[s],
                                translucent_item_quads,
                                base_quads - translucent_item_quads,
                            );
                            // Translucent, emissive, eyes and breeze wind models:
                            // the same fragment, their light and shading are in
                            // the vertices.
                            quads(pass, &f.entity[s], oit_entity_quads, base_quads);
                            if stage != oit::Stage::Transmittance {
                                if !frame.lightning.bolts.is_empty() {
                                    pass.set_pipeline(&f.lightning[s]);
                                    self.lightning.draw(pass, &frame.lightning);
                                    pass.set_vertex_buffer(0, self.entity_buffer.slice(..));
                                }
                                quads(pass, &f.additive[s], additive_quads, world_quads);
                            }
                            if stage != oit::Stage::Transmittance
                                && let Some(b) = frame
                                    .border
                                    .as_ref()
                                    .filter(|b| !frame.title && !b.sides.is_empty())
                            {
                                pass.set_pipeline(&f.border[s]);
                                pass.set_bind_group(0, &self.border_group, &[]);
                                pass.set_vertex_buffer(0, self.border_vertices.slice(..));
                                for &side in &b.sides {
                                    let first = side as u32 * 6;
                                    pass.draw_indexed(first..first + 6, 0, 0..1);
                                }
                            }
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
                                self.draw_sections(
                                    pass,
                                    &self.indirect,
                                    0,
                                    solid_draws,
                                    translucent_draws,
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
                        &self.indirect,
                        0,
                        solid_draws,
                        translucent_draws,
                        // A shader pack's own translucent pipeline takes the vertex buffer.
                        material.is_none() && self.translucent_pulled(),
                    );
                    pass.split(self.own_timing.as_mut(), "after translucent");
                }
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
            // LevelRenderer.executeTranslucentAfterTerrain: vanilla's
            // translucent particle layer draws after translucent terrain —
            // the quads write depth, so before it they would hide the glass
            // or water behind them.
            if translucent_particle_quads > 0 && !oit_on {
                pass.stage(self.own_timing.as_mut(), "translucent particles");
                // The entity stage draws them too, blended as Horizon's own pipeline for them,
                // writing the colour alone.
                let translucent_stage = entity_stage.map(external::EntityLayers::colour_only);
                external::set_entity_pipeline(
                    &mut pass,
                    translucent_stage,
                    &self.entity_pipeline,
                    false,
                    self.entity_quads.group(),
                );
                pass.set_bind_group(0, &self.entity_group, &[]);
                pass.set_index_buffer(self.indices.slice(..), wgpu::IndexFormat::Uint32);
                pass.set_vertex_buffer(0, self.entity_buffer.slice(..));
                pass.draw_indexed(
                    0..translucent_particle_quads * 6,
                    ((base_quads - translucent_item_quads - translucent_particle_quads) * 4) as i32,
                    0..1,
                );
                pass.set_bind_group(0, &self.group, &[]);
                if translucent_stage.is_some() {
                    pack_frame(&mut pass);
                }
            }
            // Additive particles (`ParticleBlend::Additive` and Polytone `additive_translucent`),
            // depth-tested without depth writes after translucent particles.
            if has_additive(true) {
                pass.stage(self.own_timing.as_mut(), "additive particles");
                additive_targets.draw(&mut pass, frame.additive, true, world_quads, true);
            }
            // Native world text is an ordinary depth-tested overlay, after
            // particles (also after the OIT composite) and before the hand.
            // Its own geometry is independent of block-entity lifetime.
            if !oit_world_text && world_text_quads + world_text_offset_quads > 0 {
                pass.stage(self.own_timing.as_mut(), "world text");
                pass.set_index_buffer(self.indices.slice(..), wgpu::IndexFormat::Uint32);
                pass.set_vertex_buffer(0, self.entity_buffer.slice(..));
                let first = base_quads + oit_entity_quads + fluid_quads;
                for (mode, pipeline, count, offset) in [
                    (
                        core_text::Mode::Normal,
                        &self.world_text_pipeline,
                        world_text_quads,
                        first,
                    ),
                    (
                        core_text::Mode::PolygonOffset,
                        &self.text_polygon_offset_pipeline,
                        world_text_offset_quads,
                        first + world_text_quads,
                    ),
                ] {
                    if count > 0 {
                        self.draw_world_text(&mut pass, mode, pipeline, offset, count, posed);
                    }
                }
                pass.set_bind_group(0, &self.group, &[]);
            }
            // LevelRenderer.executeClassicTransparency: translucent targets'
            // outlines follow terrain, so its blending cannot wash them out.
            if outline_edges > 0 && frame.outline_after_terrain && !pack_draws_outline {
                pass.stage(self.own_timing.as_mut(), "block outline");
                self.draw_outline(&mut pass, outline_edges as u32, frame.outline_high_contrast);
            }
            // Cracks multiply the existing light; scalar OIT coverage cannot carry that factor.
            if translucent_crumbling_quads > 0 && (!oit_on || hdr_gain) {
                pass.stage(self.own_timing.as_mut(), "block breaking");
                pass.set_pipeline(&self.crumbling_pipeline);
                pass.set_bind_group(0, &self.entity_group, &[]);
                pass.set_vertex_buffer(0, self.entity_buffer.slice(..));
                pass.draw_indexed(
                    0..translucent_crumbling_quads * 6,
                    ((entity_quads + text_quads + crumbling_quads) * 4) as i32,
                    0..1,
                );
            }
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
                pass.set_vertex_buffer(0, self.cloud_buffer.slice(..));
                pass.draw_indexed(0..cloud_quads * 6, 0, 0..1);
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
                    self.weather.draw(&mut pass, &self.entity_group);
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
            if hand_in_world {
                pass.stage(self.own_timing.as_mut(), "hand");
                pass.set_pipeline(&self.depth_reset);
                pass.set_bind_group(0, &self.group, &[]);
                pass.draw(0..3, 0..1);
                self.draw_hand(&mut pass, hand_quads, world_quads + additive_quads);
            }
        }
        // `[entity] hand = "scene"`: draw the first-person hand into the world target with its
        // own projection and dedicated depth (leaving `scene_depth` intact), and mark its pixels
        // in `hand_mask`. Clear the mask on frames without a scene hand.
        let mut scene_hand_drawn = false;
        if let Some((color, _)) = &scaled
            && native_post
            && let Some(layers) = self.external.as_deref().and_then(|n| n.entity_layers())
            && let Some(hand) = layers.hand_scene
        {
            let size = color.texture().size();
            let fits = hand.mask.texture().size() == size && hand.depth.texture().size() == size;
            if scene_hand && fits {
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
            let flat = self.flat.as_ref().filter(|_| flat_frame);
            self.pack_pages.clear();
            if self.pack_terrain_storage && (pack_draws_terrain || pack_draws_shadow) {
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
                    let shadow = matches!(list, L::ShadowSolid | L::ShadowTranslucent);
                    if !(if shadow {
                        pack_draws_shadow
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
                            if shadow_indirect && list == L::ShadowSolid && geometry.is_none() =>
                        {
                            let indirect = &self.indirect;
                            lists.draw_paged(
                                rp,
                                indirect,
                                0,
                                shadow_first,
                                shadow_solid,
                                true,
                                page,
                            );
                        }
                        Some(flat) => {
                            let [shadow, shadow_translucent] = flat.shadow_calls;
                            let calls = match list {
                                L::Solid => &flat.calls[..flat.solid_calls],
                                L::SolidOpaque => &flat.calls[..flat.pass_calls[0]],
                                L::SolidCutout => {
                                    &flat.calls[flat.pass_calls[1]..flat.phase1_calls]
                                }
                                L::Translucent => flat.translucent_calls(),
                                L::ShadowSolid => &flat.calls[shadow..shadow_translucent],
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
                                L::ShadowTranslucent => {
                                    (shadow_first + shadow_solid, shadow_translucent)
                                }
                            };
                            let arena = match list {
                                L::Solid | L::SolidOpaque | L::SolidCutout | L::ShadowSolid => {
                                    &self.arena
                                }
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
            post.set_clouds(pack_draws_clouds.then(|| pack_post::Clouds {
                vertices: self.cloud_buffer.clone(),
                group: self.cloud_group.clone(),
                indices: self.indices.clone(),
                quads: cloud_quads,
            }));
            let drawn = post.run(
                &self.device,
                &self.queue,
                &mut encoder,
                color,
                depth,
                &view_target,
                frame,
                &frame.pack,
                size,
                [self.config.width, self.config.height],
                pages,
                &mut terrain,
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
                // A stage at a time: each stage's plain quads, then its pipeline quads.
                let mut next = 0;
                for stage in (0..world_primitives::STAGES).filter(|_| primitives_after_pack) {
                    self.world_primitives
                        .draw_through(&mut pass, &mut next, stage);
                }
            }
        } else if let Some((color, depth)) = &scaled
            && native_post
            && fg_frames.is_none() // frame generation's branch runs the chain itself
            && let Some(native) = &mut self.external
        {
            native.run_post(external::WorldPost {
                device: &self.device,
                encoder: &mut encoder,
                world: (color, depth),
                size: self.world_post.size().unwrap_or([1, 1]),
                display: self.world_post.resolved_size().unwrap_or([1, 1]),
                window: [target_texture.width(), target_texture.height()],
                scene: self.ray_scene.as_ref().map(|s| (s, frame.camera)),
            });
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
            native.run_output(external::WorldOutput {
                device: &self.device,
                encoder: &mut encoder,
                screen: &view_target,
                resolved: resolved.as_ref(),
            });
        } else if let (Some((_, generated)), Some((color, depth))) = (&fg_frames, &scaled) {
            // Frame generation owns this frame; the branch above (the ordinary native
            // one) is skipped for it. A native pack's post chain runs here as without
            // frame generation, and its output is composed by draw_generated: onto the
            // readback stand-in at the frame's format, finished onto the real frame.
            if native_post && let Some(native) = self.external.as_mut() {
                native.run_post(external::WorldPost {
                    device: &self.device,
                    encoder: &mut encoder,
                    world: (color, depth),
                    size: self.world_post.size().unwrap_or([1, 1]),
                    display: self.world_post.resolved_size().unwrap_or([1, 1]),
                    window: [target_texture.width(), target_texture.height()],
                    scene: self.ray_scene.as_ref().map(|s| (s, frame.camera)),
                });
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
            let onto = (&view_target, &target_texture, generated);
            fg_made = self.draw_generated(&mut encoder, frame, &camera, &overlay, onto);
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
            if native_render::world_drawn_hooked() {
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
                });
            }
        }
        let overlay = Overlay {
            hand_quads: hand_quads
                * u32::from(!pack_draws_hand && !hand_in_world && !scene_hand_drawn),
            stage_hand: stage_hand && !hand_in_world && !scene_hand_drawn,
            first_hand_vertex: match fg_made && frame_gen::generated_only() && self.hdr.is_some() {
                true => made_hand_vertex,
                false => ((world_quads + additive_quads) * 4) as i32,
            },
            crosshair,
            first_crosshair: debug_depth + debug_top,
            world_depth: scaled.is_none(),
            msaa_depth: !fg && self.msaa_samples() > 1,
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
            fg_made,
            checks,
            backstop,
            started,
            mut laps,
            world,
        } = present;
        // A 0.2 pack in SDR: its picture finishes on 8 bits before the hand, the camera overlays
        // and the HUD draw over it (`overlay_format`). With frame generation the finish lands
        // on its real frame, whose format is the surface's.
        let finished = (self.output.frame.overlay_format != self.output.frame.format)
            .then(|| {
                let image = surface_frame.as_ref().map(|f| &f.texture);
                image
                    .or(fg_frames.as_ref().map(|f| &f.0))
                    .or(self.offscreen.as_ref())
            })
            .flatten()
            .and_then(|image| {
                let screenshot = self.screenshot.is_some();
                self.readback
                    .finish(&self.device, &mut encoder, image, screenshot)
            });
        let (target_texture, view_target, overlay_format) = match finished {
            Some(texture) => {
                let view = texture.create_view(&wgpu::TextureViewDescriptor {
                    format: Some(self.output.frame.overlay_format),
                    ..Default::default()
                });
                (texture, view, self.output.frame.overlay_format)
            }
            None => (target_texture, view_target, self.output.frame.format),
        };
        let readback =
            self.draw_overlay(&mut encoder, frame, &view_target, &target_texture, &overlay);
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
            Some((_, generated)) if fg_made && frame_gen::generated_only() => generated,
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
            .map(|f| &f.0));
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
            self.queue.submit(copies.into_iter().chain([commands]))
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
        if failed.is_some() {
            // A scaled screenshot's encoder hit a GPU error and may have been rejected:
            // invalidate incremental caches and re-upload on the next frame.
            self.frame_lost = true;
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
            // On Wayland this ties RedrawRequested to the compositor's frame
            // callbacks, one per refresh. Only VSync (Fifo) waits for the
            // display: with it off, vanilla's window draws uncapped.
            if self.config.present_mode == wgpu::PresentMode::Fifo {
                self.window.pre_present_notify();
            }
            if first_frame {
                startup_step(format_args!("presenting the first frame"));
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
        } else if let Some((real, generated)) = fg_frames {
            self.present_generated(real, generated, fg_made);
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
        export_result.map(|()| true)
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
    /// What draws over the world, on the real frame and frame generation's made one:
    /// the hand, entity outlines, post effects, screen effects, the debug crosshair and
    /// the HUD. Returns the world icon's readback, taken on the real frame.
    fn draw_overlay(
        &mut self,
        encoder: &mut wgpu::CommandEncoder,
        frame: &Frame,
        view_target: &wgpu::TextureView,
        target_texture: &wgpu::Texture,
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
            self.draw_hand_runs(&mut pass, overlay.hand_quads, overlay.first_hand_vertex);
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
            let post = self
                .post_effects
                .get_or_insert_with(|| crate::post_chain::PostEffects::new(device));
            // The chains a spectated mob applies compile in the background from the
            // first frame in a world, not in the frame that first needs one.
            post.preload(
                &self.device,
                &self.queue,
                frame.post_effects.root,
                crate::spectator_shaders::chains(),
                target_texture.format(),
            );
            // The world's depth: the window's, or 4x MSAA's resolved one where it drew at the
            // window's size (100% scale); a smaller one doesn't fit the frame.
            let window = [self.config.width, self.config.height];
            let depth = if overlay.world_depth {
                Some(self.depth.as_ref().expect(WINDOW_DEPTH))
            } else {
                (self.world_post.depth_at(window)).filter(|_| overlay.msaa_depth)
            };
            post.apply(
                &self.device,
                &self.queue,
                encoder,
                target_texture,
                view_target,
                window,
                depth,
                &frame.post_effects,
                timing.as_mut(),
            );
        }
        // The layered frame's light eases into the peak, before the camera overlays draw on it,
        // unless a 0.2 pack's own `[tonemap]` did.
        let pack_tonemap = self.executor.is_some_and(|c| c.tone_curve);
        if horizon_tone_curve(layered, world, pack_tonemap)
            && let Some(hdr) = &self.hdr
        {
            hdr.tonemap(encoder, timing.as_mut());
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
                let blend = match quad.blend {
                    crate::screen_effects::Blend::Alpha => 0,
                    crate::screen_effects::Blend::Vignette => 4,
                };
                pass.set_pipeline(&self.screen_pipelines[blend + (quad.sampling & 3) as usize]);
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
            let software = is_software(self.info.device_type);
            let size = [self.config.width, self.config.height];
            let blur = self
                .menu_blur
                .get_or_insert_with(|| crate::menu_blur::MenuBlur::new(device, format, software));
            if !blur.ready(device, size) {
                menu_blur = None;
            }
        }
        let blur_at = menu_blur.map_or(0, |_| frame.hud.blur_at);
        self.hud.draw_range(
            encoder,
            hud_target,
            coverage.as_ref(),
            self.depth.as_ref().expect(WINDOW_DEPTH),
            frame.hud,
            [self.config.width, self.config.height],
            0..blur_at,
            timing.as_mut(),
        );
        if let Some(radius) = menu_blur {
            let format = self.output.frame.overlay_format;
            let device = &self.device;
            let software = is_software(self.info.device_type);
            let blur = self
                .menu_blur
                .get_or_insert_with(|| crate::menu_blur::MenuBlur::new(device, format, software));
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
        self.hud.draw_range(
            encoder,
            hud_target,
            coverage.as_ref(),
            self.depth.as_ref().expect(WINDOW_DEPTH),
            frame.hud,
            [self.config.width, self.config.height],
            blur_at..frame.hud.vertices.len() as u32,
            timing.as_mut(),
        );
        if overlay.real {
            self.own_timing = timing;
        }
        readback
    }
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
pub use view_frustum::Frustum;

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
    fg_frames: Option<(wgpu::Texture, wgpu::Texture)>,
    fg_made: bool,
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
mod tests {
    use super::*;

    #[test]
    fn flat_shader_pack_keeps_packed_layout() {
        assert!(want_packed_layout(true, false, false, true));
        assert!(want_packed_layout(true, true, true, true));
        assert!(!want_packed_layout(true, true, false, true));
        assert!(!want_packed_layout(false, false, false, true));
        assert!(!want_packed_layout(true, false, false, false));
    }

    #[test]
    fn texture_limit_rejects_empty_and_oversized_textures() {
        assert!(!texture_within_limit("test", 0, 16, 8192));
        assert!(!texture_within_limit("test", 16, 0, 8192));
        assert!(texture_within_limit("test", 16, 16, 8192));
        assert!(texture_within_limit("test", 8192, 8192, 8192));
        assert!(!texture_within_limit("test", 8193, 16, 8192));
        assert!(!texture_within_limit("test", 16, 8193, 8192));
    }
    /// #16769: a graphics driver that never answers the device search must end the
    /// start with a message, not hold it on the boot screen forever.
    #[test]
    fn an_unanswered_device_search_fires_the_watchdog() {
        let (fired, fired_back) = std::sync::mpsc::channel();
        let searched = Arc::new(std::sync::atomic::AtomicBool::new(false));
        let _armed = super::arm_search_watchdog(
            Duration::from_millis(20),
            Duration::from_millis(0),
            searched,
            || {},
            move || {
                let _ = fired.send(());
            },
        );
        fired_back
            .recv_timeout(Duration::from_secs(5))
            .expect("the watchdog fired at the timeout");
    }

    /// The disarm itself proves it: the watchdog thread is joined, not slept past.
    #[test]
    fn a_disarmed_watchdog_does_not_fire() {
        let fired = Arc::new(std::sync::atomic::AtomicBool::new(false));
        let also = fired.clone();
        let searched = Arc::new(std::sync::atomic::AtomicBool::new(false));
        let (disarm, watchdog) = super::arm_search_watchdog(
            Duration::from_millis(20),
            Duration::from_millis(0),
            searched,
            || {},
            move || {
                also.store(true, std::sync::atomic::Ordering::Relaxed);
            },
        );
        disarm.send(()).expect("the watchdog was there to disarm");
        watchdog
            .expect("the watchdog thread started")
            .join()
            .expect("the watchdog thread ends on its disarm");
        assert!(
            !fired.load(std::sync::atomic::Ordering::Relaxed),
            "a finished search is not reported as a hung driver"
        );
    }

    /// A search that answers inside the grace window was slow, not hung: it must not end
    /// the start it had just finished (#16769).
    #[test]
    fn a_search_that_answers_inside_the_grace_runs_on() {
        let (timeout_tx, timeout_rx) = std::sync::mpsc::channel();
        let fired = Arc::new(std::sync::atomic::AtomicBool::new(false));
        let also = fired.clone();
        let searched = Arc::new(std::sync::atomic::AtomicBool::new(false));
        let (disarm, watchdog) = super::arm_search_watchdog(
            Duration::from_millis(20),
            Duration::from_millis(400),
            searched.clone(),
            move || {
                timeout_tx.send(()).unwrap();
            },
            move || {
                also.store(true, std::sync::atomic::Ordering::Relaxed);
            },
        );
        // Past the timeout, inside the grace: this is the window the grace exists for.
        timeout_rx
            .recv_timeout(Duration::from_secs(5))
            .expect("timeout reported before grace");
        assert!(!fired.load(std::sync::atomic::Ordering::Relaxed));
        searched.store(true, std::sync::atomic::Ordering::Release);
        drop(disarm);
        watchdog
            .expect("the watchdog thread started")
            .join()
            .expect("the watchdog thread ends");
        assert!(
            !fired.load(std::sync::atomic::Ordering::Relaxed),
            "a slow search that answered is not a hung driver"
        );
    }

    #[test]
    fn the_timeout_message_names_the_stuck_api_and_the_remedy() {
        let message = super::device_search_timed_out(Duration::from_secs(30));
        assert!(message.contains("Horizon renderer:"), "{message}");
        assert!(message.contains("HORIZON_GRAPHICS_API"), "{message}");
    }

    /// A machine whose driver is slow but alive can be talked out of the default.
    #[test]
    fn the_timeout_can_be_raised_and_ignores_what_is_not_a_positive_whole_number() {
        use super::parse_device_open_timeout;
        use std::time::Duration;
        assert_eq!(
            parse_device_open_timeout(Some("90")),
            Duration::from_secs(90)
        );
        assert_eq!(
            parse_device_open_timeout(Some(" 45 ")),
            Duration::from_secs(45)
        );
        for bad in [
            None,
            Some(""),
            Some("0"),
            Some("-5"),
            Some("30s"),
            Some("soon"),
        ] {
            assert_eq!(
                parse_device_open_timeout(bad),
                super::DEVICE_OPEN_TIMEOUT,
                "{bad:?} keeps the default"
            );
        }
    }

    #[test]
    fn taa_culling_covers_jittered_view_edges_but_still_rejects_behind_the_camera() {
        use super::*;

        let mut outside_unjittered = 0;
        for size in [[1, 1], [320, 180], [1280, 720], [3840, 2160]] {
            for (yaw, pitch) in [(0.0, 0.0), (73.0, -35.0), (-142.0, 79.0)] {
                let pose = Mat4::from_translation(Vec3::new(0.03, -0.02, 0.01))
                    * Mat4::from_scale(Vec3::new(1.1, 0.9, 1.0))
                    * crate::camera::view_matrix(yaw, pitch);
                let matrix = world_projection(70.0, 16.0 / 9.0, 512.0) * pose;
                let guarded = taa_frustum(matrix, size);
                let ordinary = Frustum::new(frustum(matrix));
                for x in [-1.0, 1.0] {
                    for y in [-1.0, 1.0] {
                        let jitter = Mat4::from_translation(Vec3::new(
                            x / size[0] as f32,
                            y / size[1] as f32,
                            0.0,
                        ));
                        let inverse = (jitter * matrix).inverse();
                        for clip_x in [-1.0, 0.0, 1.0] {
                            for clip_y in [-1.0, 0.0, 1.0] {
                                for depth in [0.001, 0.5, 0.999] {
                                    // Independent oracle: a point on an actual jittered
                                    // viewport edge, transformed back into world space.
                                    let point = inverse * Vec4::new(clip_x, clip_y, depth, 1.0);
                                    let point = point.truncate() / point.w;
                                    assert!(guarded.intersects_sphere(point, 1.0e-4));
                                    let slack = Vec3::splat(1.0e-4);
                                    assert!(guarded.intersects(point - slack, point + slack));
                                    if !ordinary.intersects_sphere(point, 0.0) {
                                        outside_unjittered += 1;
                                    }
                                }
                            }
                        }
                    }
                }
                let behind = pose.inverse().transform_point3(Vec3::new(0.0, 0.0, 10.0));
                assert!(!guarded.intersects_sphere(behind, 0.3));
            }
        }
        assert!(
            outside_unjittered > 0,
            "the test must need the jitter guard"
        );
    }

    #[test]
    fn depth_culling_keeps_jittered_edges_and_depth_crossing_models() {
        use super::*;
        for (yaw, pitch) in [(0.0, 0.0), (73.0, -35.0), (-142.0, 79.0)] {
            let pose = Mat4::from_translation(Vec3::new(0.03, -0.02, 0.01))
                * crate::camera::view_matrix(yaw, pitch);
            let matrix = world_projection(70.0, 16.0 / 9.0, 512.0) * pose;
            let view = Frustum::new(frustum(matrix));
            for size in [[1, 1], [320, 180], [1280, 720], [3840, 2160]] {
                for (x, y) in [(-1.0, 1.0), (1.0, -1.0)] {
                    let jitter = Mat4::from_translation(Vec3::new(
                        x / size[0] as f32,
                        y / size[1] as f32,
                        0.0,
                    ));
                    let inverse = (jitter * matrix).inverse();
                    for (x, y) in [(-1.0, -1.0), (1.0, 1.0), (-1.0, 1.0), (1.0, -1.0)] {
                        for z in [0.001, 0.5, 0.999] {
                            let p = inverse * Vec4::new(x, y, z, 1.0);
                            let p = p.truncate() / p.w;
                            assert!(view.intersects_depth(
                                p - Vec3::splat(1.0e-4),
                                p + Vec3::splat(1.0e-4)
                            ));
                        }
                    }
                }
            }
            let point = |p| pose.inverse().transform_point3(p);
            for z in [10.0, -600.0] {
                let p = point(Vec3::new(0.0, 0.0, z));
                assert!(!view.intersects_depth(p - Vec3::splat(0.1), p + Vec3::splat(0.1)));
            }
            // An oversized model straddling the eye must stay, even with its origin behind.
            let p = point(Vec3::ZERO);
            assert!(view.intersects_depth(p - Vec3::splat(10.0), p + Vec3::splat(10.0)));
            assert!(view.intersects_depth(Vec3::splat(f32::NAN), Vec3::ONE));
        }
    }
    #[test]
    fn opaque_gizmo_lines_upload_first_for_the_depth_writing_pipeline() {
        let line = |argb: u32| [0.0, 0.0, 0.0, 1.0, 0.0, 0.0, f32::from_bits(argb), 2.5];
        // A hitbox's white, the chunk border's outer red columns (alpha 0x7F),
        // and the chunk border's yellow.
        let lines = [line(0xFFFF_FFFF), line(0x7FFF_0000), line(0xFFFF_FF00)];
        assert!(super::debug_line_opaque(&lines[0]));
        assert!(!super::debug_line_opaque(&lines[1]));
        assert!(!super::debug_line_opaque(&line(0xFE00_0000)));
        let order: Vec<u32> = super::debug_lines_opaque_first(&lines)
            .map(|l| l[6].to_bits())
            .collect();
        assert_eq!(order, [0xFFFF_FFFF, 0xFFFF_FF00, 0x7FFF_0000]);
    }
    use crate::gfx::static_entity_shader;

    fn adapter(device_type: wgpu::DeviceType) -> wgpu::AdapterInfo {
        wgpu::AdapterInfo {
            name: "test adapter".into(),
            vendor: 0,
            device: 0,
            device_type,
            device_pci_bus_id: String::new(),
            driver: String::new(),
            driver_info: String::new(),
            backend: wgpu::Backend::Vulkan,
            subgroup_min_size: 0,
            subgroup_max_size: 0,
            transient_saves_memory: None,
            limit_bucket: None,
        }
    }

    #[test]
    fn software_occlusion_culling_is_opt_in() {
        let cpu = adapter(wgpu::DeviceType::Cpu);
        let discrete = adapter(wgpu::DeviceType::DiscreteGpu);
        assert!(!super::occlusion_culling_requested(&cpu, None));
        assert!(super::occlusion_culling_requested(&discrete, None));
        assert!(super::occlusion_culling_requested(&cpu, Some("all")));
        assert!(!super::occlusion_culling_requested(&discrete, Some("0")));
    }

    /// Translucent Batching is offered with indirect multi-draws that aren't OpenGL's, flat
    /// frames (Metal, Intel Gen11/Gen12 on Vulkan) included.
    #[test]
    fn translucent_batching_is_offered_with_indirect_multi_draws_except_on_opengl() {
        let vulkan = adapter(wgpu::DeviceType::DiscreteGpu);
        let mut metal = adapter(wgpu::DeviceType::IntegratedGpu);
        metal.backend = wgpu::Backend::Metal;
        let mut gl = adapter(wgpu::DeviceType::DiscreteGpu);
        gl.backend = wgpu::Backend::Gl;
        let batchable = super::translucent_batchable;
        assert!(batchable(&vulkan, true));
        assert!(batchable(&metal, true));
        assert!(!batchable(&vulkan, false));
        assert!(!batchable(&gl, true));
    }

    /// The two solid passes and the tiled culling gate are for Apple's GPUs only:
    /// Metal is merely the API on an Intel or AMD Mac, which has no tiled-memory
    /// discard penalty. The name is the discriminator Metal leaves us.
    #[test]
    fn tiled_solid_passes_are_for_apple_gpus_on_metal_only() {
        let metal = |name: &str| {
            let mut info = adapter(wgpu::DeviceType::IntegratedGpu);
            info.backend = wgpu::Backend::Metal;
            info.name = name.into();
            info
        };
        let tiled = super::tiled_solid_gpu;
        assert!(tiled(&metal("Apple M4 Pro")));
        assert!(tiled(&metal("Apple M1")));
        assert!(!tiled(&metal("Intel(R) Iris(R) Pro Graphics 655")));
        assert!(!tiled(&metal("Intel Iris Xe Graphics")));
        assert!(!tiled(&metal("AMD Radeon Pro 560")));
        let mut vulkan = metal("Apple M4 Pro");
        vulkan.backend = wgpu::Backend::Vulkan;
        assert!(!tiled(&vulkan));
    }

    /// #18478: translucent sections read the arena page only on OpenGL without indirect
    /// multi-draws (a Radeon HD 5500's last driver), with the page groups they bind; every
    /// other device keeps its vertex buffer draws.
    #[test]
    fn translucent_sections_read_the_page_on_opengl_without_indirect_multi_draws() {
        let vulkan = adapter(wgpu::DeviceType::DiscreteGpu);
        let mut gl = adapter(wgpu::DeviceType::DiscreteGpu);
        gl.backend = wgpu::Backend::Gl;
        let pulled = super::translucent_pulled;
        assert!(pulled(&gl, false, true));
        assert!(!pulled(&gl, true, true));
        assert!(!pulled(&gl, false, false));
        assert!(!pulled(&vulkan, false, true));
        // Their quads are in the section arena there: Translucent Batching is not offered.
        assert!(!super::translucent_batchable(&gl, false));
    }

    /// GPU culling is offered where the device draws counts the GPU wrote and runs compute
    /// shaders with storage buffers enough, where Translucent Batching is (indirect
    /// multi-draws that aren't OpenGL's) and vanilla frames are never drawn flat, and never
    /// on Intel Gen11/Gen12's Vulkan driver, whose draws read instance-rate origins from the
    /// wrong first instance, even with flat draws off there, nor on DX12 with flat page
    /// groups, whose count draws leave the base vertex out of the pulled pipelines'
    /// `vertex_index`.
    #[test]
    fn gpu_culling_is_offered_where_counts_are_drawn_and_vanilla_never_draws_flat() {
        let vulkan = adapter(wgpu::DeviceType::DiscreteGpu);
        let mut gl = adapter(wgpu::DeviceType::DiscreteGpu);
        gl.backend = wgpu::Backend::Gl;
        let mut dx12 = adapter(wgpu::DeviceType::DiscreteGpu);
        dx12.backend = wgpu::Backend::Dx12;
        let mut intel = adapter(wgpu::DeviceType::IntegratedGpu);
        (intel.vendor, intel.device) = (0x8086, 0x9a49); // Tiger Lake
        let counts = wgpu::Features::MULTI_DRAW_INDIRECT_COUNT;
        let compute = wgpu::DownlevelFlags::COMPUTE_SHADERS;
        let storage = |buffers| wgpu::Limits {
            max_storage_buffers_per_shader_stage: buffers,
            ..Default::default()
        };
        let offered = |info, features, downlevel, buffers, multi_draw, flat| {
            super::gpu_culling::supported(
                info,
                features,
                downlevel,
                &storage(buffers),
                multi_draw,
                flat,
            )
        };
        // No flat draws, or flat draws for a shader pack's terrain alone.
        assert!(offered(&vulkan, counts, compute, 8, true, None));
        assert!(offered(&vulkan, counts, compute, 8, true, Some(usize::MAX)));
        // Vanilla frames drawn flat past MIN_SECTIONS (Metal), or all of them.
        let min = super::flat::MIN_SECTIONS;
        assert!(!offered(&vulkan, counts, compute, 8, true, Some(min)));
        assert!(!offered(&vulkan, counts, compute, 8, true, Some(0)));
        let none = wgpu::Features::empty();
        assert!(!offered(&vulkan, none, compute, 8, true, None));
        let no_compute = wgpu::DownlevelFlags::empty();
        assert!(!offered(&vulkan, counts, no_compute, 8, true, None));
        assert!(!offered(&vulkan, counts, compute, 7, true, None));
        assert!(!offered(&vulkan, counts, compute, 8, false, None));
        assert!(!offered(&gl, counts, compute, 8, true, None));
        assert!(!offered(&intel, counts, compute, 8, true, None));
        assert!(offered(&dx12, counts, compute, 8, true, None));
        assert!(!offered(&dx12, counts, compute, 8, true, Some(usize::MAX)));
        // The settings offer it there, but not on a software adapter (WARP, lavapipe),
        // whose pass would run on the CPU, and they say why not on DX12 with flat page groups.
        use crate::graphics::GpuCullingOffer as O;
        let offer = super::gpu_culling::offer;
        assert_eq!(offer(&vulkan, true, true), O::Offered);
        assert_eq!(
            offer(&adapter(wgpu::DeviceType::IntegratedGpu), true, false),
            O::Offered
        );
        assert_eq!(
            offer(&adapter(wgpu::DeviceType::Cpu), true, false),
            O::Software
        );
        assert_eq!(offer(&vulkan, false, false), O::Unsupported);
        assert_eq!(
            offer(&adapter(wgpu::DeviceType::Cpu), false, false),
            O::Unsupported
        );
        assert_eq!(offer(&dx12, true, false), O::Offered);
        assert_eq!(offer(&dx12, false, true), O::Dx12);
    }

    /// The pack-flat rule: with Translucent Batching translucent quads have an arena of
    /// their own, unless a shader pack's terrain programs or its shadow pass alone can
    /// draw flat (a pack picked and not loaded yet counts as drawing terrain).
    #[test]
    fn translucent_quads_stay_in_the_section_arena_while_a_pack_can_draw_flat() {
        // (batching, flat draws, the pack's terrain, its shadow pass)
        let split = super::translucent_split;
        assert!(split(true, true, false, false));
        assert!(!split(true, true, true, false));
        assert!(!split(true, true, false, true));
        assert!(!split(true, true, true, true));
        // Without flat draws, or with them off, the pack draws per section, from either.
        assert!(split(true, false, true, true));
        assert!(!split(false, true, false, false));
        assert!(!split(false, false, false, false));
    }

    /// No large translucent page starts to shrink until `SHRINK_SETTLE` after terrain
    /// last arrived, nor in a frame `compact_arena` copied in; terrain arriving after
    /// a try that found no room does not cut its `SHRINK_RETRY` short. Only starts
    /// wait: a move under way finishes, or its page would stay closed while the new
    /// one fills.
    #[test]
    fn shrinking_starts_once_terrain_has_settled() {
        use super::{COMPACT_BUDGET, SHRINK_RETRY, SHRINK_SETTLE, ShrinkGate};
        use std::time::{Duration, Instant};
        let (now, ms) = (Instant::now(), Duration::from_millis(1));
        let mut gate = ShrinkGate::default();
        assert!(gate.may_start(now, COMPACT_BUDGET));
        assert!(!gate.may_start(now, COMPACT_BUDGET - 1));
        gate.wait(now, SHRINK_SETTLE);
        assert!(!gate.may_start(now + SHRINK_SETTLE - ms, COMPACT_BUDGET));
        assert!(gate.may_start(now + SHRINK_SETTLE, COMPACT_BUDGET));
        gate.wait(now, SHRINK_RETRY);
        gate.wait(now + ms, SHRINK_SETTLE);
        assert!(!gate.may_start(now + SHRINK_RETRY - ms, COMPACT_BUDGET));
        assert!(gate.may_start(now + SHRINK_RETRY, COMPACT_BUDGET));
    }

    #[test]
    fn new_section_meshes_wait_but_remeshes_do_not_extend_the_gate() {
        use super::{COMPACT_BUDGET, SHRINK_SETTLE, ShrinkGate};
        use std::time::{Duration, Instant};
        let (now, ms) = (Instant::now(), Duration::from_millis(1));
        let mut gate = ShrinkGate::default();

        // This gate applies to every new section, including solid-only meshes.
        gate.mesh_arrived(now, false);
        let remesh = now + SHRINK_SETTLE - ms;
        gate.mesh_arrived(remesh, true);
        assert!(!gate.may_start(remesh, COMPACT_BUDGET));
        assert!(gate.may_start(now + SHRINK_SETTLE, COMPACT_BUDGET));
    }

    #[test]
    fn the_mirror_sees_each_point_where_its_reflection_is() {
        use glam::{Mat4, Vec3, Vec4};
        let view_proj = super::world_projection(70.0, 1.5, 512.0)
            * Mat4::look_to_rh(Vec3::ZERO, Vec3::new(0.3, -0.4, -1.0), Vec3::Y);
        let plane = -3.25;
        let mirror = super::view::mirror_view_projection(view_proj, plane);
        for p in [Vec3::new(1.0, 2.0, -9.0), Vec3::new(-4.0, -1.5, -20.0)] {
            let reflected = Vec3::new(p.x, 2.0 * plane - p.y, p.z);
            let a = mirror * Vec4::from((p, 1.0));
            let b = view_proj * Vec4::from((reflected, 1.0));
            assert!((a - b).abs().max_element() < 1e-4, "{a} {b}");
        }
    }
    #[test]
    fn the_mirrors_sky_rays_are_the_cameras_reflected() {
        use glam::{Mat4, Vec3, Vec4};
        // A camera looking down: its mirror looks up, by as much.
        let forward = Vec3::new(0.3, -0.64, -1.0).normalize();
        let view = Mat4::look_to_rh(Vec3::ZERO, forward, Vec3::Y);
        let mirrored = super::view::mirror_inverse_view(view.inverse().to_cols_array_2d(), -3.25);
        let ray = Mat4::from_cols_array_2d(&mirrored) * Vec4::new(0.0, 0.0, -1.0, 0.0);
        let reflected = Vec3::new(forward.x, -forward.y, forward.z);
        assert!((ray.truncate() - reflected).length() < 1e-5, "{ray}");
        // The view's origin, the camera, goes to the mirror's eye.
        let eye = Mat4::from_cols_array_2d(&mirrored) * Vec4::W;
        assert!(
            (eye.truncate() - Vec3::new(0.0, -6.5, 0.0)).length() < 1e-5,
            "{eye}"
        );
    }
    #[test]
    fn scaled_screenshots_follow_resolution_scale_and_quality_within_limits() {
        use super::scaled_screenshot_factor as factor;
        let big = u64::MAX / 2;
        // The window's size at 100% and 1x; Resolution Scale below 100% stays the window's.
        assert_eq!(factor([1920, 1080], 1.0, 1, 16384, big), 1.0);
        assert_eq!(factor([1920, 1080], 0.5, 1, 16384, big), 1.0);
        // The game's resolution, times the quality.
        assert_eq!(factor([1920, 1080], 2.0, 1, 16384, big), 2.0);
        assert_eq!(factor([1920, 1080], 1.5, 4, 16384, big), 6.0);
        assert_eq!(factor([1920, 1080], 0.5, 8, 16384, big), 8.0);
        // Cut to the largest texture side: 3840 * 4.266 = 16384.
        let f = factor([3840, 2160], 1.0, 8, 16384, big);
        assert!(
            (3840.0 * f) as u32 <= 16384 && (3840.0 * f) as u32 > 16300,
            "{f}"
        );
        // Cut to the largest buffer: 256 MiB holds about 3.8x of 1080p's readback.
        let max = 256 << 20;
        let f = factor([1920, 1080], 1.0, 8, 16384, max);
        let [w, h] = [1920, 1080].map(|s| (s as f32 * f) as u32);
        assert!(u64::from(super::padded_row(w)) * u64::from(h) <= max, "{f}");
        assert!(f > 3.7, "{f}");
    }
    #[test]
    fn drawable_size_skips_minimized_and_oversized_windows() {
        use super::drawable_size;
        assert!(drawable_size(1280, 720, 8192));
        assert!(drawable_size(1, 1, 8192));
        assert!(drawable_size(8192, 8192, 8192));
        // Minimized.
        assert!(!drawable_size(0, 720, 8192));
        assert!(!drawable_size(1280, 0, 8192));
        assert!(!drawable_size(0, 0, 8192));
        // One past the device's largest texture.
        assert!(!drawable_size(8193, 720, 8192));
        assert!(!drawable_size(1280, 8193, 8192));
        // The crash: a window `SetWindowPos` made 65535 pixels tall, on an RTX 5080 (32768).
        assert!(!drawable_size(984, 65496, 32768));
        assert!(!drawable_size(984, u32::MAX, 32768));
    }

    #[test]
    fn same_size_resize_skips_reconfigure_when_configured() {
        use super::resize_needs_reconfigure;
        assert!(!resize_needs_reconfigure(
            [1920, 1080],
            [1920, 1080],
            false,
            true
        ));
        assert!(resize_needs_reconfigure(
            [1920, 1080],
            [1280, 1080],
            false,
            true
        ));
        assert!(resize_needs_reconfigure(
            [1920, 1080],
            [1920, 720],
            false,
            true
        ));
        // Retry if the last configure failed, or if an offscreen target hasn't been made yet.
        assert!(resize_needs_reconfigure(
            [1920, 1080],
            [1920, 1080],
            true,
            true
        ));
        assert!(resize_needs_reconfigure(
            [1920, 1080],
            [1920, 1080],
            false,
            false
        ));
    }

    #[test]
    fn os_luminances_become_auto_values() {
        use super::os_reported;
        use crate::graphics::Reported;
        let info = |max, white| wgpu::DisplayHdrInfo {
            luminance: Some(wgpu::DisplayLuminance {
                max_nits: max,
                sdr_white_nits: white,
                ..Default::default()
            }),
            ..Default::default()
        };
        // Windows' SDR content brightness slider runs 80..480 nits.
        assert_eq!(
            os_reported(&info(Some(998.4), Some(240.0))),
            Some(Reported {
                paper_white: 240,
                peak: 998,
                peak_guessed: true,
            })
        );
        assert_eq!(
            os_reported(&info(Some(120.0), Some(1000.0))),
            Some(Reported {
                paper_white: 480,
                peak: 480,
                peak_guessed: true,
            })
        );
        // White above the calibrated peak (a Samsung QD-OLED's 380, the slider at 456).
        assert_eq!(
            os_reported(&info(Some(380.0), Some(456.0))),
            Some(Reported {
                paper_white: 456,
                peak: 456,
                peak_guessed: true,
            })
        );
        assert_eq!(os_reported(&info(Some(1000.0), None)), None);
        assert_eq!(os_reported(&info(Some(f32::NAN), Some(80.0))), None);
        assert_eq!(os_reported(&wgpu::DisplayHdrInfo::default()), None);
    }
    #[test]
    fn system_hdr_changes_are_kept_without_luminance_changes() {
        let reading = |hdr| {
            super::DisplayReading::os(&wgpu::DisplayHdrInfo {
                coarse: Some(wgpu::DisplayCoarseRange {
                    high_dynamic_range: hdr,
                    ..Default::default()
                }),
                headroom: Some(wgpu::DisplayHeadroom {
                    potential: hdr.map(|on| if on { 2.0 } else { 1.0 }),
                    ..Default::default()
                }),
                ..Default::default()
            })
        };
        let off = reading(Some(false));
        let on = reading(Some(true));
        let unknown = reading(None);
        assert_eq!(on.hdr, Some(true));
        assert_eq!(off.hdr, Some(false));
        assert_eq!(unknown.hdr, None);
        assert_eq!(on.luminance, None); // macOS reports EDR headroom, not absolute nits.
        assert_ne!(on, off);
        assert_ne!(off, unknown);
    }
    #[test]
    fn macos_hdr_uses_potential_instead_of_brightness_dependent_current() {
        let info = |current, potential| wgpu::DisplayHdrInfo {
            headroom: Some(wgpu::DisplayHeadroom {
                current: Some(current),
                potential,
                ..Default::default()
            }),
            coarse: Some(wgpu::DisplayCoarseRange {
                high_dynamic_range: Some(current > 1.0),
                ..Default::default()
            }),
            ..Default::default()
        };
        for current in [1.0, 2.0, 4.0] {
            assert_eq!(super::macos_hdr(&info(current, Some(2.0))), Some(true));
            assert_eq!(super::macos_hdr(&info(current, Some(1.0))), Some(false));
        }
        for potential in [
            None,
            Some(0.0),
            Some(-1.0),
            Some(f32::NAN),
            Some(f32::INFINITY),
        ] {
            assert_eq!(super::macos_hdr(&info(4.0, potential)), None);
        }
    }
    #[test]
    fn surface_is_8_bit_and_not_srgb() {
        use super::surface_format;
        use wgpu::TextureFormat::{Bgra8Unorm, Bgra8UnormSrgb, Rgba8Unorm, Rgba16Float};
        // RADV's Wayland surfaces list the linear fp16 format first; choosing it makes the
        // compositor read gamma-encoded values as linear light.
        assert_eq!(
            surface_format(&[Rgba16Float, Bgra8UnormSrgb, Bgra8Unorm], Bgra8UnormSrgb),
            Bgra8Unorm
        );
        assert_eq!(
            surface_format(&[Bgra8UnormSrgb, Rgba8Unorm], Bgra8UnormSrgb),
            Rgba8Unorm
        );
        assert_eq!(surface_format(&[Rgba16Float], Bgra8UnormSrgb), Rgba16Float);
    }
    /// A Wayland surface on a compositor with colour management, as wgpu lists it (Mesa 26.2
    /// ANV on an Intel HD 620 under weston 16): wide formats first. The pre-#1075 choice,
    /// the first non-sRGB format, took `Rgba16Float` and the window looked washed out, as if
    /// under a white overlay (#1007); XWayland lists no such format, which is why it looked fine.
    #[test]
    fn a_colour_managed_wayland_surface_still_gets_8_bit() {
        use super::surface_format;
        use wgpu::TextureFormat::*;
        let wayland = [
            Rgba16Float,
            Rgba16Unorm,
            Rgb10a2Unorm,
            Bgra8UnormSrgb,
            Bgra8Unorm,
            Rgba8UnormSrgb,
            Rgba8Unorm,
        ];
        assert_eq!(surface_format(&wayland, Bgra8UnormSrgb), Bgra8Unorm);
        // Without Bgra8: Rgba8, still not a 16- or 10-bit format.
        let without_bgra = [
            Rgba16Float,
            Rgba16Unorm,
            Rgb10a2Unorm,
            Rgba8UnormSrgb,
            Rgba8Unorm,
        ];
        assert_eq!(surface_format(&without_bgra, Rgba8UnormSrgb), Rgba8Unorm);
    }
    /// Without a 0.2 pack or the layered HDR frame, or on a device that draws no float frame,
    /// the frame is the swapchain's 8-bit format, HDR offered or not.
    #[test]
    fn the_frame_is_the_swapchains_without_a_float_frame() {
        use super::frame_format;
        use wgpu::TextureFormat::{Bgra8Unorm, Bgra8UnormSrgb, Rgba8Unorm};
        for linear in [
            (false, false, false),
            (false, false, true),
            (true, false, false),
            (false, true, false),
            (true, true, false),
        ] {
            for hdr_offered in [false, true] {
                assert_eq!(
                    frame_format(hdr_offered, Bgra8UnormSrgb, linear),
                    Bgra8Unorm
                );
                assert_eq!(frame_format(hdr_offered, Rgba8Unorm, linear), Rgba8Unorm);
            }
        }
    }
    /// A shader API 0.2 pack picked gets the float frame wherever the device draws it, HDR on
    /// or off.
    #[test]
    fn a_0_2_pack_gets_the_float_frame_where_the_device_draws_it() {
        use super::{LINEAR_FRAME, frame_format};
        use wgpu::TextureFormat::Bgra8UnormSrgb;
        for hdr_offered in [false, true] {
            assert_eq!(
                frame_format(hdr_offered, Bgra8UnormSrgb, (true, false, true)),
                LINEAR_FRAME
            );
        }
    }
    /// HDR on without a pack gets the float frame where the surface offers HDR output; where
    /// it doesn't, the frame is the swapchain's.
    #[test]
    fn hdr_without_a_pack_gets_the_float_frame_where_hdr_output_is_offered() {
        use super::{LINEAR_FRAME, frame_format};
        use wgpu::TextureFormat::{Bgra8Unorm, Bgra8UnormSrgb};
        assert_eq!(
            frame_format(true, Bgra8UnormSrgb, (false, true, true)),
            LINEAR_FRAME
        );
        assert_eq!(
            frame_format(false, Bgra8UnormSrgb, (false, true, true)),
            Bgra8Unorm
        );
    }
    /// What `draws_frame` needs of the float frame: the usages and flags every pass takes of
    /// it. Missing any one of them keeps the 8-bit frame.
    #[test]
    fn the_float_frame_needs_every_usage_and_flag_the_passes_take() {
        use super::draws_frame;
        use wgpu::{TextureFormatFeatureFlags as Fl, TextureUsages as U};
        let usages = U::RENDER_ATTACHMENT | U::TEXTURE_BINDING | U::COPY_SRC | U::COPY_DST;
        let flags = Fl::BLENDABLE | Fl::FILTERABLE;
        let format = |allowed_usages, flags| wgpu::TextureFormatFeatures {
            allowed_usages,
            flags,
        };
        // A desktop GPU: all of it, and more.
        assert!(draws_frame(format(
            usages | U::STORAGE_BINDING,
            flags | Fl::MULTISAMPLE_X4
        )));
        // A downlevel device reports no usages at all for a format it lacks.
        assert!(!draws_frame(format(U::empty(), Fl::empty())));
        for usage in [
            U::RENDER_ATTACHMENT,
            U::TEXTURE_BINDING,
            U::COPY_SRC,
            U::COPY_DST,
        ] {
            assert!(!draws_frame(format(usages - usage, flags)));
        }
        for flag in [Fl::BLENDABLE, Fl::FILTERABLE] {
            assert!(!draws_frame(format(usages, flags - flag)));
        }
    }
    #[test]
    fn special_material_batches_preserve_quad_order_and_offsets() {
        let quad = |layer, id| {
            [super::Vertex {
                pos: [0.0; 3],
                uv: [0.0; 2],
                layer,
                color: 0xffff_ffff,
                light: id,
                normal: [0; 4],
                glint_uv: [0.0, 0.0],
            }; 4]
        };
        let entities: Vec<_> = [
            (0, 0),
            (14, 9),
            (4, 1),
            (11, 2),
            (15, 10),
            (7, 3),
            (35, 11),
            (4, 4),
            (12, 7),
        ]
        .into_iter()
        .flat_map(|(layer, id)| quad(layer, id))
        .collect();
        let mut batch = super::EntityBatch::default();
        let counts = batch.update(&entities, &quad(3, 5), &quad(0, 6), &quad(0, 8), false);
        let vertices = &batch.combined;
        assert_eq!(
            counts,
            [4, 1, 1, 1, 0, 0, 1, 1, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0]
        );
        assert_eq!(
            vertices
                .as_chunks::<4>()
                .0
                .iter()
                .map(|q| q[0].light)
                .collect::<Vec<_>>(),
            [0, 1, 3, 4, 11, 2, 7, 9, 10, 5, 6, 8]
        );
    }
    #[test]
    fn software_adapters_are_last_resort() {
        use super::is_software;
        assert!(is_software(wgpu::DeviceType::Cpu));
        assert!(!is_software(wgpu::DeviceType::DiscreteGpu));
        assert!(!is_software(wgpu::DeviceType::IntegratedGpu));
        assert!(!is_software(wgpu::DeviceType::VirtualGpu));
    }
    #[test]
    fn auto_uses_directx_12_first_on_windows_arm64() {
        use super::{GraphicsApi, backend_order};
        use wgpu::Backends;
        let order = |api, os, arch| backend_order(api, os, arch, false);
        assert_eq!(
            order(GraphicsApi::Auto, "windows", "x86_64"),
            [Backends::VULKAN, Backends::DX12, Backends::GL]
        );
        assert_eq!(
            order(GraphicsApi::Auto, "windows", "aarch64"),
            [Backends::DX12, Backends::VULKAN, Backends::GL]
        );
        assert_eq!(
            order(GraphicsApi::Vulkan, "windows", "aarch64"),
            [Backends::VULKAN]
        );
        assert_eq!(
            order(GraphicsApi::Dx12, "windows", "aarch64"),
            [Backends::DX12]
        );
        assert_eq!(
            order(GraphicsApi::OpenGl, "windows", "aarch64"),
            [Backends::GL]
        );
        assert_eq!(
            order(GraphicsApi::Auto, "linux", "x86_64"),
            [Backends::VULKAN, Backends::GL]
        );
        assert_eq!(
            order(GraphicsApi::Dx12, "linux", "x86_64"),
            [Backends::VULKAN]
        );
        assert_eq!(
            order(GraphicsApi::OpenGl, "linux", "x86_64"),
            [Backends::GL]
        );
        // WGPU_BACKEND picks the backends itself; macOS has Metal only.
        for api in GraphicsApi::ALL {
            assert_eq!(
                backend_order(api, "windows", "aarch64", true),
                [Backends::default()]
            );
            assert_eq!(order(api, "macos", "aarch64"), [Backends::default()]);
        }
    }
    #[test]
    fn a_chosen_api_without_a_gpu_tries_the_others_before_software() {
        use super::{GraphicsApi, device_search};
        use wgpu::Backends;
        let (v, d, g) = (Backends::VULKAN, Backends::DX12, Backends::GL);
        let search = |api, os, arch| device_search(api, os, arch, false);
        // #18291: DirectX 12, which the launcher picks after Vulkan or OpenGL crashed in the
        // driver, never goes back to either: its GPU, then WARP.
        assert_eq!(
            search(GraphicsApi::Dx12, "windows", "x86_64"),
            [(vec![d], false), (vec![d], true)]
        );
        assert_eq!(
            search(GraphicsApi::Vulkan, "windows", "x86_64"),
            [(vec![v], false), (vec![d, g], false), (vec![v], true)]
        );
        assert_eq!(
            search(GraphicsApi::Auto, "windows", "x86_64"),
            [(vec![v, d, g], false), (vec![v, d, g], true)]
        );
        assert_eq!(
            search(GraphicsApi::Auto, "windows", "aarch64"),
            [(vec![d, v, g], false), (vec![d, v, g], true)]
        );
        assert_eq!(
            search(GraphicsApi::OpenGl, "linux", "x86_64"),
            [(vec![g], false), (vec![v], false), (vec![g], true)]
        );
        // WGPU_BACKEND and macOS: one set of backends, nothing else to try.
        let all = Backends::default();
        for (os, env) in [("windows", true), ("macos", false)] {
            assert_eq!(
                device_search(GraphicsApi::Vulkan, os, "x86_64", env),
                [(vec![all], false), (vec![all], true)]
            );
        }
    }
    /// The second try at a backend shows the adapters wgpu hides for reporting
    /// no Vulkan conformance version (Mesa's hasvk, which drives Ivy Bridge and
    /// Haswell, reports 0.0.0.0 and works).
    #[test]
    fn the_second_try_at_a_backend_shows_nonconformant_adapters() {
        let shown = |allow| {
            super::instance_descriptor(wgpu::Backends::VULKAN, None, allow, wgpu::Dx12Compiler::Fxc)
                .flags
                .contains(wgpu::InstanceFlags::ALLOW_UNDERLYING_NONCOMPLIANT_ADAPTER)
        };
        assert!(shown(true));
        // The first try keeps wgpu's own filtering, unless `with_env` turns the
        // flag on from the environment (WGPU_ALLOW_UNDERLYING_NONCOMPLIANT_ADAPTER).
        if std::env::var_os("WGPU_ALLOW_UNDERLYING_NONCOMPLIANT_ADAPTER").is_none() {
            assert!(!shown(false));
        }
    }
    /// Every WGSL shader file translates to HLSL as wgpu's DirectX 12 backend
    /// writes it for FXC (shader model 5.1), entry point by entry point, and
    /// every shader the OpenGL backend runs also translates to GLSL.
    #[test]
    #[ignore = "daily"]
    fn shaders_translate_to_hlsl_for_directx_12_and_glsl_for_opengl() {
        fn wgsl_files(dir: &std::path::Path, out: &mut Vec<std::path::PathBuf>) {
            for entry in std::fs::read_dir(dir).unwrap() {
                let path = entry.unwrap().path();
                if path.is_dir() {
                    wgsl_files(&path, out);
                } else if path.extension().is_some_and(|e| e == "wgsl") {
                    out.push(path);
                }
            }
        }
        let mut files = Vec::new();
        wgsl_files(
            std::path::Path::new(concat!(env!("CARGO_MANIFEST_DIR"), "/src")),
            &mut files,
        );
        assert!(files.len() >= 10, "{files:?}");
        // Improved transparency's files are appended to terrain.wgsl and entity.wgsl.
        let mut sources: Vec<(std::path::PathBuf, String)> = Vec::new();
        for path in files {
            let text = std::fs::read_to_string(&path).unwrap();
            let name = path.file_name().and_then(|n| n.to_str()).unwrap_or("");
            if name == "oit.wgsl" || name == "gpu_occlusion.wgsl" || name == "hdr_light.wgsl" {
                // The shared maths: it needs the file it is appended to. GPU culling's
                // occlusion test is appended to gpu_culling.wgsl, on Vulkan alone.
                continue;
            } else if name == "rt_unpack.wgsl" || name == "terrain_mesh.wgsl" {
                // Appended to terrain.wgsl (`rt::scene`'s `Unpacker` and `mesh_shader`), on
                // ray tracing or mesh-shader devices.
                continue;
            } else if name == "terrain.wgsl"
                || name == "entity.wgsl"
                || name == "stars.wgsl"
                || name == "custom_sky.wgsl"
                || name == "border.wgsl"
                || name == "world_primitives.wgsl"
            {
                let base = super::wgsl_prefix::HDR_LIGHT.to_owned() + &text;
                sources.push((path, crate::overlay::wgsl_constants() + &base));
            } else if name == "hdr.wgsl" {
                sources.push((path, super::hdr::shader()));
            } else if name == "hdr_stats.wgsl" {
                sources.push((path, super::hdr_stats::shader()));
            } else if name == "oit_world.wgsl" {
                let base = super::terrain_shader() + include_str!("oit.wgsl");
                sources.push((path, base + &text));
            } else if name == "oit_features.wgsl" {
                let base = super::entity_shader() + include_str!("oit.wgsl");
                sources.push((path, base + &text));
            } else if name == "static_entity.wgsl" {
                sources.push((path, static_entity_shader()));
            } else if name == "prepared_model.wgsl" {
                sources.push((
                    path,
                    super::entity_shader() + include_str!("prepared_model.wgsl"),
                ));
            } else if name == "visbuffer.wgsl" {
                // Appended to terrain.wgsl (gfx/visbuffer.rs).
                sources.push((path, super::terrain_shader() + &text));
            } else if name == "oit_border.wgsl" {
                let base = super::border_shader() + include_str!("oit.wgsl");
                sources.push((path, base + &text));
            } else if name == "oit_clouds.wgsl" {
                let base = super::entity_shader() + include_str!("oit.wgsl");
                sources.push((path, base + &text));
            } else {
                sources.push((path, text));
            }
        }
        // The default override specializes written light away. Translate its active form too.
        let written: Vec<_> = sources
            .iter()
            .filter(|(path, _)| {
                matches!(
                    path.file_name().and_then(|n| n.to_str()),
                    Some("terrain.wgsl" | "entity.wgsl" | "stars.wgsl" | "custom_sky.wgsl")
                )
            })
            .map(|(path, source)| {
                (
                    path.clone(),
                    source.replace(
                        "override HDR_WRITE_LIGHT: bool = false;",
                        "override HDR_WRITE_LIGHT: bool = true;",
                    ),
                )
            })
            .collect();
        sources.extend(written);
        let mut glsl_checked = 0;
        // Shaders the OpenGL backend runs must translate: skipping the ones
        // that fail hides exactly the bug where a shader GL needs cannot
        // compile (#9448).
        let mut glsl_failed = Vec::new();
        let mut translated = std::collections::HashSet::new();
        for (path, text) in sources {
            // entity.wgsl comes after the overlay's constants (entity_shader).
            let module = naga::front::wgsl::parse_str(&text)
                .or_else(|_| {
                    naga::front::wgsl::parse_str(&(crate::overlay::wgsl_constants() + &text))
                })
                .unwrap_or_else(|e| panic!("{}: {e}", path.display()));
            let info = naga::valid::Validator::new(
                naga::valid::ValidationFlags::all(),
                naga::valid::Capabilities::all(),
            )
            .validate(&module)
            .unwrap_or_else(|e| panic!("{}: {e:?}", path.display()));
            // A select between integer vectors on a vector of bools becomes GLSL's
            // mix(uvec3, uvec3, bvec3) (GLSL 4.5 or EXT_shader_integer_mix). Old AMD OpenGL
            // drivers (Radeon HD 7400M, driver 15.301) pick the float overload and refuse to
            // compile the terrain shader (#9892). Scalar selects become `?:` and work everywhere.
            let functions = module
                .functions
                .iter()
                .map(|(handle, f)| (f, &info[handle]))
                .chain(
                    module
                        .entry_points
                        .iter()
                        .enumerate()
                        .map(|(i, e)| (&e.function, info.get_entry_point(i))),
                );
            for (function, function_info) in functions {
                for (handle, expression) in function.expressions.iter() {
                    let naga::Expression::Select {
                        condition, accept, ..
                    } = *expression
                    else {
                        continue;
                    };
                    let vector_of = |h: naga::Handle<naga::Expression>| match *function_info[h]
                        .ty
                        .inner_with(&module.types)
                    {
                        naga::TypeInner::Vector { scalar, .. } => Some(scalar.kind),
                        _ => None,
                    };
                    assert!(
                        vector_of(condition).is_none()
                            || !matches!(
                                vector_of(accept),
                                Some(naga::ScalarKind::Uint | naga::ScalarKind::Sint)
                            ),
                        "{} {:?}: select between integer vectors ({handle:?}): use scalar selects",
                        path.display(),
                        function.name
                    );
                }
            }
            for entry in &module.entry_points {
                let (module, info) = naga::back::pipeline_constants::process_overrides(
                    &module,
                    &info,
                    Some((entry.stage, &entry.name)),
                    &Default::default(),
                )
                .unwrap();
                let mut hlsl = String::new();
                naga::back::hlsl::Writer::new(
                    &mut hlsl,
                    &naga::back::hlsl::Options::default(),
                    &naga::back::hlsl::PipelineOptions {
                        entry_point: Some((entry.stage, entry.name.clone())),
                        multisampled: false,
                    },
                )
                .write(&module, &info, None)
                .unwrap_or_else(|e| panic!("{} {}: {e}", path.display(), entry.name));
                assert!(!hlsl.is_empty());
                // OpenGL below 4.3 lacks ARB_arrays_of_arrays (#6267): no nested array may reach it.
                // Compute and storage-buffer shaders (culling, frame generation) never run on GL.
                if entry.stage == naga::ShaderStage::Compute
                    || text.contains("var<storage")
                    || text.contains("var<workgroup>")
                {
                    continue;
                }
                for version in [330, 400] {
                    let mut glsl = String::new();
                    let glsl_result = naga::back::glsl::Writer::new(
                        &mut glsl,
                        &module,
                        &info,
                        &naga::back::glsl::Options {
                            version: naga::back::glsl::Version::Desktop(version),
                            ..Default::default()
                        },
                        &naga::back::glsl::PipelineOptions {
                            shader_stage: entry.stage,
                            entry_point: entry.name.clone(),
                            multiview: None,
                        },
                        Default::default(),
                    )
                    .and_then(|mut w| w.write());
                    let name = path.file_name().and_then(|n| n.to_str()).unwrap_or("");
                    if let Err(e) = glsl_result {
                        glsl_failed.push(format!(
                            "{} {} (GLSL {version}): {e}",
                            path.display(),
                            entry.name
                        ));
                        continue;
                    }
                    translated.insert((name.to_owned(), entry.name.clone()));
                    glsl_checked += 1;
                    assert!(
                        !glsl.contains("ARB_arrays_of_arrays"),
                        "{} {} needs ARB_arrays_of_arrays on GLSL {version}",
                        path.display(),
                        entry.name
                    );
                }
            }
        }
        assert!(
            glsl_failed.is_empty(),
            "shaders the OpenGL backend runs must translate:\n{}",
            glsl_failed.join("\n")
        );
        // These read the world's depth through `textureLoad`; before #9448 their
        // depth binding could not translate, so TAA and the blit never came up. The HUD's
        // CIT glint sampled one image through two samplers until arismoko/horizon#2386.
        for (file, entry) in [
            ("world_post.wgsl", "fs_taa"),
            ("pack_post.wgsl", "fs_blit"),
            ("hud.wgsl", "fs_cit_glint"),
        ] {
            assert!(
                translated.contains(&(file.to_owned(), entry.to_owned())),
                "{file} {entry} must translate to GLSL"
            );
        }
        assert!(glsl_checked >= 10, "{glsl_checked} GLSL translations");
    }
    #[test]
    fn gl_sprite_arrays_are_neither_2d_textures_nor_cube_maps() {
        for (count, gl) in [(1, 2), (2, 2), (5, 5), (6, 7), (12, 13), (2048, 2048)] {
            assert_eq!(super::array_layers(count, true), gl);
            assert_eq!(super::array_layers(count, false), count);
        }
    }
    /// For a pack past eight arrays, terrain.wgsl binds sixteen and samples each of them.
    #[test]
    fn terrain_binds_sixteen_sprite_arrays_for_a_pack_that_needs_them() {
        let source = world_warp::with_warp(
            &(wgsl_prefix::HDR_LIGHT.to_owned()
                + &more_sprite_arrays(include_str!("terrain.wgsl"))),
        );
        let module = naga::front::wgsl::parse_str(&source).unwrap();
        let arrays = module
            .global_variables
            .iter()
            .filter(|(_, v)| v.name.as_deref().is_some_and(|n| n.starts_with("sprites")))
            .count();
        assert_eq!(arrays, MORE_SPRITE_ARRAYS as usize);
        for call in ["textureSampleGrad", "textureSampleLevel"] {
            assert!(source.contains(&format!("case 7u: {{ return {call}(sprites_7,")));
            assert!(source.contains(&format!("default: {{ return {call}(sprites_15,")));
        }
        naga::valid::Validator::new(Default::default(), naga::valid::Capabilities::all())
            .validate(&module)
            .unwrap();
    }

    /// Serializes the tests that note the process-global adapter arrays and wait state
    /// below, so their notes cannot land between another one's asserts.
    static ADAPTER_TEST_LOCK: std::sync::Mutex<()> = std::sync::Mutex::new(());

    /// A resource load fits its block textures into the arrays the opened adapter binds:
    /// eight before any adapter is open and on one that samples fewer than 32 textures per
    /// stage, so the missing texture stands in for the rest instead of the renderer failing.
    #[test]
    fn resource_loads_plan_for_the_opened_adapters_sprite_arrays() {
        let _guard = ADAPTER_TEST_LOCK
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        let split = sprite_split() as usize;
        assert_eq!(crate::sprites::max_layers(), 8 * split, "no adapter yet");
        let limits = |textures| wgpu::Limits {
            max_sampled_textures_per_shader_stage: textures,
            ..wgpu::Limits::default()
        };
        note_adapter_sprite_arrays(&limits(16));
        assert_eq!(crate::sprites::max_layers(), 8 * split);
        note_adapter_sprite_arrays(&limits(32));
        assert_eq!(crate::sprites::max_layers(), 16 * split);
        note_adapter_sprite_arrays(&limits(16));
    }

    /// A resource load that waits for the expected renderer's adapter goes on once the
    /// renderer notes it (#21509).
    #[test]
    fn a_waiting_resource_load_goes_on_once_the_adapter_is_noted() {
        let _guard = ADAPTER_TEST_LOCK
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        // Start from no adapter noted, whatever ran before: otherwise `await_adapter`
        // below returns at once and this test proves nothing.
        *ADAPTER_WAIT
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner) = AdapterWait {
            expected: false,
            noted: false,
        };
        expect_adapter();
        let limits = wgpu::Limits {
            max_sampled_textures_per_shader_stage: 16,
            ..wgpu::Limits::default()
        };
        let renderer = std::thread::spawn(move || {
            std::thread::sleep(std::time::Duration::from_millis(50));
            note_adapter_sprite_arrays(&limits);
        });
        let started = std::time::Instant::now();
        await_adapter();
        assert!(started.elapsed() < ADAPTER_WAIT_LIMIT);
        assert!(ADAPTER_WAIT.lock().unwrap().noted);
        renderer.join().unwrap();
    }

    /// A renderer that isn't built puts the bound arrays back, so the one kept builds
    /// shaders for its own layout; a built one keeps its count.
    #[test]
    fn a_failed_renderer_puts_the_bound_arrays_back() {
        let count = std::sync::atomic::AtomicU32::new(MORE_SPRITE_ARRAYS);
        drop(BoundArrays::set(&count, SPRITE_ARRAYS));
        assert_eq!(count.into_inner(), MORE_SPRITE_ARRAYS);
        let count = std::sync::atomic::AtomicU32::new(SPRITE_ARRAYS);
        let mut built = BoundArrays::set(&count, MORE_SPRITE_ARRAYS);
        built.kept = true;
        drop(built);
        assert_eq!(count.into_inner(), MORE_SPRITE_ARRAYS);
    }

    #[test]
    fn plain_solid_shaders_translate_for_every_backend() {
        // `SolidPipeline::plain` builds terrain.wgsl's solid entries with `HDR_LIGHTING`
        // off on every backend: they must still translate (the other test translates them
        // with the constants' defaults).
        let module = naga::front::wgsl::parse_str(&super::terrain_shader()).unwrap();
        let info = naga::valid::Validator::new(
            naga::valid::ValidationFlags::all(),
            naga::valid::Capabilities::all(),
        )
        .validate(&module)
        .unwrap();
        let stage = naga::ShaderStage::Fragment;
        let constants = [("HDR_LIGHTING".to_owned(), 0.0)].into_iter().collect();
        for entry in ["fs_solid", "fs_opaque"] {
            let (module, info) = naga::back::pipeline_constants::process_overrides(
                &module,
                &info,
                Some((stage, entry)),
                &constants,
            )
            .unwrap();
            let msl = naga::back::msl::write_string(
                &module,
                &info,
                &naga::back::msl::Options {
                    fake_missing_bindings: true,
                    ..Default::default()
                },
                &naga::back::msl::PipelineOptions {
                    entry_point: Some((stage, entry.to_owned())),
                    ..Default::default()
                },
            );
            // Metal compiles the lighting out from this constant.
            assert!(
                msl.unwrap()
                    .0
                    .contains("constant bool HDR_LIGHTING = false;"),
                "{entry}"
            );
            let mut hlsl = String::new();
            naga::back::hlsl::Writer::new(
                &mut hlsl,
                &Default::default(),
                &naga::back::hlsl::PipelineOptions {
                    entry_point: Some((stage, entry.to_owned())),
                    multisampled: false,
                },
            )
            .write(&module, &info, None)
            .unwrap_or_else(|e| panic!("{entry}: {e}"));
            let mut glsl = String::new();
            naga::back::glsl::Writer::new(
                &mut glsl,
                &module,
                &info,
                &naga::back::glsl::Options {
                    version: naga::back::glsl::Version::Desktop(330),
                    ..Default::default()
                },
                &naga::back::glsl::PipelineOptions {
                    shader_stage: stage,
                    entry_point: entry.to_owned(),
                    multiview: None,
                },
                Default::default(),
            )
            .and_then(|mut w| w.write())
            .unwrap_or_else(|e| panic!("{entry}: {e}"));
        }
    }
    #[test]
    fn entity_shader_validates_with_its_overlay_constants() {
        let module = naga::front::wgsl::parse_str(&super::entity_shader()).unwrap();
        naga::valid::Validator::new(
            naga::valid::ValidationFlags::all(),
            naga::valid::Capabilities::all(),
        )
        .validate(&module)
        .unwrap();
    }
    #[test]
    fn chunk_fade_is_vanillas_get_visibility() {
        use super::{chunk_visibility, fade_millis};
        assert_eq!(fade_millis(0.75), 750);
        assert_eq!(fade_millis(0.0), 0);
        assert_eq!(chunk_visibility(0, 750), 0.0_f32);
        assert_eq!(chunk_visibility(375, 750), 0.5);
        assert_eq!(chunk_visibility(750, 750), 1.0);
        assert_eq!(chunk_visibility(0, 0), 1.0, "Off: whole at once");
        assert_eq!(chunk_visibility(u64::MAX, 750), 1.0);
    }
    /// Iris 1.11.7's terrain `gl_Vertex`, read back by a probe pack of ours, is each block's
    /// position minus the camera with its fraction rounded to 1/65536 block: these are the
    /// fractions (in 65536ths) it implied, for eyes at y 69.62 and 82.92, at x 100.3 and
    /// 40000.3, at z -13.7 and 20000.7, and off the grid by a fraction of a 65536th.
    #[test]
    fn a_shader_pack_s_terrain_is_drawn_from_the_camera_in_65536ths() {
        let eye = |x: f64, feet: f64, z: f64| glam::DVec3::new(x, feet + f64::from(1.62f32), z);
        let cases = [
            (eye(13.5, 68.0, -13.5), [32768.0, 40632.0, 32768.0]),
            (eye(13.5, 81.3, -13.5), [32768.0, 60293.0, 32768.0]),
            (eye(100.3, 90.0, -13.7), [19661.0, 40632.0, 19661.0]),
            (eye(40000.3, 120.0, 20000.7), [19661.0, 40632.0, 45875.0]),
            (
                eye(
                    13.0 + 0.7 / 8192.0,
                    81.0 + 0.3 / 8192.0,
                    -13.0 - 0.6 / 8192.0,
                ),
                [6.0, 40635.0, 65531.0],
            ),
        ];
        for (camera, sixty_fifths) in cases {
            let from = super::pack_terrain_camera(camera);
            let fraction = (from - camera.floor()) * 65536.0;
            assert_eq!(fraction.to_array(), sixty_fifths, "{camera}");
        }
    }
    #[test]
    fn section_instance_carries_the_fade_in_the_step() {
        use super::section_instance;
        let step = 1.0 / crate::mesher::UV_STEPS;
        // Fully visible (the option Off) is exactly the record from before the fade.
        assert_eq!(
            section_instance([1.0, 2.0, 3.0], 0, 1.0),
            [1.0, 2.0, 3.0, step]
        );
        for visibility in [0.0_f32, 0.25, 0.5, 0.999] {
            let w = section_instance([0.0; 3], 0, visibility)[3];
            let bits = w.to_bits();
            assert_eq!(f32::from_bits(bits & 0xff80_0000), step);
            let read = 1.0 - (bits & 0x7f_ffff) as f32 / 8_388_608.0;
            assert!((read - visibility).abs() < 1e-6, "{visibility}: {read}");
        }
        // A section fading in over far terrain keeps its dither code unchanged.
        assert_eq!(section_instance([0.0; 3], 7, 0.5)[3], -(7.0 + step));
    }
    /// A section as `Renderer::upload_mesh` makes one, with `solid` and
    /// `translucent` quads, fading in over far terrain since `fading`.
    pub(super) fn section(
        solid: u32,
        translucent: u32,
        fading: Option<std::time::Instant>,
    ) -> super::SectionGpu {
        super::SectionGpu {
            page: 0,
            start: 0,
            translucent_at: (0, u64::from(solid) * 4),
            solid,
            solid_slots: u64::from(solid) * 4,
            packed_far: false,
            packed: false,
            sides: crate::mesher::Sides::unsorted(solid),
            translucent,
            has_opaque_translucent: translucent > 0,
            sort: super::translucency::SortState::new(Vec::new()),
            sorted_indices: None,
            flat_id: None,
            gpu_id: None,
            gpu_fading: false,
            uploaded: None,
            fading,
            leaving: None,
            animated_layers: Box::new([]),
            ray_looks: Default::default(),
        }
    }
    /// A section's fade (`SectionGpu::drawn_faded`) only ends as time goes on,
    /// never while it leaves or is held, and by its `fade_end`, at most 10 ms
    /// after it has (a fade-in over far terrain is whole 9.4 ms before
    /// `lod::FADE`): fading in over far terrain or not, first uploaded or not,
    /// both, at every chunk fade-in time, in 1 ms steps over 3 s and at its end.
    #[test]
    fn a_fade_ends_by_its_deadline_and_never_comes_back() {
        use super::FadeInputs;
        use crate::fast_hash::{FxHashMap, FxHashSet};
        use std::time::{Duration, Instant};
        let ms = Duration::from_millis;
        // The steps start at `zero`; what began `t` ms before it began off the steps.
        let zero = Instant::now() + Duration::from_secs(3);
        let ago = |t: u64| zero - ms(t) + Duration::from_micros(370);
        let key = (3, 5, -2);
        // Neither leaving nor held, leaving, held, both.
        let states = [(false, false), (true, false), (false, true), (true, true)];
        for fading in [None, Some(0), Some(300), Some(590), Some(700)] {
            for up in [None, Some(0), Some(1), Some(740), Some(2_500)] {
                let uploaded: FxHashMap<_, _> = up.map(|t| (key, ago(t))).into_iter().collect();
                for (leaving, held) in states {
                    let mut s = section(1, 0, fading.map(ago));
                    s.leaving = leaving.then(|| ago(250));
                    let retiring: FxHashSet<_> = held.then_some(key).into_iter().collect();
                    for fade_ms in [0, 1, 50, 300, 750, 2_000] {
                        let case = (fading, up, leaving, held, fade_ms);
                        let at = |now: Instant| FadeInputs {
                            now,
                            fade_ms,
                            uploaded: &uploaded,
                            retiring: &retiring,
                        };
                        let faded = |now: Instant| s.drawn_faded(key, at(now));
                        let end = s.fade_end(key, at(zero));
                        if leaving || held {
                            assert!(end.is_none(), "{case:?}: an end");
                        }
                        let mut was = true;
                        for t in 0..=3_000 {
                            let now = zero + ms(t);
                            let is = faded(now);
                            assert!(was || !is, "{case:?}: faded again at {t} ms");
                            was = is;
                            if leaving || held {
                                assert!(is, "{case:?}: whole at {t} ms");
                            } else if end.is_none_or(|end| now >= end) {
                                assert!(!is, "{case:?}: faded at {t} ms, past its end");
                            }
                        }
                        if let Some(end) = end {
                            assert!(!faded(end), "{case:?}: faded at its end");
                            assert!(faded(end - ms(10)), "{case:?}: whole 10 ms before it");
                        }
                    }
                }
            }
        }
    }
    /// GPU culling's fading sections over 5 s of 16 ms frames, with no device
    /// (`mark_fades`): some 2,000 sections come, fading in as vanilla does or
    /// over far terrain, are meshed again, leave over far terrain, are held while
    /// it comes in and let go, and go, while the chunk fade-in time goes 750 ms,
    /// 2 s, Off and 750 ms. After every frame the GPU keeps only whole sections,
    /// the walk lists every other one, each record's flag is its section's, and
    /// a flagged section that neither leaves nor is held still faded a frame
    /// before. Each kind of event flags sections, and thousands go back. Once
    /// GPU culling is switched off (`forget_records`), every mark is the one a
    /// section has while it is off.
    #[test]
    #[ignore = "daily"]
    fn fading_sections_go_to_the_cpu_and_come_back() {
        use super::{
            FadeInputs, SectionGpu, SectionKey, decide_fade, forget_records, gpu_culling,
            hold_fading, mark_fades,
        };
        use crate::fast_hash::{FxHashMap, FxHashSet};
        use std::time::{Duration, Instant};
        /// The level's sections: those at y -1 and 14 have no record.
        const ROWS: usize = 14;
        const FRAME: Duration = Duration::from_millis(16);
        /// The renderer's sections and what their fades depend on, and GPU
        /// culling's records and ends.
        #[derive(Default)]
        struct Sim {
            sections: super::resident::Resident<SectionGpu>,
            records: gpu_culling::Records,
            fades: gpu_culling::Fades,
            uploaded: FxHashMap<SectionKey, Instant>,
            retiring: FxHashSet<SectionKey>,
        }
        impl Sim {
            /// `Renderer::upload` at `at`: a new section, fading in over far
            /// terrain if `far`, or one meshed again.
            fn upload(&mut self, key: SectionKey, quads: (u32, u32), far: bool, at: Instant) {
                self.retiring.remove(&key);
                let fading = match self.sections.find(key) {
                    Some(old) => old.fading,
                    None => far.then_some(at),
                };
                if fading.is_none() {
                    self.uploaded.entry(key).or_insert(at);
                }
                self.release(key);
                let mut s = section(quads.0, quads.1, fading);
                if s.gpu_recorded(key, ROWS) {
                    if let Some(fade_ms) = self.fades.fade_ms {
                        let f = FadeInputs {
                            now: at,
                            fade_ms,
                            uploaded: &self.uploaded,
                            retiring: &self.retiring,
                        };
                        s.gpu_fading = decide_fade(&s, key, &mut self.fades, f);
                    }
                    s.gpu_id = Some(self.records.insert(s.record(key, None)));
                }
                let marked = s.listed(key, ROWS);
                self.sections.insert_marked(key, s, None, marked);
            }
            /// `Renderer::release_section`.
            fn release(&mut self, key: SectionKey) {
                if let Some(id) = self.sections.remove(key).and_then(|s| s.gpu_id) {
                    self.records.remove(id);
                }
            }
            /// `Renderer::leave_section`: its column gone (`remove_columns`), or
            /// no longer left out by far terrain while held (`set_lod_cutout`).
            fn leave(&mut self, key: SectionKey, at: Instant) {
                self.uploaded.remove(&key);
                if let Some(s) = self.sections.find_mut(key)
                    && s.leaving.is_none()
                {
                    s.leaving = Some(at);
                    hold_fading(&mut self.sections, &mut self.records, key);
                }
            }
            /// `Renderer::remove_columns`' held section: far terrain comes in under it.
            fn hold(&mut self, key: SectionKey) {
                self.uploaded.remove(&key);
                self.retiring.insert(key);
                hold_fading(&mut self.sections, &mut self.records, key);
            }
            fn flagged(&self, key: SectionKey) -> bool {
                self.sections.find(key).is_some_and(|s| s.gpu_fading)
            }
        }
        let mut seed = 0x2545_f491_u32;
        let mut next = move || {
            seed ^= seed << 13;
            seed ^= seed >> 17;
            seed ^= seed << 5;
            seed
        };
        // 16 x 16 columns of sections at y -1 to 14.
        let key = |r: u32| {
            let [x, y, z] = [0, 4, 8].map(|shift| ((r >> shift) % 16) as i32);
            (x, y - 1, z)
        };
        // Solid quads alone, with translucent ones, or translucent ones alone.
        let kinds = [(64, 0), (64, 0), (64, 0), (64, 16), (64, 16), (0, 16)];
        let quads = |r: u32| kinds[r as usize % 6];
        let start = Instant::now();
        let mut sim = Sim::default();
        for r in 0..4_096 {
            if next().is_multiple_of(2) {
                sim.upload(key(r), quads(next()), next().is_multiple_of(2), start);
            }
        }
        // Flags set by an upload, `leave_section`, a held section and a fade-in
        // time (GPU culling switched on in the first frame), and dropped.
        let (mut set_by, mut handed_back) = ([0; 4], 0);
        let mut last = start;
        for frame in 0..=312 {
            let now = start + FRAME * frame;
            for event in 0..12 {
                let at = last + (now - last) * (event + 1) / 13;
                let r = next();
                let k = key(r);
                let was = sim.flagged(k);
                let kind = match (r >> 20) % 16 {
                    0..=7 => {
                        sim.upload(k, quads(r >> 12), (r >> 24).is_multiple_of(2), at);
                        0
                    }
                    8 | 9 => {
                        sim.leave(k, at);
                        1
                    }
                    10 | 11 => {
                        sim.hold(k);
                        2
                    }
                    12 => {
                        // Far terrain no longer leaves a held section's column out.
                        let held = sim.retiring.iter().next().copied();
                        if let Some(held) = held {
                            sim.retiring.remove(&held);
                            sim.leave(held, at);
                        }
                        continue;
                    }
                    _ => {
                        sim.uploaded.remove(&k);
                        sim.release(k);
                        continue;
                    }
                };
                if !was && sim.flagged(k) {
                    set_by[kind] += 1;
                }
            }
            // Those faded out go (`release_left`).
            let gone = |t: Instant| now.saturating_duration_since(t) >= super::lod::FADE;
            let left: Vec<SectionKey> = sim
                .sections
                .iter()
                .filter(|(_, s, _)| s.leaving.is_some_and(gone))
                .map(|(k, ..)| k)
                .collect();
            for k in left {
                sim.release(k);
            }
            let flagged_before: FxHashSet<SectionKey> = sim
                .sections
                .iter()
                .filter(|(_, s, _)| s.gpu_fading)
                .map(|(k, ..)| k)
                .collect();
            let fade_ms = [750, 2_000, 0, 750][frame as usize * 4 / 313];
            let f = FadeInputs {
                now,
                fade_ms,
                uploaded: &sim.uploaded,
                retiring: &sim.retiring,
            };
            mark_fades(&mut sim.sections, &mut sim.records, &mut sim.fades, ROWS, f);
            let a_frame_before = FadeInputs {
                now: now - FRAME,
                ..f
            };
            let mut flagged = 0;
            for (k, s, _) in sim.sections.iter() {
                let marked = sim.sections.is_marked(k);
                assert_eq!(marked, s.listed(k, ROWS), "frame {frame}, {k:?}: its mark");
                // The GPU draws its solid quads whole, or the walk lists it.
                assert!(
                    s.solid == 0 || s.gpu_draws_solid(true) || marked,
                    "frame {frame}, {k:?}: drawn by neither"
                );
                assert!(
                    !s.gpu_draws_solid(true) || !s.drawn_faded(k, f),
                    "frame {frame}, {k:?}: drawn whole by the GPU while it fades"
                );
                if let Some(id) = s.gpu_id {
                    let record = s.record(k, None);
                    assert_eq!(sim.records.at(id), Some(&record), "frame {frame}, {k:?}");
                }
                if s.gpu_fading {
                    flagged += 1;
                    set_by[3] += usize::from(!flagged_before.contains(&k));
                    if s.leaving.is_none() && !sim.retiring.contains(&k) {
                        assert!(
                            s.drawn_faded(k, a_frame_before),
                            "frame {frame}, {k:?}: flagged a frame after its fade"
                        );
                    }
                } else {
                    handed_back += usize::from(flagged_before.contains(&k));
                }
            }
            assert_eq!(sim.records.fading(), flagged, "frame {frame}");
            last = now;
        }
        assert!(set_by.iter().all(|&n| n > 20), "flags set {set_by:?}");
        // Over a thousand: the half of the uploads over far terrain come in whole.
        assert!(handed_back > 1_000, "{handed_back} handed back");
        // Switched off with sections still flagged: none keeps a record or a
        // flag, and each is marked as while GPU culling is off.
        assert!(sim.records.fading() > 0, "none flagged at the end");
        forget_records(&mut sim.sections, ROWS);
        for (k, s, _) in sim.sections.iter() {
            assert!(s.gpu_id.is_none() && !s.gpu_fading, "{k:?}: kept once off");
            let off = s.translucent > 0 || !s.gpu_recorded(k, ROWS);
            assert_eq!(sim.sections.is_marked(k), off, "{k:?}: its mark once off");
        }
    }
    #[test]
    fn terrain_attributes_follow_the_terrain_vertex() {
        use super::TerrainVertex;
        use std::mem::offset_of;
        let offsets = super::TERRAIN_ATTRIBUTES.map(|a| (a.shader_location, a.offset as usize));
        assert_eq!(
            offsets,
            [
                (0, offset_of!(TerrainVertex, pos)),
                (1, offset_of!(TerrainVertex, uv)),
                (2, offset_of!(TerrainVertex, layer)),
                (4, offset_of!(TerrainVertex, light)),
                (3, offset_of!(TerrainVertex, color)),
            ]
        );
        assert_eq!(std::mem::size_of::<TerrainVertex>(), 24);
    }
    #[test]
    fn cracks_multiply_instead_of_covering_the_block() {
        let blend = super::CRUMBLING_BLEND;
        assert_eq!(blend.color.src_factor, wgpu::BlendFactor::Dst);
        assert_eq!(blend.color.dst_factor, wgpu::BlendFactor::Src);
        assert_eq!(blend.alpha.src_factor, wgpu::BlendFactor::One);
        assert_eq!(blend.alpha.dst_factor, wgpu::BlendFactor::Zero);
    }
    #[test]
    fn hdr_screenshots_keep_every_10_bit_step() {
        // Rgb10a2Unorm: red in the low 10 bits, then green, then blue.
        let px = |r: u32, g: u32, b: u32| (r | g << 10 | b << 20 | 3 << 30).to_le_bytes();
        let out = super::hdr10_to_rgb16(&[px(0, 1023, 512)]);
        assert_eq!(out, [0, 0, 0xff, 0xff, 0x80, 0x20]);
        assert_eq!(
            super::hdr_screenshot_path(std::path::Path::new("screenshots/2026-10-28_12.00.00.png")),
            std::path::Path::new("screenshots/2026-10-28_12.00.00-hdr.png")
        );
    }
    #[test]
    fn texture_filtering_samplers() {
        use super::{sampler_anisotropy, sprite_sampler_descriptor};
        // LevelRenderer.chunkLayerSampler: linear both ways, clamped, in every mode.
        for aniso in [1, 8] {
            let d = sprite_sampler_descriptor(aniso);
            assert_eq!(d.mag_filter, wgpu::FilterMode::Linear);
            assert_eq!(d.min_filter, wgpu::FilterMode::Linear);
            assert_eq!(d.mipmap_filter, wgpu::MipmapFilterMode::Linear);
            assert_eq!(d.address_mode_v, wgpu::AddressMode::ClampToEdge);
            assert_eq!(d.anisotropy_clamp, aniso);
        }
        assert_eq!(
            [1, 2, 3].map(sampler_anisotropy),
            [2, 4, 8],
            "Options.maxAnisotropyValue is 1 << bit"
        );
    }
    #[test]
    fn pack_atlas_padding_counts_the_anisotropy_bit_only_when_anisotropic() {
        use super::pack_anisotropy_bit;
        // Vanilla's Stitcher: `anisotropyBit = maxAnisotropyBit` with anisotropic filtering on,
        // else 0; its padding is `1 << mip << max(bit - 1, 0)`, so 2x (bit 1) pads like no
        // anisotropy and 4x/8x (bits 2, 3) pad more.
        assert_eq!([0, 1].map(|f| pack_anisotropy_bit(f, 8)), [0, 0]);
        assert_eq!(
            [2, 4, 8, 16].map(|a| pack_anisotropy_bit(2, a)),
            [1, 2, 3, 4]
        );
        let shift = |f, a| pack_anisotropy_bit(f, a).saturating_sub(1);
        assert_eq!(shift(0, 1), shift(2, 2), "2x pads like no anisotropy");
        assert_eq!(shift(2, 2), 0);
        assert_eq!(shift(2, 4), 1);
        assert_eq!(shift(2, 8), 2);
        use super::pack_atlas_padding_changes;
        assert!(
            !pack_atlas_padding_changes(0, 1, 2, 2),
            "0 -> 2x keeps layout"
        );
        assert!(pack_atlas_padding_changes(0, 1, 2, 4), "0 -> 4x restitches");
        assert!(
            pack_atlas_padding_changes(2, 4, 2, 8),
            "4x -> 8x restitches"
        );
        assert!(
            pack_atlas_padding_changes(2, 8, 0, 1),
            "8x -> none restitches"
        );
        assert!(
            pack_atlas_padding_changes(2, 2, 2, 4),
            "2x -> 4x restitches"
        );
        assert!(!pack_atlas_padding_changes(0, 1, 1, 1), "RGSS keeps layout");
    }
    #[test]
    fn filtering_uniform_precomputes_log2_sprite_size() {
        assert_eq!(super::filtering_uniform(1, 16, 4), [1.0, 16.0, 4.0, 4.0]);
        assert_eq!(super::filtering_uniform(1, 16, 3), [1.0, 16.0, 0.0, 4.0]);
        assert_eq!(super::filtering_uniform(2, 32, 5), [2.0, 32.0, 5.0, 5.0]);
        assert_eq!(super::filtering_uniform(0, 64, 4), [0.0, 64.0, 0.0, 6.0]);
        assert_eq!(super::filtering_uniform(0, 1, 0), [0.0, 1.0, 0.0, 0.0]);
        // Zero width or oversized mip count must never panic or produce NaN/infinity.
        assert_eq!(super::filtering_uniform(1, 0, 4), [1.0, 0.0, 0.0, 0.0]);
        assert_eq!(super::filtering_uniform(1, 16, 32), [1.0, 16.0, 0.0, 4.0]);
        // Non-power-of-two resource pack sprites still store exact f32 log2(width).
        for width in [24u32, 48, 96] {
            let f = super::filtering_uniform(1, width, 2);
            assert_eq!(f[1], width as f32);
            assert_eq!(f[2], 0.0);
            assert_eq!(f[3].to_bits(), (width as f32).log2().to_bits());
        }
    }
    #[test]
    fn packed_corner_shift_div_255_and_axis_unpack_are_bit_exact() {
        // Exhaustive proof over all 65,536 byte pairs for terrain.wgsl's `mul_div_255`.
        for g in 0u32..=255 {
            for ch in 0u32..=255 {
                let x = g * ch;
                let fast = (x + 1 + (x >> 8)) >> 8;
                assert_eq!(fast, x / 255, "g={g} ch={ch}");
            }
        }
        // Exhaustive proof over all 192 (axis, side, start, dir, corner) combinations against
        // `mesher::packed::packed_vertex` (modulo-free branchless axis & step unpacking).
        let block = [3u32, 7, 11];
        for axis in 0u32..3 {
            for side in 0u32..2 {
                for start in 0u32..4 {
                    for dir in 0u32..2 {
                        let orient = block[0]
                            | (block[1] << 4)
                            | (block[2] << 8)
                            | (axis << 12)
                            | (side << 14)
                            | (start << 15)
                            | (dir << 17);
                        let words = [0xff80_4020, 0xffff_ffff, 0, 0, 0, orient << 12];
                        for corner in 0u32..4 {
                            let step = (start + if dir == 1 { 4 - corner } else { corner }) & 3;
                            let dw = step >> 1;
                            let du = (step ^ dw) & 1;
                            let a0 = axis == 0;
                            let a1 = axis == 1;
                            let offset = [
                                if a0 {
                                    side
                                } else if a1 {
                                    dw
                                } else {
                                    du
                                },
                                if a0 {
                                    du
                                } else if a1 {
                                    side
                                } else {
                                    dw
                                },
                                if a0 {
                                    dw
                                } else if a1 {
                                    du
                                } else {
                                    side
                                },
                            ];
                            let pos = [
                                (block[0] + offset[0]) as f32,
                                (block[1] + offset[1]) as f32,
                                (block[2] + offset[2]) as f32,
                            ];
                            let expected =
                                crate::mesher::packed::packed_vertex(&words, corner as usize);
                            assert_eq!(
                                pos, expected.pos,
                                "axis={axis} side={side} start={start} dir={dir} corner={corner}"
                            );
                        }
                    }
                }
            }
        }
    }
    #[test]
    fn rgss_zero_sqrt_lod_and_squared_thresholds_match_vanilla() {
        let dot2 = |a: [f32; 2]| a[0] * a[0] + a[1] * a[1];
        let smoothstep = |e0: f32, e1: f32, x: f32| {
            let t = ((x - e0) / (e1 - e0)).clamp(0.0, 1.0);
            t * t * (3.0 - 2.0 * t)
        };
        // Floor clamp must remain a normal f32 so FTZ GPUs never flush it to 0 before `log2`.
        let floor = 1e-36_f32;
        assert!(floor.is_normal() && floor > f32::MIN_POSITIVE);
        let derivs = [
            0.0_f32, 1e-12, 1e-6, 1e-4, 0.01, 0.0625, 0.125, 0.5, 1.0, 10.0, 1000.0, -0.37,
        ];
        for width in [1u32, 16, 24, 32, 64, 256, 1024] {
            let f = super::filtering_uniform(1, width, 4);
            let min_pixel = 1.0 / f[1];
            let min_sq = min_pixel * min_pixel;
            let log2_size = f[3];
            for &dux in &derivs {
                for &duy in &[0.0_f32, 0.03, -0.5] {
                    for &dvx in &[0.0_f32, -0.02, 0.4] {
                        for &dvy in &derivs {
                            let du = [dux, duy];
                            let dv = [dvx, dvy];
                            let du_len = dot2(du).sqrt();
                            let dv_len = dot2(dv).sqrt();
                            // Original `rotated_grid` LOD.
                            let eff = (du_len.min(dv_len) * du_len.max(dv_len)).sqrt();
                            let ratio = eff / min_pixel;
                            let orig_rgss = if ratio <= 0.0 {
                                0.0
                            } else {
                                ratio.log2().max(0.0)
                            };
                            // Optimized zero-sqrt `rotated_grid` LOD.
                            let area_sq = dot2(du) * dot2(dv);
                            let fast_rgss = (0.25 * area_sq.max(1e-36).log2() + log2_size).max(0.0);
                            assert!(fast_rgss.is_finite(), "NaN/inf for {width} {du:?} {dv:?}");
                            assert!(
                                (orig_rgss - fast_rgss).abs() < 1e-5,
                                "rgss lod mismatch ({width}, {du:?}, {dv:?}): orig={orig_rgss} fast={fast_rgss}"
                            );
                            // Original vs zero-sqrt `sample_nearest` tiled LOD.
                            let tiled_ratio = du_len.max(dv_len) / min_pixel;
                            let orig_tiled = if tiled_ratio <= 0.0 {
                                0.0
                            } else {
                                tiled_ratio.log2().max(0.0)
                            };
                            let max_grad_sq = dot2(du).max(dot2(dv));
                            let fast_tiled =
                                (0.5 * max_grad_sq.max(1e-36).log2() + log2_size).max(0.0);
                            assert!(fast_tiled.is_finite());
                            assert!(
                                (orig_tiled - fast_tiled).abs() < 1e-5,
                                "tiled lod mismatch ({width}, {du:?}, {dv:?}): orig={orig_tiled} fast={fast_tiled}"
                            );
                        }
                    }
                }
            }
            // Squared early-exit thresholds around `min_pixel` and `2 * min_pixel` (±20 ULPs).
            for target in [min_pixel, 2.0 * min_pixel] {
                let base_bits = target.to_bits();
                for delta in -20i32..=20 {
                    let Some(bits) = base_bits.checked_add_signed(delta) else {
                        continue;
                    };
                    let m = f32::from_bits(bits);
                    if m < 0.0 {
                        continue;
                    }
                    let sq = m * m;
                    let orig_blend = smoothstep(min_pixel, 2.0 * min_pixel, sq.sqrt());
                    let fast_blend = if sq <= min_sq {
                        0.0
                    } else if sq >= 4.0 * min_sq {
                        1.0
                    } else {
                        smoothstep(min_pixel, 2.0 * min_pixel, sq.sqrt())
                    };
                    assert_eq!(
                        orig_blend.to_bits(),
                        fast_blend.to_bits(),
                        "blend boundary mismatch at width={width}, m={m}: orig={orig_blend} fast={fast_blend}"
                    );
                }
            }
        }
        // `terrain_vertex` visibility guard: `vis < 1.0` iff 23-bit mantissa is non-zero.
        for mantissa in [0u32, 1, 2, 0x003f_ffff, 0x007f_fffe, 0x007f_ffff] {
            let vis = 1.0 - (mantissa as f32) / 8_388_608.0;
            assert_eq!(vis < 1.0, mantissa != 0);
        }
    }
    #[test]
    fn terrain_wgsl_composed_modules_validate() {
        let terrain = super::terrain_shader();
        for (name, source) in [
            ("terrain.wgsl", terrain.clone()),
            (
                "terrain.wgsl + visbuffer.wgsl",
                terrain.clone() + include_str!("visbuffer.wgsl"),
            ),
            (
                "terrain.wgsl + oit.wgsl + oit_world.wgsl",
                terrain.clone() + include_str!("oit.wgsl") + include_str!("oit_world.wgsl"),
            ),
            (
                "terrain.wgsl + rt_unpack.wgsl",
                terrain + include_str!("rt_unpack.wgsl"),
            ),
        ] {
            let module =
                naga::front::wgsl::parse_str(&source).unwrap_or_else(|e| panic!("{name}: {e}"));
            naga::valid::Validator::new(
                naga::valid::ValidationFlags::all(),
                naga::valid::Capabilities::all(),
            )
            .validate(&module)
            .unwrap_or_else(|e| panic!("{name}: {e:?}"));
        }
    }
    #[test]
    fn distant_tiles_repeat_their_sprite_under_the_clamped_sampler() {
        // terrain.wgsl's tile_uv, evaluated by naga as a constant expression.
        let source = super::terrain_shader();
        let body = source.split("fn tile_uv(").nth(1).unwrap();
        let body = body.split("return ").nth(1).unwrap();
        let expr = &body[..body.find(';').unwrap()];
        let tile_uv = |u: f32, v: f32| -> [f32; 2] {
            let uv = format!("vec2<f32>({u:?}, {v:?})");
            let wgsl = format!("const UV: vec2<f32> = {};", expr.replace("uv", &uv));
            let module = naga::front::wgsl::parse_str(&wgsl).unwrap();
            let (_, constant) = module.constants.iter().next().unwrap();
            let naga::Expression::Compose { components, .. } =
                &module.global_expressions[constant.init]
            else {
                panic!("{wgsl}");
            };
            components
                .iter()
                .map(|&c| match module.global_expressions[c] {
                    naga::Expression::Literal(naga::Literal::F32(x)) => x,
                    ref e => panic!("{e:?}"),
                })
                .collect::<Vec<_>>()
                .try_into()
                .unwrap()
        };
        // A section's sprite UVs, edges included, stay where the clamped sampler reads them.
        for (u, v) in [(0.0, 1.0), (0.25, 0.75), (1.0, 0.0)] {
            assert_eq!(tile_uv(u, v), [u, v]);
        }
        // A merged face's UV counts blocks: each takes the sprite from its own corner.
        assert_eq!(tile_uv(1.25, 2.0), [0.25, 1.0]);
        assert_eq!(tile_uv(1023.5, 3.75), [0.5, 0.75]);
    }
    #[test]
    fn shader_globals_match_the_rust_layout() {
        // terrain.wgsl and entity.wgsl bind the same buffer: same fields, same order.
        let fields = |source: &str| -> Vec<String> {
            let body = source.split("struct Globals {").nth(1).unwrap();
            body[..body.find('}').unwrap()]
                .lines()
                .filter_map(|l| l.trim().split_once(':').map(|(name, _)| name.to_string()))
                .filter(|name| !name.starts_with("//"))
                .collect()
        };
        let terrain = fields(include_str!("terrain.wgsl"));
        assert_eq!(terrain, fields(include_str!("entity.wgsl")));
        let rust = fields(include_str!("gfx.rs"));
        assert_eq!(terrain, rust);
    }
    #[test]
    fn selection_outline_uses_vanilla_pixel_width() {
        for width in [640, 1280, 1920] {
            assert_eq!(super::outline_width(width), 2.5);
        }
        assert_eq!(super::outline_width(2560), 2560.0 / 1920.0 * 2.5);
        assert_eq!(super::outline_width(3840), 5.0);
    }
    #[test]
    fn the_projection_center_follows_the_view_bob() {
        use glam::{Mat4, Vec3};
        let projection = super::world_projection(70.0, 16.0 / 9.0, 512.0);
        let view = crate::camera::view_matrix(30.0, 20.0);
        let eye = super::view::projection_center(projection * view).unwrap();
        assert!(eye.length() < 1e-5, "{eye}");
        // A pose translated by the bob: the eye is where the pose's inverse
        // takes the view's origin.
        let bob = Mat4::from_rotation_z(0.02) * Mat4::from_translation(Vec3::new(0.03, -0.08, 0.0));
        let expected = (bob * view).inverse().transform_point3(Vec3::ZERO);
        let eye = super::view::projection_center(projection * bob * view).unwrap();
        assert!(eye.distance(expected) < 1e-5, "{eye} {expected}");
        assert!(expected.length() > 0.05);
        assert!(
            super::view::projection_center(Mat4::orthographic_rh(-1.0, 1.0, -1.0, 1.0, 0.0, 1.0))
                .is_none()
        );
    }
    #[test]
    fn indirect_draws_are_validated_only_in_debug_builds_and_on_directx_12() {
        let validated = |backends| {
            super::instance_descriptor(backends, None, false, wgpu::Dx12Compiler::Fxc)
                .flags
                .contains(wgpu::InstanceFlags::VALIDATION_INDIRECT_CALL)
        };
        if std::env::var_os("WGPU_VALIDATION_INDIRECT_CALL").is_none()
            && std::env::var_os("WGPU_BACKEND").is_none()
        {
            assert_eq!(validated(wgpu::Backends::default()), cfg!(debug_assertions));
            assert_eq!(validated(wgpu::Backends::VULKAN), cfg!(debug_assertions));
            assert_eq!(
                validated(wgpu::Backends::DX12),
                cfg!(debug_assertions) || cfg!(windows)
            );
        }
    }
    #[test]
    fn far_faces_a_hair_apart_keep_their_depth_order() {
        let m = super::world_projection(70.0, 16.0 / 9.0, 768.0);
        let depth = |distance: f32| {
            let clip = m * glam::Vec4::new(0.0, 0.0, -distance, 1.0);
            clip.z / clip.w
        };
        // fire_side at 150 blocks, 0.01 pixel in front of the block it burns on.
        let (block, fire) = (depth(150.0), depth(150.0 - 0.01 / 16.0));
        assert!(fire > block, "{fire} {block}");
        assert!((0.0..=1.0).contains(&block));
        assert!((depth(0.05) - 1.0).abs() < 1e-6);
    }
    #[test]
    fn selection_outline_has_vanilla_perspective_layering() {
        assert_eq!(
            super::outline_params(1280, 720),
            [1280.0, 720.0, 2.5, 0.99975586]
        );
        assert_eq!(
            super::outline_params(3840, 0),
            [3840.0, 1.0, 5.0, 0.99975586]
        );
    }
    #[test]
    fn selection_outline_preserves_shape_edges_without_inflation() {
        let edges = [[2.0, 97.5, 3.0, 3.0, 97.5, 3.0]];
        assert_eq!(
            super::outline_vertices(&edges, glam::DVec3::new(0.5, 98.62, 0.5)),
            vec![[
                1.5,
                (97.5 - 98.62) as f32,
                2.5,
                2.5,
                (97.5 - 98.62) as f32,
                2.5
            ]]
        );
        assert!(super::outline_vertices(&[], glam::DVec3::ZERO).is_empty());
    }
    #[test]
    fn zero_z_row_pins_clip_depth_to_zero_without_moving_xyw() {
        for view in [
            crate::camera::view_matrix(37.5, -18.0),
            crate::camera::view_matrix_rolled(37.5, -18.0, 12.5),
        ] {
            let proj = super::world_projection(70.0, 16.0 / 9.0, 768.0) * view;
            let pinned = glam::Mat4::from_cols_array_2d(&super::zero_z_row(proj));
            for p in [
                glam::Vec4::new(10.0, 100.0, -30.0, 1.0),
                glam::Vec4::new(-80.0, 25.0, -100.0, 1.0),
                glam::Vec4::new(100.0, -100.0, 100.0, 1.0),
            ] {
                let orig = proj * p;
                let flat = pinned * p;
                assert_eq!(flat.x.to_bits(), orig.x.to_bits());
                assert_eq!(flat.y.to_bits(), orig.y.to_bits());
                assert_eq!(flat.w.to_bits(), orig.w.to_bits());
                assert_eq!(flat.z, 0.0);
            }
        }
    }
    fn deferrable_sky() -> super::SkyDeferral {
        super::SkyDeferral {
            title: false,
            msaa_on: false,
            sky_visible: true,
            skybox: true,
            end_sky: false,
            custom_sky_drawing: false,
            mod_celestial: false,
            pack_post: false,
            external_pack: false,
            executor_active: false,
            visbuf_active: false,
            world_primitives: false,
            gl_backend: false,
            has_stars: true,
            core_sky_draws_disc: false,
            core_sky_draws_stars: false,
            core_sky_draws_sunrise: false,
        }
    }
    #[test]
    fn should_defer_sky_allows_vanilla_world_and_end_sky() {
        let base = deferrable_sky();
        assert!(super::should_defer_sky(base));
        assert!(super::should_defer_sky(super::SkyDeferral {
            skybox: false,
            end_sky: true,
            ..base
        }));
        // A core/stars override does not block deferral when no stars are drawn (daytime).
        assert!(super::should_defer_sky(super::SkyDeferral {
            has_stars: false,
            core_sky_draws_stars: true,
            ..base
        }));
    }
    #[test]
    fn should_defer_sky_rejects_each_exclusion() {
        let base = deferrable_sky();
        let exclusions = [
            (
                "title",
                super::SkyDeferral {
                    title: true,
                    ..base
                },
            ),
            (
                "sky_hidden",
                super::SkyDeferral {
                    sky_visible: false,
                    ..base
                },
            ),
            (
                "no_skybox_or_end_sky",
                super::SkyDeferral {
                    skybox: false,
                    end_sky: false,
                    ..base
                },
            ),
            (
                "msaa",
                super::SkyDeferral {
                    msaa_on: true,
                    ..base
                },
            ),
            (
                "custom_sky",
                super::SkyDeferral {
                    custom_sky_drawing: true,
                    ..base
                },
            ),
            (
                "mod_celestial",
                super::SkyDeferral {
                    mod_celestial: true,
                    ..base
                },
            ),
            (
                "pack_post",
                super::SkyDeferral {
                    pack_post: true,
                    ..base
                },
            ),
            (
                "external_pack",
                super::SkyDeferral {
                    external_pack: true,
                    ..base
                },
            ),
            (
                "executor",
                super::SkyDeferral {
                    executor_active: true,
                    ..base
                },
            ),
            (
                "visbuf",
                super::SkyDeferral {
                    visbuf_active: true,
                    ..base
                },
            ),
            (
                "world_primitives",
                super::SkyDeferral {
                    world_primitives: true,
                    ..base
                },
            ),
            (
                "gl_backend",
                super::SkyDeferral {
                    gl_backend: true,
                    ..base
                },
            ),
            (
                "core_sky_disc",
                super::SkyDeferral {
                    core_sky_draws_disc: true,
                    ..base
                },
            ),
            (
                "core_sky_stars",
                super::SkyDeferral {
                    has_stars: true,
                    core_sky_draws_stars: true,
                    ..base
                },
            ),
            (
                "core_sky_sunrise",
                super::SkyDeferral {
                    core_sky_draws_sunrise: true,
                    ..base
                },
            ),
        ];
        for (name, inputs) in exclusions {
            assert!(
                !super::should_defer_sky(inputs),
                "expected deferral disabled for exclusion `{name}`"
            );
        }
    }
    #[test]
    fn lightmap_key_tracks_every_input_and_normalizes_fullbright() {
        let mut sky = super::Sky::default();
        let base = super::LightmapKey::new(&sky, 0.1, 0.5, 0.2, 0.05, 0.3, false);
        assert_eq!(
            base,
            super::LightmapKey::new(&sky, 0.1, 0.5, 0.2, 0.05, 0.3, false)
        );
        assert_ne!(
            base,
            super::LightmapKey::new(&sky, 0.2, 0.5, 0.2, 0.05, 0.3, false)
        );
        assert_ne!(
            base,
            super::LightmapKey::new(&sky, 0.1, 0.6, 0.2, 0.05, 0.3, false)
        );
        assert_ne!(
            base,
            super::LightmapKey::new(&sky, 0.1, 0.5, 0.3, 0.05, 0.3, false)
        );
        assert_ne!(
            base,
            super::LightmapKey::new(&sky, 0.1, 0.5, 0.2, 0.06, 0.3, false)
        );
        assert_ne!(
            base,
            super::LightmapKey::new(&sky, 0.1, 0.5, 0.2, 0.05, 0.4, false)
        );
        let full = super::LightmapKey::new(&sky, 0.1, 0.5, 0.2, 0.05, 0.3, true);
        assert_ne!(base, full);

        let mut sky_factor = sky;
        sky_factor.sky_light_factor = 0.25;
        assert_ne!(
            base,
            super::LightmapKey::new(&sky_factor, 0.1, 0.5, 0.2, 0.05, 0.3, false)
        );
        let mut sky_ambient = sky;
        sky_ambient.ambient_light_color = [0.2, 0.3, 0.4];
        assert_ne!(
            base,
            super::LightmapKey::new(&sky_ambient, 0.1, 0.5, 0.2, 0.05, 0.3, false)
        );
        let mut sky_light = sky;
        sky_light.sky_light_color = [0.5, 0.6, 0.7];
        assert_ne!(
            base,
            super::LightmapKey::new(&sky_light, 0.1, 0.5, 0.2, 0.05, 0.3, false)
        );
        let mut sky_tint = sky;
        sky_tint.block_light_tint = [0.8, 0.7, 0.6];
        assert_ne!(
            base,
            super::LightmapKey::new(&sky_tint, 0.1, 0.5, 0.2, 0.05, 0.3, false)
        );

        sky.sky_light_factor = 0.25;
        sky.ambient_light_color = [0.2, 0.3, 0.4];
        sky.sky_light_color = [0.5, 0.6, 0.7];
        sky.block_light_tint = [0.8, 0.7, 0.6];
        // Fullbright overrides every texel to white, so changing sky or effects keeps the same key.
        assert_eq!(
            full,
            super::LightmapKey::new(&sky, 0.9, 1.0, 0.8, 0.4, 0.7, true)
        );
    }
    #[test]
    fn animated_tick_cache_animates_newly_visible_layers_on_same_tick() {
        let mut cache = super::AnimatedTickCache::new(2);

        // First CPU-culled render of tick 10 sees layer 1.
        assert!(!cache.all_done_for(10));
        assert!(cache.needs_culled_pass(10, &[1_u64 << 1, 0]));
        // Repeated renders of tick 10 with the same or subset mask skip animation.
        assert!(!cache.needs_culled_pass(10, &[1_u64 << 1, 0]));
        assert!(!cache.needs_culled_pass(10, &[0, 0]));

        // A previously culled sprite entering view mid-tick (same word or another word)
        // must still trigger animation immediately instead of staying stale.
        assert!(cache.needs_culled_pass(10, &[(1_u64 << 1) | (1_u64 << 5), 0]));
        assert!(!cache.needs_culled_pass(10, &[1_u64 << 5, 0]));
        assert!(cache.needs_culled_pass(10, &[1_u64 << 1, 1_u64 << 3]));
        assert!(!cache.needs_culled_pass(10, &[(1_u64 << 1) | (1_u64 << 5), 1_u64 << 3]));

        // Only a subset ran on tick 10, so an unculled pass still needs to run until marked.
        assert!(!cache.all_done_for(10));
        cache.mark_all(10);
        assert!(cache.all_done_for(10));
        assert!(!cache.needs_culled_pass(10, &[1_u64 << 60, 1_u64 << 63]));

        // Advancing to tick 11 resets cached layers; an empty frame does not run animation,
        // and a sprite becoming visible later on tick 11 still animates.
        assert!(!cache.all_done_for(11));
        assert!(!cache.needs_culled_pass(11, &[0, 0]));
        assert!(cache.needs_culled_pass(11, &[1_u64 << 2, 0]));
        assert!(!cache.needs_culled_pass(11, &[1_u64 << 2, 0]));

        // OOM frame recovery (#13624) clears the cache so the same tick re-animates.
        cache.forget();
        assert!(!cache.all_done_for(11));
        assert!(cache.needs_culled_pass(11, &[1_u64 << 2, 0]));
    }
}

#[cfg(test)]
mod sprite_upload_tests;

#[cfg(test)]
mod shadow_face_tests {
    use super::*;

    /// The faces of one block at `at` (section-relative), each with its own layer:
    /// 0 +X, 1 -X, 2 +Y (up), 3 -Y (down), 4 +Z, 5 -Z; counter-clockwise from outside.
    fn block(at: [f32; 3]) -> Vec<TerrainVertex> {
        let [x, y, z] = at;
        let (a, b, c) = (x + 1.0, y + 1.0, z + 1.0);
        [
            [[a, y, z], [a, b, z], [a, b, c], [a, y, c]],
            [[x, y, z], [x, y, c], [x, b, c], [x, b, z]],
            [[x, b, z], [x, b, c], [a, b, c], [a, b, z]],
            [[x, y, z], [a, y, z], [a, y, c], [x, y, c]],
            [[x, y, c], [a, y, c], [a, b, c], [x, b, c]],
            [[x, y, z], [x, b, z], [a, b, z], [a, y, z]],
        ]
        .into_iter()
        .enumerate()
        .flat_map(|(layer, q)| q.map(|p| TerrainVertex::new(p, [0.0; 2], layer as u16, 0, 0)))
        .collect()
    }

    /// The layers (faces) of the quads the shadow pass draws of `solid`.
    fn drawn(view: &external::ShadowView, origin: [f32; 3]) -> Vec<u16> {
        let mut solid = block([7.0, 7.0, 7.0]);
        let sides = crate::mesher::sort_tinted(&mut solid, &mut Vec::new());
        let mut layers = Vec::new();
        shadow_runs(&sides, view, origin, |first, quads| {
            for q in first..first + quads {
                layers.push(solid[q as usize * 4].layer);
            }
        });
        layers.sort_unstable();
        layers
    }

    fn view(every_face: bool) -> external::ShadowView {
        external::ShadowView {
            cull: Mat4::IDENTITY,
            light: Vec3::Y,
            distance: None,
            unculled: None,
            every_face,
            view_casters: true,
            depth_planes: false,
        }
    }

    /// Iris 1.11.7's shadow map holds faces turned away from the light (#9033): the block's
    /// bottom face, under a sun straight above, is drawn too.
    #[test]
    fn the_shadow_pass_draws_faces_turned_away_from_the_light() {
        // A section 32 blocks under the camera.
        let origin = [-8.0, -40.0, -8.0];
        assert_eq!(drawn(&view(true), origin), [0, 1, 2, 3, 4, 5]);
        // Horizon's own packs keep drawing only what can face the light: no bottom face.
        assert!(!drawn(&view(false), origin).contains(&3));
    }
}

#[cfg(test)]
mod shadow_caster_tests {
    use super::*;

    #[test]
    fn the_shadow_pass_takes_the_block_entities_of_its_sections_within_64_blocks() {
        // Sections 64 to 79 high (the world from -64): a chest in each of three. The shadow
        // pass drew `near` and `far`; `left_out` lies as near but the pass didn't draw it, and
        // `far`'s nearest block is 78.5 blocks away.
        let (near, left_out, far) = ((0, 8, 0), (1, 8, 0), (5, 8, 0));
        let mut block_entities = FxHashMap::default();
        block_entities.insert(near, vec![([3, 70, 3], 7)]);
        block_entities.insert(left_out, vec![([20, 70, 3], 7)]);
        block_entities.insert(far, vec![([85, 70, 3], 7)]);
        let camera = DVec3::new(0.5, 70.0, 0.5);
        let drawn = [near, far].into_iter();
        let taken: Vec<_> = block_entities_within_reach(drawn, &block_entities, camera, -64)
            .copied()
            .collect();
        assert_eq!(taken, vec![([3, 70, 3], 7)]);
    }

    /// The shadow pass draws its sections nearest the light first: highest along the light,
    /// those level with each other by key, whatever order they were listed in.
    #[test]
    fn the_shadow_pass_draws_its_sections_nearest_the_light_first() {
        // A light toward +Y and +Z (0.8, 0.6): the heights are 12.8, 12.8, 9.6, -19.2, -25.6.
        let light = Vec3::new(0.0, 0.8, 0.6);
        let section = |key: SectionKey, origin: [f32; 3]| resident::Visible {
            distance: 0,
            key,
            slot: 0,
            origin,
        };
        let mut sections = vec![
            section((0, 0, 0), [0.0, -32.0, 0.0]),
            section((1, 0, 0), [16.0, 16.0, 0.0]),
            section((2, 0, 0), [-16.0, 0.0, -32.0]),
            section((0, 1, 0), [0.0, 16.0, 0.0]),
            section((0, 0, 1), [0.0, 0.0, 16.0]),
        ];
        sort_shadow_sections(&mut sections, light);
        let keys: Vec<SectionKey> = sections.iter().map(|s| s.key).collect();
        assert_eq!(
            keys,
            [(0, 1, 0), (1, 0, 0), (0, 0, 1), (2, 0, 0), (0, 0, 0)]
        );
        // The order is `total_cmp`'s, highest first, past zero and at the extremes too.
        let heights = [-2.5, 3.0e20, f32::NEG_INFINITY, 0.0, -1.0e30, 1.5];
        let mut sections: Vec<_> = (heights.iter().enumerate())
            .map(|(k, &h)| section((k as i32, 0, 0), [0.0, h, 0.0]))
            .collect();
        sort_shadow_sections(&mut sections, Vec3::Y);
        let sorted: Vec<f32> = sections.iter().map(|s| s.origin[1]).collect();
        assert_eq!(sorted, [3.0e20, 1.5, 0.0, -2.5, -1.0e30, f32::NEG_INFINITY]);
    }

    /// A `shaders/` pack's shadow pass draws its solid list with indirect multi-draws where
    /// frames without a pack do, where the device runs each of them as one command, for a
    /// program without a geometry stage, while the flat list keeps another draw; from the flat
    /// list everywhere else.
    #[test]
    fn the_pack_shadow_draws_its_solid_list_indirectly_where_vanilla_frames_do() {
        // The camera's solid draw, then the shadow camera's two solid ones and its water.
        let draws = [
            [6, 1, 0, 0, 0],
            [12, 1, 0, 40, 1],
            [6, 1, 0, 64, 2],
            [6, 1, 6, 80, 2],
        ];
        // (switch, vanilla frames flat, program without a geometry stage), and the most draws a
        // multi-draw holds as one command.
        let indirect = |[wanted, vanilla_flat, program]: [bool; 3], limit| {
            pack_shadow_indirect(wanted, limit, vanilla_flat, program, &draws, 1..3)
        };
        // DirectX 12; Vulkan with `multiDrawIndirect`, the two draws within its
        // `maxDrawIndirectCount`.
        assert!(indirect([true, false, true], u32::MAX));
        assert!(indirect([true, false, true], 2));
        // Where a multi-draw of the two would be replayed draw by draw: past that count; Vulkan
        // without `multiDrawIndirect`, OpenGL, Metal.
        assert!(!indirect([true, false, true], 1));
        assert!(!indirect([true, false, true], 0));
        // `HORIZON_PACK_SHADOW_INDIRECT=0`; frames that draw flat anyway (Metal, Intel Gen11 and
        // Gen12 on Vulkan); a geometry stage.
        assert!(!indirect([false, false, true], u32::MAX));
        assert!(!indirect([true, true, true], u32::MAX));
        assert!(!indirect([true, false, false], u32::MAX));
        // No shadow solid draws; or none left for the flat list, without which the frame would
        // not be drawn flat.
        let listed = |draws: &[[u32; 5]], solid| {
            pack_shadow_indirect(true, u32::MAX, false, true, draws, solid)
        };
        assert!(!listed(&draws[..], 1..1));
        assert!(!listed(&draws[1..3], 0..2));
    }

    /// A flat frame's indirect buffer holds the shadow camera's solid draws a `shaders/` pack
    /// draws indirectly, at their own place, where the draws read them, each at its base vertex
    /// as instance 0; a frame drawn section by section, all of its draws as listed.
    #[test]
    fn the_indirect_buffer_holds_the_pack_shadow_draws_at_their_place_as_instance_0() {
        // The camera's solid draw, then the shadow camera's two solid ones and its water.
        let listed = [
            [6, 1, 0, 0, 0],
            [12, 1, 0, 40, 1],
            [6, 1, 0, 64, 2],
            [6, 1, 6, 80, 2],
        ];
        let mut draws = listed;
        let upload = indirect_upload(&mut draws, true, Some(1..3), true);
        // Draw 1's arguments 20 bytes in, where `SectionLists::draw_paged` reads draw 1's.
        assert_eq!(upload, Some((20, 1..3)));
        assert_eq!(indirect_offset(1, 0), 20);
        assert_eq!(draws[1..3], [[12, 1, 0, 40, 0], [6, 1, 0, 64, 0]]);
        assert_eq!([draws[0], draws[3]], [listed[0], listed[3]]);
        // A flat frame with no shadow draws drawn indirectly writes none.
        let mut draws = listed;
        assert_eq!(indirect_upload(&mut draws, true, None, true), None);
        // Section by section: every draw from the start, keeping its instance (its section's
        // origin); without indirect multi-draws, none.
        assert_eq!(
            indirect_upload(&mut draws, false, Some(1..3), true),
            Some((0, 0..4))
        );
        assert_eq!(draws, listed);
        assert_eq!(indirect_upload(&mut draws, false, None, false), None);
    }

    #[test]
    fn mesh_vis_frame_disables_only_when_mesh_frame_has_lods() {
        assert!(mesh_vis_frame_allowed(false, true));
        assert!(mesh_vis_frame_allowed(false, false));
        assert!(mesh_vis_frame_allowed(true, true));
        assert!(!mesh_vis_frame_allowed(true, false));
    }

    #[test]
    fn mesh_lod_solid_ranges_and_indirect_upload_match_mesh_frame_layout() {
        // Empty draws: no LOD solid range and no indirect upload.
        assert_eq!(mesh_lod_solid_ranges(false, 0, 0, 0), (0..0, 0..0));
        assert_eq!(mesh_lod_solid_ranges(true, 0, 0, 0), (0..0, 0..0));
        let mut empty: [[u32; 5]; 0] = [];
        assert_eq!(indirect_upload(&mut empty, false, None, true), None);

        // Translucent-only mesh frame: LOD solid ranges stay empty while translucent draws upload.
        let mut translucent_only = [[6, 1, 0, 12, 5]];
        assert_eq!(mesh_lod_solid_ranges(false, 0, 0, 0), (0..0, 0..0));
        assert_eq!(
            indirect_upload(&mut translucent_only, false, None, true),
            Some((0, 0..1))
        );

        // Mesh frame with 3 LOD solid draws (2 opaque, 1 cutout) followed by 1 translucent draw.
        let listed = [
            [6, 1, 0, 0, 10],
            [12, 1, 0, 16, 11],
            [6, 1, 0, 32, 12],
            [6, 1, 6, 48, 12],
        ];
        let mut draws = listed;
        assert_eq!(mesh_lod_solid_ranges(false, 3, 0, 3), (0..3, 0..0));
        assert_eq!(mesh_lod_solid_ranges(true, 2, 2, 3), (0..2, 2..3));
        assert_eq!(
            indirect_upload(&mut draws, false, None, true),
            Some((0, 0..4))
        );
        // Instance indices (`visible.len() + lod_i`) remain intact for `self.instances`.
        assert_eq!(draws, listed);
        assert_eq!(indirect_offset(0, 0), 0);
        assert_eq!(indirect_offset(2, 0), 40);
    }

    /// On the GPU, a `shaders/` pack's shadow solid draws drawn indirectly
    /// (`SectionLists::draw_paged` over the arguments `indirect_upload` gives a flat frame) reach
    /// the vertices the flat list's call reaches, each draw's base vertex plus its quad's corner
    /// (the indices `flatten_writes_the_indices_of_the_per_section_draws` pins), as instance 0
    /// as that call does: what a pack's vertex stage reads as `gl_VertexIndex` and
    /// `gl_InstanceID`. Each vertex is a point on the texel of its index, which keeps the index
    /// and instance it was drawn with. On each adapter this machine has (Vulkan, DirectX 12 with
    /// each compiler, whose indirect draws get the base vertex through wgpu's indirect
    /// validation); skipped without one.
    #[test]
    fn the_pack_shadow_s_indirect_draws_reach_the_flat_list_s_vertices_as_instance_0() {
        use wgpu::util::DeviceExt;
        let _gpu = crate::gfx::test_gpu::lock();
        const WIDTH: u32 = 16;
        const ROWS: u32 = 4;
        // The camera's two solid draws, then the shadow camera's three solid ones, listed with
        // their sections' instances, and its water.
        let listed: [[u32; 5]; 6] = [
            [6, 1, 0, 0, 0],
            [6, 1, 0, 4, 1],
            [12, 1, 0, 8, 2],
            [6, 1, 0, 20, 3],
            [6, 1, 0, 40, 4],
            [6, 1, 6, 48, 4],
        ];
        let shadow = 2..5;
        let source = format!(
            "struct Drawn {{
    @builtin(position) position: vec4<f32>,
    @location(0) @interpolate(flat) drawn: vec2<u32>,
}}

@vertex
fn vs(@builtin(vertex_index) vertex: u32, @builtin(instance_index) instance: u32) -> Drawn {{
    let at = (vec2(f32(vertex % {WIDTH}u), f32(vertex / {WIDTH}u)) + 0.5)
        / vec2({WIDTH}.0, {ROWS}.0);
    return Drawn(vec4(at.x * 2.0 - 1.0, 1.0 - at.y * 2.0, 0.5, 1.0), vec2(vertex, instance));
}}

@fragment
fn fs(v: Drawn) -> @location(0) vec4<f32> {{
    return vec4(vec2<f32>(v.drawn), 0.0, 1.0);
}}
"
        );
        let mut tested = Vec::new();
        for (adapter, backend) in crate::gfx::test_gpu::each_adapter() {
            let flags = adapter.get_downlevel_capabilities().flags;
            if !flags.contains(wgpu::DownlevelFlags::INDIRECT_EXECUTION) {
                eprintln!("{backend}: no indirect draws, skipped");
                continue;
            }
            let Ok((device, queue)) =
                pollster::block_on(adapter.request_device(&Default::default()))
            else {
                continue;
            };
            let module = device.create_shader_module(wgpu::ShaderModuleDescriptor {
                label: None,
                source: wgpu::ShaderSource::Wgsl(source.as_str().into()),
            });
            let format = wgpu::TextureFormat::Rgba32Float;
            let pipeline = device.create_render_pipeline(&wgpu::RenderPipelineDescriptor {
                label: None,
                layout: None,
                vertex: wgpu::VertexState {
                    module: &module,
                    entry_point: Some("vs"),
                    compilation_options: Default::default(),
                    buffers: &[],
                },
                primitive: wgpu::PrimitiveState {
                    topology: wgpu::PrimitiveTopology::PointList,
                    ..Default::default()
                },
                depth_stencil: None,
                multisample: Default::default(),
                fragment: Some(wgpu::FragmentState {
                    module: &module,
                    entry_point: Some("fs"),
                    compilation_options: Default::default(),
                    targets: &[Some(format.into())],
                }),
                multiview_mask: None,
                cache: None,
            });
            // What `draw` leaves on a target cleared to -1: a texel per vertex index.
            let points = |draw: &dyn Fn(&mut wgpu::RenderPass<'_>)| -> Vec<[f32; 4]> {
                let target = device.create_texture(&wgpu::TextureDescriptor {
                    label: None,
                    size: wgpu::Extent3d {
                        width: WIDTH,
                        height: ROWS,
                        depth_or_array_layers: 1,
                    },
                    mip_level_count: 1,
                    sample_count: 1,
                    dimension: wgpu::TextureDimension::D2,
                    format,
                    usage: wgpu::TextureUsages::RENDER_ATTACHMENT | wgpu::TextureUsages::COPY_SRC,
                    view_formats: &[],
                    texture_binding_view_dimension: None,
                });
                let view = target.create_view(&Default::default());
                let read = device.create_buffer(&wgpu::BufferDescriptor {
                    label: None,
                    size: u64::from(256 * ROWS),
                    usage: wgpu::BufferUsages::MAP_READ | wgpu::BufferUsages::COPY_DST,
                    mapped_at_creation: false,
                });
                let mut encoder = device.create_command_encoder(&Default::default());
                let mut pass = encoder.begin_render_pass(&wgpu::RenderPassDescriptor {
                    color_attachments: &[Some(wgpu::RenderPassColorAttachment {
                        view: &view,
                        resolve_target: None,
                        depth_slice: None,
                        ops: wgpu::Operations {
                            load: wgpu::LoadOp::Clear(wgpu::Color {
                                r: -1.0,
                                g: -1.0,
                                b: -1.0,
                                a: -1.0,
                            }),
                            store: wgpu::StoreOp::Store,
                        },
                    })],
                    ..Default::default()
                });
                pass.set_pipeline(&pipeline);
                draw(&mut pass);
                drop(pass);
                encoder.copy_texture_to_buffer(
                    target.as_image_copy(),
                    wgpu::TexelCopyBufferInfo {
                        buffer: &read,
                        layout: wgpu::TexelCopyBufferLayout {
                            offset: 0,
                            bytes_per_row: Some(256),
                            rows_per_image: None,
                        },
                    },
                    target.size(),
                );
                queue.submit([encoder.finish()]);
                read.slice(..)
                    .map_async(wgpu::MapMode::Read, |r| r.unwrap());
                device.poll(wgpu::PollType::wait_indefinitely()).unwrap();
                bytemuck::pod_collect_to_vec(&read.slice(..).get_mapped_range().unwrap())
            };
            // The section arena's page the draws name, and the quad indices.
            let mut arena = arena::Arena::new(&device, 16, 64, false);
            let mut encoder = device.create_command_encoder(&Default::default());
            let (page, _) = arena
                .alloc(&device, &mut encoder, 64)
                .expect("an arena page");
            queue.submit([encoder.finish()]);
            let sorted_indices = arena::Arena::indices(&device, 64, false);
            let indices = Renderer::quad_indices(&device, 8).expect("quad indices");
            let pages: Vec<(u32, Option<u32>)> = vec![(page, None); listed.len()];
            // Indirectly, from the arguments a flat frame uploads.
            let mut draws = listed;
            let (offset, range) = indirect_upload(&mut draws, true, Some(shadow.clone()), true)
                .expect("the shadow draws' arguments");
            let indirect = device.create_buffer(&wgpu::BufferDescriptor {
                label: None,
                size: listed.len() as u64 * 20,
                usage: wgpu::BufferUsages::INDIRECT | wgpu::BufferUsages::COPY_DST,
                mapped_at_creation: false,
            });
            queue.write_buffer(&indirect, offset, bytemuck::cast_slice(&draws[range]));
            let lists = SectionLists {
                draws: &draws,
                pages: &pages,
                arena: &arena,
                translucent_arena: None,
                sorted_indices: &sorted_indices,
                indices: &indices,
                flat: None,
                multi_draw: true,
                looks: None,
            };
            let (first, count) = (shadow.start as u32, shadow.len() as u32);
            let indirectly = points(&|pass| {
                lists.draw_paged(pass, &indirect, 0, first, count, true, &|_, _| {});
            });
            // From the flat list: one call over the draws' base vertices plus their quads'
            // corners, as instance 0.
            let flat: Vec<u32> = (listed[shadow.clone()].iter())
                .flat_map(|d| {
                    (0..d[0]).map(move |k| d[3] + k / 6 * 4 + [0, 1, 2, 0, 2, 3][k as usize % 6])
                })
                .collect();
            let flat_indices = device.create_buffer_init(&wgpu::util::BufferInitDescriptor {
                label: None,
                contents: bytemuck::cast_slice(&flat),
                usage: wgpu::BufferUsages::INDEX,
            });
            let from_flat = points(&|pass| {
                pass.set_index_buffer(flat_indices.slice(..), wgpu::IndexFormat::Uint32);
                pass.draw_indexed(0..flat.len() as u32, 0, 0..1);
            });
            assert_eq!(indirectly, from_flat, "{backend}");
            // Those are the shadow draws' vertices, 8 to 15, 20 to 23 and 40 to 43, as
            // instance 0, and nothing else.
            for (v, &texel) in indirectly.iter().enumerate() {
                let want = if matches!(v, 8..16 | 20..24 | 40..44) {
                    [v as f32, 0.0, 0.0, 1.0]
                } else {
                    [-1.0; 4]
                };
                assert_eq!(texel, want, "{backend}: vertex {v}");
            }
            tested.push(backend);
        }
        test_gpu::require_any_tested(!tested.is_empty(), "no adapter with INDIRECT_EXECUTION");
        eprintln!("the pack shadow's indirect draws ran on {tested:?}");
    }

    /// What the shadow pass keeps of a camera-relative section at `min`, the camera at the
    /// origin looking along -X (yaw 90) with the scenes' 70 degree, 16:9 view, and the light in
    /// direction `light`; the light's own box takes in everything.
    fn kept(light: Vec3, min: [f32; 3]) -> bool {
        kept_looking(Vec3::NEG_X, light, min)
    }

    /// `kept` with the camera looking along `forward`.
    fn kept_looking(forward: Vec3, light: Vec3, min: [f32; 3]) -> bool {
        let camera = world_projection(70.0, 16.0 / 9.0, 192.0)
            * Mat4::look_to_rh(Vec3::ZERO, forward, Vec3::Y);
        let cull = ShadowCull {
            light: Frustum::new([Vec4::W; 6]),
            casters: Some(shadow_casters(camera, light)),
            reach: None,
        };
        let min = Vec3::from(min);
        cull.intersects(min, min + 16.0)
    }

    /// Our probes' Iris 1.11.7 shadow maps fit keeping only the terrain whose shadow can fall
    /// into the camera's view (#8464).
    #[test]
    fn the_shadow_pass_keeps_what_can_shade_the_view() {
        // A noon sun: a treetop high above the ground ahead shades it, though the camera doesn't
        // see it; behind the camera, or far off to the side, nothing does.
        assert!(kept(Vec3::Y, [-48.0, 64.0, -8.0]));
        assert!(!kept(Vec3::Y, [32.0, 0.0, -8.0]));
        assert!(!kept(Vec3::Y, [-32.0, 0.0, 96.0]));
        // Nor does what lies under the ground the camera looks along.
        assert!(!kept(Vec3::Y, [-48.0, -96.0, -8.0]));
        // A low sun ahead (west, -X) throws shadows toward the camera: what is behind it can't
        // reach the view.
        let west = Vec3::new(-1.0, 0.1, 0.0).normalize();
        assert!(kept(west, [-48.0, 0.0, -8.0]));
        assert!(!kept(west, [32.0, 0.0, -8.0]));
        // The same sun behind the camera throws the terrain behind it forward, into the view.
        let east = Vec3::new(1.0, 0.1, 0.0).normalize();
        assert!(kept(east, [32.0, 0.0, -8.0]));
        assert!(kept(east, [96.0, 0.0, -8.0]));
        // Looking 20 degrees down under a noon sun, the view's sides lean out below the camera:
        // a treetop above the ground ahead still shades it, one off to the side doesn't, though
        // it lies inside each of the view's planes that faces the light.
        let down = Vec3::new(-20f32.to_radians().cos(), -20f32.to_radians().sin(), 0.0);
        assert!(kept_looking(down, Vec3::Y, [-48.0, 16.0, -8.0]));
        assert!(!kept_looking(down, Vec3::Y, [-32.0, 16.0, -96.0]));
    }

    /// Our probes' Iris 1.11.7 maps keep the sections whose box, grown by a margin of 1.1224 to
    /// 1.1252 blocks, meets the shape (#8464): a camera at (13.5, 69.62, -13.5) under a noon sun with the scenes' flying
    /// field of view (77°).
    #[test]
    fn the_shadow_pass_keeps_a_margin_around_the_view() {
        let kept = |yaw: f32, column: [f32; 2]| {
            let camera =
                world_projection(77.0, 16.0 / 9.0, 1024.0) * crate::camera::view_matrix(yaw, 0.0);
            let cull = ShadowCull {
                light: Frustum::new([Vec4::W; 6]),
                casters: Some(shadow_casters(camera, Vec3::Y)),
                reach: None,
            };
            let min = Vec3::new(
                column[0] * 16.0 - 13.5,
                64.0 - 69.62,
                column[1] * 16.0 + 13.5,
            );
            cull.intersects(min, min + 16.0)
        };
        // Looking west, the column at chunk (-2, -6) needs a margin of 0.9 blocks: Iris keeps it.
        assert!(kept(90.0, [-2.0, -6.0]));
        // Looking south (yaw 7.5), the one at (3, 0) needs a margin of 1.3 blocks: Iris drops it.
        assert!(!kept(7.5, [3.0, 0.0]));
    }

    /// With `shadowDistanceRenderMul`, our probe's Iris 1.11.7 maps keep the sections within
    /// `shadowDistance × mul` of the camera along each axis, out to the cube's corners, and with
    /// some slack (the camera at (13.5, 69.62, -13.5)):
    /// - at 100 blocks, the column at chunk (7, 5), 98.5 and 93.5 blocks out (136 diagonally), and
    ///   the one at (-6, -7) are kept; the one at (8, -4), 114.5 out on x, is not;
    /// - at 49.5 blocks, the column at (-2, -5), 50.5 out on z, is kept; at 49 it is not;
    /// - at 50 blocks from a camera at y 151.62, the ground's sections 70 blocks below are not.
    #[test]
    fn the_shadow_distance_render_mul_keeps_a_cube() {
        let kept = |camera: DVec3, reach: f32, keys: &[(i32, i32)]| {
            let y = (64 - crate::chunk::MIN_Y) / 16;
            let mut sections = resident::Resident::<()>::default();
            for &(x, z) in keys {
                sections.insert_with_bounds((x, y, z), (), None);
            }
            let cull = ShadowCull {
                light: Frustum::new([Vec4::W; 6]),
                casters: None,
                reach: Some(reach),
            };
            let mut out = Vec::new();
            sections.visible(camera, 12, &cull, |_| true, |_, _| false, &mut out);
            let mut kept: Vec<_> = out.iter().map(|v| (v.key.0, v.key.2)).collect();
            kept.sort_unstable();
            kept
        };
        let ground = DVec3::new(13.5, 69.62, -13.5);
        let columns = [(7, 5), (8, -4), (-6, -7)];
        assert_eq!(kept(ground, 100.0, &columns), [(-6, -7), (7, 5)]);
        assert_eq!(kept(ground, 49.5, &[(-2, -5)]), [(-2, -5)]);
        assert_eq!(kept(ground, 49.0, &[(-2, -5)]), []);
        assert_eq!(kept(DVec3::new(13.5, 151.62, -13.5), 50.0, &[(0, 0)]), []);
    }

    /// With the camera looking straight up under a noon sun, our probe's Iris 1.11.7 map holds
    /// 7 columns there, which testing whole sections reproduces (a guess): the sections beside
    /// the camera whose 16 blocks reach above it are kept, even where their terrain lies below
    /// the camera.
    #[test]
    fn the_shadow_pass_tests_whole_sections() {
        let camera = DVec3::new(8.0, 6.0, 8.0);
        let up = world_projection(70.0, 16.0 / 9.0, 192.0)
            * Mat4::look_to_rh(Vec3::ZERO, Vec3::Y, Vec3::Z);
        let view = Frustum::new(frustum(up));
        // The section east of the camera's, y 0..16, with ground only in its lowest 2 blocks.
        let mut sections = resident::Resident::<()>::default();
        let key = (1, -crate::chunk::MIN_Y / 16, 0);
        sections.insert_with_bounds(key, (), Some([Vec3::ZERO, Vec3::new(16.0, 2.0, 16.0)]));
        let drawn = |cull: &dyn Fn(&mut Vec<resident::Visible>)| {
            let mut out = Vec::new();
            cull(&mut out);
            out.iter().map(|v| v.key).collect::<Vec<_>>()
        };
        let all = Frustum::new([Vec4::W; 6]);
        let shadow = ShadowCull {
            light: all,
            casters: Some(shadow_casters(up, Vec3::Y)),
            reach: None,
        };
        assert_eq!(
            drawn(&|out| sections.visible(camera, 4, &shadow, |_| true, |_, _| false, out)),
            [key]
        );
        // The camera's own view goes by the terrain's box, which lies below it.
        assert!(
            drawn(&|out| sections.visible(camera, 4, &view, |_| true, |_, _| false, out))
                .is_empty()
        );
    }

    /// Our probe pack's Iris 1.11.7 shadow maps, under a noon sun with `shadowDistance` 128, hold
    /// the terrain at every depth along the light whatever planes the pack gives (#10403): from
    /// a cave at y -7, the surface's sections ~70 blocks toward the light with `shadowNearPlane`
    /// 0.05 and `shadowFarPlane` 256; from y 600, the ground ~535 blocks away with no planes set;
    /// and both with the planes at 200 and 210. Only the box's sides cull.
    #[test]
    fn the_shadow_pass_draws_terrain_outside_the_pack_s_planes() {
        let kept = |near: Option<f32>, far: Option<f32>, y: f64, min: [f32; 3], depth: bool| {
            let shadow = horizon_shaders::Shadow {
                distance: 128.0,
                near,
                far,
                ..horizon_shaders::Shadow::default()
            };
            let camera = DVec3::new(13.5, y + 1.62, -13.5);
            let view = external::ShadowView {
                cull: pack_uniforms::shadow_culling_at(Vec3::Y, camera, &shadow),
                light: Vec3::Y,
                distance: None,
                unculled: None,
                every_face: true,
                view_casters: false,
                depth_planes: depth,
            };
            let cull = ShadowCull {
                light: shadow_box(&view),
                casters: None,
                reach: None,
            };
            let min = Vec3::from(min);
            cull.intersects(min, min + 16.0)
        };
        // The section holding the surface (y 64..80) above the cave, and the ground under y 600.
        let above = [-8.0, 64.0 - (-7.0 + 1.62), -8.0];
        let below = [-8.0, 64.0 - (600.0 + 1.62), -8.0];
        assert!(kept(Some(0.05), Some(256.0), -7.0, above, false));
        assert!(kept(None, None, 600.0, below, false));
        assert!(kept(Some(200.0), Some(210.0), -7.0, above, false));
        assert!(kept(Some(200.0), Some(210.0), 600.0, below, false));
        // A section 200 blocks off to the side is still outside the box.
        let side = [200.0, 0.0, -8.0];
        assert!(!kept(Some(0.05), Some(256.0), -7.0, side, false));
        // Horizon's own packs keep culling by their planes.
        assert!(!kept(Some(0.05), Some(256.0), -7.0, above, true));
    }

    /// The margin doesn't follow the field of view: from the same camera under a noon sun, our
    /// probe's Iris 1.11.7 maps keep a section that needs a growth of 1.1224 blocks at a field of
    /// view of 70 (77° flying) and drop ones that need 1.1252 to 1.1422 at 50 (55° flying) and
    /// 70 (#8464).
    #[test]
    fn the_shadow_pass_keeps_the_same_margin_at_every_field_of_view() {
        let kept = |fov: f32, yaw: f32, pitch: f32, section: [f32; 3]| {
            let camera = world_projection(fov * 1.1, 16.0 / 9.0, 1024.0)
                * crate::camera::view_matrix(yaw, pitch);
            let cull = ShadowCull {
                light: Frustum::new([Vec4::W; 6]),
                casters: Some(shadow_casters(camera, Vec3::Y)),
                reach: None,
            };
            let min = Vec3::new(
                section[0] * 16.0 - 13.5,
                section[1] * 16.0 - 69.62,
                section[2] * 16.0 + 13.5,
            );
            cull.intersects(min, min + 16.0)
        };
        // fov 70, yaw 159, pitch 20: (4, 4, -4) needs 1.1224 blocks; Iris keeps it.
        assert!(kept(70.0, 159.0, 20.0, [4.0, 4.0, -4.0]));
        // fov 70, yaw 247.5: (1, 4, 0) needs 1.1253; Iris drops it.
        assert!(!kept(70.0, 247.5, 0.0, [1.0, 4.0, 0.0]));
        // fov 50, yaw 339, pitch -20: (3, 4, -1) needs 1.1252; looking south, (-2, 3, 0) needs
        // 1.1422. Iris drops both.
        assert!(!kept(50.0, 339.0, -20.0, [3.0, 4.0, -1.0]));
        assert!(!kept(50.0, 0.0, 0.0, [-2.0, 3.0, 0.0]));
    }
}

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
        Some((blocks.as_slice(), nearby, visibility))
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
mod block_entity_mark_tests {
    use super::*;
    use std::time::Instant;

    fn or_scan(blocks: &[([i32; 3], u32)], marks: &[u8]) -> u8 {
        blocks.iter().fold(0u8, |all, (_, state)| {
            all | marks.get(*state as usize).copied().unwrap_or(0)
        })
    }

    #[test]
    fn camera_and_cache_keep_distinct_block_entity_reach() {
        // Looking along +X from the middle of section zero. The first section
        // straddles the frustum; the block at x=6 just touches its near plane.
        let camera = DVec3::splat(8.0);
        let view = JoinedFrusta::from(Frustum::boxed(
            Vec3::new(0.0, -32.0, -32.0),
            Vec3::splat(300.0),
        ));
        let marks = [0, 1, 3];
        let sections = [
            ((0, 4, 0), vec![([1, 8, 8], 0), ([6, 8, 8], 0)]),
            ((1, 4, 0), vec![([16, 8, 8], 0), ([17, 8, 8], 0)]),
            ((-2, 4, 0), vec![([-32, 8, 8], 0)]),
            ((-3, 4, 0), vec![([-47, 8, 8], 1), ([-46, 8, 8], 0)]),
            ((5, 4, 0), vec![([80, 8, 8], 1)]),
            ((6, 4, 0), vec![([96, 8, 8], 2)]),
            ((-7, 4, 0), vec![([-112, 8, 8], 2)]),
            ((17, 4, 0), vec![([272, 8, 8], 2)]),
        ];
        for warm in [false, true] {
            let selected = select_block_entity_sections(
                sections.iter().map(|(key, blocks)| (key, blocks)),
                -64,
                camera,
                Some(view),
                |_, blocks| or_scan(blocks, &marks),
                warm,
            );
            let live = |pos: [i32; 3], _| pos[0] != 17; // stale mesh entry
            let drawn: Vec<_> = if warm {
                let (visible, candidates) =
                    collect_block_entities(selected, camera, Some(&view), &marks, live);
                let cached: Vec<_> = candidates.iter().map(|(pos, _)| pos[0]).collect();
                assert_eq!(cached, [1, 6, 16, -32, -47, -46]);
                visible.iter().map(|(pos, _)| pos[0]).collect()
            } else {
                selected
                    .flat_map(camera_section_blocks)
                    .filter(|(block, inside)| {
                        assert_eq!(*inside, matches!(block.0[0], 16 | 17 | 96));
                        live(block.0, block.1)
                            && (*inside
                                || block_entity_in_view(**block, camera, Some(&view), &marks))
                    })
                    .map(|(block, _)| block.0[0])
                    .collect()
            };
            assert_eq!(drawn, [6, 16, -47, 96, -112]);
        }
    }

    #[test]
    fn a_sections_marks_are_remembered_until_its_revision_changes() {
        let cache = std::cell::RefCell::new(BlockEntityMarks::default());
        let mut revisions = FxHashMap::default();
        let key = (1, 2, 3);
        revisions.insert(key, 7);
        let marks: Arc<[u8]> = Arc::from([0u8, 1, 2, 3]);
        let blocks = vec![([0, 0, 0], 1u32), ([1, 0, 0], 2)];
        let first = cached_section_mark(&cache, &revisions, 1, &key, &blocks, Some(&marks));
        assert_eq!(first, or_scan(&blocks, &marks));
        assert_eq!(first, 3);
        // A second ask with the same revision does not depend on a new walk matching: the stored
        // mark is what comes back even if the caller would now fold something else.
        let stale = vec![([0, 0, 0], 0u32)];
        assert_eq!(
            cached_section_mark(&cache, &revisions, 1, &key, &stale, Some(&marks)),
            first
        );
        revisions.insert(key, 8);
        assert_eq!(
            cached_section_mark(&cache, &revisions, 1, &key, &stale, Some(&marks)),
            0
        );
        assert_eq!(
            cached_section_mark(&cache, &revisions, 1, &key, &blocks, None),
            0
        );
        let empty = Arc::from([]);
        assert_eq!(
            cached_section_mark(&cache, &revisions, 1, &key, &blocks, Some(&empty)),
            0
        );
    }

    #[test]
    fn replacing_or_editing_the_marks_table_invalidates_section_marks() {
        let cache = std::cell::RefCell::new(BlockEntityMarks::default());
        let key = (1, 2, 3);
        let revisions = FxHashMap::from_iter([(key, 7)]);
        let blocks = [([0, 0, 0], 1u32)];
        let mut marks: Arc<[u8]> = Arc::from([0u8, 1]);
        assert_eq!(
            cached_section_mark(&cache, &revisions, 1, &key, &blocks, Some(&marks)),
            1
        );
        // The retained table makes mutation copy-on-write even when the caller is its only owner.
        assert!(Arc::get_mut(&mut marks).is_none());
        Arc::make_mut(&mut marks)[1] = 2;
        assert!(!Arc::ptr_eq(cache.borrow().table.as_ref().unwrap(), &marks));
        assert_eq!(
            cached_section_mark(&cache, &revisions, 1, &key, &blocks, Some(&marks)),
            2
        );
        drop(marks);
        let replacement: Arc<[u8]> = Arc::from([0u8, 3]);
        assert_eq!(
            cached_section_mark(&cache, &revisions, 1, &key, &blocks, Some(&replacement)),
            3
        );
    }

    const SECTIONS: usize = 400;
    const BLOCKS: usize = 64;

    type SectionBlocks = (SectionKey, Vec<([i32; 3], u32)>);

    fn mark_scene() -> (Arc<[u8]>, FxHashMap<SectionKey, u64>, Vec<SectionBlocks>) {
        let marks = (0..20_000).map(|i| if i == 1500 { 2 } else { 0 }).collect();
        let mut revisions = FxHashMap::default();
        let mut sections = Vec::with_capacity(SECTIONS);
        for s in 0..SECTIONS {
            let key = (s as i32, 0, 1);
            revisions.insert(key, 1);
            let blocks = (0..BLOCKS)
                .map(|i| ([i as i32, 0, 0], if i == 3 { 1500 } else { i as u32 }))
                .collect();
            sections.push((key, blocks));
        }
        (marks, revisions, sections)
    }

    #[test]
    fn filled_and_cached_section_marks_match_a_full_scan() {
        let (marks, revisions, sections) = mark_scene();
        let cache = std::cell::RefCell::new(BlockEntityMarks::default());
        for _ in 0..2 {
            for (key, blocks) in &sections {
                assert_eq!(
                    cached_section_mark(
                        &cache,
                        &revisions,
                        sections.len(),
                        key,
                        blocks,
                        Some(&marks)
                    ),
                    or_scan(blocks, &marks),
                );
            }
        }
    }

    // Set HORIZON_MEASURE_SECTION_MARKS=1 and run the measure_section_marks test with --nocapture.
    #[test]
    fn measure_section_marks() {
        if std::env::var("HORIZON_MEASURE_SECTION_MARKS").as_deref() != Ok("1") {
            return;
        }
        const RUNS: usize = 11;
        let (marks, revisions, sections) = mark_scene();
        let cache = std::cell::RefCell::new(BlockEntityMarks::default());
        let fold = || {
            let start = Instant::now();
            let mut n = 0u32;
            for (_, blocks) in &sections {
                n += u32::from(or_scan(blocks, &marks));
            }
            (start.elapsed().as_nanos(), n)
        };
        let cached = || {
            let start = Instant::now();
            let mut n = 0u32;
            for (key, blocks) in &sections {
                n += u32::from(cached_section_mark(
                    &cache,
                    &revisions,
                    sections.len(),
                    key,
                    blocks,
                    Some(&marks),
                ));
            }
            (start.elapsed().as_nanos(), n)
        };
        // Fill the cache, then time repeats. The first cached pass is the fill and is not a sample.
        let (_, fill_n) = cached();
        assert_eq!(fill_n, (SECTIONS * 2) as u32);
        let mut samples = Vec::with_capacity(RUNS);
        for run in 0..RUNS {
            let (order, (fold_ns, fold_n), (cached_ns, cached_n)) = if run % 2 == 0 {
                ("fold,cached", fold(), cached())
            } else {
                let hit = cached();
                ("cached,fold", fold(), hit)
            };
            assert_eq!(fold_n, fill_n);
            assert_eq!(cached_n, fill_n);
            samples.push((order, fold_ns, cached_ns));
        }
        let mut scans: Vec<_> = samples.iter().map(|&(_, fold, _)| fold).collect();
        let mut hits: Vec<_> = samples.iter().map(|&(_, _, cached)| cached).collect();
        scans.sort_unstable();
        hits.sort_unstable();
        let med = |s: &[u128]| s[s.len() / 2];
        let p95 = |s: &[u128]| s[((s.len() as f64) * 0.95).ceil() as usize - 1];
        let mut report = format!(
            "scene sections={SECTIONS} blocks_per_section={BLOCKS} states={} runs={RUNS}\n\
             fold_ns median={} p95={} worst={}\n\
             cached_ns median={} p95={} worst={}\n",
            marks.len(),
            med(&scans),
            p95(&scans),
            scans[scans.len() - 1],
            med(&hits),
            p95(&hits),
            hits[hits.len() - 1],
        );
        use std::fmt::Write as _;
        for (index, (order, fold_ns, cached_ns)) in samples.into_iter().enumerate() {
            writeln!(
                report,
                "sample={} order={order} fold_ns={fold_ns} cached_ns={cached_ns}",
                index + 1,
            )
            .unwrap();
        }
        std::fs::write(std::env::temp_dir().join("hz-measure-frustum.txt"), &report).unwrap();
        println!("{report}");
    }
}

#[cfg(test)]
mod pack_loading_tests {
    use super::*;

    #[test]
    fn retired_pack_builds_wait_for_blocked_thread_on_teardown() {
        use std::sync::atomic::{AtomicBool, Ordering};
        use std::sync::{Arc, Barrier, Condvar, Mutex};

        let started = Arc::new(Barrier::new(2));
        let release = Arc::new((Mutex::new(false), Condvar::new()));
        let cancel = Arc::new(AtomicBool::new(false));
        let exited = Arc::new(AtomicBool::new(false));
        let saw_cancel = Arc::new(AtomicBool::new(false));

        let s = started.clone();
        let r = release.clone();
        let c = cancel.clone();
        let e = exited.clone();
        let sc = saw_cancel.clone();
        let thread = std::thread::spawn(move || {
            s.wait();
            let (lock, cvar) = &*r;
            let mut open = lock.lock().unwrap();
            while !*open {
                open = cvar.wait(open).unwrap();
            }
            sc.store(c.load(Ordering::Relaxed), Ordering::Release);
            e.store(true, Ordering::Release);
            Err("blocked build released".to_string())
        });
        started.wait();

        let loading = PackLoading {
            dimension: 0,
            _cancel: CancelOnDrop(cancel.clone()),
            thread,
            label: "blocked".into(),
            started: std::time::Instant::now(),
        };

        let mut retired = RetiredPackBuilds::default();
        retired.retire(loading);
        assert!(cancel.load(Ordering::Relaxed));
        assert_eq!(retired.handles.len(), 1);

        let (done_tx, done_rx) = std::sync::mpsc::channel();
        let teardown = std::thread::spawn(move || {
            retired.join_all();
            let _ = done_tx.send(());
        });

        assert!(
            done_rx
                .recv_timeout(std::time::Duration::from_millis(50))
                .is_err(),
            "teardown must not return while retired pack build thread is still running"
        );
        assert!(!exited.load(Ordering::Acquire));

        {
            let (lock, cvar) = &*release;
            *lock.lock().unwrap() = true;
            cvar.notify_all();
        }

        done_rx
            .recv_timeout(std::time::Duration::from_secs(5))
            .expect("teardown completes once blocked build exits");
        teardown.join().unwrap();
        assert!(exited.load(Ordering::Acquire));
        assert!(saw_cancel.load(Ordering::Acquire));
    }

    #[test]
    fn retired_pack_builds_reaps_finished_and_ignores_panics() {
        use std::sync::atomic::AtomicBool;
        use std::sync::{Arc, Barrier};

        let done = Arc::new(Barrier::new(2));
        let d = done.clone();
        let panicker = PackLoading {
            dimension: 0,
            _cancel: CancelOnDrop(Arc::new(AtomicBool::new(false))),
            thread: std::thread::spawn(move || {
                d.wait();
                panic!("simulated build panic");
            }),
            label: "panic".into(),
            started: std::time::Instant::now(),
        };

        let mut retired = RetiredPackBuilds::default();
        retired.retire(panicker);
        done.wait();

        // Wait until the panicking thread finishes, then verify reaping joins it without panicking.
        let deadline = std::time::Instant::now() + std::time::Duration::from_secs(5);
        while !retired.handles.is_empty() && std::time::Instant::now() < deadline {
            retired.reap_finished();
            if !retired.handles.is_empty() {
                std::thread::yield_now();
            }
        }
        assert!(retired.handles.is_empty());
    }
}

#[cfg(test)]
mod shader_game_time_tests {
    use super::shader_game_time;

    /// Java's `%` keeps the sign: a positive game time wraps to a day, a negative one stays
    /// negative, partial tick included.
    #[test]
    fn game_time_keeps_its_sign_as_javas_remainder_does() {
        assert_eq!(shader_game_time(30_000, 0.5), 6_000.5 / 24_000.0);
        assert_eq!(shader_game_time(0, 0.0), 0.0);
        assert_eq!(shader_game_time(-750, 0.0), -750.0 / 24_000.0);
        assert_eq!(shader_game_time(-24_001, 0.0), -1.0 / 24_000.0);
        assert_eq!(shader_game_time(-24_001, 0.5), -0.5 / 24_000.0);
    }

    /// A GUI pack that reads its screen state from a negative GameTime (GameUI's Hexo shaders:
    /// `floor(-GameTime * 24000 / 375)`) reads what the server set: game time -6100 is state 16,
    /// whose flag 8 hides the container's background.
    #[test]
    fn a_gui_pack_reads_the_state_a_negative_game_time_carries() {
        let game_time = shader_game_time(-6_100, 0.0);
        assert!(game_time < 0.0);
        let state = (-game_time * 24_000.0 / 375.0).floor() as i32;
        assert_eq!(state, 16);
        assert_ne!((state >> 1) & 8, 0);
    }
}
