//! A resource pack's `core/position_tex_color` on the underwater overlay
//! (`ScreenEffectRenderer.renderWater`: `RenderPipelines.BLOCK_SCREEN_EFFECT` over
//! `textures/misc/underwater.png`). A server's GUI pack may read the quad's vanilla inputs, its
//! camera-space corners and the yaw and pitch in its UVs, to draw its own cursor on the screen.
//! Without a replacement the overlay draws natively (`screen_effects`).

use crate::core_shader::{CoreProgram, FragmentGlue, Glue};
use crate::hud::{Rect, TextureFlags};
use crate::screen_effects::ScreenQuad;
use glam::Mat4;

/// `DefaultVertexFormat.POSITION_TEX_COLOR`.
pub(crate) const GLUE: Glue = Glue {
    inputs: &[("Position", "vec3"), ("UV0", "vec2"), ("Color", "vec4")],
    prelude: "layout(location = 0) in vec3 hz_position;\n\
              layout(location = 1) in vec2 hz_uv;\n\
              layout(location = 2) in vec4 hz_color;",
    setup: "Position = hz_position; UV0 = hz_uv; Color = hz_color;",
    // 26.3's ProjMat already has wgpu's reversed 0 to 1 depth (Projection: zZeroToOne).
    finish: "",
    vertex_id: "int(gl_VertexIndex)",
};

/// The colour as the native overlay writes it.
pub(crate) const OUTPUT: FragmentGlue = FragmentGlue {
    bottom_up: false,
    prelude: "",
    color: "hz_color",
};

/// `ScreenEffectRenderer.renderWater`'s corners, in the camera's space.
const CORNERS: [[f32; 3]; 4] = [
    [-1.0, -1.0, -0.5],
    [1.0, -1.0, -0.5],
    [1.0, 1.0, -0.5],
    [-1.0, 1.0, -0.5],
];

#[derive(Clone, Copy, Debug, PartialEq, bytemuck::Pod, bytemuck::Zeroable)]
#[repr(C)]
struct Vertex {
    position: [f32; 3],
    uv: [f32; 2],
    color: [u8; 4],
}

/// The quad vanilla builds from the overlay's UVs and colour: `ARGB.colorFromFloat` stores
/// each channel as `floor(value * 255)`.
fn vertices(quad: &ScreenQuad) -> [Vertex; 4] {
    std::array::from_fn(|i| Vertex {
        position: CORNERS[i],
        uv: quad.vertices[i].uv,
        color: quad.vertices[i]
            .color
            .map(|c| (c.clamp(0.0, 1.0) * 255.0).floor() as u8),
    })
}

/// Each uniform block's offset in the one buffer (`core_shader::BLOCKS` order).
const BLOCK_OFFSETS: [u64; 4] = [0, 256, 512, 768];
const BLOCK_SIZES: [u64; 4] = [48, 64, 160, 48];
const UNIFORM_SIZE: u64 = 1024;

/// The uniforms of `render3dHud`'s pass: the hand's projection, an identity model view (the
/// overlay's pose stack is a fresh one), no colour modulation.
fn uniforms(globals: [u8; 48], projection: Mat4, fog_color: [f32; 4], fog: [f32; 6]) -> Vec<u8> {
    let mut data = vec![0f32; (UNIFORM_SIZE / 4) as usize];
    data[64..80].copy_from_slice(&projection.to_cols_array());
    data[128..144].copy_from_slice(&Mat4::IDENTITY.to_cols_array());
    data[144..160].copy_from_slice(&Mat4::IDENTITY.to_cols_array());
    data[160..164].fill(1.0);
    data[192..196].copy_from_slice(&fog_color);
    data[196..202].copy_from_slice(&fog);
    let mut bytes: Vec<u8> = bytemuck::cast_slice(&data).to_vec();
    bytes[..48].copy_from_slice(&globals);
    bytes
}

pub(super) struct CoreWater {
    pipeline: wgpu::RenderPipeline,
    group: wgpu::BindGroup,
    uniform: wgpu::Buffer,
    vertices: wgpu::Buffer,
}

impl CoreWater {
    /// The pack's program over `misc/underwater` as its own texture (`Sampler0` is the
    /// standalone texture in vanilla, which a pack's shader may measure); none when the pack
    /// replaces nothing, the atlas lacks the sprite or the backend refuses the program.
    pub(super) fn new(
        device: &wgpu::Device,
        queue: &wgpu::Queue,
        format: wgpu::TextureFormat,
        program: &CoreProgram,
        source: &wgpu::Texture,
        sprite: Rect,
        flags: TextureFlags,
    ) -> Option<Self> {
        // `BLOCK_SCREEN_EFFECT` binds nothing past vanilla's blocks and `Sampler0`.
        if !program.other.is_empty() {
            log::warn!(
                "the resource pack's position_tex_color is not used on the underwater overlay: it reads {:?}",
                program.other
            );
            return None;
        }
        let (width, height) = sprite.texels((source.width(), source.height()));
        if width == 0 || height == 0 {
            return None;
        }
        let validation = device.push_error_scope(wgpu::ErrorFilter::Validation);
        let internal = device.push_error_scope(wgpu::ErrorFilter::Internal);
        let oom = device.push_error_scope(wgpu::ErrorFilter::OutOfMemory);
        let texture =
            super::core_models::texture(device, "Core underwater overlay", [width, height]);
        let mut encoder = device.create_command_encoder(&wgpu::CommandEncoderDescriptor {
            label: Some("Core underwater overlay"),
        });
        super::core_models::copy_sprite(&mut encoder, source, sprite, &texture, [0, 0]);
        queue.submit([encoder.finish()]);
        let view = texture.create_view(&Default::default());
        let sampler = super::core_models::material_sampler(device, flags);
        let module = |stage, module: &naga::Module| {
            device.create_shader_module(wgpu::ShaderModuleDescriptor {
                label: Some(&format!("Resource pack underwater overlay ({stage})")),
                source: wgpu::ShaderSource::Naga(std::borrow::Cow::Owned(module.clone())),
            })
        };
        let vertex = module("vertex", &program.vertex);
        let fragment = module("fragment", &program.fragment);
        let uniform_entry = |binding, size| wgpu::BindGroupLayoutEntry {
            binding,
            visibility: wgpu::ShaderStages::VERTEX_FRAGMENT,
            ty: wgpu::BindingType::Buffer {
                ty: wgpu::BufferBindingType::Uniform,
                has_dynamic_offset: false,
                min_binding_size: wgpu::BufferSize::new(size),
            },
            count: None,
        };
        let mut entries: Vec<wgpu::BindGroupLayoutEntry> = (0..4)
            .map(|binding| uniform_entry(binding, BLOCK_SIZES[binding as usize]))
            .collect();
        entries.push(wgpu::BindGroupLayoutEntry {
            binding: 4,
            visibility: wgpu::ShaderStages::VERTEX_FRAGMENT,
            ty: wgpu::BindingType::Texture {
                sample_type: wgpu::TextureSampleType::Float { filterable: true },
                view_dimension: wgpu::TextureViewDimension::D2,
                multisampled: false,
            },
            count: None,
        });
        entries.push(wgpu::BindGroupLayoutEntry {
            binding: 5,
            visibility: wgpu::ShaderStages::VERTEX_FRAGMENT,
            ty: wgpu::BindingType::Sampler(wgpu::SamplerBindingType::Filtering),
            count: None,
        });
        let layout = device.create_bind_group_layout(&wgpu::BindGroupLayoutDescriptor {
            label: Some("Core underwater overlay"),
            entries: &entries,
        });
        let uniform = device.create_buffer(&wgpu::BufferDescriptor {
            label: Some("Core underwater overlay"),
            size: UNIFORM_SIZE,
            usage: wgpu::BufferUsages::UNIFORM | wgpu::BufferUsages::COPY_DST,
            mapped_at_creation: false,
        });
        let block = |binding: u32, offset: u64, size: u64| wgpu::BindGroupEntry {
            binding,
            resource: wgpu::BindingResource::Buffer(wgpu::BufferBinding {
                buffer: &uniform,
                offset,
                size: wgpu::BufferSize::new(size),
            }),
        };
        let mut resources: Vec<wgpu::BindGroupEntry> = (0..4)
            .map(|i| block(i as u32, BLOCK_OFFSETS[i], BLOCK_SIZES[i]))
            .collect();
        resources.push(wgpu::BindGroupEntry {
            binding: 4,
            resource: wgpu::BindingResource::TextureView(&view),
        });
        resources.push(wgpu::BindGroupEntry {
            binding: 5,
            resource: wgpu::BindingResource::Sampler(&sampler),
        });
        let group = device.create_bind_group(&wgpu::BindGroupDescriptor {
            label: Some("Core underwater overlay"),
            layout: &layout,
            entries: &resources,
        });
        let pipeline_layout = device.create_pipeline_layout(&wgpu::PipelineLayoutDescriptor {
            label: Some("Core underwater overlay"),
            bind_group_layouts: &[Some(&layout)],
            ..Default::default()
        });
        let attributes = wgpu::vertex_attr_array![0 => Float32x3, 1 => Float32x2, 2 => Unorm8x4];
        let pipeline = device.create_render_pipeline(&wgpu::RenderPipelineDescriptor {
            label: Some("Core underwater overlay"),
            layout: Some(&pipeline_layout),
            vertex: wgpu::VertexState {
                module: &vertex,
                entry_point: Some("main"),
                compilation_options: Default::default(),
                buffers: &[Some(wgpu::VertexBufferLayout {
                    array_stride: std::mem::size_of::<Vertex>() as u64,
                    step_mode: wgpu::VertexStepMode::Vertex,
                    attributes: &attributes,
                })],
            },
            primitive: Default::default(),
            // The screen effects' pass has no depth: the overlay covers the frame.
            depth_stencil: None,
            multisample: Default::default(),
            fragment: Some(wgpu::FragmentState {
                module: &fragment,
                entry_point: Some("main"),
                compilation_options: Default::default(),
                targets: &[Some(wgpu::ColorTargetState {
                    format,
                    // `BlendFunction.TRANSLUCENT`.
                    blend: Some(wgpu::BlendState::ALPHA_BLENDING),
                    write_mask: wgpu::ColorWrites::ALL,
                })],
            }),
            multiview_mask: None,
            cache: None,
        });
        let vertices = device.create_buffer(&wgpu::BufferDescriptor {
            label: Some("Core underwater overlay vertices"),
            size: std::mem::size_of::<[Vertex; 4]>() as u64,
            usage: wgpu::BufferUsages::VERTEX | wgpu::BufferUsages::COPY_DST,
            mapped_at_creation: false,
        });
        // Every scope is popped, innermost first, whichever caught an error.
        let errors: Vec<wgpu::Error> = [oom, internal, validation]
            .into_iter()
            .filter_map(|scope| pollster::block_on(scope.pop()))
            .collect();
        if let Some(error) = errors.first() {
            log::warn!(
                "the resource pack's position_tex_color is not used on the underwater overlay: {error}"
            );
            return None;
        }
        log::info!("the resource pack's position_tex_color draws the underwater overlay");
        Some(Self {
            pipeline,
            group,
            uniform,
            vertices,
        })
    }

    /// This frame's overlay quad and `render3dHud`'s uniforms.
    pub(super) fn write(
        &self,
        queue: &wgpu::Queue,
        quad: &ScreenQuad,
        globals: [u8; 48],
        projection: Mat4,
        fog: ([f32; 4], [f32; 6]),
    ) {
        let data = uniforms(globals, projection, fog.0, fog.1);
        queue.write_buffer(&self.uniform, 0, &data);
        queue.write_buffer(&self.vertices, 0, bytemuck::cast_slice(&vertices(quad)));
    }

    /// The quad, with the screen effects' quad index buffer bound.
    pub(super) fn draw(&self, pass: &mut wgpu::RenderPass<'_>) {
        pass.set_pipeline(&self.pipeline);
        pass.set_bind_group(0, &self.group, &[]);
        pass.set_vertex_buffer(0, self.vertices.slice(..));
        pass.draw_indexed(0..6, 0, 0..1);
    }
}

#[cfg(test)]
mod tests;
