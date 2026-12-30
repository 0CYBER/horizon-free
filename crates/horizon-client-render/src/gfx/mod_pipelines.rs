//! Mods' render pipelines on the GPU (`Hooks::register_render_pipelines`): the pipelines built
//! from a resource load's checked shaders (`crate::mod_pipelines`), and the quads a frame draws
//! with them. They draw with the world primitives, at their stages and into the same targets,
//! so they take the world's reversed depth, its draw resolution and TAA's jitter. Pipelines are
//! built with the renderer a load is applied with ([`super::Renderer::build_mod_pipelines`]),
//! never while quads are being submitted, so a required pipeline the GPU refuses fails that
//! load's renderer and the reload with it.

mod bindings;

use super::frame_targets::Kind;
use super::world_primitives::Upload;
use crate::mod_pipelines::{
    Built, BuiltShader, BuiltTexture, FIRST_BUFFER_BINDING, FRAGMENT_ENTRY, Pipelines, VERTEX_ENTRY,
};
use bindings::{depth_group, depth_texture, resources_layout};
use glam::Mat4;
use mod_api::{PipelineBlend, WorldDepth};

/// Offsets and sizes of vanilla's four core uniform blocks (`core_shader::BLOCKS` order) in the
/// 1024-byte `core_uniform` buffer: `Globals`, `Projection`, `DynamicTransforms`, `Fog`.
const CORE_BLOCK_OFFSETS: [u64; 4] = [0, 256, 512, 768];
const CORE_BLOCK_SIZES: [u64; 4] = [48, 64, 160, 48];

/// One corner of a pipeline quad, camera-relative.
#[repr(C)]
#[derive(Clone, Copy, Debug, PartialEq, bytemuck::Pod, bytemuck::Zeroable)]
pub struct PipelineVertex {
    pub pos: [f32; 3],
    pub uv: [f32; 2],
    /// Red in the low byte, then green, blue and alpha, as vanilla encodes them.
    pub color: u32,
}

const VERTEX_LAYOUT: wgpu::VertexBufferLayout<'static> = wgpu::VertexBufferLayout {
    array_stride: std::mem::size_of::<PipelineVertex>() as u64,
    step_mode: wgpu::VertexStepMode::Vertex,
    attributes: &wgpu::vertex_attr_array![0=>Float32x3,1=>Float32x2,2=>Unorm8x4],
};

fn blend_state(blend: PipelineBlend) -> wgpu::BlendState {
    // Blending happens in the frame's storage, as every vanilla draw's does. Neither mode
    // writes the frame's alpha past what covering it means.
    match blend {
        PipelineBlend::Additive => wgpu::BlendState {
            color: wgpu::BlendComponent {
                src_factor: wgpu::BlendFactor::SrcAlpha,
                dst_factor: wgpu::BlendFactor::One,
                operation: wgpu::BlendOperation::Add,
            },
            alpha: wgpu::BlendComponent {
                src_factor: wgpu::BlendFactor::Zero,
                dst_factor: wgpu::BlendFactor::One,
                operation: wgpu::BlendOperation::Add,
            },
        },
        _ => wgpu::BlendState::ALPHA_BLENDING,
    }
}

/// Quads that follow each other in a frame's vertices and draw with one pipeline at one stage.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct PipelineRun {
    /// The pipeline's slot in the frame's [`Pipelines`].
    pub slot: u32,
    /// The stage it draws at (`RenderLevelStage::ALL`'s index).
    pub stage: u32,
    pub quads: u32,
    /// Each quad covers the whole view ([`mod_api::WorldDrawContext::pipeline_screen`]): the
    /// renderer places its corners on the near plane of the frame's own view, and keeps the
    /// texture coordinates and colour queued.
    pub screen: bool,
}

/// A write of a frame into a pipeline's buffer ([`mod_api::WorldDrawContext::write_pipeline_buffer`]),
/// checked when the game queued it.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct PipelineBufferWrite {
    /// The pipeline's slot.
    pub slot: u32,
    /// The buffer's place among the pipeline's.
    pub buffer: u32,
    /// Where in the buffer it goes, in bytes.
    pub offset: u32,
    /// What it writes, in [`Batch::bytes`].
    pub bytes: std::ops::Range<u32>,
}

/// A frame's pipeline quads, as the game queued them: 4 vertices a quad, in the runs' order.
#[derive(Clone, Copy, Debug, Default)]
pub struct Batch<'a> {
    /// The pipelines of the resources the frame draws with; `None` draws nothing.
    pub set: Option<&'a Pipelines>,
    pub vertices: &'a [PipelineVertex],
    pub runs: &'a [PipelineRun],
    /// `PipelineFrame.time`.
    pub time: f32,
    /// The frame's writes into the pipelines' buffers, in the order written.
    pub writes: &'a [PipelineBufferWrite],
    pub bytes: &'a [u8],
}

#[repr(C)]
#[derive(Clone, Copy, bytemuck::Pod, bytemuck::Zeroable)]
struct FrameUniform {
    viewport: [f32; 2],
    time: f32,
    _pad: f32,
    /// `PipelineFrame.eye`, at a `vec3`'s alignment.
    eye: [f32; 3],
    _pad_eye: f32,
}

/// A run as uploaded: where its quads start in the vertex buffer.
struct Run {
    slot: usize,
    stage: usize,
    quads: std::ops::Range<u32>,
}

/// The depth a screen draw lies at, reversed: just past the near plane (1), so nothing the world
/// draws is in front of it, and far enough inside it that its corners, taken back through the
/// view and projected again, never leave the depth range.
const SCREEN_DEPTH: f32 = 0.999;

/// The corners of a quad over the whole view, in the order quads give them (top left, bottom
/// left, bottom right, top right), in blocks relative to the camera: where `inverse`, the
/// inverse of the jittered view, puts the view's corners at [`SCREEN_DEPTH`].
fn screen_corners(inverse: Mat4) -> [[f32; 3]; 4] {
    [[-1.0, 1.0], [-1.0, -1.0], [1.0, -1.0], [1.0, 1.0]].map(|[x, y]| {
        inverse
            .project_point3(glam::Vec3::new(x, y, SCREEN_DEPTH))
            .to_array()
    })
}

/// Where textured pipelines' textures come from when the renderer builds them
/// ([`mod_api::RenderPipeline::textured`]).
#[derive(Clone, Copy)]
pub struct TextureSources<'a> {
    /// The 2D atlas the blocks and items atlases' sprites are drawn from.
    pub atlas: &'a wgpu::TextureView,
    /// A sprite's `[u0, v0, u1, v1]` in `atlas`, by its name there; `None` for no such sprite.
    pub sprite: &'a dyn Fn(&str) -> Option<[f32; 4]>,
}

/// Adapts Horizon's world clip space (screen rows, reversed-Z `[1..0]`) to a shader pack's
/// `colortex0` + `depthtex0` (GL rows, GL `[0..1]` depth): `(x, y, z, w) -> (x, -y, w - z, w)`.
/// This is the exact inverse of `pack_post.wgsl:fs_blit` and preserves TAA jitter and planes.
pub fn pack_clip_matrix(view_proj: Mat4) -> Mat4 {
    const ADAPT: Mat4 = Mat4::from_cols_array(&[
        1.0, 0.0, 0.0, 0.0, //
        0.0, -1.0, 0.0, 0.0, //
        0.0, 0.0, -1.0, 0.0, //
        0.0, 0.0, 1.0, 1.0, //
    ]);
    ADAPT * view_proj
}

/// Mod offsets use conventional GL depth. Reversed Z keeps the maximum absolute slope,
/// so both coefficients change sign to reverse the displacement.
pub(super) enum DepthConvention {
    World,
    Pack,
}

impl DepthConvention {
    pub(super) fn bias(self, (factor, units): (f32, i32)) -> wgpu::DepthBiasState {
        let (slope_scale, constant) = match self {
            Self::World => (-factor, -units),
            Self::Pack => (factor, units),
        };
        wgpu::DepthBiasState {
            constant,
            slope_scale,
            clamp: 0.0,
        }
    }
}

/// What mods wrote into their pipelines' buffers, kept by the game as each write is accepted
/// ([`keep_write`]), outside any renderer.
#[derive(Default)]
struct Kept {
    /// By pipeline id and the buffer's place.
    bytes: std::collections::HashMap<(String, u32), Vec<u8>>,
    /// How many writes were kept: a renderer whose frames uploaded fewer missed some.
    writes: u64,
}

/// The kept writes. A renderer that missed some (a resource reload builds a new one, a frame
/// returned before preparing its writes, or one was given up before its uploads reached the GPU,
/// #13624) uploads every buffer from here before its next draw.
static CONTENTS: std::sync::LazyLock<std::sync::Mutex<Kept>> =
    std::sync::LazyLock::new(Default::default);

fn contents() -> std::sync::MutexGuard<'static, Kept> {
    CONTENTS.lock().unwrap_or_else(|e| e.into_inner())
}

/// Keeps a write the game accepted into buffer `buffer` (`size` bytes) of pipeline `pipeline`,
/// as it queues the write for the frame: the renderer uploads the queued write, or, if it missed
/// any, every buffer as kept here.
pub fn keep_write(
    pipeline: &mod_api::Identifier,
    buffer: u32,
    size: u32,
    offset: u32,
    bytes: &[u8],
) {
    // The game queues no empty write, so keeping one would read as a write the renderer missed.
    if bytes.is_empty() {
        return;
    }
    let mut kept = contents();
    let at = offset as usize;
    let Some(end) = at
        .checked_add(bytes.len())
        .filter(|&end| end <= size as usize)
    else {
        return;
    };
    let buffer = kept
        .bytes
        .entry((pipeline.to_string(), buffer))
        .or_insert_with(|| vec![0; size as usize]);
    buffer.resize(size as usize, 0);
    buffer[at..end].copy_from_slice(bytes);
    kept.writes += 1;
}

#[cfg(test)]
thread_local! {
    /// How many of the next buffer allocations find no room, as a device out of memory would.
    static NO_ROOM: std::cell::Cell<u32> = const { std::cell::Cell::new(0) };
}

/// How a compiled pipeline binds its uniforms, optional scene depth, and optional resources.
enum BindingKind {
    /// WGSL pipeline: group 0 is `ModPipelines::group`, optional group 1 is scene depth,
    /// optional group 2 is the texture and/or buffers bind group.
    Wgsl {
        resources: Option<wgpu::BindGroup>,
        scene_depth: bool,
    },
    /// GLSL core pipeline: group 0 is `ModPipelines::core_group` (`None`) or a per-pipeline
    /// textured bind group (`Some`).
    Glsl(Option<wgpu::BindGroup>),
}

/// A built pipeline together with its binding strategy.
struct Compiled {
    pipeline: wgpu::RenderPipeline,
    binding: BindingKind,
}

/// The opaque world's depth as this frame copied it, for the pipelines that read it.
struct SceneDepth {
    texture: wgpu::Texture,
    group: wgpu::BindGroup,
    /// Made under `frame_targets::made`'s own scopes. A scaled screenshot's frame makes it
    /// without them (its own scopes catch a failure), so the next window frame makes it again.
    checked: bool,
}

/// The pipelines and the buffer that draw a [`Batch`].
pub struct ModPipelines {
    color_format: wgpu::TextureFormat,
    group_layout: wgpu::BindGroupLayout,
    /// The scene depth and the inverse view.
    depth_layout: wgpu::BindGroupLayout,
    /// The inverse of the jittered view, which the scene depth functions read.
    inverse: wgpu::Buffer,
    /// Group 1 over a depth of 0 everywhere: before the copy, and on a frame without one.
    sky: wgpu::BindGroup,
    /// What the last copy went into, sized as its source.
    scene: Option<SceneDepth>,
    /// Whether this frame copied the scene depth, since [`Self::prepare`].
    copied: bool,
    /// The mods' buffers by pipeline slot, made when a load first builds a pipeline that reads
    /// them and kept from then on: registrations don't change, so neither do their sizes.
    buffers: Vec<Vec<wgpu::Buffer>>,
    /// Each slot's pipeline id, the key of its buffers' [`CONTENTS`].
    buffer_ids: Vec<Option<String>>,
    /// How many kept writes this renderer's buffers hold; `None` when it can't tell (its
    /// buffers are new, or a frame's uploads were lost: [`Self::forget`]). A frame whose queued
    /// writes don't bring it to [`Kept::writes`] uploads every buffer as kept.
    synced: Option<u64>,
    /// Vanilla-style GLSL core pipeline layouts (set 0: `Globals`, `Projection`,
    /// `DynamicTransforms`, `Fog`, plus `Sampler0` and `SpriteRect` when textured).
    core_layout: wgpu::PipelineLayout,
    core_textured_layout: wgpu::PipelineLayout,
    core_textured_group_layout: wgpu::BindGroupLayout,
    /// The atlas's one sampler binding; `pipeline_texture` / `sampleSprite` load integer texels.
    sampler: wgpu::Sampler,
    group: wgpu::BindGroup,
    core_group: wgpu::BindGroup,
    view: wgpu::Buffer,
    /// Pack-space view uniform (`pack_clip_matrix(view_proj)`) and bind group.
    pack_group: wgpu::BindGroup,
    pack_view: wgpu::Buffer,
    frame: wgpu::Buffer,
    core_uniform: wgpu::Buffer,
    core_uniform_data: Option<[u8; 1024]>,
    vertices: wgpu::Buffer,
    /// The load `pipelines` was built from; 0 before any.
    generation: u64,
    /// By slot; `None` for a pipeline the load refused.
    pipelines: Vec<Option<Compiled>>,
    /// The `Built` specs for `generation`, kept so pack-target pipelines can be built lazily.
    built: Vec<Option<Built>>,
    /// The shader-pack `colortex0` format `pack_pipelines` were built for.
    pack_format: Option<wgpu::TextureFormat>,
    /// Pack-target pipelines by slot (sharing texture bind groups from `pipelines`).
    pack_pipelines: Vec<Option<wgpu::RenderPipeline>>,
    runs: Vec<Run>,
}

/// A renderer being replaced still uses the load's handles until the new one succeeds.
#[must_use]
#[derive(Debug)]
pub struct PipelineUpdates<'a> {
    set: &'a Pipelines,
    slots: Vec<(usize, Result<(), String>)>,
}

impl PipelineUpdates<'_> {
    pub fn publish(self) {
        for (slot, result) in self.slots {
            match result {
                Ok(()) => self.set.revalidate(slot),
                Err(reason) if self.set.invalidate(slot) => log::warn!("Horizon: {reason}"),
                Err(_) => {}
            }
        }
    }
}

impl ModPipelines {
    /// Storage for pipelines drawing into `color_format` over a reversed Depth32Float depth.
    pub fn new(device: &wgpu::Device, color_format: wgpu::TextureFormat) -> Self {
        let uniform = |binding, visibility| wgpu::BindGroupLayoutEntry {
            binding,
            visibility,
            ty: wgpu::BindingType::Buffer {
                ty: wgpu::BufferBindingType::Uniform,
                has_dynamic_offset: false,
                min_binding_size: None,
            },
            count: None,
        };
        let group_layout = device.create_bind_group_layout(&wgpu::BindGroupLayoutDescriptor {
            label: Some("Mod pipelines"),
            entries: &[
                // A depth-writing pipeline's fragment stage projects its surface's point too.
                uniform(0, wgpu::ShaderStages::VERTEX_FRAGMENT),
                uniform(1, wgpu::ShaderStages::FRAGMENT),
            ],
        });
        let depth_layout = device.create_bind_group_layout(&wgpu::BindGroupLayoutDescriptor {
            label: Some("Mod pipeline scene depth"),
            entries: &[
                wgpu::BindGroupLayoutEntry {
                    binding: 0,
                    visibility: wgpu::ShaderStages::FRAGMENT,
                    ty: wgpu::BindingType::Texture {
                        sample_type: wgpu::TextureSampleType::Depth,
                        view_dimension: wgpu::TextureViewDimension::D2,
                        multisampled: false,
                    },
                    count: None,
                },
                uniform(1, wgpu::ShaderStages::FRAGMENT),
            ],
        });
        let core_block_entries: Vec<wgpu::BindGroupLayoutEntry> = (0..4)
            .map(|binding| wgpu::BindGroupLayoutEntry {
                binding,
                visibility: wgpu::ShaderStages::VERTEX_FRAGMENT,
                ty: wgpu::BindingType::Buffer {
                    ty: wgpu::BufferBindingType::Uniform,
                    has_dynamic_offset: false,
                    min_binding_size: wgpu::BufferSize::new(CORE_BLOCK_SIZES[binding as usize]),
                },
                count: None,
            })
            .collect();
        let core_group_layout = device.create_bind_group_layout(&wgpu::BindGroupLayoutDescriptor {
            label: Some("Mod GLSL pipelines"),
            entries: &core_block_entries,
        });
        let core_layout = device.create_pipeline_layout(&wgpu::PipelineLayoutDescriptor {
            label: Some("Mod GLSL pipelines"),
            bind_group_layouts: &[Some(&core_group_layout)],
            ..Default::default()
        });
        let mut core_textured_entries = core_block_entries;
        core_textured_entries.extend([
            wgpu::BindGroupLayoutEntry {
                binding: 4,
                visibility: wgpu::ShaderStages::VERTEX_FRAGMENT,
                ty: wgpu::BindingType::Texture {
                    sample_type: wgpu::TextureSampleType::Float { filterable: true },
                    view_dimension: wgpu::TextureViewDimension::D2,
                    multisampled: false,
                },
                count: None,
            },
            wgpu::BindGroupLayoutEntry {
                binding: 5,
                visibility: wgpu::ShaderStages::VERTEX_FRAGMENT,
                ty: wgpu::BindingType::Sampler(wgpu::SamplerBindingType::Filtering),
                count: None,
            },
            wgpu::BindGroupLayoutEntry {
                binding: crate::core_shader::other_binding(0),
                visibility: wgpu::ShaderStages::VERTEX_FRAGMENT,
                ty: wgpu::BindingType::Buffer {
                    ty: wgpu::BufferBindingType::Uniform,
                    has_dynamic_offset: false,
                    min_binding_size: wgpu::BufferSize::new(16),
                },
                count: None,
            },
        ]);
        let core_textured_group_layout =
            device.create_bind_group_layout(&wgpu::BindGroupLayoutDescriptor {
                label: Some("Mod GLSL textured pipelines"),
                entries: &core_textured_entries,
            });
        let core_textured_layout = device.create_pipeline_layout(&wgpu::PipelineLayoutDescriptor {
            label: Some("Mod GLSL textured pipelines"),
            bind_group_layouts: &[Some(&core_textured_group_layout)],
            ..Default::default()
        });
        let sampler = device.create_sampler(&wgpu::SamplerDescriptor {
            label: Some("Mod pipeline texture"),
            ..Default::default()
        });
        let buffer = |label, size, usage| {
            device.create_buffer(&wgpu::BufferDescriptor {
                label: Some(label),
                size,
                usage: usage | wgpu::BufferUsages::COPY_DST,
                mapped_at_creation: false,
            })
        };
        let view = buffer("Mod pipeline view", 64, wgpu::BufferUsages::UNIFORM);
        let pack_view = buffer("Mod pipeline pack view", 64, wgpu::BufferUsages::UNIFORM);
        let frame = buffer(
            "Mod pipeline frame",
            std::mem::size_of::<FrameUniform>() as u64,
            wgpu::BufferUsages::UNIFORM,
        );
        let core_uniform = buffer(
            "Mod GLSL pipeline uniforms",
            1024,
            wgpu::BufferUsages::UNIFORM,
        );
        let inverse = buffer("Mod pipeline inverse view", 64, wgpu::BufferUsages::UNIFORM);
        // A depth texture reads 0 until something is drawn into it: the sky everywhere.
        let sky = depth_texture(device, [1, 1], wgpu::TextureUsages::RENDER_ATTACHMENT);
        let sky = depth_group(device, &depth_layout, &sky, &inverse);
        let group = device.create_bind_group(&wgpu::BindGroupDescriptor {
            label: Some("Mod pipelines"),
            layout: &group_layout,
            entries: &[
                wgpu::BindGroupEntry {
                    binding: 0,
                    resource: view.as_entire_binding(),
                },
                wgpu::BindGroupEntry {
                    binding: 1,
                    resource: frame.as_entire_binding(),
                },
            ],
        });
        let pack_group = device.create_bind_group(&wgpu::BindGroupDescriptor {
            label: Some("Mod pipelines pack"),
            layout: &group_layout,
            entries: &[
                wgpu::BindGroupEntry {
                    binding: 0,
                    resource: pack_view.as_entire_binding(),
                },
                wgpu::BindGroupEntry {
                    binding: 1,
                    resource: frame.as_entire_binding(),
                },
            ],
        });
        let core_entries: Vec<wgpu::BindGroupEntry<'_>> = (0..4)
            .map(|i| wgpu::BindGroupEntry {
                binding: i as u32,
                resource: wgpu::BindingResource::Buffer(wgpu::BufferBinding {
                    buffer: &core_uniform,
                    offset: CORE_BLOCK_OFFSETS[i],
                    size: wgpu::BufferSize::new(CORE_BLOCK_SIZES[i]),
                }),
            })
            .collect();
        let core_group = device.create_bind_group(&wgpu::BindGroupDescriptor {
            label: Some("Mod GLSL pipelines"),
            layout: &core_group_layout,
            entries: &core_entries,
        });
        Self {
            color_format,
            group_layout,
            depth_layout,
            inverse,
            sky,
            scene: None,
            copied: false,
            buffers: Vec::new(),
            buffer_ids: Vec::new(),
            synced: None,
            core_layout,
            core_textured_layout,
            core_textured_group_layout,
            sampler,
            group,
            core_group,
            view,
            pack_group,
            pack_view,
            frame,
            core_uniform,
            core_uniform_data: None,
            vertices: buffer("Mod pipeline quads", 0, wgpu::BufferUsages::VERTEX),
            generation: 0,
            pipelines: Vec::new(),
            built: Vec::new(),
            pack_format: None,
            pack_pipelines: Vec::new(),
            runs: Vec::new(),
        }
    }

    /// Sets the 1024-byte vanilla core uniform blocks (`Globals`, `Projection`,
    /// `DynamicTransforms`, `Fog`) to upload on the next [`Self::prepare`] call.
    pub fn set_core_uniforms(&mut self, data: [u8; 1024]) {
        self.core_uniform_data = Some(data);
    }

    /// One load's pipeline: its checked shader with the fixed state it registered, and its
    /// texture's bind group when it has one, or the GPU's error.
    fn pipeline(
        &self,
        device: &wgpu::Device,
        built: &Built,
        buffers: &[wgpu::Buffer],
        textures: Option<TextureSources<'_>>,
    ) -> Result<Compiled, String> {
        let (binding, wgsl_layout) = match &built.shader {
            BuiltShader::Wgsl(_) => {
                if built.buffers.len() as u32 > device.limits().max_storage_buffers_per_shader_stage
                {
                    return Err(
                        "this GPU can't read the pipeline's buffers in a fragment shader".into(),
                    );
                }
                let resources = resources_layout(device, built);
                let group = match &resources {
                    None => None,
                    Some(layout) => {
                        Some(self.resources_group(device, layout, built, buffers, textures)?)
                    }
                };
                // What every depth reader shares comes before what differs between pipelines, so a
                // switch between two depth readers never disturbs the depth's binding.
                let mut groups = vec![
                    Some(&self.group_layout),
                    built.scene_depth.then_some(&self.depth_layout),
                    resources.as_ref(),
                ];
                while groups.last().is_some_and(Option::is_none) {
                    groups.pop();
                }
                let layout = device.create_pipeline_layout(&wgpu::PipelineLayoutDescriptor {
                    label: Some("Mod pipeline"),
                    bind_group_layouts: &groups,
                    ..Default::default()
                });
                (
                    BindingKind::Wgsl {
                        resources: group,
                        scene_depth: built.scene_depth,
                    },
                    Some(layout),
                )
            }
            BuiltShader::Glsl(_) => {
                let binding = match &built.texture {
                    None => BindingKind::Glsl(None),
                    Some(texture) => {
                        let textures = textures.ok_or("no texture can be bound here")?;
                        BindingKind::Glsl(Some(self.core_texture_group(device, texture, textures)?))
                    }
                };
                (binding, None)
            }
        };
        // The shader text is a mod's or a pack's: a backend failing to compile it is an
        // internal error, and neither kind may reach the device's uncaptured handler.
        let validation = device.push_error_scope(wgpu::ErrorFilter::Validation);
        let internal = device.push_error_scope(wgpu::ErrorFilter::Internal);
        let (vertex_module, fragment_module, vertex_entry, fragment_entry, pipeline_layout) =
            match &built.shader {
                BuiltShader::Wgsl(wgsl) => {
                    let shader = device.create_shader_module(wgpu::ShaderModuleDescriptor {
                        label: Some("Mod pipeline"),
                        source: wgpu::ShaderSource::Wgsl(wgsl.as_str().into()),
                    });
                    (
                        shader,
                        None,
                        VERTEX_ENTRY,
                        FRAGMENT_ENTRY,
                        wgsl_layout.as_ref().expect("WGSL layout built above"),
                    )
                }
                BuiltShader::Glsl(program) => {
                    let vertex = device.create_shader_module(wgpu::ShaderModuleDescriptor {
                        label: Some("Mod GLSL pipeline (vertex)"),
                        source: wgpu::ShaderSource::Naga(std::borrow::Cow::Owned(
                            program.vertex.clone(),
                        )),
                    });
                    let fragment = device.create_shader_module(wgpu::ShaderModuleDescriptor {
                        label: Some("Mod GLSL pipeline (fragment)"),
                        source: wgpu::ShaderSource::Naga(std::borrow::Cow::Owned(
                            program.fragment.clone(),
                        )),
                    });
                    let layout = if built.texture.is_some() {
                        &self.core_textured_layout
                    } else {
                        &self.core_layout
                    };
                    (vertex, Some(fragment), "main", "main", layout)
                }
            };
        let pipeline = device.create_render_pipeline(&wgpu::RenderPipelineDescriptor {
            label: Some("Mod pipeline"),
            layout: Some(pipeline_layout),
            vertex: wgpu::VertexState {
                module: &vertex_module,
                entry_point: Some(vertex_entry),
                compilation_options: Default::default(),
                buffers: &[Some(VERTEX_LAYOUT)],
            },
            primitive: wgpu::PrimitiveState {
                topology: wgpu::PrimitiveTopology::TriangleList,
                // Two-sided, as world quads are.
                cull_mode: None,
                ..Default::default()
            },
            // Depth is written only by a pipeline that writes its surface's. Reversed depth:
            // nearer is greater.
            depth_stencil: Some(wgpu::DepthStencilState {
                format: wgpu::TextureFormat::Depth32Float,
                depth_write_enabled: Some(built.depth_write),
                depth_compare: Some(match built.depth {
                    WorldDepth::ThroughWalls => wgpu::CompareFunction::Always,
                    _ => wgpu::CompareFunction::GreaterEqual,
                }),
                stencil: Default::default(),
                bias: built
                    .depth_bias
                    .map(|bias| DepthConvention::World.bias(bias))
                    .unwrap_or_default(),
            }),
            multisample: Default::default(),
            fragment: Some(wgpu::FragmentState {
                module: fragment_module.as_ref().unwrap_or(&vertex_module),
                entry_point: Some(fragment_entry),
                compilation_options: Default::default(),
                targets: &[Some(wgpu::ColorTargetState {
                    format: self.color_format,
                    blend: Some(blend_state(built.blend)),
                    write_mask: wgpu::ColorWrites::ALL,
                })],
            }),
            multiview_mask: None,
            cache: None,
        });
        let internal = pollster::block_on(internal.pop());
        let validation = pollster::block_on(validation.pop());
        match internal.or(validation) {
            None => Ok(Compiled { pipeline, binding }),
            Some(error) => Err(error.to_string()),
        }
    }

    /// Set-0 bind group for a textured GLSL core pipeline: the 4 vanilla uniform blocks, `Sampler0`
    /// (atlas texture + sampler), and `SpriteRect`.
    fn core_texture_group(
        &self,
        device: &wgpu::Device,
        texture: &BuiltTexture,
        sources: TextureSources<'_>,
    ) -> Result<wgpu::BindGroup, String> {
        use wgpu::util::DeviceExt;
        let validation = device.push_error_scope(wgpu::ErrorFilter::Validation);
        let BuiltTexture::Sprite(name) = texture;
        let Some(rect) = (sources.sprite)(name) else {
            drop(pollster::block_on(validation.pop()));
            return Err(format!(
                "its texture sprite {name}: {}",
                crate::mod_pipelines::texture_refusal(mod_api::PipelineTextureError::NoSuchSprite)
            ));
        };
        let view = sources.atlas.clone();
        let rect = device.create_buffer_init(&wgpu::util::BufferInitDescriptor {
            label: Some("Mod GLSL pipeline sprite rect"),
            contents: bytemuck::cast_slice(&rect),
            usage: wgpu::BufferUsages::UNIFORM,
        });
        let mut entries: Vec<wgpu::BindGroupEntry<'_>> = (0..4)
            .map(|i| wgpu::BindGroupEntry {
                binding: i as u32,
                resource: wgpu::BindingResource::Buffer(wgpu::BufferBinding {
                    buffer: &self.core_uniform,
                    offset: CORE_BLOCK_OFFSETS[i],
                    size: wgpu::BufferSize::new(CORE_BLOCK_SIZES[i]),
                }),
            })
            .collect();
        entries.extend([
            wgpu::BindGroupEntry {
                binding: 4,
                resource: wgpu::BindingResource::TextureView(&view),
            },
            wgpu::BindGroupEntry {
                binding: 5,
                resource: wgpu::BindingResource::Sampler(&self.sampler),
            },
            wgpu::BindGroupEntry {
                binding: crate::core_shader::other_binding(0),
                resource: rect.as_entire_binding(),
            },
        ]);
        let group = device.create_bind_group(&wgpu::BindGroupDescriptor {
            label: Some("Mod GLSL pipeline texture"),
            layout: &self.core_textured_group_layout,
            entries: &entries,
        });
        match pollster::block_on(validation.pop()) {
            None => Ok(group),
            Some(error) => Err(format!("its texture: {error}")),
        }
    }

    /// The bind group of a pipeline's texture (the atlas and its sprite's rect) and buffers.
    /// Made when the pipeline is built, never in a frame; a sprite the atlas lacks is refused by
    /// name.
    fn resources_group(
        &self,
        device: &wgpu::Device,
        layout: &wgpu::BindGroupLayout,
        built: &Built,
        buffers: &[wgpu::Buffer],
        sources: Option<TextureSources<'_>>,
    ) -> Result<wgpu::BindGroup, String> {
        use wgpu::util::DeviceExt;
        let texture = match &built.texture {
            None => None,
            Some(BuiltTexture::Sprite(name)) => {
                let sources = sources.ok_or("no texture can be bound here")?;
                let Some(rect) = (sources.sprite)(name) else {
                    return Err(format!(
                        "its texture sprite {name}: {}",
                        crate::mod_pipelines::texture_refusal(
                            mod_api::PipelineTextureError::NoSuchSprite
                        )
                    ));
                };
                let rect = device.create_buffer_init(&wgpu::util::BufferInitDescriptor {
                    label: Some("Mod pipeline texture rect"),
                    contents: bytemuck::cast_slice(&rect),
                    usage: wgpu::BufferUsages::UNIFORM,
                });
                Some((sources.atlas.clone(), rect))
            }
        };
        if buffers.len() != built.buffers.len() {
            return Err("its buffers are not made".into());
        }
        let validation = device.push_error_scope(wgpu::ErrorFilter::Validation);
        let mut entries = Vec::new();
        if let Some((view, rect)) = &texture {
            entries.extend([
                wgpu::BindGroupEntry {
                    binding: 0,
                    resource: wgpu::BindingResource::TextureView(view),
                },
                wgpu::BindGroupEntry {
                    binding: 1,
                    resource: wgpu::BindingResource::Sampler(&self.sampler),
                },
                wgpu::BindGroupEntry {
                    binding: 2,
                    resource: rect.as_entire_binding(),
                },
            ]);
        }
        entries.extend(
            buffers
                .iter()
                .zip(FIRST_BUFFER_BINDING..)
                .map(|(buffer, binding)| wgpu::BindGroupEntry {
                    binding,
                    resource: buffer.as_entire_binding(),
                }),
        );
        let group = device.create_bind_group(&wgpu::BindGroupDescriptor {
            label: Some("Mod pipeline resources"),
            layout,
            entries: &entries,
        });
        match pollster::block_on(validation.pop()) {
            None => Ok(group),
            Some(error) => Err(format!("its texture or buffers: {error}")),
        }
    }

    /// Makes the buffers of `set`'s pipelines that have none yet, by slot; the next frame fills
    /// them from [`CONTENTS`]. None are made for a pipeline the GPU can't read buffers for, and
    /// none when the device has no room for them: [`Self::pipeline`] then refuses it, under the
    /// pipeline's optional or required policy.
    fn make_buffers(&mut self, device: &wgpu::Device, set: &Pipelines) {
        let limit = device.limits().max_storage_buffers_per_shader_stage as usize;
        self.buffers.resize_with(set.built().len(), Vec::new);
        self.buffer_ids.resize(set.built().len(), None);
        for (slot, built) in set.built().iter().enumerate() {
            let Some(built) = built else { continue };
            self.buffer_ids[slot] = Some(built.id.to_string());
            let have: Vec<u64> = self.buffers[slot].iter().map(wgpu::Buffer::size).collect();
            let want: Vec<u64> = built.buffers.iter().map(|&size| u64::from(size)).collect();
            if have == want {
                continue;
            }
            self.buffers[slot] = Vec::new();
            if want.is_empty() || want.len() > limit {
                continue;
            }
            let validation = device.push_error_scope(wgpu::ErrorFilter::Validation);
            let memory = device.push_error_scope(wgpu::ErrorFilter::OutOfMemory);
            let made: Vec<_> = want
                .iter()
                .map(|&size| {
                    device.create_buffer(&wgpu::BufferDescriptor {
                        label: Some("Mod pipeline buffer"),
                        size,
                        usage: wgpu::BufferUsages::STORAGE | wgpu::BufferUsages::COPY_DST,
                        mapped_at_creation: false,
                    })
                })
                .collect();
            let memory = pollster::block_on(memory.pop());
            let validation = pollster::block_on(validation.pop());
            #[cfg(test)]
            let memory = memory.map(|e| e.to_string()).or_else(|| {
                let left = NO_ROOM.get().checked_sub(1)?;
                NO_ROOM.set(left);
                Some("no room (test)".to_owned())
            });
            if memory.is_none() && validation.is_none() {
                self.buffers[slot] = made;
                self.synced = None;
            }
        }
    }

    /// After a frame whose uploads never reached the GPU: the next frame uploads every buffer's
    /// contents again.
    pub fn forget(&mut self) {
        self.synced = None;
    }

    /// Builds the pipelines of `set` unless they are built already. A required pipeline the GPU
    /// refuses is the error, by id, and leaves this renderer and `set` as they were; an optional
    /// one is logged once, draws nothing and resolves invalid.
    /// A textured pipeline whose texture can't be bound (`textures`) is refused the same way.
    pub(super) fn build<'a>(
        &mut self,
        device: &wgpu::Device,
        set: &'a Pipelines,
        textures: Option<TextureSources<'_>>,
    ) -> Result<PipelineUpdates<'a>, String> {
        if set.generation() != self.generation {
            self.make_buffers(device, set);
        }
        self.build_with(set, |this, slot, built| {
            let buffers = this.buffers.get(slot).map_or(&[][..], Vec::as_slice);
            this.pipeline(device, built, buffers, textures)
        })
    }

    fn build_with<'a>(
        &mut self,
        set: &'a Pipelines,
        compile: impl Fn(&Self, usize, &Built) -> Result<Compiled, String>,
    ) -> Result<PipelineUpdates<'a>, String> {
        let mut updates = PipelineUpdates {
            set,
            slots: Vec::new(),
        };
        if set.generation() == self.generation {
            return Ok(updates);
        }
        let mut refused = Vec::new();
        let pipelines: Vec<_> = set
            .built()
            .iter()
            .enumerate()
            .map(|(slot, built)| {
                let built = built.as_ref()?;
                compile(self, slot, built)
                    .map_err(|error| refused.push((slot, built, error)))
                    .ok()
            })
            .collect();
        let required: Vec<_> = refused
            .iter()
            .filter(|(_, built, _)| !built.optional)
            .map(|(_, built, error)| format!("required {}", gpu_refusal(built, error)))
            .collect();
        if !required.is_empty() {
            return Err(required.join("; "));
        }
        for (slot, built, error) in refused {
            if let Some(buffers) = self.buffers.get_mut(slot) {
                buffers.clear();
            }
            updates.slots.push((slot, Err(gpu_refusal(built, &error))));
        }
        for (slot, pipeline) in pipelines.iter().enumerate() {
            if pipeline.is_some() {
                updates.slots.push((slot, Ok(())));
            }
        }
        self.generation = set.generation();
        self.pipelines = pipelines;
        self.built = set.built().to_vec();
        self.pack_format = None;
        self.pack_pipelines.clear();
        Ok(updates)
    }

    /// Lazily compiles pack-target render pipelines matching `color_format` (GL depth `LessEqual`
    /// for tested draws, `Always` for through-walls).
    pub fn ensure_pack_pipelines(
        &mut self,
        device: &wgpu::Device,
        color_format: wgpu::TextureFormat,
    ) {
        if self.pack_format == Some(color_format) && self.pack_pipelines.len() == self.built.len() {
            return;
        }
        self.pack_format = Some(color_format);
        self.pack_pipelines = self
            .built
            .iter()
            .enumerate()
            .map(|(slot, built)| {
                let built = built.as_ref()?;
                self.pipelines.get(slot).and_then(Option::as_ref)?;
                self.compile_pack_pipeline(device, built, color_format).ok()
            })
            .collect();
    }

    fn compile_pack_pipeline(
        &self,
        device: &wgpu::Device,
        built: &Built,
        color_format: wgpu::TextureFormat,
    ) -> Result<wgpu::RenderPipeline, String> {
        let BuiltShader::Wgsl(wgsl) = &built.shader else {
            return Err("GLSL core pipelines do not use the WGSL pack fallback path".into());
        };
        let resources = resources_layout(device, built);
        let mut groups = vec![
            Some(&self.group_layout),
            built.scene_depth.then_some(&self.depth_layout),
            resources.as_ref(),
        ];
        while groups.last().is_some_and(Option::is_none) {
            groups.pop();
        }
        let layout = device.create_pipeline_layout(&wgpu::PipelineLayoutDescriptor {
            label: Some("Mod pipeline (pack)"),
            bind_group_layouts: &groups,
            ..Default::default()
        });
        let validation = device.push_error_scope(wgpu::ErrorFilter::Validation);
        let internal = device.push_error_scope(wgpu::ErrorFilter::Internal);
        let shader = device.create_shader_module(wgpu::ShaderModuleDescriptor {
            label: Some("Mod pipeline (pack)"),
            source: wgpu::ShaderSource::Wgsl(wgsl.as_str().into()),
        });
        let pipeline = device.create_render_pipeline(&wgpu::RenderPipelineDescriptor {
            label: Some("Mod pipeline (pack)"),
            layout: Some(&layout),
            vertex: wgpu::VertexState {
                module: &shader,
                entry_point: Some(VERTEX_ENTRY),
                compilation_options: Default::default(),
                buffers: &[Some(VERTEX_LAYOUT)],
            },
            primitive: wgpu::PrimitiveState {
                topology: wgpu::PrimitiveTopology::TriangleList,
                cull_mode: None,
                ..Default::default()
            },
            // Pack depth uses GL [0..1] convention: nearer is less.
            depth_stencil: Some(wgpu::DepthStencilState {
                format: wgpu::TextureFormat::Depth32Float,
                depth_write_enabled: Some(built.depth_write),
                depth_compare: Some(match built.depth {
                    WorldDepth::ThroughWalls => wgpu::CompareFunction::Always,
                    _ => wgpu::CompareFunction::LessEqual,
                }),
                stencil: Default::default(),
                bias: built
                    .depth_bias
                    .map(|bias| DepthConvention::Pack.bias(bias))
                    .unwrap_or_default(),
            }),
            multisample: Default::default(),
            fragment: Some(wgpu::FragmentState {
                module: &shader,
                entry_point: Some(FRAGMENT_ENTRY),
                compilation_options: Default::default(),
                targets: &[Some(wgpu::ColorTargetState {
                    format: color_format,
                    blend: Some(blend_state(built.blend)),
                    write_mask: wgpu::ColorWrites::ALL,
                })],
            }),
            multiview_mask: None,
            cache: None,
        });
        let internal = pollster::block_on(internal.pop());
        let validation = pollster::block_on(validation.pop());
        match internal.or(validation) {
            None => Ok(pipeline),
            Some(error) => Err(error.to_string()),
        }
    }

    /// Uploads the adapted pack-space clip matrix for this frame.
    pub fn prepare_pack(&self, upload: Upload<'_>, view_proj: Mat4) {
        if self.runs.is_empty() {
            return;
        }
        let adapted = pack_clip_matrix(view_proj);
        upload(
            &self.pack_view,
            0,
            bytemuck::cast_slice(&adapted.to_cols_array()),
        );
    }

    /// Whether any prepared pipeline runs belong to stages `first..=last`.
    pub fn has_runs(&self, first: usize, last: usize) -> bool {
        self.runs
            .iter()
            .any(|run| run.stage >= first && run.stage <= last)
    }

    /// The uploaded vertex buffer containing this frame's pipeline quads.
    pub fn vertex_buffer(&self) -> &wgpu::Buffer {
        &self.vertices
    }

    /// Collects quad ranges for `slot` into `out` without allocating when `out` has capacity.
    pub fn fill_runs_for_slot(&self, slot: usize, out: &mut Vec<std::ops::Range<u32>>) {
        out.clear();
        for run in &self.runs {
            if run.slot == slot && run.stage < 4 {
                out.push(run.quads.clone());
            }
        }
    }

    /// Whether any prepared run uses `slot`.
    pub fn has_runs_for_slot(&self, slot: usize) -> bool {
        self.runs
            .iter()
            .any(|run| run.slot == slot && run.stage < 4)
    }

    /// Uploads the frame's quads, drawn with `view_proj` into a frame `viewport` pixels big. The
    /// number of quads to draw: the caller's quad indices must reach that far. A set this
    /// renderer was not built with draws nothing.
    pub fn prepare(
        &mut self,
        device: &wgpu::Device,
        upload: Upload<'_>,
        batch: &Batch<'_>,
        view_proj: Mat4,
        viewport: [u32; 2],
    ) -> u32 {
        self.runs.clear();
        self.copied = false;
        // Before the frame's own checks: a buffer belongs to its slot, whatever load drew.
        let kept = contents();
        let caught_up = self
            .synced
            .is_some_and(|synced| synced + batch.writes.len() as u64 == kept.writes);
        if caught_up {
            for write in batch.writes {
                let buffer = self
                    .buffers
                    .get(write.slot as usize)
                    .and_then(|b| b.get(write.buffer as usize));
                let bytes = batch
                    .bytes
                    .get(write.bytes.start as usize..write.bytes.end as usize);
                if let (Some(buffer), Some(bytes)) = (buffer, bytes)
                    && u64::from(write.offset) + bytes.len() as u64 <= buffer.size()
                {
                    upload(buffer, u64::from(write.offset), bytes);
                }
            }
        } else {
            // Some writes never reached these buffers: every one is uploaded as kept, the
            // frame's own writes with them.
            for (slot, buffers) in self.buffers.iter().enumerate() {
                let Some(Some(id)) = self.buffer_ids.get(slot) else {
                    continue;
                };
                for (index, buffer) in (0..).zip(buffers) {
                    if let Some(bytes) = kept.bytes.get(&(id.clone(), index))
                        && bytes.len() as u64 == buffer.size()
                    {
                        upload(buffer, 0, bytes);
                    }
                }
            }
        }
        self.synced = Some(kept.writes);
        drop(kept);
        if batch
            .set
            .is_none_or(|set| set.generation() != self.generation)
        {
            return 0;
        }
        let mut next = 0;
        for run in batch.runs {
            let quads = next..next + run.quads;
            next = quads.end;
            // A run past the vertices given, or of a pipeline this load has none for, has
            // nothing to draw with.
            if quads.end as usize * 4 > batch.vertices.len()
                || !matches!(self.pipelines.get(run.slot as usize), Some(Some(_)))
            {
                continue;
            }
            self.runs.push(Run {
                slot: run.slot as usize,
                stage: run.stage as usize,
                quads,
            });
        }
        let Some(last) = self.runs.last() else {
            return 0;
        };
        let quads = last.quads.end;
        let bytes: &[u8] = bytemuck::cast_slice(&batch.vertices[..quads as usize * 4]);
        if self.vertices.size() < bytes.len() as u64 {
            self.vertices = device.create_buffer(&wgpu::BufferDescriptor {
                label: Some("Mod pipeline quads"),
                size: (bytes.len() as u64).next_power_of_two(),
                usage: self.vertices.usage(),
                mapped_at_creation: false,
            });
        }
        upload(&self.vertices, 0, bytes);
        // A screen draw's corners, which only this frame's view knows, over those queued.
        let inverse = view_proj.inverse();
        let corners = screen_corners(inverse);
        let stride = std::mem::size_of::<PipelineVertex>();
        let mut next = 0;
        for run in batch.runs {
            let queued = next..next + run.quads;
            next = queued.end;
            if !run.screen || queued.end > quads {
                continue;
            }
            for quad in queued {
                let at = quad as usize * 4;
                let placed: [PipelineVertex; 4] = std::array::from_fn(|corner| PipelineVertex {
                    pos: corners[corner],
                    ..batch.vertices[at + corner]
                });
                upload(
                    &self.vertices,
                    (at * stride) as u64,
                    bytemuck::cast_slice(&placed),
                );
            }
        }
        upload(
            &self.view,
            0,
            bytemuck::cast_slice(&view_proj.to_cols_array()),
        );
        if self.runs.iter().any(|run| self.reads_depth(run.slot)) {
            let inverse = inverse.to_cols_array();
            upload(&self.inverse, 0, bytemuck::cast_slice(&inverse));
        }
        upload(
            &self.frame,
            0,
            bytemuck::bytes_of(&FrameUniform {
                viewport: [viewport[0] as f32, viewport[1] as f32],
                time: batch.time,
                _pad: 0.0,
                // Where its rays start: the camera, moved by the view bob the projection carries.
                eye: super::view::projection_center(view_proj)
                    .unwrap_or(glam::Vec3::ZERO)
                    .to_array(),
                _pad_eye: 0.0,
            }),
        );
        if let Some(core_bytes) = self.core_uniform_data.take() {
            upload(&self.core_uniform, 0, &core_bytes);
        } else {
            let mut fallback = [0.0f32; 256];
            // Globals: GameTime at float 7, ScreenSize at floats 8..10.
            fallback[7] = batch.time / 1200.0;
            fallback[8] = viewport[0] as f32;
            fallback[9] = viewport[1] as f32;
            // Projection: ProjMat = view_proj.
            fallback[64..80].copy_from_slice(&view_proj.to_cols_array());
            // DynamicTransforms: ModelViewMat = I, TextureMat = I, ColorModulator = white.
            fallback[128..144].copy_from_slice(&Mat4::IDENTITY.to_cols_array());
            fallback[144..160].copy_from_slice(&Mat4::IDENTITY.to_cols_array());
            fallback[160..164].fill(1.0);
            upload(&self.core_uniform, 0, bytemuck::cast_slice(&fallback));
        }
        quads
    }

    fn reads_depth(&self, slot: usize) -> bool {
        matches!(
            self.pipelines.get(slot),
            Some(Some(Compiled {
                binding: BindingKind::Wgsl {
                    scene_depth: true,
                    ..
                },
                ..
            }))
        )
    }

    /// Whether a prepared run reads the scene depth at a stage past `AfterSky`: then the frame
    /// copies it with [`Self::copy_scene_depth`] where `AfterOpaqueBlocks` draws.
    pub fn wants_scene_depth(&self) -> bool {
        self.runs
            .iter()
            .any(|run| run.stage > 0 && self.reads_depth(run.slot))
    }

    /// Copies `depth`, the world's depth after its opaque terrain, for the pipelines of the
    /// stages from `AfterOpaqueBlocks` on, when [`Self::wants_scene_depth`]; it needs
    /// `COPY_SRC`. Outside a pass: the caller ends the world pass first and starts another.
    pub fn copy_scene_depth(
        &mut self,
        device: &wgpu::Device,
        encoder: &mut wgpu::CommandEncoder,
        depth: &wgpu::Texture,
    ) {
        if !self.wants_scene_depth() {
            return;
        }
        let size = depth.size();
        let checked = !super::frame_targets::screenshot_frame();
        if self
            .scene
            .as_ref()
            .is_none_or(|s| s.texture.size() != size || (checked && !s.checked))
        {
            // The old copy goes first, so the two are never held together. Without the room for
            // the new one nothing invalid is kept: this frame reads sky and the next tries again.
            self.scene = None;
            self.scene = super::frame_targets::made(device, Kind::SceneDepth, || {
                let texture = depth_texture(
                    device,
                    [size.width, size.height],
                    wgpu::TextureUsages::COPY_DST,
                );
                let group = depth_group(device, &self.depth_layout, &texture, &self.inverse);
                SceneDepth {
                    texture,
                    group,
                    checked,
                }
            });
        }
        let Some(scene) = &self.scene else {
            return;
        };
        encoder.copy_texture_to_texture(depth.as_image_copy(), scene.texture.as_image_copy(), size);
        self.copied = true;
    }

    /// Draws the prepared runs of stages `first..=last` in the order queued, with `indices`
    /// (6 a quad, `u32`). Leaves the pass with its own pipeline, bind group 0 and buffers, bind
    /// group 1 after a WGSL pipeline that reads the depth and bind group 2 after one with a
    /// texture or buffers.
    pub fn draw(
        &self,
        pass: &mut wgpu::RenderPass<'_>,
        indices: &wgpu::Buffer,
        first: usize,
        last: usize,
    ) {
        self.draw_excluding(pass, indices, first, last, &[]);
    }

    /// Like [`Self::draw`], skipping any pipeline slot listed in `excluded_slots`.
    pub fn draw_excluding(
        &self,
        pass: &mut wgpu::RenderPass<'_>,
        indices: &wgpu::Buffer,
        first: usize,
        last: usize,
        excluded_slots: &[usize],
    ) {
        let mut bound = false;
        for run in &self.runs {
            if run.stage < first || run.stage > last || excluded_slots.contains(&run.slot) {
                continue;
            }
            let Some(Some(compiled)) = self.pipelines.get(run.slot) else {
                continue;
            };
            if !bound {
                bound = true;
                pass.set_vertex_buffer(0, self.vertices.slice(..));
                pass.set_index_buffer(indices.slice(..), wgpu::IndexFormat::Uint32);
            }
            pass.set_pipeline(&compiled.pipeline);
            match &compiled.binding {
                BindingKind::Wgsl {
                    resources,
                    scene_depth,
                } => {
                    pass.set_bind_group(0, &self.group, &[]);
                    if let Some(resources) = resources {
                        pass.set_bind_group(2, resources, &[]);
                    }
                    // At `AfterSky`, and on a frame that took no copy, the depth is the sky's.
                    if *scene_depth {
                        let scene = self.scene.as_ref().filter(|_| self.copied && run.stage > 0);
                        pass.set_bind_group(1, scene.map_or(&self.sky, |s| &s.group), &[]);
                    }
                }
                BindingKind::Glsl(Some(group)) => {
                    pass.set_bind_group(0, group, &[]);
                }
                BindingKind::Glsl(None) => {
                    pass.set_bind_group(0, &self.core_group, &[]);
                }
            }
            pass.draw_indexed(run.quads.start * 6..run.quads.end * 6, 0, 0..1);
        }
    }

    /// Draws the prepared runs of stages `first..=last` into a shader pack's `colortex0` +
    /// `depthtex0` pass, skipping any slot listed in `excluded_slots`.
    pub fn draw_pack(
        &self,
        pass: &mut wgpu::RenderPass<'_>,
        indices: &wgpu::Buffer,
        first: usize,
        last: usize,
        excluded_slots: &[usize],
    ) {
        let mut bound = false;
        for run in &self.runs {
            if run.stage < first || run.stage > last || excluded_slots.contains(&run.slot) {
                continue;
            }
            let Some(Some(pipeline)) = self.pack_pipelines.get(run.slot) else {
                continue;
            };
            let Some(Some(Compiled {
                binding:
                    BindingKind::Wgsl {
                        resources,
                        scene_depth,
                    },
                ..
            })) = self.pipelines.get(run.slot)
            else {
                continue;
            };
            if !bound {
                bound = true;
                pass.set_bind_group(0, &self.pack_group, &[]);
                pass.set_vertex_buffer(0, self.vertices.slice(..));
                pass.set_index_buffer(indices.slice(..), wgpu::IndexFormat::Uint32);
            }
            pass.set_pipeline(pipeline);
            if let Some(resources) = resources {
                pass.set_bind_group(2, resources, &[]);
            }
            if *scene_depth {
                let scene = self.scene.as_ref().filter(|_| self.copied && run.stage > 0);
                pass.set_bind_group(1, scene.map_or(&self.sky, |s| &s.group), &[]);
            }
            pass.draw_indexed(run.quads.start * 6..run.quads.end * 6, 0, 0..1);
        }
    }
}

fn gpu_refusal(built: &Built, error: &str) -> String {
    format!(
        "render pipeline {} from mod {} refused by the GPU: {error}",
        built.id, built.owner
    )
}

impl super::Renderer {
    /// Builds the mods' pipelines of the load this renderer is made for, before the load is
    /// published: the required ones the GPU refuses are the error, by id. A textured pipeline's
    /// sprite is looked up with `sprite` (its `[u0, v0, u1, v1]` in the entity atlas, the 2D
    /// atlas world primitives draw from), and a sprite it doesn't find refuses that pipeline.
    /// Publish the returned handle changes only once the device accepts the whole renderer.
    pub fn build_mod_pipelines<'a>(
        &mut self,
        set: &'a Pipelines,
        sprite: &dyn Fn(&str) -> Option<[f32; 4]>,
    ) -> Result<PipelineUpdates<'a>, String> {
        let textures = TextureSources {
            atlas: &self.entity_atlas,
            sprite,
        };
        self.world_primitives
            .pipelines
            .build(&self.device, set, Some(textures))
    }
}

#[cfg(test)]
mod tests;
