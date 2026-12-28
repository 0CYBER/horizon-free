//! Best case for instance attributes (#29396). Hand both draws their finished
//! lists. No GPU time goes towards gathering or expanding the retained records.
//! This isolates the price of the draw, including the small instances and the
//! change in how a vertex gets its section origin.

use super::{Terrain, narrow, packed, tint_of};
use wgpu::{BufferUsages as Usage, util::DeviceExt};

const SIDE: u32 = 1024;
const FORMAT: wgpu::TextureFormat = wgpu::TextureFormat::Rgba8Unorm;
const WARMUP: usize = 6;
const ROUNDS: usize = WARMUP + 31;
const CORNERS: [u16; 6] = [0, 1, 2, 2, 3, 0];

#[derive(Default)]
struct Inputs {
    page: Vec<[u32; 6]>,
    origins: Vec<[f32; 4]>,
    indices: Vec<u16>,
    records: Vec<[u32; 6]>,
    storage_draws: Vec<[u32; 5]>,
    instance_draws: Vec<[u32; 5]>,
}

impl Inputs {
    fn new(terrain: &[Terrain], step: usize) -> Self {
        let mut data = Self::default();
        let grid = (terrain.len() as f32).sqrt().ceil();
        for (id, section) in terrain.iter().enumerate() {
            let tints: Vec<_> = section
                .solid
                .iter()
                .step_by(4)
                .map(|v| tint_of(v.layer))
                .collect();
            let mut page = packed::layout(&section.solid, &tints);
            if page.is_empty() {
                continue;
            }
            let x = (id as f32 % grid + 0.5) * 2.0 / grid - 1.0;
            let y = ((id as f32 / grid).floor() + 0.5) * 2.0 / grid - 1.0;
            let origin = data.origins.len() as u32;
            data.origins.push([x, y, 1.0 / (16.0 * grid), 0.0]);
            let count = tints.len();
            let short = narrow::narrow(&mut page, count, &[]);
            let slot = data.page.len() as u32;
            let base = if short {
                narrow::NARROW_BASE + 8 * slot
            } else {
                packed::PACKED_BASE + 4 * slot
            };
            // Keep the culler's 256-quad draw granularity. Deterministic thinning
            // controls density independently of a camera or a depth pyramid.
            for first in (0..count).step_by(256) {
                let start = data.records.len();
                for q in (first..count.min(first + 256)).step_by(step) {
                    let record = if short {
                        narrow::wide_record(&page, q, false).0
                    } else {
                        page[q]
                    };
                    // A box or four separate vertices would need a second fetch.
                    if record[5] & packed::FULL != 0 {
                        continue;
                    }
                    data.records.push(record);
                    data.indices
                        .extend(CORNERS.map(|i| (q - first) as u16 * 4 + i));
                }
                let n = (data.records.len() - start) as u32;
                if n != 0 {
                    data.storage_draws.push([
                        6 * n,
                        1,
                        6 * start as u32,
                        base + 4 * first as u32,
                        origin,
                    ]);
                    data.instance_draws
                        .push([6, n, 0, 4 * origin, start as u32]);
                }
            }
            data.page.extend_from_slice(&page);
            data.page
                .resize(data.page.len().next_multiple_of(4), [0; 6]);
        }
        assert!(!data.records.is_empty());
        data
    }
}

struct Draw {
    pipeline: wgpu::RenderPipeline,
    group: wgpu::BindGroup,
    vertices: wgpu::Buffer,
    indices: wgpu::Buffer,
    commands: wgpu::Buffer,
    count: u32,
}

impl Draw {
    fn new(
        device: &wgpu::Device,
        module: &wgpu::ShaderModule,
        data: &Inputs,
        instances: bool,
    ) -> Self {
        let origin = wgpu::vertex_attr_array![5 => Float32x4];
        let record = wgpu::vertex_attr_array![0 => Uint32x3, 1 => Uint32x3];
        let (entry, stride, attributes, vertices, indices, commands, binding, storage) =
            if instances {
                (
                    "attributes",
                    24,
                    record.as_slice(),
                    bytemuck::cast_slice(&data.records),
                    CORNERS.as_slice(),
                    &data.instance_draws,
                    1,
                    bytemuck::cast_slice(&data.origins),
                )
            } else {
                (
                    "from_page",
                    16,
                    origin.as_slice(),
                    bytemuck::cast_slice(&data.origins),
                    data.indices.as_slice(),
                    &data.storage_draws,
                    0,
                    bytemuck::cast_slice(&data.page),
                )
            };
        let pipeline = device.create_render_pipeline(&wgpu::RenderPipelineDescriptor {
            label: Some(entry),
            layout: None,
            vertex: wgpu::VertexState {
                module,
                entry_point: Some(entry),
                compilation_options: Default::default(),
                buffers: &[Some(wgpu::VertexBufferLayout {
                    array_stride: stride,
                    step_mode: wgpu::VertexStepMode::Instance,
                    attributes,
                })],
            },
            fragment: Some(wgpu::FragmentState {
                module,
                entry_point: Some("color"),
                compilation_options: Default::default(),
                targets: &[Some(FORMAT.into())],
            }),
            depth_stencil: None,
            primitive: Default::default(),
            multisample: Default::default(),
            multiview_mask: None,
            cache: None,
        });
        let upload = |contents: &[u8], usage| {
            device.create_buffer_init(&wgpu::util::BufferInitDescriptor {
                label: Some(entry),
                contents,
                usage,
            })
        };
        let group = device.create_bind_group(&wgpu::BindGroupDescriptor {
            label: Some(entry),
            layout: &pipeline.get_bind_group_layout(0),
            entries: &[wgpu::BindGroupEntry {
                binding,
                resource: upload(storage, Usage::STORAGE).as_entire_binding(),
            }],
        });
        Self {
            pipeline,
            group,
            vertices: upload(vertices, Usage::VERTEX),
            indices: upload(bytemuck::cast_slice(indices), Usage::INDEX),
            commands: upload(bytemuck::cast_slice(commands), Usage::INDIRECT),
            count: commands.len() as u32,
        }
    }

    fn render(&self, encoder: &mut wgpu::CommandEncoder, view: &wgpu::TextureView) {
        let mut pass = encoder.begin_render_pass(&wgpu::RenderPassDescriptor {
            color_attachments: &[Some(wgpu::RenderPassColorAttachment {
                view,
                depth_slice: None,
                resolve_target: None,
                ops: wgpu::Operations {
                    load: wgpu::LoadOp::Clear(wgpu::Color::TRANSPARENT),
                    store: wgpu::StoreOp::Store,
                },
            })],
            ..Default::default()
        });
        pass.set_pipeline(&self.pipeline);
        pass.set_bind_group(0, &self.group, &[]);
        pass.set_vertex_buffer(0, self.vertices.slice(..));
        pass.set_index_buffer(self.indices.slice(..), wgpu::IndexFormat::Uint16);
        pass.multi_draw_indexed_indirect(&self.commands, 0, self.count);
    }
}

fn measure(device: &wgpu::Device, queue: &wgpu::Queue, module: &wgpu::ShaderModule, data: Inputs) {
    let draws = [false, true].map(|instances| Draw::new(device, module, &data, instances));
    let size = wgpu::Extent3d {
        width: SIDE,
        height: SIDE,
        depth_or_array_layers: 1,
    };
    let texture = device.create_texture(&wgpu::TextureDescriptor {
        label: Some("quad fetch"),
        size,
        mip_level_count: 1,
        sample_count: 1,
        dimension: wgpu::TextureDimension::D2,
        format: FORMAT,
        usage: wgpu::TextureUsages::RENDER_ATTACHMENT | wgpu::TextureUsages::COPY_SRC,
        view_formats: &[],
        texture_binding_view_dimension: None,
    });
    let view = texture.create_view(&Default::default());
    let count = 4 * ROUNDS as u32;
    let queries = device.create_query_set(&wgpu::QuerySetDescriptor {
        label: None,
        ty: wgpu::QueryType::Timestamp,
        count,
    });
    let bytes = u64::from(count) * 8;
    let pixels = u64::from(SIDE) * u64::from(SIDE) * 4;
    let buffer = |size, usage| {
        device.create_buffer(&wgpu::BufferDescriptor {
            label: None,
            size,
            usage,
            mapped_at_creation: false,
        })
    };
    let resolve = buffer(bytes, Usage::QUERY_RESOLVE | Usage::COPY_SRC);
    let read = buffer(2 * pixels + bytes, Usage::MAP_READ | Usage::COPY_DST);
    let mut encoder = device.create_command_encoder(&Default::default());
    for round in 0..ROUNDS {
        for i in [round % 2, 1 - round % 2] {
            let stamp = (4 * round + 2 * i) as u32;
            encoder.write_timestamp(&queries, stamp);
            draws[i].render(&mut encoder, &view);
            encoder.write_timestamp(&queries, stamp + 1);
            if round == 0 {
                encoder.copy_texture_to_buffer(
                    texture.as_image_copy(),
                    wgpu::TexelCopyBufferInfo {
                        buffer: &read,
                        layout: wgpu::TexelCopyBufferLayout {
                            offset: i as u64 * pixels,
                            bytes_per_row: Some(4 * SIDE),
                            rows_per_image: None,
                        },
                    },
                    size,
                );
            }
        }
    }
    encoder.resolve_query_set(&queries, 0..count, &resolve, 0);
    encoder.copy_buffer_to_buffer(&resolve, 0, &read, 2 * pixels, bytes);
    queue.submit([encoder.finish()]);
    read.slice(..)
        .map_async(wgpu::MapMode::Read, |r| r.expect("readback"));
    device
        .poll(wgpu::PollType::wait_indefinitely())
        .expect("GPU completion");
    let mapped = read.get_mapped_range(..).expect("readback");
    let (images, times) = mapped.split_at((pixels * 2) as usize);
    let (a, b) = images.split_at(pixels as usize);
    assert!(a.iter().any(|v| *v != 0), "empty picture");
    assert!(a == b, "storage and instance pictures differ");
    let stamps: &[[u64; 4]] = bytemuck::cast_slice(times);
    let [page, instances] = [0, 2].map(|start| {
        let mut t = stamps[WARMUP..]
            .iter()
            .map(|pair| pair[start + 1] - pair[start])
            .collect::<Vec<_>>();
        t.sort_unstable();
        t[t.len() / 2] as f64 * f64::from(queue.get_timestamp_period()) * 1e-6
    });
    println!(
        "{} quads, {} draws, identical RGBA8, median storage {page:.5} ms, instance {instances:.5} ms",
        data.records.len(),
        data.storage_draws.len()
    );
}

pub(super) fn run(terrain: &[Terrain]) {
    let instance =
        wgpu::Instance::new(wgpu::InstanceDescriptor::new_without_display_handle().with_env());
    let adapter =
        pollster::block_on(instance.request_adapter(&Default::default())).expect("GPU adapter");
    let features = wgpu::Features::INDIRECT_FIRST_INSTANCE
        | wgpu::Features::TIMESTAMP_QUERY
        | wgpu::Features::TIMESTAMP_QUERY_INSIDE_ENCODERS;
    assert!(
        adapter.features().contains(features),
        "requires indirect first instance and encoder timestamps"
    );
    let (device, queue) = pollster::block_on(adapter.request_device(&wgpu::DeviceDescriptor {
        required_features: features,
        ..Default::default()
    }))
    .expect("GPU device");
    println!(
        "{} {:?}",
        adapter.get_info().name,
        adapter.get_info().backend
    );
    // Keep the decoder in step with the renderer, including narrow and wide faces.
    let terrain_shader = include_str!("../../src/terrain.wgsl");
    let start = terrain_shader.find("const PACKED_BASE:").unwrap();
    let end = terrain_shader.find("fn unorm8x4(").unwrap();
    let source = format!(
        "{}\n{}",
        include_str!("fetch.wgsl"),
        &terrain_shader[start..end]
    );
    let module = device.create_shader_module(wgpu::ShaderModuleDescriptor {
        label: Some("quad fetch"),
        source: wgpu::ShaderSource::Wgsl(source.into()),
    });
    for step in [1, 4] {
        measure(&device, &queue, &module, Inputs::new(terrain, step));
    }
}
