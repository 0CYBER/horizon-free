use super::*;
use crate::clouds::{CLOUD_HEIGHT, Input, Mesh, Rebuild, Target, Uniform};
use bytemuck::Zeroable;

// Draw the exact two streams with the game's shader, depth test and blending. Read back the
// indirect arguments and instances too: a camera only sees a fraction of the disc.
#[test]
fn indirect_clouds_match_submitted_rings_and_pixels() {
    let _gpu = test_gpu::lock();
    let Some((adapter, device, queue)) = test_gpu::optional_device() else {
        return;
    };
    if !test_gpu::require_support(
        crate::clouds::gpu::supported(&adapter, &device),
        "cloud compute and indirect drawing",
    ) {
        return;
    }
    let queue = submit::Queue::new(queue, false);
    let mut uploads = upload::Uploads::new(&device);
    let mut cpu = Rebuild::default();
    let mut mesh = Mesh::default();
    let mut vertices = None;
    let mut instances = device.create_buffer(&wgpu::BufferDescriptor {
        label: None,
        size: 4,
        usage: wgpu::BufferUsages::VERTEX,
        mapped_at_creation: false,
    });
    let mut computed_mesh = Rebuild::new(&adapter, &device, None);
    let indices = Renderer::quad_indices(&device, 1).unwrap();
    let uniform = |size| {
        device.create_buffer(&wgpu::BufferDescriptor {
            label: None,
            size,
            usage: wgpu::BufferUsages::UNIFORM | wgpu::BufferUsages::COPY_DST,
            mapped_at_creation: false,
        })
    };
    let globals = uniform(size_of::<Globals>() as u64);
    let info = uniform(size_of::<Uniform>() as u64);
    let bindings = device.create_bind_group_layout(&wgpu::BindGroupLayoutDescriptor {
        label: None,
        entries: &[wgpu::BindGroupLayoutEntry {
            binding: 0,
            visibility: wgpu::ShaderStages::VERTEX_FRAGMENT,
            ty: wgpu::BindingType::Buffer {
                ty: wgpu::BufferBindingType::Uniform,
                has_dynamic_offset: false,
                min_binding_size: None,
            },
            count: None,
        }],
    });
    let [world, cloud] = [&globals, &info].map(|buffer| {
        device.create_bind_group(&wgpu::BindGroupDescriptor {
            label: None,
            layout: &bindings,
            entries: &[wgpu::BindGroupEntry {
                binding: 0,
                resource: buffer.as_entire_binding(),
            }],
        })
    });
    let layout = device.create_pipeline_layout(&wgpu::PipelineLayoutDescriptor {
        bind_group_layouts: &[Some(&bindings), Some(&bindings)],
        ..Default::default()
    });
    let module = device.create_shader_module(wgpu::ShaderModuleDescriptor {
        label: None,
        source: wgpu::ShaderSource::Wgsl(entity_shader().into()),
    });
    let format = wgpu::TextureFormat::Rgba8Unorm;
    let pipeline = entity_pipeline_factory(
        &reuse::Reuse::default().on(&device),
        &layout,
        &layout,
        &module,
        &[],
        format,
        false,
    )(EntityPipelineOptions {
        label: "Clouds",
        cull_mode: Some(wgpu::Face::Back),
        depth_write: true,
        compare: wgpu::CompareFunction::GreaterEqual,
        bias: Default::default(),
        blend: wgpu::BlendState::ALPHA_BLENDING,
        clouds: true,
        vertex: "vs_cloud",
        fragment: "fs_cloud",
        write_mask: wgpu::ColorWrites::ALL,
    });
    const SIDE: u32 = 64;
    const PIXELS: u64 = (4 * SIDE * SIDE) as u64;
    let texture = |format| {
        device.create_texture(&wgpu::TextureDescriptor {
            label: None,
            size: wgpu::Extent3d {
                width: SIDE,
                height: SIDE,
                depth_or_array_layers: 1,
            },
            mip_level_count: 1,
            sample_count: 1,
            dimension: wgpu::TextureDimension::D2,
            format,
            usage: wgpu::TextureUsages::RENDER_ATTACHMENT | wgpu::TextureUsages::COPY_SRC,
            view_formats: &[],
            texture_binding_view_dimension: None,
        })
    };
    let color = texture(format);
    let target = color.create_view(&Default::default());
    let depth = texture(wgpu::TextureFormat::Depth32Float).create_view(&Default::default());
    let odd = (7, 5, (0..35).map(|i| (i * 13) % 17 < 9).collect());
    let full = (8, 8, vec![true; 64]);
    let checker = (2, 2, vec![true, false, false, true]);
    let empty = (7, 5, vec![false; 35]);
    for (mask, x, y, fast, range) in [
        (&odd, -17., 155., false, 128),
        (&odd, -17., 194., false, 128),
        (&odd, -5., 194., false, 128),
        (&odd, -4., 194., false, 128),
        (&odd, 122., 219., false, 64),
        (&odd, 122., 219., true, 64),
        (&checker, 47., f64::from(CLOUD_HEIGHT), false, 127),
        (&full, 23., 194., false, 128),
        (&odd, 23., 194., false, 128),
        (&empty, 23., 194., false, 128),
    ] {
        let input = Input {
            texture: mask,
            uv: [0.5; 2],
            camera: glam::DVec3::new(x, y, -16.25),
            height: CLOUD_HEIGHT,
            time: 23,
            partial_tick: 0.25,
            range,
            fast,
            color: [0.86, 0.72, 0.94, 0.65],
        };
        cpu.forget();
        let (count, direct) = cpu
            .prepare(
                Target {
                    mesh: &mut mesh,
                    instances: &mut instances,
                    vertices: &mut vertices,
                },
                &device,
                &queue,
                &input,
                false,
            )
            .unwrap();
        if y == 155. {
            // The first encoder (including the mask upload) was abandoned. Retrying
            // that very key must still draw the populated disc.
            let mut lost = device.create_command_encoder(&Default::default());
            computed_mesh
                .gpu
                .prepare(&device, &mut lost, &mut uploads, None, &input)
                .unwrap();
            uploads.finish(&lost);
            drop(lost);
            computed_mesh.forget();
        }
        let mut encoder = device.create_command_encoder(&Default::default());
        let (computed, draw) = computed_mesh
            .gpu
            .prepare(&device, &mut encoder, &mut uploads, None, &input)
            .expect("GPU build");
        assert_eq!(bytemuck::bytes_of(&direct), bytemuck::bytes_of(&computed));
        let mut scene = Globals::zeroed();
        let look = Vec3::new(0.35, ((193. - y) as f32 * 0.02).clamp(-0.7, 0.7), -1.);
        scene.view_proj = (Mat4::perspective_infinite_reverse_rh(1.4, 1., 0.05)
            * Mat4::look_to_rh(Vec3::ZERO, look.normalize(), Vec3::Y))
        .to_cols_array_2d();
        scene.fog_ends[1] = (16 * range) as f32;
        uploads.buffer(&mut encoder, &globals, 0, bytemuck::bytes_of(&scene));
        uploads.buffer(&mut encoder, &info, 0, bytemuck::bytes_of(&computed));
        let bytes = u64::from(count) * 4;
        let base = 2 * PIXELS + 20;
        let result = device.create_buffer(&wgpu::BufferDescriptor {
            label: None,
            size: base + 2 * bytes,
            usage: wgpu::BufferUsages::MAP_READ | wgpu::BufferUsages::COPY_DST,
            mapped_at_creation: false,
        });
        for indirect in [false, true] {
            let mut pass = encoder.begin_render_pass(&wgpu::RenderPassDescriptor {
                color_attachments: &[Some(wgpu::RenderPassColorAttachment {
                    view: &target,
                    depth_slice: None,
                    resolve_target: None,
                    ops: wgpu::Operations {
                        load: wgpu::LoadOp::Clear(wgpu::Color::TRANSPARENT),
                        store: wgpu::StoreOp::Store,
                    },
                })],
                depth_stencil_attachment: Some(wgpu::RenderPassDepthStencilAttachment {
                    view: &depth,
                    depth_ops: Some(wgpu::Operations {
                        load: wgpu::LoadOp::Clear(0.0),
                        store: wgpu::StoreOp::Discard,
                    }),
                    stencil_ops: None,
                }),
                ..Default::default()
            });
            pass.set_pipeline(&pipeline);
            pass.set_bind_group(0, &world, &[]);
            pass.set_bind_group(1, &cloud, &[]);
            pass.set_index_buffer(indices.slice(..), wgpu::IndexFormat::Uint32);
            if indirect {
                draw.draw(&mut pass);
            } else {
                pass.set_vertex_buffer(0, instances.slice(..));
                pass.draw_indexed(0..6, 0, 0..count);
            }
            drop(pass);
            encoder.copy_texture_to_buffer(
                color.as_image_copy(),
                wgpu::TexelCopyBufferInfo {
                    buffer: &result,
                    layout: wgpu::TexelCopyBufferLayout {
                        offset: u64::from(indirect) * PIXELS,
                        bytes_per_row: Some(SIDE * 4),
                        rows_per_image: None,
                    },
                },
                color.size(),
            );
        }
        encoder.copy_buffer_to_buffer(&draw.command, 0, &result, 2 * PIXELS, 20);
        if count > 0 {
            encoder.copy_buffer_to_buffer(&instances, 0, &result, base, bytes);
            encoder.copy_buffer_to_buffer(&draw.instances, 0, &result, base + bytes, bytes);
        }
        uploads.finish(&encoder);
        queue.submit([encoder.finish()]);
        result
            .slice(..)
            .map_async(wgpu::MapMode::Read, |r| r.unwrap());
        device.poll(wgpu::PollType::wait_indefinitely()).unwrap();
        let data = result.slice(..).get_mapped_range().unwrap();
        let (pixels, rest) = data.split_at(2 * PIXELS as usize);
        let (args, streams) = rest.split_at(20);
        assert_eq!(bytemuck::cast_slice::<u8, u32>(args), &[6, count, 0, 0, 0]);
        let (expected, actual) = streams.split_at(bytes as usize);
        let mismatch = expected
            .iter()
            .zip(actual)
            .position(|(a, b)| a != b)
            .map(|byte| byte / 4);
        assert_eq!(mismatch, None, "instance differs at {x},{y}, fast={fast}");
        let (expected, actual) = pixels.split_at(PIXELS as usize);
        assert_eq!(expected.iter().any(|&v| v != 0), count != 0);
        assert!(expected == actual, "pixels differ at {x},{y}, fast={fast}");
    }
}
