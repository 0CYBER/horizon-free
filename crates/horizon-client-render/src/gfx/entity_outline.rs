//! The entity outline (`LevelRenderer.entityOutlineTarget`): the glowing entities'
//! silhouettes in their team colours, drawn without depth so walls do not hide them
//! (`RenderTypes.outline`), the `entity_outline` post chain over them (`entity_sobel`, then
//! `entity_outline_box_blur` across and up), and `LevelRenderer.blitEntityOutline` onto
//! the frame after the hand.
use super::Vertex;
use horizon_assets::resource_source::ResourceSource;
use std::sync::{Arc, OnceLock};

/// `entityOutlineTarget`'s `GpuFormat.RGBA8_UNORM`.
const FORMAT: wgpu::TextureFormat = wgpu::TextureFormat::Rgba8Unorm;
/// The blur passes' `Radius` in vanilla's `post_effect/entity_outline.json`.
pub(super) const RADIUS: f32 = 2.0;

struct Targets {
    size: [u32; 2],
    /// `entityOutlineTarget`.
    outline: wgpu::TextureView,
    /// The chain's `swap` target.
    swap: wgpu::TextureView,
    /// What each pass reads: the outline (nearest), swap (bilinear), the outline
    /// (bilinear), swap (nearest).
    groups: [wgpu::BindGroup; 4],
}

pub(super) struct EntityOutline {
    silhouette: wgpu::RenderPipeline,
    /// Sobel, blur across, blur up (into `FORMAT`) and the blended blit (onto the frame).
    passes: [wgpu::RenderPipeline; 4],
    layout: wgpu::BindGroupLayout,
    nearest: wgpu::Sampler,
    bilinear: wgpu::Sampler,
    vertices: wgpu::Buffer,
    capacity: u64,
    quads: u32,
    /// The silhouettes posed on the GPU: first vertex in the entity buffer, quads.
    posed: (u32, u32),
    targets: Option<Targets>,
    /// The size its targets had no room at (#13624): not tried again there until no entity
    /// glows.
    no_room: Option<[u32; 2]>,
    /// Whether the resources seen last replace the chain ([`Self::packed`]), once read.
    pack: Option<(ResourceSource, Arc<OnceLock<bool>>)>,
    /// The blur passes' `Radius`, and the uniform `prepare` writes it to.
    pub(super) radius: f32,
    blur_config: wgpu::Buffer,
}

impl EntityOutline {
    /// `entity` draws the silhouettes with the entity shader's vertex stage and
    /// `fs_outline`; `format` is what it draws onto (`Renderer::overlay_format`).
    pub(super) fn new(
        device: &wgpu::Device,
        entity: (
            &wgpu::ShaderModule,
            &wgpu::PipelineLayout,
            &[Option<wgpu::VertexBufferLayout>],
        ),
        format: wgpu::TextureFormat,
    ) -> Self {
        let (entity_shader, entity_layout, entity_vertex) = entity;
        // RenderPipelines.OUTLINE_NO_CULL: no depth test, the colour replaced.
        let silhouette = device.create_render_pipeline(&wgpu::RenderPipelineDescriptor {
            label: Some("Entity outline silhouettes"),
            layout: Some(entity_layout),
            vertex: wgpu::VertexState {
                module: entity_shader,
                entry_point: Some("vs_entity"),
                compilation_options: Default::default(),
                buffers: entity_vertex,
            },
            primitive: Default::default(),
            depth_stencil: None,
            multisample: Default::default(),
            fragment: Some(wgpu::FragmentState {
                module: entity_shader,
                entry_point: Some("fs_outline"),
                compilation_options: Default::default(),
                targets: &[Some(FORMAT.into())],
            }),
            multiview_mask: None,
            cache: None,
        });
        let shader = device.create_shader_module(wgpu::ShaderModuleDescriptor {
            label: Some("Entity outline"),
            source: wgpu::ShaderSource::Wgsl(include_str!("entity_outline.wgsl").into()),
        });
        let layout = device.create_bind_group_layout(&wgpu::BindGroupLayoutDescriptor {
            label: Some("Entity outline bindings"),
            entries: &[
                wgpu::BindGroupLayoutEntry {
                    binding: 0,
                    visibility: wgpu::ShaderStages::FRAGMENT,
                    ty: wgpu::BindingType::Texture {
                        sample_type: wgpu::TextureSampleType::Float { filterable: true },
                        view_dimension: wgpu::TextureViewDimension::D2,
                        multisampled: false,
                    },
                    count: None,
                },
                wgpu::BindGroupLayoutEntry {
                    binding: 1,
                    visibility: wgpu::ShaderStages::FRAGMENT,
                    ty: wgpu::BindingType::Sampler(wgpu::SamplerBindingType::Filtering),
                    count: None,
                },
                wgpu::BindGroupLayoutEntry {
                    binding: 2,
                    visibility: wgpu::ShaderStages::FRAGMENT,
                    ty: wgpu::BindingType::Buffer {
                        ty: wgpu::BufferBindingType::Uniform,
                        has_dynamic_offset: false,
                        min_binding_size: None,
                    },
                    count: None,
                },
            ],
        });
        let pipeline_layout = device.create_pipeline_layout(&wgpu::PipelineLayoutDescriptor {
            label: Some("Entity outline"),
            bind_group_layouts: &[Some(&layout)],
            ..Default::default()
        });
        let pass = |entry: &str, target: wgpu::ColorTargetState| {
            device.create_render_pipeline(&wgpu::RenderPipelineDescriptor {
                label: Some(entry),
                layout: Some(&pipeline_layout),
                vertex: wgpu::VertexState {
                    module: &shader,
                    entry_point: Some("vs_quad"),
                    compilation_options: Default::default(),
                    buffers: &[],
                },
                primitive: Default::default(),
                depth_stencil: None,
                multisample: Default::default(),
                fragment: Some(wgpu::FragmentState {
                    module: &shader,
                    entry_point: Some(entry),
                    compilation_options: Default::default(),
                    targets: &[Some(target)],
                }),
                multiview_mask: None,
                cache: None,
            })
        };
        // BlendFunction.ENTITY_OUTLINE_BLIT over the colour only (write mask 7).
        let blit = wgpu::ColorTargetState {
            format,
            blend: Some(wgpu::BlendState {
                color: wgpu::BlendComponent {
                    src_factor: wgpu::BlendFactor::SrcAlpha,
                    dst_factor: wgpu::BlendFactor::OneMinusSrcAlpha,
                    operation: wgpu::BlendOperation::Add,
                },
                alpha: wgpu::BlendComponent {
                    src_factor: wgpu::BlendFactor::Zero,
                    dst_factor: wgpu::BlendFactor::One,
                    operation: wgpu::BlendOperation::Add,
                },
            }),
            write_mask: wgpu::ColorWrites::COLOR,
        };
        let sampler = |label, filter| {
            device.create_sampler(&wgpu::SamplerDescriptor {
                label: Some(label),
                mag_filter: filter,
                min_filter: filter,
                ..Default::default()
            })
        };
        Self {
            silhouette,
            passes: [
                pass("fs_sobel", FORMAT.into()),
                pass("fs_blur_x", FORMAT.into()),
                pass("fs_blur_y", FORMAT.into()),
                pass("fs_blit", blit),
            ],
            layout,
            nearest: sampler("Entity outline nearest", wgpu::FilterMode::Nearest),
            bilinear: sampler("Entity outline bilinear", wgpu::FilterMode::Linear),
            vertices: Self::vertex_buffer(device, 256),
            capacity: 256,
            quads: 0,
            posed: (0, 0),
            targets: None,
            no_room: None,
            pack: None,
            radius: RADIUS,
            blur_config: device.create_buffer(&wgpu::BufferDescriptor {
                label: Some("Entity outline BlurConfig"),
                size: 16,
                usage: wgpu::BufferUsages::UNIFORM | wgpu::BufferUsages::COPY_DST,
                mapped_at_creation: false,
            }),
        }
    }

    fn vertex_buffer(device: &wgpu::Device, capacity: u64) -> wgpu::Buffer {
        device.create_buffer(&wgpu::BufferDescriptor {
            label: Some("Entity outline vertices"),
            size: capacity * std::mem::size_of::<Vertex>() as u64,
            usage: wgpu::BufferUsages::VERTEX | wgpu::BufferUsages::COPY_DST,
            mapped_at_creation: false,
        })
    }

    /// Uploads this frame's silhouettes (`LevelRenderer.currentFrameRendersEntityOutline`
    /// when there are any) and sizes the targets like the window. A frame with
    /// none gives the targets' video memory back until an entity glows again.
    /// `posed`: where the silhouettes posed on the GPU start in the entity
    /// buffer (`entity_skin`'s outline jobs), and how many quads they are.
    pub(super) fn prepare(
        &mut self,
        device: &wgpu::Device,
        uploads: &mut super::upload::Uploads,
        encoder: &mut wgpu::CommandEncoder,
        silhouettes: &[Vertex],
        posed: (u32, u32),
        size: [u32; 2],
    ) {
        self.quads = (silhouettes.len() / 4) as u32;
        self.posed = posed;
        if self.quads == 0 && posed.1 == 0 {
            self.targets = None;
            self.no_room = None;
            return;
        }
        let vertices = silhouettes.len() as u64;
        if vertices > self.capacity {
            // Without the room for more (#13624) the old buffer stays and this frame outlines
            // only the silhouettes posed on the GPU.
            let capacity = vertices.next_power_of_two();
            match super::frame_targets::made(device, super::frame_targets::Kind::Outline, || {
                Self::vertex_buffer(device, capacity)
            }) {
                Some(buffer) => {
                    self.capacity = capacity;
                    self.vertices = buffer;
                }
                None => {
                    self.quads = 0;
                    if posed.1 == 0 {
                        return;
                    }
                }
            }
        }
        if self.quads > 0 {
            uploads.buffer(
                encoder,
                &self.vertices,
                0,
                bytemuck::cast_slice(silhouettes),
            );
        }
        let blur_config = [self.radius, 0.0, 0.0, 0.0];
        uploads.buffer(
            encoder,
            &self.blur_config,
            0,
            bytemuck::cast_slice(&blur_config),
        );
        if self.targets.as_ref().is_some_and(|t| t.size == size) || self.no_room == Some(size) {
            return;
        }
        // Without the room for them the outline is left out (`draw`); the old ones go first.
        self.targets = None;
        self.targets =
            super::frame_targets::made(device, super::frame_targets::Kind::Outline, || {
                self.targets_at(device, size)
            });
        self.no_room = self.targets.is_none().then_some(size);
    }

    fn targets_at(&self, device: &wgpu::Device, size: [u32; 2]) -> Targets {
        let texture = |label| {
            device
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
                    format: FORMAT,
                    usage: wgpu::TextureUsages::RENDER_ATTACHMENT
                        | wgpu::TextureUsages::TEXTURE_BINDING,
                    view_formats: &[],
                    texture_binding_view_dimension: None,
                })
                .create_view(&Default::default())
        };
        let outline = texture("Entity outline");
        let swap = texture("Entity outline swap");
        let group = |view: &wgpu::TextureView, sampler| self.group(device, view, sampler);
        let groups = [
            group(&outline, &self.nearest),
            group(&swap, &self.bilinear),
            group(&outline, &self.bilinear),
            group(&swap, &self.nearest),
        ];
        Targets {
            size,
            outline,
            swap,
            groups,
        }
    }

    /// `LevelRenderer.executeOutline`, the post chain and `blitEntityOutline` onto `frame`.
    /// `packed` is what a pack's chain left of the silhouettes: then only the blit is left.
    pub(super) fn draw(
        &self,
        encoder: &mut wgpu::CommandEncoder,
        frame: &wgpu::TextureView,
        entity_group: &wgpu::BindGroup,
        indices: &wgpu::Buffer,
        entities: &wgpu::Buffer,
        packed: Option<(&wgpu::Device, &wgpu::TextureView)>,
        mut timing: Option<&mut super::pack_timing::PassTiming>,
    ) {
        let Some(t) = self.targets.as_ref().filter(|_| self.drawn()) else {
            return;
        };
        let clear = wgpu::LoadOp::Clear(wgpu::Color::TRANSPARENT);
        if let Some((device, outline)) = packed {
            let load = wgpu::LoadOp::Load;
            let mut pass = begin(encoder, "Entity outline blit", frame, load, timing);
            pass.set_pipeline(&self.passes[3]);
            pass.set_bind_group(0, &self.group(device, outline, &self.nearest), &[]);
            pass.draw(0..3, 0..1);
            return;
        }
        self.silhouettes(
            encoder,
            entity_group,
            indices,
            entities,
            timing.as_deref_mut(),
        );
        // post_effect/entity_outline.json; its last pass only copies swap back to the
        // outline target, so the blit reads swap.
        let steps = [
            ("Entity outline sobel", &t.swap, clear),
            ("Entity outline blur across", &t.outline, clear),
            ("Entity outline blur up", &t.swap, clear),
            ("Entity outline blit", frame, wgpu::LoadOp::Load),
        ];
        for (i, (label, view, load)) in steps.into_iter().enumerate() {
            let mut pass = begin(encoder, label, view, load, timing.as_deref_mut());
            pass.set_pipeline(&self.passes[i]);
            pass.set_bind_group(0, &t.groups[i], &[]);
            pass.draw(0..3, 0..1);
        }
    }

    fn group(
        &self,
        device: &wgpu::Device,
        view: &wgpu::TextureView,
        sampler: &wgpu::Sampler,
    ) -> wgpu::BindGroup {
        device.create_bind_group(&wgpu::BindGroupDescriptor {
            label: Some("Entity outline pass"),
            layout: &self.layout,
            entries: &[
                wgpu::BindGroupEntry {
                    binding: 0,
                    resource: wgpu::BindingResource::TextureView(view),
                },
                wgpu::BindGroupEntry {
                    binding: 1,
                    resource: wgpu::BindingResource::Sampler(sampler),
                },
                wgpu::BindGroupEntry {
                    binding: 2,
                    resource: self.blur_config.as_entire_binding(),
                },
            ],
        })
    }

    /// Whether this frame outlines anything (`FeatureFrame.hasAnyOutline`).
    fn drawn(&self) -> bool {
        self.quads > 0 || self.posed.1 > 0
    }

    /// Whether this frame's outline goes through a pack's chain, not `entity_outline.wgsl`. The
    /// files are compared on a thread of their own; until that is done vanilla's draws, as it
    /// does while the chain compiles.
    pub(super) fn packed(&mut self, root: &ResourceSource) -> bool {
        if self.targets.is_none() || !self.drawn() {
            return false;
        }
        match &self.pack {
            Some((seen, replaced)) if seen.same_generation(root) => {
                replaced.get().copied().unwrap_or(false)
            }
            _ => {
                let replaced = Arc::new(OnceLock::new());
                self.pack = Some((root.clone(), replaced.clone()));
                let root = root.clone();
                let compared = std::thread::Builder::new()
                    .name("Outline chain".into())
                    .spawn(move || replaced.set(crate::post_chain::pack_replaces_outline(&root)));
                if let Err(e) = compared {
                    log::warn!("A resource pack's entity_outline is not looked for: {e}");
                }
                false
            }
        }
    }

    /// `LevelRenderer.executeOutline`: the silhouettes on the outline target. Returns that
    /// target.
    pub(super) fn silhouettes(
        &self,
        encoder: &mut wgpu::CommandEncoder,
        entity_group: &wgpu::BindGroup,
        indices: &wgpu::Buffer,
        entities: &wgpu::Buffer,
        timing: Option<&mut super::pack_timing::PassTiming>,
    ) -> Option<&wgpu::TextureView> {
        let t = self.targets.as_ref().filter(|_| self.drawn())?;
        let clear = wgpu::LoadOp::Clear(wgpu::Color::TRANSPARENT);
        {
            let mut pass = begin(encoder, "Entity outline", &t.outline, clear, timing);
            pass.set_pipeline(&self.silhouette);
            pass.set_bind_group(0, entity_group, &[]);
            pass.set_index_buffer(indices.slice(..), wgpu::IndexFormat::Uint32);
            if self.quads > 0 {
                pass.set_vertex_buffer(0, self.vertices.slice(..));
                pass.draw_indexed(0..self.quads * 6, 0, 0..1);
            }
            let (first, quads) = self.posed;
            if quads > 0 {
                pass.set_vertex_buffer(0, entities.slice(..));
                pass.draw_indexed(0..quads * 6, first as i32, 0..1);
            }
        }
        Some(&t.outline)
    }
}

fn begin<'e>(
    encoder: &'e mut wgpu::CommandEncoder,
    label: &str,
    view: &wgpu::TextureView,
    load: wgpu::LoadOp<wgpu::Color>,
    timing: Option<&mut super::pack_timing::PassTiming>,
) -> wgpu::RenderPass<'e> {
    let attachments = [Some(wgpu::RenderPassColorAttachment {
        view,
        resolve_target: None,
        depth_slice: None,
        ops: wgpu::Operations {
            load,
            store: wgpu::StoreOp::Store,
        },
    })];
    encoder.begin_render_pass(&wgpu::RenderPassDescriptor {
        label: Some(label),
        timestamp_writes: timing.and_then(|t| t.writes(label)),
        color_attachments: &attachments,
        ..Default::default()
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    /// The entity shader's place: a silhouette's colour is picked by its `z`.
    const SILHOUETTE: &str = "
struct Out { @builtin(position) clip: vec4<f32>, @location(0) color: vec4<f32> };
@vertex fn vs_entity(@location(0) pos: vec3<f32>) -> Out {
    let color = fract(pos.z * vec3<f32>(0.37, 0.61, 0.83));
    return Out(vec4<f32>(pos.xy, 0.0, 1.0), vec4<f32>(color, 1.0));
}
@fragment fn fs_outline(in: Out) -> @location(0) vec4<f32> { return in.color; }
";

    /// The blur passes as they were with `Radius` 2 written out, for comparison.
    const FIXED_BLUR: &str = "
fn blur(uv: vec2<f32>, step: vec2<f32>) -> vec4<f32> {
    let blurred = tap(uv + step * -1.5) + tap(uv + step * 0.5) + tap(uv + step * 2.0) / 2.0;
    return vec4(blurred.rgb / 2.5, blurred.a);
}
@fragment fn fs_blur_x(in: PostOut) -> @location(0) vec4<f32> {
    return blur(in.uv, vec2(1.0 / f32(textureDimensions(source).x), 0.0));
}
@fragment fn fs_blur_y(in: PostOut) -> @location(0) vec4<f32> {
    return blur(in.uv, vec2(0.0, -1.0 / f32(textureDimensions(source).y)));
}
";

    struct Gpu {
        device: wgpu::Device,
        queue: wgpu::Queue,
        outline: EntityOutline,
        group: wgpu::BindGroup,
        indices: wgpu::Buffer,
    }

    fn gpu() -> Option<Gpu> {
        let (_, device, queue) = crate::gfx::test_gpu::optional_device()?;
        let shader = device.create_shader_module(wgpu::ShaderModuleDescriptor {
            label: None,
            source: wgpu::ShaderSource::Wgsl(SILHOUETTE.into()),
        });
        let empty = device.create_bind_group_layout(&wgpu::BindGroupLayoutDescriptor {
            label: None,
            entries: &[],
        });
        let layout = device.create_pipeline_layout(&wgpu::PipelineLayoutDescriptor {
            label: None,
            bind_group_layouts: &[Some(&empty)],
            ..Default::default()
        });
        let vertex = wgpu::VertexBufferLayout {
            array_stride: std::mem::size_of::<Vertex>() as u64,
            step_mode: wgpu::VertexStepMode::Vertex,
            attributes: &wgpu::vertex_attr_array![0 => Float32x3],
        };
        let outline = EntityOutline::new(
            &device,
            (&shader, &layout, &[Some(vertex)]),
            wgpu::TextureFormat::Rgba8Unorm,
        );
        let group = device.create_bind_group(&wgpu::BindGroupDescriptor {
            label: None,
            layout: &empty,
            entries: &[],
        });
        let indices: Vec<u32> = (0..64)
            .flat_map(|quad| [0, 1, 2, 2, 3, 0].map(|i| quad * 4 + i))
            .collect();
        let indices = wgpu::util::DeviceExt::create_buffer_init(
            &device,
            &wgpu::util::BufferInitDescriptor {
                label: None,
                contents: bytemuck::cast_slice(&indices),
                usage: wgpu::BufferUsages::INDEX,
            },
        );
        Some(Gpu {
            device,
            queue,
            outline,
            group,
            indices,
        })
    }

    /// A quad from `from` to `to` in pixels of a frame of `size`; `color` picks its colour.
    fn quad(size: [u32; 2], from: [f32; 2], to: [f32; 2], color: f32) -> [Vertex; 4] {
        [[from[0], from[1]], [to[0], from[1]], to, [from[0], to[1]]].map(|[x, y]| {
            let mut vertex = <Vertex as bytemuck::Zeroable>::zeroed();
            vertex.pos = [
                x / size[0] as f32 * 2.0 - 1.0,
                1.0 - y / size[1] as f32 * 2.0,
                color,
            ];
            vertex
        })
    }

    /// The whole chain over `silhouettes`, blended onto a black frame: its RGBA8 pixels.
    fn draw(gpu: &mut Gpu, silhouettes: &[Vertex], size: [u32; 2]) -> Vec<u8> {
        let Gpu {
            device,
            queue,
            outline,
            group,
            indices,
        } = gpu;
        let extent = wgpu::Extent3d {
            width: size[0],
            height: size[1],
            depth_or_array_layers: 1,
        };
        let frame = device.create_texture(&wgpu::TextureDescriptor {
            label: None,
            size: extent,
            mip_level_count: 1,
            sample_count: 1,
            dimension: wgpu::TextureDimension::D2,
            format: wgpu::TextureFormat::Rgba8Unorm,
            usage: wgpu::TextureUsages::RENDER_ATTACHMENT | wgpu::TextureUsages::COPY_SRC,
            view_formats: &[],
            texture_binding_view_dimension: None,
        });
        let view = frame.create_view(&Default::default());
        let padded = (size[0] * 4).next_multiple_of(wgpu::COPY_BYTES_PER_ROW_ALIGNMENT);
        let buffer = device.create_buffer(&wgpu::BufferDescriptor {
            label: None,
            size: u64::from(padded * size[1]),
            usage: wgpu::BufferUsages::MAP_READ | wgpu::BufferUsages::COPY_DST,
            mapped_at_creation: false,
        });
        let mut uploads = super::super::upload::Uploads::new(device);
        let mut encoder = device.create_command_encoder(&Default::default());
        outline.prepare(
            device,
            &mut uploads,
            &mut encoder,
            silhouettes,
            (0, 0),
            size,
        );
        drop(begin(
            &mut encoder,
            "black",
            &view,
            wgpu::LoadOp::Clear(wgpu::Color::BLACK),
            None,
        ));
        outline.draw(&mut encoder, &view, group, indices, indices, None, None);
        encoder.copy_texture_to_buffer(
            frame.as_image_copy(),
            wgpu::TexelCopyBufferInfo {
                buffer: &buffer,
                layout: wgpu::TexelCopyBufferLayout {
                    offset: 0,
                    bytes_per_row: Some(padded),
                    rows_per_image: None,
                },
            },
            extent,
        );
        uploads.finish(&encoder);
        queue.submit([encoder.finish()]);
        buffer
            .slice(..)
            .map_async(wgpu::MapMode::Read, |r| r.unwrap());
        device.poll(wgpu::PollType::wait_indefinitely()).unwrap();
        let data = buffer.slice(..).get_mapped_range().unwrap();
        data.chunks(padded as usize)
            .flat_map(|row| row[..size[0] as usize * 4].to_vec())
            .collect()
    }

    /// The blur's loop at vanilla's `Radius` 2 draws what the three written-out taps drew,
    /// byte for byte.
    #[test]
    fn the_loop_at_radius_2_draws_what_the_fixed_taps_drew() {
        // Held until the GPU objects below have dropped.
        let _lock = crate::gfx::test_gpu::lock();
        let Some(mut gpu) = gpu() else {
            return;
        };
        // Overlapping quads of many colours, with fractional edges, on an odd-sized frame.
        let size = [317, 211];
        let mut seed = 0x2999_u32;
        let mut next = |below: u32| {
            seed = seed.wrapping_mul(1_664_525).wrapping_add(1_013_904_223);
            ((seed >> 8) % (below * 16)) as f32 / 16.0
        };
        let silhouettes: Vec<Vertex> = (0..64)
            .flat_map(|i| {
                let from = [next(size[0]), next(size[1])];
                let to = [from[0] + next(40), from[1] + next(40)];
                quad(size, from, to, 1.0 + i as f32)
            })
            .collect();
        let looped = draw(&mut gpu, &silhouettes, size);
        assert!(looped.chunks(4).filter(|p| p[..3] != [0, 0, 0]).count() > 1000);

        let source = include_str!("entity_outline.wgsl");
        let shared = &source[..source.find("// entity_outline_box_blur.fsh").unwrap()];
        let shader = gpu
            .device
            .create_shader_module(wgpu::ShaderModuleDescriptor {
                label: None,
                source: wgpu::ShaderSource::Wgsl(format!("{shared}{FIXED_BLUR}").into()),
            });
        let layout = gpu
            .device
            .create_pipeline_layout(&wgpu::PipelineLayoutDescriptor {
                label: None,
                bind_group_layouts: &[Some(&gpu.outline.layout)],
                ..Default::default()
            });
        for (pass, entry) in [(1, "fs_blur_x"), (2, "fs_blur_y")] {
            gpu.outline.passes[pass] =
                gpu.device
                    .create_render_pipeline(&wgpu::RenderPipelineDescriptor {
                        label: Some(entry),
                        layout: Some(&layout),
                        vertex: wgpu::VertexState {
                            module: &shader,
                            entry_point: Some("vs_quad"),
                            compilation_options: Default::default(),
                            buffers: &[],
                        },
                        primitive: Default::default(),
                        depth_stencil: None,
                        multisample: Default::default(),
                        fragment: Some(wgpu::FragmentState {
                            module: &shader,
                            entry_point: Some(entry),
                            compilation_options: Default::default(),
                            targets: &[Some(FORMAT.into())],
                        }),
                        multiview_mask: None,
                        cache: None,
                    });
        }
        let fixed = draw(&mut gpu, &silhouettes, size);
        assert_eq!(looped, fixed);
    }

    /// A flat colour stays itself through both blur passes at any `Radius`, fractional ones
    /// included. The frame is all silhouette and the blit unblended, so it shows their output.
    #[test]
    fn the_blur_keeps_the_colour_at_any_radius() {
        // Held until the GPU objects below have dropped.
        let _lock = crate::gfx::test_gpu::lock();
        let Some(mut gpu) = gpu() else {
            return;
        };
        let source = include_str!("entity_outline.wgsl");
        let shader = gpu
            .device
            .create_shader_module(wgpu::ShaderModuleDescriptor {
                label: None,
                source: wgpu::ShaderSource::Wgsl(source.into()),
            });
        let layout = gpu
            .device
            .create_pipeline_layout(&wgpu::PipelineLayoutDescriptor {
                label: None,
                bind_group_layouts: &[Some(&gpu.outline.layout)],
                ..Default::default()
            });
        gpu.outline.passes[3] =
            gpu.device
                .create_render_pipeline(&wgpu::RenderPipelineDescriptor {
                    label: Some("unblended blit"),
                    layout: Some(&layout),
                    vertex: wgpu::VertexState {
                        module: &shader,
                        entry_point: Some("vs_quad"),
                        compilation_options: Default::default(),
                        buffers: &[],
                    },
                    primitive: Default::default(),
                    depth_stencil: None,
                    multisample: Default::default(),
                    fragment: Some(wgpu::FragmentState {
                        module: &shader,
                        entry_point: Some("fs_blit"),
                        compilation_options: Default::default(),
                        targets: &[Some(wgpu::TextureFormat::Rgba8Unorm.into())],
                    }),
                    multiview_mask: None,
                    cache: None,
                });
        let size = [128, 128];
        let all = quad(size, [0.0, 0.0], [128.0, 128.0], 1.0);
        for radius in [0.0, 0.25, 0.5, 1.5, 2.0, 3.5, 7.9, 8.0] {
            gpu.outline.radius = radius;
            let pixels = draw(&mut gpu, &all, size);
            let middle = &pixels[(64 * 128 + 64) * 4..][..3];
            // The silhouette's colour: `fract(1 * (0.37, 0.61, 0.83))`.
            for (got, want) in middle.iter().zip([94_u8, 156, 212]) {
                assert!(got.abs_diff(want) <= 1, "radius {radius}: {middle:?}");
            }
        }
    }

    /// The radius is how far the edge spreads: across one side of a square, the two pixels of
    /// `entity_sobel`'s edge and `Radius` more on each side.
    #[test]
    fn the_radius_sets_the_outlines_width() {
        // Held until the GPU objects below have dropped.
        let _lock = crate::gfx::test_gpu::lock();
        let Some(mut gpu) = gpu() else {
            return;
        };
        let size = [128, 128];
        let square = quad(size, [32.0, 32.0], [96.0, 96.0], 1.0);
        for (radius, width) in [(0.0, 2), (2.0, 6), (8.0, 18)] {
            gpu.outline.radius = radius;
            let pixels = draw(&mut gpu, &square, size);
            let middle_row = &pixels[64 * 128 * 4..65 * 128 * 4];
            let left_side = middle_row[..64 * 4]
                .chunks(4)
                .filter(|p| p[..3] != [0, 0, 0])
                .count();
            assert_eq!(left_side, width, "radius {radius}");
        }
    }
}
