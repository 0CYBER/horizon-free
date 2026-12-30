//! Improved transparency: vanilla 26.3's order-independent transparency
//! (`LevelRenderer.executeOit`). The translucent layer is drawn three times
//! against the opaque world's depth, without writing it, into targets the
//! next stage reads (`oit.wgsl` says what each holds), then a full-screen pass
//! composites the sum. With the option off none of this exists and the world
//! draws as before.

use super::oit_features::Features;
use glam::Mat4;

/// Max-blend identities for the signed far/opaque depth and the nearest depth.
const BOUNDS_CLEAR: wgpu::Color = wgpu::Color {
    r: -(f32::MAX as f64),
    g: 0.0,
    b: 0.0,
    a: 0.0,
};
pub(super) const BOUNDS_FORMAT: wgpu::TextureFormat = wgpu::TextureFormat::Rg32Float;
const COEFFICIENT_FORMAT: wgpu::TextureFormat = wgpu::TextureFormat::Rgba16Float;
/// The shader's bind group: `terrain.wgsl` holds groups 0 and 1.
const GROUP: u32 = 2;

/// Shared by the native pipelines and the resource pack's text programs (group 2).
pub(super) fn stage_layouts(device: &wgpu::Device) -> [wgpu::BindGroupLayout; 4] {
    [0, 1, 3, 4].map(|textures| {
        let mut entries = vec![wgpu::BindGroupLayoutEntry {
            binding: 0,
            visibility: wgpu::ShaderStages::VERTEX_FRAGMENT,
            ty: wgpu::BindingType::Buffer {
                ty: wgpu::BufferBindingType::Uniform,
                has_dynamic_offset: false,
                min_binding_size: None,
            },
            count: None,
        }];
        entries.extend((1..=textures).map(|binding| wgpu::BindGroupLayoutEntry {
            binding,
            visibility: wgpu::ShaderStages::FRAGMENT,
            ty: wgpu::BindingType::Texture {
                sample_type: wgpu::TextureSampleType::Float { filterable: false },
                view_dimension: wgpu::TextureViewDimension::D2,
                multisampled: false,
            },
            count: None,
        }));
        device.create_bind_group_layout(&wgpu::BindGroupLayoutDescriptor {
            label: Some("Improved transparency"),
            entries: &entries,
        })
    })
}

/// `OitStage`.
#[derive(Clone, Copy, PartialEq, Eq)]
pub enum Stage {
    DepthBounds,
    Transmittance,
    Accumulate,
}

/// What the device must support: max blending on 32-bit float targets.
///
/// `FLOAT32_BLENDABLE` is a Vulkan/WebGPU feature. wgpu's Metal adapter reports
/// it even where the original `Rgba32Float` bounds were not blendable.
/// Our device requests `TEXTURE_ADAPTER_SPECIFIC_FORMAT_FEATURES`, so
/// `create_render_pipeline` validates blend state against those physical
/// features and rejects OIT's depth-bounds pipeline at world load. Ask the
/// format, not just the feature bit.
pub fn features(adapter: &wgpu::Adapter) -> wgpu::Features {
    features_for(
        adapter.features(),
        // Keep the previous eligibility gate: a narrower attachment must not
        // turn OIT on for an adapter where the user was on the fallback path.
        adapter.get_texture_format_features(BOUNDS_FORMAT).flags
            & adapter
                .get_texture_format_features(wgpu::TextureFormat::Rgba32Float)
                .flags,
    )
}

/// The feature bit alone is not enough: the depth-bounds target must actually
/// be blendable on this adapter. Kept separate so the decision is testable
/// without a GPU.
fn features_for(
    adapter_features: wgpu::Features,
    bounds_flags: wgpu::TextureFormatFeatureFlags,
) -> wgpu::Features {
    if bounds_flags.contains(wgpu::TextureFormatFeatureFlags::BLENDABLE) {
        adapter_features & wgpu::Features::FLOAT32_BLENDABLE
    } else {
        wgpu::Features::empty()
    }
}

pub fn supported(device: &wgpu::Device) -> bool {
    device
        .features()
        .contains(wgpu::Features::FLOAT32_BLENDABLE)
}

fn inject_early_z(src: &str, entries: &[&str], enabled: bool) -> String {
    let mut out = src.to_owned();
    if enabled {
        for entry in entries {
            let needle = format!("@fragment fn {entry}");
            let replacement = format!("@early_depth_test(force) @fragment fn {entry}");
            out = out.replace(&needle, &replacement);
        }
    }
    out
}

impl super::Renderer {
    /// Improved Transparency is on and nothing keeps the world off its path (but a world warp,
    /// decided per frame). Not while the sections carry a pack's quad looks: they are bound at
    /// `looks::GROUP`, where its pipelines have their own group, as in the frames a renderer made
    /// again holds the world for its pack (`world_held`) before the game loads it again.
    pub(super) fn improved_transparency_runs(&self) -> bool {
        self.improved_transparency
            && self.pack_post.as_ref().is_none_or(|p| p.1.is_none())
            && self.executor.is_none()
            && self.look_groups.is_none()
            && supported(&self.device)
            && self.oit.as_ref().is_none_or(|oit| !oit.no_room)
    }

    /// The last frame drew a translucent block's crack through the transparency path, so it takes
    /// `DESTROY_TYPES_OIT`'s sprites; otherwise the classic multiply draws it, with the classic
    /// ones. The frame's own path, so a world warp or HDR's layered output is never missed; a
    /// change shows a frame late.
    pub fn translucent_cracks_transparent(&self) -> bool {
        self.cracks_transparent
    }
}

/// What a stage's pipelines write: `OIT_*_SNIPPET`'s colour targets.
pub(super) fn stage_targets(stage: Stage) -> Vec<Option<wgpu::ColorTargetState>> {
    let blend = |operation| wgpu::BlendComponent {
        src_factor: wgpu::BlendFactor::One,
        dst_factor: wgpu::BlendFactor::One,
        operation,
    };
    let target = |format, operation| {
        Some(wgpu::ColorTargetState {
            format,
            blend: Some(wgpu::BlendState {
                color: blend(operation),
                alpha: blend(operation),
            }),
            write_mask: wgpu::ColorWrites::ALL,
        })
    };
    let add = wgpu::BlendOperation::Add;
    match stage {
        Stage::DepthBounds => vec![target(BOUNDS_FORMAT, wgpu::BlendOperation::Max)],
        Stage::Transmittance => vec![
            target(COEFFICIENT_FORMAT, add),
            target(COEFFICIENT_FORMAT, add),
        ],
        Stage::Accumulate => vec![target(COEFFICIENT_FORMAT, add)],
    }
}

/// `ProjMat[2][2]` and `ProjMat[3][2]`: a device depth `d` is `y / (d + x)`
/// blocks along the view axis (`oit_linear_depth`).
fn projection_terms(projection: &Mat4) -> [f32; 2] {
    [projection.z_axis.z, projection.w_axis.z]
}

struct Targets {
    size: [u32; 2],
    views: Views,
    /// The uniform alone, with `bounds` (shared by transmittance and depth-only
    /// cull), with `bounds` and coefficients, and the composite.
    alone: wgpu::BindGroup,
    sampled: wgpu::BindGroup,
    accumulate: wgpu::BindGroup,
    composite: wgpu::BindGroup,
    /// The depth the terrain's stages test against while a water mask is
    /// drawn (a copy of the world's, plus the masks), and the clouds' own.
    terrain_depth: Option<Depth>,
    cloud_depth: Option<Depth>,
    /// What the weather tests against in the transmittance and accumulate
    /// stages: the world's depth after the cull, with the nearest depth where
    /// the depth bounds stage kept no fragment (`execute_empty_pixels`).
    weather_depth: Option<Depth>,
}

struct Depth {
    texture: wgpu::Texture,
    view: wgpu::TextureView,
}

impl Depth {
    fn new(device: &wgpu::Device, label: &str, size: [u32; 2]) -> Self {
        let texture = device.create_texture(&wgpu::TextureDescriptor {
            label: Some(label),
            size: extent(size),
            mip_level_count: 1,
            sample_count: 1,
            dimension: wgpu::TextureDimension::D2,
            format: wgpu::TextureFormat::Depth32Float,
            usage: wgpu::TextureUsages::RENDER_ATTACHMENT | wgpu::TextureUsages::COPY_DST,
            view_formats: &[],
            texture_binding_view_dimension: None,
        });
        Self {
            view: texture.create_view(&Default::default()),
            texture,
        }
    }
}

fn extent(size: [u32; 2]) -> wgpu::Extent3d {
    wgpu::Extent3d {
        width: size[0].max(1),
        height: size[1].max(1),
        depth_or_array_layers: 1,
    }
}

/// What the translucent layer's other drawers add to a frame: each draws with
/// a pipeline per stage where it has one.
#[derive(Default)]
pub struct Extras<'a> {
    /// `executeOitWaterMask`: the boats' water patches, depth only.
    pub water_mask: Option<&'a dyn Fn(&mut wgpu::RenderPass<'_>)>,
    /// `CloudRenderer.renderOit`: draws the clouds with the pipeline given.
    pub clouds: Option<&'a dyn Fn(&mut wgpu::RenderPass<'_>, &wgpu::RenderPipeline)>,
    /// "Features, World Border, Weather": draws what the entity and border
    /// shaders put after the opaque world, with `Oit::features`'s pipelines of
    /// the stage.
    pub features: Option<&'a dyn Fn(&mut wgpu::RenderPass<'_>, Stage)>,
    /// The same pass's rain and snow, with `Oit::features().weather` of the
    /// stage. Binds its own index buffer: the later stages draw it alone.
    pub weather: Option<&'a dyn Fn(&mut wgpu::RenderPass<'_>, Stage)>,
}

/// Counts of the translucent "Features, World Border, Weather" draws in a frame,
/// used to skip `Extras::features` completely when a frame emits none.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub(super) struct FeatureCounts {
    pub(super) text_quads: u32,
    pub(super) crumbling_quads: u32,
    pub(super) swirl_quads: u32,
    pub(super) shadow_quads: u32,
    pub(super) particle_quads: u32,
    pub(super) item_quads: u32,
    pub(super) entity_quads: u32,
    pub(super) additive_quads: u32,
    pub(super) lightning_bolts: bool,
    pub(super) world_border: bool,
}

impl FeatureCounts {
    /// Whether at least one OIT feature draw exists this frame.
    pub(super) fn any(self) -> bool {
        self.text_quads > 0
            || self.crumbling_quads > 0
            || self.swirl_quads > 0
            || self.shadow_quads > 0
            || self.particle_quads > 0
            || self.item_quads > 0
            || self.entity_quads > 0
            || self.additive_quads > 0
            || self.lightning_bolts
            || self.world_border
    }
}

/// How `Extras::features` executes within each OIT stage.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum FeaturesPass {
    /// Zero translucent feature draws this frame: omit feature recording.
    Skip,
    /// No active water mask (`terrain_depth` is `depth`): draw features in the
    /// same render pass as terrain, avoiding a full-screen store+load per stage.
    Coalesced,
    /// A water mask patched `terrain_depth`: features must run in a separate
    /// pass against the unmasked world `depth`.
    Separate,
}

fn features_pass(has_features: bool, has_water_mask: bool) -> FeaturesPass {
    if !has_features {
        FeaturesPass::Skip
    } else if has_water_mask {
        FeaturesPass::Separate
    } else {
        FeaturesPass::Coalesced
    }
}

struct Views {
    bounds: wgpu::TextureView,
    coefficients: [wgpu::TextureView; 2],
    accumulated: wgpu::TextureView,
}

pub struct Oit {
    uniform: wgpu::Buffer,
    /// Layouts of the groups at `GROUP`: the uniform; with the bounds; with the
    /// coefficients; and with the accumulation too.
    layouts: [wgpu::BindGroupLayout; 4],
    /// One per `Stage`.
    terrain: [wgpu::RenderPipeline; 3],
    /// The terrain's flat section draws (`Flat`), where the device has them.
    flat: Option<[wgpu::RenderPipeline; 3]>,
    features: Features,
    clouds: [wgpu::RenderPipeline; 3],
    cull: wgpu::RenderPipeline,
    empty: wgpu::RenderPipeline,
    composite: wgpu::RenderPipeline,
    targets: Option<Targets>,
    /// Its targets had no room (#13624): it is off (`improved_transparency_runs`) until the
    /// window's size changes (`Renderer::resize`).
    pub(super) no_room: bool,
}

impl Oit {
    /// `terrain`: the terrain bind group layout that `vs_terrain` reads,
    /// `flat` the flat draws' second group, `features` the entity, weather
    /// and world border layouts,
    /// `clouds` the cloud pipeline's two, `sprites` the terrain's override
    /// constants, `format` the world target's.
    pub fn new(
        device: &wgpu::Device,
        terrain: &wgpu::BindGroupLayout,
        flat: Option<&wgpu::BindGroupLayout>,
        features: [&wgpu::BindGroupLayout; 3],
        clouds: [&wgpu::BindGroupLayout; 2],
        sprites: [f64; 2],
        format: wgpu::TextureFormat,
    ) -> Self {
        let instance = wgpu::vertex_attr_array![5=>Float32x4];
        let buffers = [
            Some(wgpu::VertexBufferLayout {
                array_stride: std::mem::size_of::<super::TerrainVertex>() as u64,
                step_mode: wgpu::VertexStepMode::Vertex,
                attributes: &super::TERRAIN_ATTRIBUTES,
            }),
            Some(wgpu::VertexBufferLayout {
                array_stride: 16,
                step_mode: wgpu::VertexStepMode::Instance,
                attributes: &instance,
            }),
        ];
        let buffers = &buffers[..];
        let early_z = device
            .features()
            .contains(wgpu::Features::SHADER_EARLY_DEPTH_TEST);
        let world_source = inject_early_z(
            include_str!("../oit_world.wgsl"),
            &["fs_oit_bounds", "fs_oit_transmittance", "fs_oit_accumulate"],
            early_z,
        );
        let shader = device.create_shader_module(wgpu::ShaderModuleDescriptor {
            label: Some("Horizon improved transparency"),
            source: wgpu::ShaderSource::Wgsl(
                (super::terrain_shader() + include_str!("../oit.wgsl") + &world_source).into(),
            ),
        });
        let uniform = device.create_buffer(&wgpu::BufferDescriptor {
            label: Some("Improved transparency"),
            size: 16,
            usage: wgpu::BufferUsages::UNIFORM | wgpu::BufferUsages::COPY_DST,
            mapped_at_creation: false,
        });
        let layouts = stage_layouts(device);
        let pipeline_layout = |first: Option<&wgpu::BindGroupLayout>, group: usize| {
            device.create_pipeline_layout(&wgpu::PipelineLayoutDescriptor {
                label: Some("Improved transparency"),
                bind_group_layouts: &[first, None, Some(&layouts[group])],
                ..Default::default()
            })
        };
        let constants = [
            ("SPRITE_ARRAYS", sprites[0]),
            ("SPRITE_SPLIT", sprites[1]),
            (
                "HDR_WRITE_LIGHT",
                f64::from(u8::from(format == super::LINEAR_FRAME)),
            ),
        ];
        let add = wgpu::BlendOperation::Add;
        let depth = |write| {
            Some(wgpu::DepthStencilState {
                format: wgpu::TextureFormat::Depth32Float,
                depth_write_enabled: Some(write),
                depth_compare: Some(wgpu::CompareFunction::GreaterEqual),
                stencil: Default::default(),
                bias: Default::default(),
            })
        };
        let pipeline = |label,
                        layout: &wgpu::PipelineLayout,
                        vertex: &str,
                        fragment: &str,
                        buffers: &[Option<wgpu::VertexBufferLayout<'_>>],
                        targets: &[Option<wgpu::ColorTargetState>],
                        depth_stencil| {
            device.create_render_pipeline(&wgpu::RenderPipelineDescriptor {
                label: Some(label),
                layout: Some(layout),
                vertex: wgpu::VertexState {
                    module: &shader,
                    entry_point: Some(vertex),
                    compilation_options: wgpu::PipelineCompilationOptions {
                        constants: &constants,
                        ..Default::default()
                    },
                    buffers,
                },
                primitive: wgpu::PrimitiveState {
                    cull_mode: (vertex.starts_with("vs_terrain")
                        || vertex.starts_with("vs_section"))
                    .then_some(wgpu::Face::Back),
                    ..Default::default()
                },
                depth_stencil,
                multisample: Default::default(),
                fragment: Some(wgpu::FragmentState {
                    module: &shader,
                    entry_point: Some(fragment),
                    compilation_options: wgpu::PipelineCompilationOptions {
                        constants: &constants,
                        ..Default::default()
                    },
                    targets,
                }),
                multiview_mask: None,
                cache: None,
            })
        };
        // Where flat page groups exist, the section draws read the arena page (`vs_section`).
        let pulled_buffers = [None, buffers[1].clone()];
        let terrain_pipeline = |label, vertex, fragment, stage: Stage| {
            let layout = match flat {
                Some(draw) => device.create_pipeline_layout(&wgpu::PipelineLayoutDescriptor {
                    label: Some("Improved transparency pulled terrain"),
                    bind_group_layouts: &[
                        Some(terrain),
                        Some(draw),
                        Some(&layouts[stage as usize]),
                    ],
                    ..Default::default()
                }),
                None => pipeline_layout(Some(terrain), stage as usize),
            };
            pipeline(
                label,
                &layout,
                vertex,
                fragment,
                if flat.is_some() {
                    &pulled_buffers[..]
                } else {
                    buffers
                },
                &stage_targets(stage),
                depth(false),
            )
        };
        let (alpha, color) = if flat.is_some() {
            ("vs_section_oit_alpha", "vs_section")
        } else {
            ("vs_terrain_oit_alpha", "vs_terrain")
        };
        let terrain_pipelines = [
            terrain_pipeline(
                "OIT depth bounds",
                alpha,
                "fs_oit_bounds",
                Stage::DepthBounds,
            ),
            terrain_pipeline(
                "OIT transmittance",
                alpha,
                "fs_oit_transmittance",
                Stage::Transmittance,
            ),
            terrain_pipeline(
                "OIT accumulate",
                color,
                "fs_oit_accumulate",
                Stage::Accumulate,
            ),
        ];
        // The same fragments over `vs_section_flat` / `vs_section_flat_oit_alpha`:
        // no vertex buffers, and the draw table at group 1.
        let flat_pipelines = flat.map(|draw| {
            [
                (
                    "OIT depth bounds (flat)",
                    "vs_section_flat_oit_alpha",
                    "fs_oit_bounds",
                    Stage::DepthBounds,
                ),
                (
                    "OIT transmittance (flat)",
                    "vs_section_flat_oit_alpha",
                    "fs_oit_transmittance",
                    Stage::Transmittance,
                ),
                (
                    "OIT accumulate (flat)",
                    "vs_section_flat",
                    "fs_oit_accumulate",
                    Stage::Accumulate,
                ),
            ]
            .map(|(label, vertex, fragment, stage)| {
                let layout = device.create_pipeline_layout(&wgpu::PipelineLayoutDescriptor {
                    label: Some("Improved transparency flat terrain"),
                    bind_group_layouts: &[
                        Some(terrain),
                        Some(draw),
                        Some(&layouts[stage as usize]),
                    ],
                    ..Default::default()
                });
                pipeline(
                    label,
                    &layout,
                    vertex,
                    fragment,
                    &[],
                    &stage_targets(stage),
                    depth(false),
                )
            })
        });
        let screen = |label, fragment, group, targets: &[_], depth_stencil| {
            pipeline(
                label,
                &pipeline_layout(None, group),
                "vs_sky",
                fragment,
                &[],
                targets,
                depth_stencil,
            )
        };
        let cull = screen("OIT cull depth bounds", "fs_oit_cull", 1, &[], depth(true));
        let empty = screen("OIT empty pixels", "fs_oit_empty", 1, &[], depth(true));
        // `RenderPipelines.OIT_COMPOSITE`: premultiplied alpha over the world,
        // the nearest see-through depth written.
        let premultiplied = wgpu::BlendComponent {
            src_factor: wgpu::BlendFactor::One,
            dst_factor: wgpu::BlendFactor::OneMinusSrcAlpha,
            operation: add,
        };
        let composite = screen(
            "OIT composite",
            "fs_oit_composite",
            3,
            &[Some(wgpu::ColorTargetState {
                format,
                blend: Some(wgpu::BlendState {
                    color: premultiplied,
                    alpha: premultiplied,
                }),
                write_mask: wgpu::ColorWrites::ALL,
            })],
            Some(wgpu::DepthStencilState {
                format: wgpu::TextureFormat::Depth32Float,
                depth_write_enabled: Some(true),
                depth_compare: Some(wgpu::CompareFunction::Always),
                stencil: Default::default(),
                bias: Default::default(),
            }),
        );
        // The clouds: entity.wgsl's vertex shader and vertex format, with the
        // stages' fragments.
        let cloud_source = inject_early_z(
            include_str!("../oit_clouds.wgsl"),
            &[
                "fs_oit_cloud_bounds",
                "fs_oit_cloud_transmittance",
                "fs_oit_cloud_accumulate",
            ],
            early_z,
        );
        let cloud_shader = device.create_shader_module(wgpu::ShaderModuleDescriptor {
            label: Some("Horizon improved transparency clouds"),
            source: wgpu::ShaderSource::Wgsl(
                (super::entity_shader() + include_str!("../oit.wgsl") + &cloud_source).into(),
            ),
        });
        let cloud_pipeline = |label, vertex, fragment, stage: Stage| {
            device.create_render_pipeline(&wgpu::RenderPipelineDescriptor {
                label: Some(label),
                layout: Some(
                    &device.create_pipeline_layout(&wgpu::PipelineLayoutDescriptor {
                        label: Some("Improved transparency clouds"),
                        bind_group_layouts: &[
                            Some(clouds[0]),
                            Some(clouds[1]),
                            Some(&layouts[stage as usize]),
                        ],
                        ..Default::default()
                    }),
                ),
                vertex: wgpu::VertexState {
                    module: &cloud_shader,
                    entry_point: Some(vertex),
                    compilation_options: Default::default(),
                    buffers: &crate::clouds::INSTANCES,
                },
                primitive: wgpu::PrimitiveState {
                    cull_mode: Some(wgpu::Face::Back),
                    ..Default::default()
                },
                // `OIT_CLOUDS`: only the bounds stage writes the cloud depth,
                // so the later stages keep the nearest face of each cloud.
                depth_stencil: depth(stage == Stage::DepthBounds),
                multisample: Default::default(),
                fragment: Some(wgpu::FragmentState {
                    module: &cloud_shader,
                    entry_point: Some(fragment),
                    compilation_options: wgpu::PipelineCompilationOptions {
                        constants: &constants[2..],
                        ..Default::default()
                    },
                    targets: &stage_targets(stage),
                }),
                multiview_mask: None,
                cache: None,
            })
        };
        let cloud_pipelines = [
            cloud_pipeline(
                "OIT cloud depth bounds",
                "vs_oit_cloud_bounds",
                "fs_oit_cloud_bounds",
                Stage::DepthBounds,
            ),
            cloud_pipeline(
                "OIT cloud transmittance",
                "vs_oit_cloud_transmittance",
                "fs_oit_cloud_transmittance",
                Stage::Transmittance,
            ),
            cloud_pipeline(
                "OIT cloud accumulate",
                "vs_oit_cloud_accumulate",
                "fs_oit_cloud_accumulate",
                Stage::Accumulate,
            ),
        ];
        let features = Features::new(
            device,
            &layouts,
            features[0],
            features[1],
            features[2],
            format,
        );
        Self {
            uniform,
            layouts,
            terrain: terrain_pipelines,
            flat: flat_pipelines,
            features,
            clouds: cloud_pipelines,
            cull,
            empty,
            composite,
            targets: None,
            no_room: false,
        }
    }

    /// The pipeline the terrain's translucent layer draws with in `stage`.
    pub fn terrain(&self, stage: Stage) -> &wgpu::RenderPipeline {
        &self.terrain[stage as usize]
    }

    /// The pipeline the terrain's translucent layer draws with in `stage`
    /// as flat section draws, where they run.
    pub fn flat(&self, stage: Stage) -> Option<&wgpu::RenderPipeline> {
        self.flat.as_ref().map(|f| &f[stage as usize])
    }

    pub fn features(&self) -> &Features {
        &self.features
    }

    /// Sizes the targets to the world's `size`, before the frame chooses how it draws translucent
    /// things: `false` where there was no room for them (#13624), and the frame draws them the
    /// ordinary way. Nothing that failed is kept, the old targets go first, and it stays off
    /// (`no_room`) until the window's size changes.
    pub fn fit(&mut self, device: &wgpu::Device, size: [u32; 2]) -> bool {
        if self.targets.as_ref().is_some_and(|t| t.size == size) {
            return true;
        }
        self.targets = None;
        self.targets =
            super::frame_targets::made(device, super::frame_targets::Kind::Transparency, || {
                self.targets_at(device, size)
            });
        self.no_room = self.targets.is_none();
        !self.no_room
    }

    /// Whether OIT already holds live targets for `size`, so `fit(device, size)` is
    /// guaranteed to succeed without allocating on this frame.
    pub fn ready_for(&self, size: [u32; 2]) -> bool {
        !self.no_room && self.targets.as_ref().is_some_and(|t| t.size == size)
    }

    /// Lets the targets go while it is off for want of room (`no_room`).
    pub fn let_go(&mut self) {
        self.targets = None;
    }

    /// Writes this frame's projection, and makes the depths the water mask and the clouds
    /// `wants`. Without the room for one, this frame's `run` leaves that part out and it is off
    /// from the next frame (`no_room`).
    pub fn prepare(
        &mut self,
        device: &wgpu::Device,
        uploads: &mut super::upload::Uploads,
        encoder: &mut wgpu::CommandEncoder,
        projection: &Mat4,
        pack_lightmap: bool,
        wants: [bool; 3],
    ) {
        let [p0, p1] = projection_terms(projection);
        let terms = [p0, p1, f32::from(u8::from(pack_lightmap)), 0.0];
        uploads.buffer(encoder, &self.uniform, 0, bytemuck::cast_slice(&terms));
        let [mask, clouds, weather] = wants;
        let Some(t) = self.targets.as_mut() else {
            return;
        };
        let size = t.size;
        let depth = |label| {
            super::frame_targets::made(device, super::frame_targets::Kind::Transparency, || {
                Depth::new(device, label, size)
            })
        };
        if mask && t.terrain_depth.is_none() {
            t.terrain_depth = depth("OIT terrain depth");
        }
        if clouds && t.cloud_depth.is_none() {
            t.cloud_depth = depth("OIT cloud depth");
        }
        if weather && t.weather_depth.is_none() {
            t.weather_depth = depth("OIT weather depth");
        }
        if (mask && t.terrain_depth.is_none())
            || (clouds && t.cloud_depth.is_none())
            || (weather && t.weather_depth.is_none())
        {
            self.no_room = true;
        }
    }

    fn targets_at(&self, device: &wgpu::Device, size: [u32; 2]) -> Targets {
        let make = |label, format, usage| {
            device.create_texture(&wgpu::TextureDescriptor {
                label: Some(label),
                size: extent(size),
                mip_level_count: 1,
                sample_count: 1,
                dimension: wgpu::TextureDimension::D2,
                format,
                usage,
                view_formats: &[],
                texture_binding_view_dimension: None,
            })
        };
        let attachment =
            wgpu::TextureUsages::RENDER_ATTACHMENT | wgpu::TextureUsages::TEXTURE_BINDING;
        let bounds = make("OIT depth bounds", BOUNDS_FORMAT, attachment);
        let coefficients =
            [0, 1].map(|_| make("OIT transmittance", COEFFICIENT_FORMAT, attachment));
        let accumulated = make("OIT accumulate", COEFFICIENT_FORMAT, attachment);
        let views = Views {
            bounds: bounds.create_view(&Default::default()),
            coefficients: coefficients.map(|t| t.create_view(&Default::default())),
            accumulated: accumulated.create_view(&Default::default()),
        };
        let group = |layout: &wgpu::BindGroupLayout, views: &[&wgpu::TextureView]| {
            let mut entries = vec![wgpu::BindGroupEntry {
                binding: 0,
                resource: self.uniform.as_entire_binding(),
            }];
            entries.extend(views.iter().enumerate().map(|(i, v)| wgpu::BindGroupEntry {
                binding: i as u32 + 1,
                resource: wgpu::BindingResource::TextureView(v),
            }));
            device.create_bind_group(&wgpu::BindGroupDescriptor {
                label: Some("Improved transparency"),
                layout,
                entries: &entries,
            })
        };
        let [c0, c1] = &views.coefficients;
        Targets {
            size,
            alone: group(&self.layouts[0], &[]),
            sampled: group(&self.layouts[1], &[&views.bounds]),
            accumulate: group(&self.layouts[2], &[&views.bounds, c0, c1]),
            composite: group(
                &self.layouts[3],
                &[&views.bounds, c0, c1, &views.accumulated],
            ),
            terrain_depth: None,
            cloud_depth: None,
            weather_depth: None,
            views,
        }
    }

    /// `LevelRenderer.executeOit` stages 1–3 (`DepthBounds`, depth-only cull,
    /// `Transmittance`, `Accumulate`). The caller then opens the world pass
    /// (coalesced with `World after OIT`) and calls [`Self::draw_composite`].
    pub fn run_stages(
        &self,
        encoder: &mut wgpu::CommandEncoder,
        color: &wgpu::TextureView,
        depth: &wgpu::TextureView,
        has_terrain: bool,
        needs_cull: bool,
        draw: &dyn Fn(&mut wgpu::RenderPass<'_>, Stage),
        extras: &Extras<'_>,
        mut timing: Option<&mut super::pack_timing::PassTiming>,
    ) {
        let Some(t) = &self.targets else { return };
        let attachment = |view, load| {
            Some(wgpu::RenderPassColorAttachment {
                view,
                resolve_target: None,
                depth_slice: None,
                ops: wgpu::Operations {
                    load,
                    store: wgpu::StoreOp::Store,
                },
            })
        };
        let clear = wgpu::LoadOp::Clear(wgpu::Color::TRANSPARENT);
        let load = wgpu::LoadOp::Load;
        let read_only = |view| {
            Some(wgpu::RenderPassDepthStencilAttachment {
                view,
                depth_ops: None,
                stencil_ops: None,
            })
        };
        let water_mask = extras.water_mask.zip(t.terrain_depth.as_ref());
        let cloud_depth = extras.clouds.zip(t.cloud_depth.as_ref());
        let has_features = extras.features.is_some() || extras.weather.is_some();
        let has_world_pass = has_terrain || has_features;
        if has_terrain && let Some((mask, _)) = water_mask {
            self.execute_water_mask(encoder, t, color, depth, mask, timing.as_deref_mut());
        }
        let terrain_depth = if has_terrain {
            water_mask.map_or(depth, |(_, d)| &d.view)
        } else {
            depth
        };
        let features_mode = features_pass(has_features, has_terrain && water_mask.is_some());
        // Rain and snow cover the screen many layers deep, but only a few percent of their
        // texels are kept: the later stages draw them against `weather_depth`, so the pixels
        // where the bounds stage kept nothing fail the depth test before any shading. Exact:
        // the weather's stages all discard the same fragments (alpha under 0.1).
        let weather_depth = extras.weather.and(t.weather_depth.as_ref());
        let draw_features = |pass: &mut wgpu::RenderPass<'_>, stage: Stage| {
            if let Some(features) = extras.features {
                features(pass, stage);
            }
            if let Some(weather) = extras.weather
                && (stage == Stage::DepthBounds || weather_depth.is_none())
            {
                weather(pass, stage);
            }
        };
        let [c0, c1] = &t.views.coefficients;
        let bounds_clear = [attachment(
            &t.views.bounds,
            wgpu::LoadOp::Clear(BOUNDS_CLEAR),
        )];
        let bounds_load = [attachment(&t.views.bounds, load)];
        let transmittance_clear = [attachment(c0, clear), attachment(c1, clear)];
        let transmittance_load = [attachment(c0, load), attachment(c1, load)];
        let accumulate_clear = [attachment(&t.views.accumulated, clear)];
        let accumulate_load = [attachment(&t.views.accumulated, load)];
        if !has_world_pass && extras.clouds.is_some() && t.cloud_depth.is_none() {
            // Clouds-only frame whose cloud-depth allocation failed in
            // `prepare` (`no_room` switches the next frame to classic): no
            // stage pass will clear the targets, so clear them here rather
            // than let the composite reuse the previous frame's contents.
            let stale_clear = [
                attachment(&t.views.bounds, wgpu::LoadOp::Clear(BOUNDS_CLEAR)),
                attachment(c0, clear),
                attachment(c1, clear),
                attachment(&t.views.accumulated, clear),
            ];
            let _pass = encoder.begin_render_pass(&wgpu::RenderPassDescriptor {
                label: Some("OIT clear stale targets"),
                color_attachments: &stale_clear,
                ..Default::default()
            });
        }
        for (stage, label, group, cleared, loaded) in [
            (
                Stage::DepthBounds,
                "OIT depth bounds",
                &t.alone,
                bounds_clear.as_slice(),
                bounds_load.as_slice(),
            ),
            (
                Stage::Transmittance,
                "OIT transmittance",
                &t.sampled,
                transmittance_clear.as_slice(),
                transmittance_load.as_slice(),
            ),
            (
                Stage::Accumulate,
                "OIT accumulate",
                &t.accumulate,
                accumulate_clear.as_slice(),
                accumulate_load.as_slice(),
            ),
        ] {
            if has_world_pass {
                if has_terrain || features_mode == FeaturesPass::Coalesced {
                    let pass = encoder.begin_render_pass(&wgpu::RenderPassDescriptor {
                        label: Some(label),
                        timestamp_writes: timing.as_deref_mut().and_then(|t| t.writes(label)),
                        color_attachments: cleared,
                        depth_stencil_attachment: read_only(terrain_depth),
                        ..Default::default()
                    });
                    let pixels = super::pixel_count(terrain_depth);
                    let mut pass =
                        super::pack_timing::counted(timing.as_deref_mut(), pass, pixels, label);
                    if features_mode == FeaturesPass::Coalesced && has_terrain {
                        pass.stage(timing.as_deref_mut(), "OIT terrain");
                    }
                    pass.set_bind_group(GROUP, group, &[]);
                    if has_terrain {
                        draw(&mut pass, stage);
                    }
                    if features_mode == FeaturesPass::Coalesced {
                        if has_terrain {
                            pass.split(timing.as_deref_mut(), "OIT features");
                        }
                        pass.stage(timing.as_deref_mut(), "OIT features");
                        pass.set_bind_group(GROUP, group, &[]);
                        draw_features(&mut pass, stage);
                    }
                }
                if features_mode == FeaturesPass::Separate {
                    // Over the world's own depth, even where a water mask patched
                    // the terrain's: the masks only hide water.
                    let targets = if has_terrain { loaded } else { cleared };
                    let mut pass = encoder.begin_render_pass(&wgpu::RenderPassDescriptor {
                        label: Some(label),
                        timestamp_writes: timing
                            .as_deref_mut()
                            .and_then(|t| t.writes("OIT features")),
                        color_attachments: targets,
                        depth_stencil_attachment: read_only(depth),
                        ..Default::default()
                    });
                    pass.set_bind_group(GROUP, group, &[]);
                    draw_features(&mut pass, stage);
                }
                if stage == Stage::DepthBounds && needs_cull {
                    self.execute_depth_bounds_cull(encoder, t, depth, timing.as_deref_mut());
                }
                if let Some(weather_depth) = weather_depth {
                    if stage == Stage::DepthBounds {
                        self.execute_empty_pixels(
                            encoder,
                            t,
                            depth,
                            weather_depth,
                            timing.as_deref_mut(),
                        );
                    } else if let Some(weather) = extras.weather {
                        let mut pass = encoder.begin_render_pass(&wgpu::RenderPassDescriptor {
                            label: Some(label),
                            timestamp_writes: timing
                                .as_deref_mut()
                                .and_then(|t| t.writes("OIT weather")),
                            color_attachments: loaded,
                            depth_stencil_attachment: read_only(&weather_depth.view),
                            ..Default::default()
                        });
                        pass.set_bind_group(GROUP, group, &[]);
                        weather(&mut pass, stage);
                    }
                }
            }
            if let Some((clouds, cloud_depth)) = cloud_depth {
                // When only clouds are active, clear the OIT targets directly in the
                // cloud passes and skip the empty terrain and depth-cull passes.
                let cloud_targets = if has_world_pass { loaded } else { cleared };
                self.render_clouds(
                    encoder,
                    t,
                    stage,
                    depth,
                    (label, group, cloud_targets),
                    (clouds, cloud_depth),
                    timing.as_deref_mut(),
                );
            }
            if has_terrain
                && stage == Stage::DepthBounds
                && let Some((mask, _)) = water_mask
            {
                self.execute_water_mask(encoder, t, color, depth, mask, timing.as_deref_mut());
            }
        }
    }

    /// Draws the full-screen OIT composite over the currently open world pass
    /// (`world_view` + `world_depth`), avoiding a separate `World after OIT` pass.
    pub fn draw_composite(&self, pass: &mut wgpu::RenderPass<'_>) {
        let Some(t) = &self.targets else { return };
        pass.set_pipeline(&self.composite);
        pass.set_bind_group(GROUP, &t.composite, &[]);
        pass.draw(0..3, 0..1);
    }

    /// `CloudRenderer.renderOit` for one stage. The bounds stage first copies
    /// the world's depth (after the cull) and draws into it, so the later
    /// stages, which only read it, keep each pixel's nearest cloud face.
    fn render_clouds(
        &self,
        encoder: &mut wgpu::CommandEncoder,
        t: &Targets,
        stage: Stage,
        depth: &wgpu::TextureView,
        (label, group, targets): (
            &str,
            &wgpu::BindGroup,
            &[Option<wgpu::RenderPassColorAttachment<'_>>],
        ),
        (draw, cloud_depth): (
            &dyn Fn(&mut wgpu::RenderPass<'_>, &wgpu::RenderPipeline),
            &Depth,
        ),
        timing: Option<&mut super::pack_timing::PassTiming>,
    ) {
        if stage == Stage::DepthBounds {
            encoder.copy_texture_to_texture(
                depth.texture().as_image_copy(),
                cloud_depth.texture.as_image_copy(),
                extent(t.size),
            );
        }
        let mut pass = encoder.begin_render_pass(&wgpu::RenderPassDescriptor {
            label: Some(label),
            timestamp_writes: timing.and_then(|t| t.writes("OIT clouds")),
            color_attachments: targets,
            depth_stencil_attachment: Some(wgpu::RenderPassDepthStencilAttachment {
                view: &cloud_depth.view,
                depth_ops: (stage == Stage::DepthBounds).then_some(wgpu::Operations {
                    load: wgpu::LoadOp::Load,
                    store: wgpu::StoreOp::Store,
                }),
                stencil_ops: None,
            }),
            ..Default::default()
        });
        pass.set_bind_group(GROUP, group, &[]);
        draw(&mut pass, &self.clouds[stage as usize]);
    }

    /// `LevelRenderer.executeOitWaterMask`: the terrain's depth is the world's
    /// again, with the boats' water patches on top.
    fn execute_water_mask(
        &self,
        encoder: &mut wgpu::CommandEncoder,
        t: &Targets,
        color: &wgpu::TextureView,
        depth: &wgpu::TextureView,
        mask: &dyn Fn(&mut wgpu::RenderPass<'_>),
        timing: Option<&mut super::pack_timing::PassTiming>,
    ) {
        let Some(terrain) = &t.terrain_depth else {
            return;
        };
        encoder.copy_texture_to_texture(
            depth.texture().as_image_copy(),
            terrain.texture.as_image_copy(),
            extent(t.size),
        );
        // The mask pipeline writes depth only but has a colour target.
        let mut pass = encoder.begin_render_pass(&wgpu::RenderPassDescriptor {
            label: Some("OIT water mask"),
            timestamp_writes: timing.and_then(|t| t.writes("OIT water mask")),
            color_attachments: &[Some(wgpu::RenderPassColorAttachment {
                view: color,
                resolve_target: None,
                depth_slice: None,
                ops: wgpu::Operations {
                    load: wgpu::LoadOp::Load,
                    store: wgpu::StoreOp::Store,
                },
            })],
            depth_stencil_attachment: Some(wgpu::RenderPassDepthStencilAttachment {
                view: &terrain.view,
                depth_ops: Some(wgpu::Operations {
                    load: wgpu::LoadOp::Load,
                    store: wgpu::StoreOp::Store,
                }),
                stencil_ops: None,
            }),
            ..Default::default()
        });
        mask(&mut pass);
    }

    /// `weather_depth` for the later stages: the world's depth (after the cull), and the
    /// nearest depth where the depth bounds stage kept no see-through fragment.
    fn execute_empty_pixels(
        &self,
        encoder: &mut wgpu::CommandEncoder,
        t: &Targets,
        depth: &wgpu::TextureView,
        weather_depth: &Depth,
        timing: Option<&mut super::pack_timing::PassTiming>,
    ) {
        encoder.copy_texture_to_texture(
            depth.texture().as_image_copy(),
            weather_depth.texture.as_image_copy(),
            extent(t.size),
        );
        let mut pass = encoder.begin_render_pass(&wgpu::RenderPassDescriptor {
            label: Some("OIT empty pixels"),
            timestamp_writes: timing.and_then(|t| t.writes("OIT empty pixels")),
            depth_stencil_attachment: Some(wgpu::RenderPassDepthStencilAttachment {
                view: &weather_depth.view,
                depth_ops: Some(wgpu::Operations {
                    load: wgpu::LoadOp::Load,
                    store: wgpu::StoreOp::Store,
                }),
                stencil_ops: None,
            }),
            ..Default::default()
        });
        pass.set_pipeline(&self.empty);
        pass.set_bind_group(GROUP, &t.sampled, &[]);
        pass.draw(0..3, 0..1);
    }

    /// `LevelRenderer.executeDepthBoundsCull`: where the nearest fully opaque
    /// see-through fragment is in front of the world, its depth replaces the
    /// world's. The far bound clamp happens inline in `oit_normalize_depth`, so
    /// this pass needs no `bounds -> culled` copy and no colour attachment.
    fn execute_depth_bounds_cull(
        &self,
        encoder: &mut wgpu::CommandEncoder,
        t: &Targets,
        depth: &wgpu::TextureView,
        timing: Option<&mut super::pack_timing::PassTiming>,
    ) {
        let mut pass = encoder.begin_render_pass(&wgpu::RenderPassDescriptor {
            label: Some("OIT cull depth bounds"),
            timestamp_writes: timing.and_then(|t| t.writes("OIT cull depth bounds")),
            depth_stencil_attachment: Some(wgpu::RenderPassDepthStencilAttachment {
                view: depth,
                depth_ops: Some(wgpu::Operations {
                    load: wgpu::LoadOp::Load,
                    store: wgpu::StoreOp::Store,
                }),
                stencil_ops: None,
            }),
            ..Default::default()
        });
        pass.set_pipeline(&self.cull);
        pass.set_bind_group(GROUP, &t.sampled, &[]);
        pass.draw(0..3, 0..1);
    }
}

#[cfg(test)]
#[path = "oit_tests.rs"]
mod tests;
