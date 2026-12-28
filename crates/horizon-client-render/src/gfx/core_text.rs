//! A resource pack's `core/text` on world text, as vanilla's `RenderPipelines.text` draws text
//! displays, name tags and their backgrounds.

use super::oit::Stage;
use crate::core_shader::{CoreProgram, Glue};
use crate::font::{FontPages, PageKind, nearest_repeat};
use std::sync::Arc;

pub(crate) mod uniforms;

// The pack writes its own colour, so a separate native glyph draw cannot mark it: it
// would also light the pixels the pack discarded. Finish the live fragment instead.
// `hdr_look.wgsl`: glow ink is the low tier, with an 8-bit mark and 1.6 peak gain.
pub(crate) const WORLD_COLOR: crate::core_shader::FragmentGlue = crate::core_shader::FragmentGlue {
    bottom_up: false,
    prelude: concat!(
        "layout(std140,set=0,binding=10) uniform HorizonTextFrame { vec4 hz_reserved[3]; vec4 hz_text; };
vec4 hz_text_color(vec4 color) {
    vec3 rgb = max(color.rgb, vec3(0.0));
    if (hz_text.x != 0.0) {
        rgb = pow(rgb, vec3(2.2));
    } else if (hz_text.y != 0.0) {
        vec3 light = pow(rgb, vec3(2.2));
        bool lifted = false;
        if (hz_text.w != 0.0 && color.a > 0.0) {
            float y = (dot(light, vec3(0.2126, 0.7152, 0.0722)) + max(light.r, max(light.g, light.b))) * 0.5;
            float mark = round((0.525 + 0.165 * (1.0 - smoothstep(0.08, 0.09, y))) * 255.0) / 255.0;
            float lift = 1.0 - clamp((mark - 0.525) / 0.165, 0.0, 1.0);
            light = min(light, vec3(1.0)) * (1.0 + 0.6 * lift);
            lifted = lift > 0.0;
        }
        if (hz_text.z != 0.0) {
            light = lifted ? light * vec3(1.0, 0.6, 1.0) : vec3(dot(light, vec3(0.2126, 0.7152, 0.0722)));
        }
        rgb = pow(light, vec3(1.0 / 2.2));
    }
    return vec4(min(rgb, vec3(65504.0)), color.a);
}",
        include_str!("core_text/oit.glsl")
    ),
    color: "hz_text_stage(hz_color)",
};

/// What `oit.glsl` reads for each `Stage`.
pub(crate) const STAGE_DEFINES: [&str; 3] =
    ["HZ_OIT_BOUNDS", "HZ_OIT_TRANSMITTANCE", "HZ_OIT_ACCUMULATE"];

/// The entity vertices' light bytes are sky then block; vanilla's `UV2` is block then sky.
pub(crate) const WORLD_GLUE: Glue = Glue {
    inputs: &[
        ("Position", "vec3"),
        ("Color", "vec4"),
        ("UV0", "vec2"),
        ("UV2", "ivec2"),
    ],
    prelude: "layout(location = 0) in vec3 hz_pos;\n\
              layout(location = 6) in vec2 hz_uv;\n\
              layout(location = 3) in vec4 hz_color;\n\
              layout(location = 4) in uvec4 hz_light;\n\
              int hz_text_vertex_id() { int i = int(gl_VertexIndex); return i / 4 * 4 + (i + 1) % 4; }",
    setup: "Position = hz_pos; Color = hz_color; UV0 = hz_uv; UV2 = ivec2(hz_light.y, hz_light.x);",
    finish: "",
    vertex_id: "hz_text_vertex_id()",
};

pub(crate) const SEE_THROUGH_GLUE: Glue = Glue {
    inputs: &[("Position", "vec3"), ("Color", "vec4"), ("UV0", "vec2")],
    prelude: "layout(location = 0) in vec3 hz_pos;\n\
              layout(location = 6) in vec2 hz_uv;\n\
              layout(location = 3) in vec4 hz_color;\n\
              int hz_text_vertex_id() { int i = int(gl_VertexIndex); return i / 4 * 4 + (i + 1) % 4; }",
    setup: "Position = hz_pos; Color = hz_color; UV0 = hz_uv;",
    finish: "",
    vertex_id: "hz_text_vertex_id()",
};

#[derive(Default)]
pub struct TextShaders {
    pub(crate) modifiers: uniforms::Modifiers,
    pub(crate) oit: [Option<[Arc<CoreProgram>; 3]>; 2],
    pub gui: Option<Arc<CoreProgram>>,
    pub world: Option<Arc<CoreProgram>>,
    pub see_through: Option<Arc<CoreProgram>>,
    pub(crate) gui_grayscale: Option<Arc<CoreProgram>>,
    pub(crate) world_grayscale: Option<Arc<CoreProgram>>,
    pub(crate) see_through_grayscale: Option<Arc<CoreProgram>>,
    pub(crate) pages: Option<FontPages>,
}

impl TextShaders {
    pub(crate) fn has_gui(&self) -> bool {
        self.gui.is_some() || self.gui_grayscale.is_some()
    }

    pub fn has_world(&self) -> bool {
        self.has_normal() || self.see_through.is_some() || self.see_through_grayscale.is_some()
    }

    pub(crate) fn any(&self) -> bool {
        self.has_gui() || self.has_world()
    }

    /// Name tags use `TEXT` for the visible copy, not `TEXT_POLYGON_OFFSET`.
    pub fn has_normal(&self) -> bool {
        self.world.is_some()
            || self.world_grayscale.is_some()
            || self.oit.iter().any(Option::is_some)
    }
}

#[derive(Clone, Copy)]
pub(super) enum Mode {
    Normal,
    PolygonOffset,
    SeeThrough,
    Oit(Stage, bool),
}

#[derive(Clone, Copy)]
pub(super) struct PackBlocks {
    pub(super) globals: [u8; 48],
    pub(super) fog: [f32; 6],
    pub(super) text_frame: [f32; 3],
}

impl super::Renderer {
    pub fn set_world_text_shaders(&mut self, shaders: &TextShaders) {
        self.core_text = CoreText::new(&self.device, self.output.frame.format, shaders);
    }

    pub(super) fn pack_blocks(
        &self,
        frame: &super::Frame,
        fog: [f32; 4],
        ends: [f32; 4],
        globals: &super::Globals,
    ) -> PackBlocks {
        let text_frame = [
            f32::from(self.output.frame.linear_light),
            globals.hdr_light[3] * globals.hdr_settings[2],
            globals.hdr_settings[3],
        ];
        let globals = crate::post_chain::Globals {
            glint_alpha: frame.glint_alpha,
            ..frame.post_effects.globals
        };
        let size = [self.config.width, self.config.height];
        PackBlocks {
            text_frame,
            globals: globals.bytes(size, frame.post_effects.menu_blur_radius as i32),
            fog: [fog[0], fog[1], fog[2], fog[3], ends[0], ends[1]],
        }
    }

    pub(super) fn write_core_text(
        &self,
        pack: &PackBlocks,
        batch: &crate::hud::HudBatch,
        view: &super::View,
        pose: glam::Mat4,
        jitter: glam::Mat4,
        fog_color: [f32; 4],
    ) {
        let Some(core) = &self.core_text else {
            return;
        };
        let mut data =
            super::core_lines::uniforms(pack.globals, view, pose, jitter, 1.0, fog_color, pack.fog);
        write_frame(&mut data, pack.text_frame);
        self.queue.write_buffer(&core.uniform, 0, &data);
        uniforms::upload(batch, &core.uniform, |offset, bytes| {
            self.queue.write_buffer(&core.uniform, offset, bytes);
        });
    }

    pub(super) fn prepare_world_text(&mut self) {
        if let Some(core) = &mut self.core_text {
            core.prepare(
                &self.device,
                (&self.lightmap_view, &self.lightmap_sampler),
                self.hud.atlas_texture.as_ref(),
            );
        }
    }

    pub(super) fn draw_world_text(
        &self,
        pass: &mut wgpu::RenderPass<'_>,
        mode: Mode,
        native: &wgpu::RenderPipeline,
        first: u32,
        count: u32,
        posed: u32,
    ) {
        let draw_native = |pass: &mut wgpu::RenderPass<'_>, first: u32, count: u32| {
            pass.set_vertex_buffer(0, self.entity_buffer.slice(..));
            pass.set_pipeline(native);
            pass.set_bind_group(0, &self.entity_group, &[]);
            pass.draw_indexed(0..count * 6, (first * 4) as i32, 0..1);
        };
        if let Some(core) = &self.core_text {
            let (start, end) = (first * 4 - posed, (first + count) * 4 - posed);
            let vertices = &self.entity_batch.combined[start as usize..end as usize];
            core.draw_runs(mode, vertices, |range, pack| {
                let first = first + range.start;
                let count = range.end - range.start;
                if let Some(binding) = pack {
                    CoreText::draw_bound(pass, &self.entity_buffer, binding, first..first + count);
                } else {
                    draw_native(pass, first, count);
                }
            });
            pass.set_vertex_buffer(0, self.entity_buffer.slice(..));
        } else {
            draw_native(pass, first, count);
        }
    }
}

// Two 256-byte-aligned views of the existing uniform. Each has a spare vec4 after the
// first 48 bytes (Globals / Fog); select one per run without stealing a pack varying.
fn write_frame(data: &mut [u8], [linear, look, debug]: [f32; 3]) {
    for (offset, glow) in [(0, 0.0), (768, 1.0)] {
        data[offset + 48..offset + 64]
            .copy_from_slice(bytemuck::bytes_of(&[linear, look, debug, glow]));
    }
}

const BLOCK_OFFSETS: [u64; 4] = [0, 256, 512, 768];
const BLOCK_SIZES: [u64; 4] = [48, 64, 160, 48];

pub(super) struct CoreText {
    normal: [Option<TextPipeline>; 2],
    polygon_offset: [Option<TextPipeline>; 2],
    see_through: [Option<TextPipeline>; 2],
    oit: [[Option<[TextPipeline; 3]>; 2]; 2],
    layout: wgpu::BindGroupLayout,
    sampler: wgpu::Sampler,
    pages: Option<FontPages>,
    page_generation: u64,
    groups: Vec<(PageKind, wgpu::BindGroup)>,
    /// The atlas that sprite glyphs (`hud::ATLAS_PAGE`) sample, and its bindings.
    atlas: Option<(wgpu::Texture, wgpu::BindGroup)>,
    uniform: wgpu::Buffer,
}

struct TextPipeline {
    render: wgpu::RenderPipeline,
    modifiers: Option<uniforms::Bindings>,
}

impl CoreText {
    pub(super) fn new(
        device: &wgpu::Device,
        format: wgpu::TextureFormat,
        shaders: &TextShaders,
    ) -> Option<Self> {
        if !shaders.has_world() {
            return None;
        }
        let buffer = |binding| wgpu::BindGroupLayoutEntry {
            binding,
            visibility: wgpu::ShaderStages::VERTEX_FRAGMENT,
            ty: wgpu::BindingType::Buffer {
                ty: wgpu::BufferBindingType::Uniform,
                has_dynamic_offset: false,
                min_binding_size: wgpu::BufferSize::new(BLOCK_SIZES[binding as usize]),
            },
            count: None,
        };
        let texture = |binding| wgpu::BindGroupLayoutEntry {
            binding,
            visibility: wgpu::ShaderStages::VERTEX_FRAGMENT,
            ty: wgpu::BindingType::Texture {
                sample_type: wgpu::TextureSampleType::Float { filterable: true },
                view_dimension: wgpu::TextureViewDimension::D2,
                multisampled: false,
            },
            count: None,
        };
        let sampler = |binding| wgpu::BindGroupLayoutEntry {
            binding,
            visibility: wgpu::ShaderStages::VERTEX_FRAGMENT,
            ty: wgpu::BindingType::Sampler(wgpu::SamplerBindingType::Filtering),
            count: None,
        };
        let layout = device.create_bind_group_layout(&wgpu::BindGroupLayoutDescriptor {
            label: Some("Resource pack world text"),
            entries: &[
                buffer(0),
                buffer(1),
                buffer(2),
                buffer(3),
                texture(4),
                sampler(5),
                texture(8),
                sampler(9),
                wgpu::BindGroupLayoutEntry {
                    binding: 10,
                    visibility: wgpu::ShaderStages::FRAGMENT,
                    ty: wgpu::BindingType::Buffer {
                        ty: wgpu::BufferBindingType::Uniform,
                        has_dynamic_offset: true,
                        min_binding_size: wgpu::BufferSize::new(64),
                    },
                    count: None,
                },
            ],
        });
        let uniform = device.create_buffer(&wgpu::BufferDescriptor {
            label: Some("Resource pack world text uniforms"),
            size: uniforms::buffer_size(&shaders.modifiers),
            usage: wgpu::BufferUsages::UNIFORM | wgpu::BufferUsages::COPY_DST,
            mapped_at_creation: false,
        });
        let sampler = nearest_repeat(device);
        let attributes = wgpu::vertex_attr_array![0=>Float32x3,1=>Float32x2,2=>Uint32,3=>Unorm8x4,4=>Uint8x4,5=>Snorm8x4,6=>Float32x2];
        let buffers = [Some(wgpu::VertexBufferLayout {
            array_stride: std::mem::size_of::<crate::mesher::Vertex>() as u64,
            step_mode: wgpu::VertexStepMode::Vertex,
            attributes: &attributes,
        })];
        let oit_layouts = (super::oit::supported(device)
            && shaders.oit.iter().any(Option::is_some))
        .then(|| super::oit::stage_layouts(device));
        let pipeline = |label,
                        program: &CoreProgram,
                        depth: wgpu::DepthStencilState,
                        blend,
                        stage: Option<Stage>| {
            let stage_layout = match stage {
                Some(stage) => Some(&oit_layouts.as_ref()?[stage as usize]),
                None => None,
            };
            let validation = device.push_error_scope(wgpu::ErrorFilter::Validation);
            let internal = device.push_error_scope(wgpu::ErrorFilter::Internal);
            let modifiers = uniforms::Bindings::new(device, program, &shaders.modifiers, &uniform);
            let pipeline_layout = device.create_pipeline_layout(&wgpu::PipelineLayoutDescriptor {
                label: Some(label),
                bind_group_layouts: &[
                    Some(&layout),
                    modifiers.as_ref().map(|m| &m.layout),
                    stage_layout,
                ],
                ..Default::default()
            });
            let module = |module: &naga::Module| {
                device.create_shader_module(wgpu::ShaderModuleDescriptor {
                    label: Some(label),
                    source: wgpu::ShaderSource::Naga(std::borrow::Cow::Owned(module.clone())),
                })
            };
            let (vertex, fragment) = (module(&program.vertex), module(&program.fragment));
            let targets = stage.map(super::oit::stage_targets);
            let classic = [Some(wgpu::ColorTargetState {
                format,
                blend,
                write_mask: wgpu::ColorWrites::ALL,
            })];
            let pipe = device.create_render_pipeline(&wgpu::RenderPipelineDescriptor {
                label: Some(label),
                layout: Some(&pipeline_layout),
                vertex: wgpu::VertexState {
                    module: &vertex,
                    entry_point: Some("main"),
                    compilation_options: Default::default(),
                    buffers: &buffers,
                },
                primitive: wgpu::PrimitiveState {
                    cull_mode: Some(wgpu::Face::Back),
                    ..Default::default()
                },
                depth_stencil: Some(depth),
                multisample: Default::default(),
                fragment: Some(wgpu::FragmentState {
                    module: &fragment,
                    entry_point: Some("main"),
                    compilation_options: Default::default(),
                    targets: targets.as_deref().unwrap_or(&classic),
                }),
                multiview_mask: None,
                cache: None,
            });
            let internal = pollster::block_on(internal.pop());
            let validation = pollster::block_on(validation.pop());
            if let Some(e) = internal.or(validation) {
                log::warn!("{label} is not used: {e}");
                None
            } else {
                Some(TextPipeline {
                    render: pipe,
                    modifiers,
                })
            }
        };
        let depth = |write, compare, bias| wgpu::DepthStencilState {
            format: wgpu::TextureFormat::Depth32Float,
            depth_write_enabled: Some(write),
            depth_compare: Some(compare),
            stencil: Default::default(),
            bias,
        };
        let offset = wgpu::DepthBiasState {
            constant: 10,
            slope_scale: 1.0,
            clamp: 0.0,
        };
        let alpha = Some(wgpu::BlendState::ALPHA_BLENDING);
        let oit = [wgpu::DepthBiasState::default(), offset].map(|bias| {
            shaders.oit.each_ref().map(|programs| {
                let programs = programs.as_ref()?;
                let build = |stage: Stage| {
                    pipeline(
                        "Resource pack OIT text",
                        &programs[stage as usize],
                        depth(false, wgpu::CompareFunction::GreaterEqual, bias),
                        None,
                        Some(stage),
                    )
                };
                Some([
                    build(Stage::DepthBounds)?,
                    build(Stage::Transmittance)?,
                    build(Stage::Accumulate)?,
                ])
            })
        });
        let pipeline = |label, program, depth, blend| pipeline(label, program, depth, blend, None);
        let variants = [shaders.world.as_deref(), shaders.world_grayscale.as_deref()];
        let normal = variants.map(|program| {
            pipeline(
                "Resource pack normal text",
                program?,
                depth(
                    true,
                    wgpu::CompareFunction::GreaterEqual,
                    Default::default(),
                ),
                alpha,
            )
        });
        let polygon_offset = variants.map(|program| {
            pipeline(
                "Resource pack polygon offset text",
                program?,
                depth(true, wgpu::CompareFunction::GreaterEqual, offset),
                alpha,
            )
        });
        let see_through = [
            shaders.see_through.as_deref().and_then(|program| {
                pipeline(
                    "Resource pack see-through text",
                    program,
                    depth(false, wgpu::CompareFunction::Always, Default::default()),
                    alpha,
                )
            }),
            shaders
                .see_through_grayscale
                .as_deref()
                .and_then(|program| {
                    pipeline(
                        "Resource pack see-through grayscale text",
                        program,
                        depth(false, wgpu::CompareFunction::Always, Default::default()),
                        alpha,
                    )
                }),
        ];
        if normal
            .iter()
            .chain(&polygon_offset)
            .chain(&see_through)
            .all(Option::is_none)
            && oit.iter().flatten().all(Option::is_none)
        {
            return None;
        }
        Some(Self {
            normal,
            polygon_offset,
            see_through,
            oit,
            layout,
            sampler,
            pages: shaders.pages.clone(),
            page_generation: 0,
            groups: Vec::new(),
            atlas: None,
            uniform,
        })
    }

    pub(super) fn routes_normal(&self) -> bool {
        self.normal.iter().any(Option::is_some) || self.oit.iter().flatten().any(Option::is_some)
    }

    fn prepare(
        &mut self,
        device: &wgpu::Device,
        lightmap: (&wgpu::TextureView, &wgpu::Sampler),
        atlas: Option<&wgpu::Texture>,
    ) {
        if let Some(texture) = atlas
            && self
                .atlas
                .as_ref()
                .is_none_or(|(bound, _)| bound != texture)
        {
            let view = texture.create_view(&Default::default());
            let group = Self::group(
                device,
                &self.layout,
                &self.uniform,
                (&view, &self.sampler),
                lightmap,
            );
            self.atlas = Some((texture.clone(), group));
        }
        let Some(pages) = &self.pages else { return };
        let generation = pages.generation();
        if self.page_generation != generation {
            self.groups.clear();
            self.page_generation = generation;
        }
        let groups = &mut self.groups;
        pages.for_each_view(groups.len(), |kind, view| {
            groups.push((
                kind,
                Self::group(
                    device,
                    &self.layout,
                    &self.uniform,
                    (view, &self.sampler),
                    lightmap,
                ),
            ));
        });
    }

    fn group(
        device: &wgpu::Device,
        layout: &wgpu::BindGroupLayout,
        uniform: &wgpu::Buffer,
        glyphs: (&wgpu::TextureView, &wgpu::Sampler),
        lightmap: (&wgpu::TextureView, &wgpu::Sampler),
    ) -> wgpu::BindGroup {
        let mut resources: Vec<wgpu::BindGroupEntry> = (0..4)
            .map(|i| wgpu::BindGroupEntry {
                binding: i as u32,
                resource: wgpu::BindingResource::Buffer(wgpu::BufferBinding {
                    buffer: uniform,
                    offset: BLOCK_OFFSETS[i],
                    size: wgpu::BufferSize::new(BLOCK_SIZES[i]),
                }),
            })
            .collect();
        resources.extend([
            wgpu::BindGroupEntry {
                binding: 4,
                resource: wgpu::BindingResource::TextureView(glyphs.0),
            },
            wgpu::BindGroupEntry {
                binding: 5,
                resource: wgpu::BindingResource::Sampler(glyphs.1),
            },
            wgpu::BindGroupEntry {
                binding: 8,
                resource: wgpu::BindingResource::TextureView(lightmap.0),
            },
            wgpu::BindGroupEntry {
                binding: 9,
                resource: wgpu::BindingResource::Sampler(lightmap.1),
            },
            wgpu::BindGroupEntry {
                binding: 10,
                resource: wgpu::BindingResource::Buffer(wgpu::BufferBinding {
                    buffer: uniform,
                    offset: 0,
                    size: wgpu::BufferSize::new(64),
                }),
            },
        ]);
        device.create_bind_group(&wgpu::BindGroupDescriptor {
            label: Some("Resource pack world text page"),
            layout,
            entries: &resources,
        })
    }

    fn draw_bound(
        pass: &mut wgpu::RenderPass<'_>,
        vertices: &wgpu::Buffer,
        (pipeline, group, offset_frame): (&TextPipeline, &wgpu::BindGroup, u32),
        quads: std::ops::Range<u32>,
    ) {
        let offset =
            u64::from(quads.start) * 4 * std::mem::size_of::<crate::mesher::Vertex>() as u64;
        // Start gl_VertexID at the beginning of this texture's batch.
        pass.set_vertex_buffer(0, vertices.slice(offset..));
        pass.set_pipeline(&pipeline.render);
        pass.set_bind_group(0, group, &[offset_frame]);
        if let Some(modifiers) = &pipeline.modifiers {
            pass.set_bind_group(1, &modifiers.group, &[]);
        }
        pass.draw_indexed(0..(quads.end - quads.start) * 6, 0, 0..1);
    }

    fn draw_runs(
        &self,
        mode: Mode,
        vertices: &[crate::mesher::Vertex],
        mut draw: impl FnMut(std::ops::Range<u32>, Option<(&TextPipeline, &wgpu::BindGroup, u32)>),
    ) {
        let pipeline = |index: usize| match mode {
            Mode::Normal => self.normal[index].as_ref(),
            Mode::PolygonOffset => self.polygon_offset[index].as_ref(),
            Mode::SeeThrough => self.see_through[index].as_ref(),
            Mode::Oit(stage, offset) => self.oit[usize::from(offset)][index]
                .as_ref()
                .map(|set| &set[stage as usize]),
        };
        let mut quads = vertices
            .as_chunks::<4>()
            .0
            .iter()
            .map(|quad| {
                let vertex = &quad[0];
                let high = u16::from_le_bytes([vertex.normal[0] as u8, vertex.normal[1] as u8]);
                let page = (vertex.light >> 16) | (u32::from(high) << 16);
                (page, (vertex.layer >> 16) as u8 == crate::mesher::LOW)
            })
            .peekable();
        let mut start = 0;
        while let Some(page) = quads.next() {
            let mut end = start + 1;
            while quads.next_if_eq(&page).is_some() {
                end += 1;
            }
            let (page, glowing) = page;
            let offset = if glowing { 768 } else { 0 };
            let pack = if page == crate::hud::ATLAS_PAGE {
                // `RenderTypes.text(atlas)`: a sprite glyph is colour, never grayscale.
                let group = self.atlas.as_ref().map(|(_, group)| group);
                pipeline(0)
                    .zip(group)
                    .map(|(pipeline, group)| (pipeline, group, offset))
            } else {
                page.checked_sub(1).and_then(|id| {
                    let (kind, group) = self.groups.get(id as usize)?;
                    let index = usize::from(*kind == PageKind::Grayscale);
                    Some((pipeline(index)?, group, offset))
                })
            };
            draw(start..end, pack);
            start = end;
        }
    }
}

#[cfg(test)]
mod tests;
