//! Native mods' world primitives under a Java shader pack (#22074). The pack's gbuffers,
//! deferred and composite programs rebuild the picture from its own buffers, so what the world
//! pass drew for the mods never reaches the screen. They draw over the pack's finished picture
//! instead, depth tested against `depthtex0` turned into the world's depth: a full-screen pass
//! writes that depth into a target of the picture's size, for the world pass's own primitive
//! and mod pipelines.
//!
//! The pack's depth holds GL's rows (its bottom row first) and GL's depth (near 0, far 1),
//! with the world's near plane and `Camera.depthFar` (`pack_uniforms::pack_projection`); the
//! world's depth is reversed with the same planes (`gfx::world_projection`), so it is `1 - d`.
//!
//! See-through text (names behind walls, see-through text displays) is lost the same way and
//! draws there too (#25070), over everything but the hand (`SEE_THROUGH_DEPTH`).

/// The depth see-through text draws at over the pack's picture, whatever its distance. The
/// pack's hand is scaled into `HAND_DEPTH` around the middle of the depth range
/// (`pack_hand::projection`): this is just behind it, and in front of anything in the world more
/// than about a tenth of a block from the eye.
pub(super) const SEE_THROUGH_DEPTH: f32 = 0.5 - super::pack_hand::HAND_DEPTH / 2.0 - 1.0 / 1024.0;

const SHADER: &str = "
// A depth view bound as unfilterable float, as `pack_center_depth` binds it: naga's GLSL
// backend cannot `textureLoad` a depth texture, and the texel is the same value.
@group(0) @binding(0) var pack_depth: texture_2d<f32>;
struct Out {
    @builtin(position) clip: vec4<f32>,
    // 0 to 1 across the target, from its top-left corner.
    @location(0) uv: vec2<f32>,
}
@vertex fn vs(@builtin(vertex_index) i: u32) -> Out {
    let c = vec2<f32>(f32((i << 1u) & 2u), f32(i & 2u));
    var out: Out;
    out.clip = vec4<f32>(c.x * 2.0 - 1.0, 1.0 - c.y * 2.0, 0.0, 1.0);
    out.uv = c;
    return out;
}
@fragment fn fs(in: Out) -> @builtin(frag_depth) f32 {
    let size = textureDimensions(pack_depth);
    let at = vec2<u32>(vec2<f32>(in.uv.x, 1.0 - in.uv.y) * vec2<f32>(size));
    return 1.0 - textureLoad(pack_depth, min(at, size - 1u), 0).r;
}
";

pub(super) struct PackPrimitives {
    pipeline: wgpu::RenderPipeline,
    layout: wgpu::BindGroupLayout,
    /// The pack's depth texture the bind group reads, made again when that texture changes.
    group: Option<(wgpu::Texture, wgpu::BindGroup)>,
    /// The world's depth of the pack's picture, the size of what the pack drew onto.
    depth: Option<(wgpu::Texture, wgpu::TextureView)>,
}

impl PackPrimitives {
    pub(super) fn new(device: &wgpu::Device) -> Self {
        let layout = device.create_bind_group_layout(&wgpu::BindGroupLayoutDescriptor {
            label: Some("Shader pack primitives depth"),
            entries: &[wgpu::BindGroupLayoutEntry {
                binding: 0,
                visibility: wgpu::ShaderStages::FRAGMENT,
                ty: wgpu::BindingType::Texture {
                    sample_type: wgpu::TextureSampleType::Float { filterable: false },
                    view_dimension: wgpu::TextureViewDimension::D2,
                    multisampled: false,
                },
                count: None,
            }],
        });
        let module = device.create_shader_module(wgpu::ShaderModuleDescriptor {
            label: Some("Shader pack primitives depth"),
            source: wgpu::ShaderSource::Wgsl(SHADER.into()),
        });
        let pipeline_layout = device.create_pipeline_layout(&wgpu::PipelineLayoutDescriptor {
            label: Some("Shader pack primitives depth"),
            bind_group_layouts: &[Some(&layout)],
            immediate_size: 0,
        });
        let pipeline = device.create_render_pipeline(&wgpu::RenderPipelineDescriptor {
            label: Some("Shader pack primitives depth"),
            layout: Some(&pipeline_layout),
            vertex: wgpu::VertexState {
                module: &module,
                entry_point: Some("vs"),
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
                module: &module,
                entry_point: Some("fs"),
                compilation_options: Default::default(),
                targets: &[],
            }),
            multiview_mask: None,
            cache: None,
        });
        Self {
            pipeline,
            layout,
            group: None,
            depth: None,
        }
    }

    /// Lets go of the pack's depth texture and the converted depth: no pack writes depth.
    pub(super) fn release(&mut self) {
        self.group = None;
        self.depth = None;
    }

    /// Keeps only the converted depth, while it fits a picture `size` pixels big. The bind
    /// group goes: it holds the pack's `depthtex0`, which the pack may replace later this frame
    /// (a resize or a render scale), and `depth` makes it again cheaply.
    pub(super) fn keep_for(&mut self, size: [u32; 2]) {
        self.group = None;
        if (self.depth.as_ref()).is_some_and(|(t, _)| [t.width(), t.height()] != size) {
            self.depth = None;
        }
    }

    /// Writes the world's depth of `pack_depth` (the pack's `depthtex0`) into a target `size`
    /// pixels big, and gives its view.
    pub(super) fn depth(
        &mut self,
        device: &wgpu::Device,
        encoder: &mut wgpu::CommandEncoder,
        pack_depth: &wgpu::Texture,
        size: [u32; 2],
    ) -> &wgpu::TextureView {
        if self.group.as_ref().is_none_or(|(t, _)| t != pack_depth) {
            let view = pack_depth.create_view(&Default::default());
            let group = device.create_bind_group(&wgpu::BindGroupDescriptor {
                label: Some("Shader pack primitives depth"),
                layout: &self.layout,
                entries: &[wgpu::BindGroupEntry {
                    binding: 0,
                    resource: wgpu::BindingResource::TextureView(&view),
                }],
            });
            self.group = Some((pack_depth.clone(), group));
        }
        let fits = |t: &wgpu::Texture| [t.width(), t.height()] == size;
        if !self.depth.as_ref().is_some_and(|(t, _)| fits(t)) {
            let texture = device.create_texture(&wgpu::TextureDescriptor {
                label: Some("Shader pack primitives depth"),
                size: wgpu::Extent3d {
                    width: size[0].max(1),
                    height: size[1].max(1),
                    depth_or_array_layers: 1,
                },
                mip_level_count: 1,
                sample_count: 1,
                dimension: wgpu::TextureDimension::D2,
                format: wgpu::TextureFormat::Depth32Float,
                usage: wgpu::TextureUsages::RENDER_ATTACHMENT | wgpu::TextureUsages::COPY_SRC,
                view_formats: &[],
                texture_binding_view_dimension: None,
            });
            let view = texture.create_view(&Default::default());
            self.depth = Some((texture, view));
        }
        let (Some((_, group)), Some((_, view))) = (&self.group, &self.depth) else {
            unreachable!("both made above");
        };
        let mut pass = encoder.begin_render_pass(&wgpu::RenderPassDescriptor {
            label: Some("Shader pack primitives depth"),
            depth_stencil_attachment: Some(wgpu::RenderPassDepthStencilAttachment {
                view,
                depth_ops: Some(wgpu::Operations {
                    load: wgpu::LoadOp::Clear(0.0),
                    store: wgpu::StoreOp::Store,
                }),
                stencil_ops: None,
            }),
            ..Default::default()
        });
        pass.set_pipeline(&self.pipeline);
        pass.set_bind_group(0, group, &[]);
        pass.draw(0..3, 0..1);
        drop(pass);
        view
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn see_through_text_is_behind_the_packs_hand_and_in_front_of_the_world() {
        let depth = |projection: glam::Mat4, distance: f32| {
            let clip = projection * glam::Vec4::new(0.0, 0.0, -distance, 1.0);
            clip.z / clip.w
        };
        for far in [128.0, 2048.0] {
            // The hand in GL's depth, as `depth` above turns it into the world's.
            let hand = super::super::pack_hand::projection(70.0, 1.5, far);
            for distance in [0.06, 0.5, 1.0, 4.0] {
                let drawn = 1.0 - (depth(hand, distance) * 0.5 + 0.5);
                assert!(drawn > SEE_THROUGH_DEPTH, "hand at {distance}: {drawn}");
            }
            let world = crate::gfx::world_projection(70.0, 1.5, far);
            for distance in [0.125, 0.5, 6.0, 64.0] {
                let drawn = depth(world, distance);
                assert!(drawn < SEE_THROUGH_DEPTH, "wall at {distance}: {drawn}");
            }
        }
    }

    /// Writes `rows` (texture row 0 first) into a one-pixel-wide Depth32Float texture, as a pack's
    /// programs would.
    fn pack_depth(device: &wgpu::Device, queue: &wgpu::Queue, rows: [f32; 2]) -> wgpu::Texture {
        let shader = format!(
            "@vertex fn vs(@builtin(vertex_index) i: u32) -> @builtin(position) vec4<f32> {{
                let p = vec2<f32>(f32((i << 1u) & 2u), f32(i & 2u));
                return vec4<f32>(p * 2.0 - 1.0, 0.0, 1.0);
            }}
            @fragment fn fs(@builtin(position) p: vec4<f32>) -> @builtin(frag_depth) f32 {{
                return select({:?}, {:?}, p.y < 1.0);
            }}",
            rows[1], rows[0]
        );
        let module = device.create_shader_module(wgpu::ShaderModuleDescriptor {
            label: None,
            source: wgpu::ShaderSource::Wgsl(shader.into()),
        });
        let pipeline = device.create_render_pipeline(&wgpu::RenderPipelineDescriptor {
            label: None,
            layout: None,
            vertex: wgpu::VertexState {
                module: &module,
                entry_point: Some("vs"),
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
                module: &module,
                entry_point: Some("fs"),
                compilation_options: Default::default(),
                targets: &[],
            }),
            multiview_mask: None,
            cache: None,
        });
        let texture = device.create_texture(&wgpu::TextureDescriptor {
            label: None,
            size: wgpu::Extent3d {
                width: 1,
                height: 2,
                depth_or_array_layers: 1,
            },
            mip_level_count: 1,
            sample_count: 1,
            dimension: wgpu::TextureDimension::D2,
            format: wgpu::TextureFormat::Depth32Float,
            usage: wgpu::TextureUsages::RENDER_ATTACHMENT | wgpu::TextureUsages::TEXTURE_BINDING,
            view_formats: &[],
            texture_binding_view_dimension: None,
        });
        let view = texture.create_view(&Default::default());
        let mut encoder = device.create_command_encoder(&Default::default());
        {
            let mut pass = encoder.begin_render_pass(&wgpu::RenderPassDescriptor {
                label: None,
                depth_stencil_attachment: Some(wgpu::RenderPassDepthStencilAttachment {
                    view: &view,
                    depth_ops: Some(wgpu::Operations {
                        load: wgpu::LoadOp::Clear(1.0),
                        store: wgpu::StoreOp::Store,
                    }),
                    stencil_ops: None,
                }),
                ..Default::default()
            });
            pass.set_pipeline(&pipeline);
            pass.draw(0..3, 0..1);
        }
        queue.submit([encoder.finish()]);
        texture
    }

    /// A surface the pack drew 3 blocks away at the bottom of the screen, and the sky above it:
    /// the world's depth has the sky at the top and the surface at the bottom, at the depth the
    /// world's own projection gives 3 blocks.
    #[test]
    fn the_packs_depth_becomes_the_worlds_with_the_rows_turned() {
        let _gpu = crate::gfx::test_gpu::lock();
        let Some(adapter) = crate::gfx::test_gpu::adapter() else {
            return;
        };
        // Reading the depth back copies a depth texture, which GL adapters may not do.
        let copies = wgpu::DownlevelFlags::DEPTH_TEXTURE_AND_BUFFER_COPIES;
        if !adapter.get_downlevel_capabilities().flags.contains(copies) {
            crate::gfx::test_gpu::skip_or_fail("adapter lacks DEPTH_TEXTURE_AND_BUFFER_COPIES");
            return;
        }
        let Some((device, queue)) =
            crate::gfx::test_gpu::request_device(&adapter, &Default::default())
        else {
            return;
        };
        let (fov, aspect, far) = (70.0, 16.0 / 9.0, 256.0);
        let at = glam::Vec4::new(0.0, 0.0, -3.0, 1.0);
        let window_depth = |clip: glam::Vec4| clip.z / clip.w;
        let (projection, _) = crate::gfx::pack_uniforms::pack_projection(fov, aspect, far);
        let gl = projection * at;
        // GL's clip depth to the window's 0 to 1, as translated gbuffers programs write it.
        let surface = (gl.z / gl.w) * 0.5 + 0.5;
        let world = window_depth(crate::gfx::world_projection(fov, aspect, far) * at);
        // GL's rows: the bottom of the screen first.
        let pack = pack_depth(&device, &queue, [surface, 1.0]);
        let mut primitives = PackPrimitives::new(&device);
        let mut encoder = device.create_command_encoder(&Default::default());
        primitives.depth(&device, &mut encoder, &pack, [1, 2]);
        let (texture, _) = primitives.depth.as_ref().unwrap();
        let readback = device.create_buffer(&wgpu::BufferDescriptor {
            label: None,
            size: 512,
            usage: wgpu::BufferUsages::COPY_DST | wgpu::BufferUsages::MAP_READ,
            mapped_at_creation: false,
        });
        encoder.copy_texture_to_buffer(
            wgpu::TexelCopyTextureInfo {
                aspect: wgpu::TextureAspect::DepthOnly,
                ..texture.as_image_copy()
            },
            wgpu::TexelCopyBufferInfo {
                buffer: &readback,
                layout: wgpu::TexelCopyBufferLayout {
                    offset: 0,
                    bytes_per_row: Some(256),
                    rows_per_image: None,
                },
            },
            texture.size(),
        );
        queue.submit([encoder.finish()]);
        readback.slice(..).map_async(wgpu::MapMode::Read, |_| {});
        device.poll(wgpu::PollType::wait_indefinitely()).unwrap();
        let bytes = readback.slice(..).get_mapped_range().unwrap();
        let row = |r: usize| f32::from_le_bytes(bytes[r * 256..r * 256 + 4].try_into().unwrap());
        assert_eq!(row(0), 0.0, "the sky is the world's far depth");
        assert!(
            (row(1) - world).abs() < 1e-6,
            "{} for the world's {world}",
            row(1)
        );
    }
}
