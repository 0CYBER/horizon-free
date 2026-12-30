//! Inputs and intermediate resources for renderer construction and reload.
//! Renderer::new owns the device, surface, rollback guards and cache generation.
//! These stages borrow them until the selected pipelines can move into the renderer.

use super::*;

mod entities;
mod overlays;
mod program;
mod terrain;
mod textures;

pub(super) struct SpriteInputs<'a> {
    pub(super) sprite_pixels: &'a [u8],
    pub(super) sprite_size: u32,
    pub(super) layers: u32,
    pub(super) sprite_mips: &'a [crate::mipmap::Settings],
    pub(super) animations: &'a [SpriteAnimation],
    pub(super) forcefield: (&'a [u8], u32),
    pub(super) prepared: Option<PreparedTextures>,
}

/// Shared borrowed inputs. The error-scope and array-count guards stay with `Renderer::new`.
pub(super) struct Setup<'a> {
    pub(super) device: &'a wgpu::Device,
    pub(super) adapter: &'a wgpu::Adapter,
    pub(super) info: &'a wgpu::AdapterInfo,
    pub(super) queue: &'a wgpu::Queue,
    pub(super) kept: &'a reuse::On<'a>,
    pub(super) frame: &'a FrameConfiguration,
    pub(super) parallel: bool,
    pub(super) hdr: bool,
    pub(super) msaa: bool,
    pub(super) split: u32,
    pub(super) max_side: u32,
    pub(super) downlevel: wgpu::DownlevelFlags,
}

type BufferedSolids = (
    SolidPipeline,
    SolidPipeline,
    SolidPipeline,
    wgpu::RenderPipeline,
    SolidPipeline,
);

/// Keep the shader, layout and constants together through both terrain batches.
/// The chosen layout and sprite constants also feed mesh-shader setup.
pub(super) struct TerrainProgram<'a> {
    setup: &'a Setup<'a>,
    shader: wgpu::ShaderModule,
    layout: wgpu::PipelineLayout,
    pub(super) bindings: wgpu::BindGroupLayout,
    terrain_buffers: [Option<wgpu::VertexBufferLayout<'static>>; 2],
    pub(super) sprite_constants: [(&'static str, f64); 2],
    plain_constants: [(&'static str, f64); 3],
    sprite_arrays: u32,
}

pub(super) struct PreparedBindings {
    pub(super) bindings: WorldBindings,
    pub(super) prepared_atlas: Option<wgpu::Texture>,
    pub(super) forcefield_mips: (Vec<u8>, u32),
}

/// Pipeline candidates; either the flat or the buffered terrain family survives selection.
pub(super) struct TerrainCandidates {
    pub(super) flat: Option<flat::Flat>,
    pub(super) cull: Option<cull::Cull>,
    pub(super) buffered: Option<BufferedSolids>,
    pub(super) translucent: wgpu::RenderPipeline,
    pub(super) translucent_flipped: wgpu::RenderPipeline,
}

pub(super) struct ScenePipelines {
    pub(super) fluid_pipeline: wgpu::RenderPipeline,
    pub(super) terrain_model_pipelines: [wgpu::RenderPipeline; 4],
    pub(super) buffered: Option<BufferedSolids>,
    pub(super) translucent_flipped: wgpu::RenderPipeline,
    pub(super) translucent: wgpu::RenderPipeline,
    pub(super) sky: wgpu::RenderPipeline,
    pub(super) sky_base: wgpu::RenderPipeline,
    pub(super) sky_base_after_solid: wgpu::RenderPipeline,
    pub(super) sunrise_pipeline: wgpu::RenderPipeline,
    pub(super) sunrise_after_solid: wgpu::RenderPipeline,
    pub(super) dark_disc: wgpu::RenderPipeline,
    pub(super) dark_disc_after_solid: wgpu::RenderPipeline,
    pub(super) depth_reset: wgpu::RenderPipeline,
    pub(super) lines: wgpu::RenderPipeline,
    pub(super) lines_secondary: wgpu::RenderPipeline,
    pub(super) debug_lines_opaque: wgpu::RenderPipeline,
    pub(super) debug_lines: wgpu::RenderPipeline,
    pub(super) debug_lines_on_top: wgpu::RenderPipeline,
    pub(super) debug_crosshair: Option<wgpu::RenderPipeline>,
    pub(super) overlay_crosshair: Option<wgpu::RenderPipeline>,
    pub(super) emission_stats: hdr_stats::EmissionStats,
    pub(super) entity_skin: Option<entity_skin::EntitySkin>,
    pub(super) particle_expand: Option<particle_expand::ParticleExpand>,
    pub(super) world_post: world_post::Post,
    pub(super) stars: stars::Stars,
    pub(super) custom_sky: custom_sky::CustomSky,
    pub(super) panorama: panorama::Panorama,
    pub(super) world_primitives: world_primitives::WorldPrimitives,
    pub(super) flat_wanted: bool,
    compute: bool,
}

pub(super) struct WorldBindings {
    pub(super) globals: wgpu::Buffer,
    pub(super) hand_globals: wgpu::Buffer,
    pub(super) celestial_after_solid_globals: wgpu::Buffer,
    pub(super) crosshair_globals: wgpu::Buffer,
    pub(super) mirror_globals: wgpu::Buffer,
    pub(super) sprite_textures: Vec<wgpu::Texture>,
    pub(super) mip_levels: u32,
    pub(super) pbr_maps: Option<Vec<[wgpu::Texture; 2]>>,
    pub(super) sprite_unused: wgpu::TextureView,
    pub(super) sprite_views: Vec<wgpu::TextureView>,
    pub(super) sprite_sampler: wgpu::Sampler,
    pub(super) sprite_nearest: wgpu::Sampler,
    pub(super) lightmap: wgpu::Texture,
    pub(super) lightmap_view: wgpu::TextureView,
    pub(super) lightmap_sampler: wgpu::Sampler,
    pub(super) group: wgpu::BindGroup,
    pub(super) fluid_sampler: wgpu::Sampler,
    pub(super) fluid_group: wgpu::BindGroup,
    pub(super) terrain_model_sampler: wgpu::Sampler,
    pub(super) terrain_model_group: wgpu::BindGroup,
    pub(super) crosshair_group: wgpu::BindGroup,
    pub(super) mirror_group: wgpu::BindGroup,
    pub(super) index_quads: u32,
    pub(super) indices: wgpu::Buffer,
    pub(super) instance_capacity: u64,
    pub(super) instances: wgpu::Buffer,
    pub(super) prepared_instance_buffer: wgpu::Buffer,
    pub(super) prepared_instance_capacity: u64,
    pub(super) outline: wgpu::Buffer,
    pub(super) debug_line_buffer: wgpu::Buffer,
    pub(super) animations: animate::SpriteAnimator,
    pub(super) material_animations: material_animate::MaterialAnimations,
    pub(super) sprite_has_opaque_alpha: Vec<bool>,
    pub(super) active_layer_words: usize,
}

pub(super) struct EntityAtlas {
    pub(super) atlas: wgpu::Texture,
    pub(super) atlas_view: wgpu::TextureView,
    pub(super) glint_view: wgpu::TextureView,
    pub(super) glint_armor_view: wgpu::TextureView,
    pub(super) glint_sampler: wgpu::Sampler,
}

pub(super) struct EntityLayouts {
    pub(super) entity_bindings: wgpu::BindGroupLayout,
    pub(super) entity_group: wgpu::BindGroup,
    pub(super) static_entity_group: wgpu::BindGroup,
    pub(super) static_entity_transform: wgpu::Buffer,
    pub(super) hand_group: wgpu::BindGroup,
    pub(super) celestial_after_solid_group: wgpu::BindGroup,
    pub(super) cloud_bindings: wgpu::BindGroupLayout,
    pub(super) cloud_uniform: wgpu::Buffer,
    pub(super) cloud_group: wgpu::BindGroup,
    pub(super) cloud_instances: wgpu::Buffer,
    entity_shader: wgpu::ShaderModule,
    static_entity_shader: wgpu::ShaderModule,
    pub(super) entity_layout: wgpu::PipelineLayout,
    static_entity_layout: wgpu::PipelineLayout,
    cloud_layout: wgpu::PipelineLayout,
}

pub(super) struct EntityPasses {
    pub(super) hud: HudRenderer,
    pub(super) weather: weather::Weather,
    pub(super) cloud_pipeline: wgpu::RenderPipeline,
    pub(super) static_entity_pipeline: wgpu::RenderPipeline,
    pub(super) static_text_pipeline: wgpu::RenderPipeline,
    pub(super) celestial: celestial::Celestial,
    pub(super) celestial_after_solid: celestial::Celestial,
    pub(super) entity_outline: entity_outline::EntityOutline,
    pub(super) cloud_rebuild: crate::clouds::Rebuild,
    pub(super) entity_pipeline: wgpu::RenderPipeline,
    pub(super) crumbling_pipeline: wgpu::RenderPipeline,
    pub(super) shadow_blob_pipeline: wgpu::RenderPipeline,
    pub(super) translucent_item_pipeline: wgpu::RenderPipeline,
    pub(super) water_mask_pipeline: wgpu::RenderPipeline,
    pub(super) additive_pipeline: wgpu::RenderPipeline,
    pub(super) dragon_rays_pipeline: wgpu::RenderPipeline,
    pub(super) energy_swirl_pipeline: wgpu::RenderPipeline,
    pub(super) lightning_pipeline: wgpu::RenderPipeline,
    pub(super) see_through_pipeline: wgpu::RenderPipeline,
    pub(super) see_through_over_pack_pipeline: wgpu::RenderPipeline,
    pub(super) text_polygon_offset_pipeline: wgpu::RenderPipeline,
    pub(super) world_text_pipeline: wgpu::RenderPipeline,
    pub(super) overlay_hand: Option<wgpu::RenderPipeline>,
}

pub(super) struct OverlayBuffers {
    pub(super) border_uniform: wgpu::Buffer,
    pub(super) border_vertices: wgpu::Buffer,
    pub(super) screen_capacity: u64,
    pub(super) screen_buffer: wgpu::Buffer,
    pub(super) celestial_buffer: wgpu::Buffer,
    pub(super) sunrise_buffer: wgpu::Buffer,
    pub(super) entity_capacity: u64,
    pub(super) entity_buffer: wgpu::Buffer,
    pub(super) static_entity_index_quads: u32,
    pub(super) static_entity_indices: wgpu::Buffer,
    border_layout: wgpu::PipelineLayout,
    border_shader: wgpu::ShaderModule,
    screen_shader: wgpu::ShaderModule,
    pub(super) border_group: wgpu::BindGroup,
}

pub(super) struct TargetPipelines {
    pub(super) border_pipeline: wgpu::RenderPipeline,
    pub(super) screen_pipelines: [wgpu::RenderPipeline; 12],
    pub(super) flat: Option<flat::Flat>,
    pub(super) cull: Option<cull::Cull>,
    pub(super) arena: arena::Arena,
    pub(super) cull_non_hiz_override: bool,
    pub(super) indirect_execution: bool,
}

pub(super) struct TerrainBackend {
    pub(super) solid: SolidPipeline,
    pub(super) solid_opaque: SolidPipeline,
    pub(super) solid_cutout: SolidPipeline,
    pub(super) solid_mirror: wgpu::RenderPipeline,
    pub(super) quad_cull: Option<quad_cull::QuadCull>,
    pub(super) translucent: wgpu::RenderPipeline,
    pub(super) flat: Option<flat::Flat>,
    pub(super) cull: Option<cull::Cull>,
    pub(super) visbuf: Option<visbuffer::Visbuffer>,
    pub(super) packed_on: bool,
    pub(super) packed_quads: bool,
    pub(super) narrow_quads: bool,
    pub(super) far_narrow_quads: bool,
    pub(super) multi_draw: bool,
    pub(super) multi_draw_limit: u32,
    pub(super) flipped: SolidPipeline,
    pub(super) translucent_flipped: wgpu::RenderPipeline,
}

fn entry(
    binding: u32,
    visibility: wgpu::ShaderStages,
    ty: wgpu::BindingType,
) -> wgpu::BindGroupLayoutEntry {
    wgpu::BindGroupLayoutEntry {
        binding,
        visibility,
        ty,
        count: None,
    }
}

impl Setup<'_> {
    fn vertex_buffer(&self, label: &'static str, size: u64) -> wgpu::Buffer {
        self.device.create_buffer(&wgpu::BufferDescriptor {
            label: Some(label),
            size,
            usage: wgpu::BufferUsages::VERTEX | wgpu::BufferUsages::COPY_DST,
            mapped_at_creation: false,
        })
    }
}
