use super::*;
use crate::clouds::{CLOUD_HEIGHT, Input, Mesh, Rebuild, Target, Uniform};
use bytemuck::Zeroable;

const SIDE: u32 = 64;
const PIXELS: u64 = (4 * SIDE * SIDE) as u64;

/// The game's cloud shader, depth test and blending, and a small picture to draw them in.
struct Scene {
    indices: wgpu::Buffer,
    globals: wgpu::Buffer,
    info: wgpu::Buffer,
    world: wgpu::BindGroup,
    cloud: wgpu::BindGroup,
    pipeline: wgpu::RenderPipeline,
    color: wgpu::Texture,
    target: wgpu::TextureView,
    depth: wgpu::TextureView,
}

enum Stream<'a> {
    Direct(&'a wgpu::Buffer, u32),
    Indirect(&'a crate::clouds::gpu::Draw),
}

impl Scene {
    fn new(device: &wgpu::Device) -> Self {
        Self::with_reference(device, false)
    }

    fn with_reference(device: &wgpu::Device, reference: bool) -> Self {
        let indices = Renderer::quad_indices(device, 1).unwrap();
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
        let mut source = entity_shader();
        if reference {
            // The real factory selects vs_cloud for the instanced cloud layout.
            // Use the unfiltered vertex body for the independently ordered reference.
            let start = source.find("@vertex fn vs_cloud(").expect("cloud vertex");
            let end = start
                + source[start..]
                    .find("@fragment fn fs_cloud")
                    .expect("cloud fragment");
            source.replace_range(
                start..end,
                r#"
@vertex fn vs_cloud(@location(0) quad: u32, @builtin(vertex_index) corner: u32) -> CloudOut {
    let at = cloud_quad(quad, corner);
    return CloudOut(globals.view_proj * vec4(world_warp_point(at.position), 1.0),
        cloud.colors[at.light], length(at.position));
}
"#,
            );
        }
        let module = device.create_shader_module(wgpu::ShaderModuleDescriptor {
            label: None,
            source: wgpu::ShaderSource::Wgsl(source.into()),
        });
        let format = wgpu::TextureFormat::Rgba8Unorm;
        let pipeline = entity_pipeline_factory(
            &reuse::Reuse::default().on(device),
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
        Self {
            indices,
            globals,
            info,
            world,
            cloud,
            pipeline,
            color,
            target,
            depth,
        }
    }

    fn view(
        &self,
        uploads: &mut upload::Uploads,
        encoder: &mut wgpu::CommandEncoder,
        look: Vec3,
        fog_end: f32,
    ) {
        let mut globals = Globals::zeroed();
        globals.view_proj = (Mat4::perspective_infinite_reverse_rh(1.4, 1., 0.05)
            * Mat4::look_to_rh(Vec3::ZERO, look.normalize(), Vec3::Y))
        .to_cols_array_2d();
        globals.fog_ends[1] = fog_end;
        uploads.buffer(encoder, &self.globals, 0, bytemuck::bytes_of(&globals));
    }

    /// Draws `clouds` and copies the picture to `result` at `offset`.
    fn draw(
        &self,
        encoder: &mut wgpu::CommandEncoder,
        clouds: Stream<'_>,
        result: &wgpu::Buffer,
        offset: u64,
    ) {
        self.draw_with_near(encoder, clouds, None, result, offset);
    }

    fn draw_with_near(
        &self,
        encoder: &mut wgpu::CommandEncoder,
        clouds: Stream<'_>,
        near: Option<&crate::clouds::near::Near>,
        result: &wgpu::Buffer,
        offset: u64,
    ) {
        let mut pass = encoder.begin_render_pass(&wgpu::RenderPassDescriptor {
            color_attachments: &[Some(wgpu::RenderPassColorAttachment {
                view: &self.target,
                depth_slice: None,
                resolve_target: None,
                ops: wgpu::Operations {
                    load: wgpu::LoadOp::Clear(wgpu::Color::TRANSPARENT),
                    store: wgpu::StoreOp::Store,
                },
            })],
            depth_stencil_attachment: Some(wgpu::RenderPassDepthStencilAttachment {
                view: &self.depth,
                depth_ops: Some(wgpu::Operations {
                    load: wgpu::LoadOp::Clear(0.0),
                    store: wgpu::StoreOp::Discard,
                }),
                stencil_ops: None,
            }),
            ..Default::default()
        });
        pass.set_pipeline(&self.pipeline);
        pass.set_bind_group(0, &self.world, &[]);
        pass.set_bind_group(1, &self.cloud, &[]);
        pass.set_index_buffer(self.indices.slice(..), wgpu::IndexFormat::Uint32);
        if let Some(near) = near {
            near.draw(&mut pass);
        }
        match clouds {
            Stream::Direct(instances, count) => {
                pass.set_vertex_buffer(0, instances.slice(..));
                pass.draw_indexed(0..6, 0, 0..count);
            }
            Stream::Indirect(draw) => draw.draw(&mut pass),
        }
        drop(pass);
        encoder.copy_texture_to_buffer(
            self.color.as_image_copy(),
            wgpu::TexelCopyBufferInfo {
                buffer: result,
                layout: wgpu::TexelCopyBufferLayout {
                    offset,
                    bytes_per_row: Some(SIDE * 4),
                    rows_per_image: None,
                },
            },
            self.color.size(),
        );
    }
}

/// The instances of vanilla's faces (`face_mask`, which the cloud parity harness checks) for the
/// camera's own cell, over the cells of a mesh whose origin is `offset` from the camera.
fn vanilla_instances(input: &Input<'_>, offset: [f32; 3], radius: i32) -> Vec<u32> {
    reference_instances(input, offset, radius, false)
}

fn reference_instances(
    input: &Input<'_>,
    offset: [f32; 3],
    radius: i32,
    camera_ring: bool,
) -> Vec<u32> {
    let (w, h, filled) = input.texture;
    let camera = [offset[0], offset[2]].map(|o| (-o / 12.).floor() as i32);
    // The camera's drift and place put the origin at these cells of the texture.
    let drift = crate::clouds::drift(input.time, input.partial_tick, *w) * 0.030_000_001;
    let origin = [
        input.camera.x + drift + f64::from(offset[0]),
        input.camera.z + 3.96 + f64::from(offset[2]),
    ]
    .map(|o| (o / 12.).round() as i32);
    let filled = |x: i32, z: i32| {
        let (x, z) = (origin[0] + x, origin[1] + z);
        filled[(z.rem_euclid(*h as i32) * *w as i32 + x.rem_euclid(*w as i32)) as usize]
    };
    let mut out = Vec::new();
    for (rx, rz) in crate::clouds::cells(radius) {
        let (x, z) = if camera_ring {
            (rx + camera[0], rz + camera[1])
        } else {
            (rx, rz)
        };
        if !filled(x, z) {
            continue;
        }
        let empty = [(0, -1), (0, 1), (-1, 0), (1, 0)].map(|(i, j)| !filled(x + i, z + j));
        // The outer faces for the camera's cell; the inward ones, which those hide, where the
        // mesh has them.
        let outer = crate::clouds::face_mask(x - camera[0], z - camera[1], offset[1], empty);
        let inward = crate::clouds::face_mask(x, z, offset[1], empty);
        let mask = if camera_ring {
            outer
        } else {
            outer & 63 | inward & !63
        };
        for (direction, inward) in crate::clouds::faces(mask) {
            let face = match direction {
                _ if inward => 6 + direction,
                0 => 1,
                1 => 0,
                side => side,
            };
            out.push(((x as u32) << 18) | ((z as u32 & 0x3fff) << 4) | u32::from(face));
        }
    }
    out
}

// Opaque, so that only the nearest face shows: the walls a mesh has for other cells of the camera
// must be culled, and none the camera sees may be missing. Outside the layer, for both builders
// and for a mesh standing in for the next.
#[test]
fn clouds_from_outside_the_layer_look_like_vanillas_for_the_cameras_cell() {
    let _gpu = test_gpu::lock();
    let Some((adapter, device, queue)) = test_gpu::optional_device() else {
        return;
    };
    let computes = test_gpu::require_support(
        crate::clouds::gpu::supported(&adapter, &device),
        "cloud compute and indirect drawing",
    );
    let queue = submit::Queue::new(queue, false);
    let mut uploads = upload::Uploads::new(&device);
    let scene = Scene::new(&device);
    let texture = (
        16,
        16,
        (0..256).map(|i| (i * 7 + i / 16 * 3) % 5 < 3).collect(),
    );
    let buffer = |size, usage| {
        device.create_buffer(&wgpu::BufferDescriptor {
            label: None,
            size,
            usage: usage | wgpu::BufferUsages::COPY_DST,
            mapped_at_creation: false,
        })
    };
    let result = buffer(2 * PIXELS, wgpu::BufferUsages::MAP_READ);
    for gpu in [false, true] {
        if gpu && !computes {
            continue;
        }
        let range = if gpu { 64 } else { 4 };
        let input = |x: f64, y, z: f64| Input {
            texture: &texture,
            uv: [0.5; 2],
            camera: glam::DVec3::new(96. + x, y, 96. + z - 3.96),
            height: CLOUD_HEIGHT,
            time: 0,
            partial_tick: 0.,
            range,
            fast: false,
            color: [1.; 4],
        };
        for y in [188.5, 198.5] {
            for (x, z) in [
                (1., 1.),
                (43., 41.),
                (5., 29.),
                (31., 7.),
                (49.5, 17.),
                (29., 49.5),
                (-1.5, 30.),
                (40., -1.5),
            ] {
                let stands_in = [x, z].iter().any(|p| !(0. ..48.).contains(p));
                // The GPU's mesh is always built for the frame's own origin.
                if gpu && stands_in {
                    continue;
                }
                let (mut cpu, mut mesh, mut vertices) = (Rebuild::default(), Mesh::default(), None);
                let mut instances = buffer(4, wgpu::BufferUsages::VERTEX);
                let mut computed = Rebuild::new(&adapter, &device, None);
                let mut encoder = device.create_command_encoder(&Default::default());
                let mut prepare = |input: &Input<'_>| {
                    let target = Target {
                        mesh: &mut mesh,
                        instances: &mut instances,
                        vertices: &mut vertices,
                    };
                    cpu.prepare(target, &device, &queue, input, false).unwrap()
                };
                let camera = input(x, y, z);
                let (count, uniform, draw) = if gpu {
                    let (uniform, draw) = computed
                        .gpu
                        .prepare(&device, &mut encoder, &mut uploads, None, &camera)
                        .expect("GPU build");
                    (0, uniform, Some(draw))
                } else {
                    prepare(&input(1., y, 1.));
                    let (count, uniform) = prepare(&camera);
                    (count, uniform, None)
                };
                let offset = uniform.offset();
                // The origin stayed where the first camera put it.
                assert_eq!([offset[0], offset[2]], [-x as f32, -z as f32]);
                let expected = vanilla_instances(&camera, offset, if gpu { 92 } else { 12 });
                let vanilla = buffer(expected.len() as u64 * 4, wgpu::BufferUsages::VERTEX);
                uploads.buffer(&mut encoder, &vanilla, 0, bytemuck::cast_slice(&expected));
                uploads.buffer(&mut encoder, &scene.info, 0, bytemuck::bytes_of(&uniform));
                uploads.finish(&encoder);
                queue.submit([encoder.finish()]);
                // The mesh drawn is the one from before the next took its place.
                let drawn = instances.clone();
                if stands_in {
                    let mut prepare = |input: &Input<'_>| {
                        let target = Target {
                            mesh: &mut mesh,
                            instances: &mut instances,
                            vertices: &mut vertices,
                        };
                        cpu.prepare(target, &device, &queue, input, false).unwrap()
                    };
                    let deadline = std::time::Instant::now() + std::time::Duration::from_secs(30);
                    while prepare(&camera).1.offset() == offset {
                        assert!(
                            std::time::Instant::now() < deadline,
                            "the next mesh never came"
                        );
                        std::thread::yield_now();
                    }
                }
                for look in [[1., 0.6], [-0.6, 1.], [-1., -0.6], [0.6, -1.]] {
                    let look = Vec3::new(look[0], (193. - y) as f32 * 0.07, look[1]);
                    let mut encoder = device.create_command_encoder(&Default::default());
                    scene.view(&mut uploads, &mut encoder, look, 1e9);
                    let clouds = match &draw {
                        Some(draw) => Stream::Indirect(draw),
                        None => Stream::Direct(&drawn, count),
                    };
                    scene.draw(&mut encoder, clouds, &result, 0);
                    let vanilla = Stream::Direct(&vanilla, expected.len() as u32);
                    scene.draw(&mut encoder, vanilla, &result, PIXELS);
                    uploads.finish(&encoder);
                    queue.submit([encoder.finish()]);
                    result
                        .slice(..)
                        .map_async(wgpu::MapMode::Read, |r| r.unwrap());
                    device.poll(wgpu::PollType::wait_indefinitely()).unwrap();
                    {
                        let data = result.slice(..).get_mapped_range().unwrap();
                        let (ours, vanillas) = data.split_at(PIXELS as usize);
                        assert!(vanillas.iter().any(|&v| v != 0));
                        let off = ours
                            .as_chunks::<4>()
                            .0
                            .iter()
                            .zip(vanillas.as_chunks::<4>().0)
                            .filter(|(a, b)| a != b)
                            .count();
                        assert_eq!(
                            off, 0,
                            "pixels off at {x}, {y}, {z}, look {look}, GPU {gpu}"
                        );
                    }
                    result.unmap();
                }
            }
        }
    }
}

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
    let scene = Scene::new(&device);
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
        let look = Vec3::new(0.35, ((193. - y) as f32 * 0.02).clamp(-0.7, 0.7), -1.);
        scene.view(&mut uploads, &mut encoder, look, (16 * range) as f32);
        uploads.buffer(&mut encoder, &scene.info, 0, bytemuck::bytes_of(&computed));
        let bytes = u64::from(count) * 4;
        let base = 2 * PIXELS + 20;
        let result = device.create_buffer(&wgpu::BufferDescriptor {
            label: None,
            size: base + 2 * bytes,
            usage: wgpu::BufferUsages::MAP_READ | wgpu::BufferUsages::COPY_DST,
            mapped_at_creation: false,
        });
        for indirect in [false, true] {
            let clouds = if indirect {
                Stream::Indirect(&draw)
            } else {
                Stream::Direct(&instances, count)
            };
            scene.draw(&mut encoder, clouds, &result, u64::from(indirect) * PIXELS);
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

/// Draw the real Classic pipeline with translucency, against independently ordered vanilla
/// faces and a vertex entry that does not hide any inward faces.
#[test]
fn translucent_clouds_follow_the_camera_ring_inside_and_near_the_layer() {
    let _gpu = test_gpu::lock();
    let Some((adapter, device, queue)) = test_gpu::optional_device() else {
        return;
    };
    let computes = test_gpu::require_support(
        crate::clouds::gpu::supported(&adapter, &device),
        "cloud compute and indirect drawing",
    );
    let queue = submit::Queue::new(queue, false);
    let mut uploads = upload::Uploads::new(&device);
    let scene = Scene::new(&device);
    let reference_scene = Scene::with_reference(&device, true);
    let random = (
        16,
        16,
        (0..256).map(|i| (i * 7 + i / 16 * 3) % 5 < 3).collect(),
    );
    // Three filled cells ending immediately before the camera's cell, the reported
    // above-layer case in #32783. Also check its reflection below the layer.
    let line = (
        16,
        16,
        (0..256)
            .map(|i| i % 16 == 8 && (8..=10).contains(&(i / 16)))
            .collect(),
    );
    let buffer = |size, usage| {
        device.create_buffer(&wgpu::BufferDescriptor {
            label: None,
            size,
            usage: usage | wgpu::BufferUsages::COPY_DST,
            mapped_at_creation: false,
        })
    };
    let result = buffer(2 * PIXELS, wgpu::BufferUsages::MAP_READ);
    for gpu in [false, true] {
        if gpu && !computes {
            continue;
        }
        let range = if gpu { 64 } else { 4 };
        let height = f64::from(CLOUD_HEIGHT);
        for (texture, x, y, z, line_case) in [
            (&random, 13., height + 2., 13., false),
            (&random, 25., height + 2., 37., false),
            (&random, 37., height + 1., 41., false),
            (&random, 43., height + 3., 25., false),
            (&random, 25., height + 4.01, 37., false),
            (&random, 43., height - 0.01, 25., false),
            (&line, 6., height + 4.1, 42., true),
            (&line, 6., height - 0.1, 42., true),
        ] {
            let input = |x, z| Input {
                texture,
                uv: [0.5; 2],
                camera: glam::DVec3::new(96. + x, y, 96. + z - 3.96),
                height: CLOUD_HEIGHT,
                time: 0,
                partial_tick: 0.,
                range,
                fast: false,
                color: [0.86, 0.72, 0.94, 0.6],
            };
            let camera = input(x, z);
            let mut cpu = Rebuild::default();
            let mut mesh = Mesh::default();
            let mut vertices = None;
            let mut instances = buffer(4, wgpu::BufferUsages::VERTEX);
            let mut computed = Rebuild::new(&adapter, &device, None);
            let mut encoder = device.create_command_encoder(&Default::default());
            let (count, mut uniform, draw) = if gpu {
                let (uniform, draw) = computed
                    .gpu
                    .prepare(&device, &mut encoder, &mut uploads, None, &camera)
                    .expect("GPU build");
                (0, uniform, Some(draw))
            } else {
                let mut prepare = |input: &Input<'_>| {
                    cpu.prepare(
                        Target {
                            mesh: &mut mesh,
                            instances: &mut instances,
                            vertices: &mut vertices,
                        },
                        &device,
                        &queue,
                        input,
                        false,
                    )
                    .unwrap()
                };
                prepare(&input(1., 1.));
                let (count, uniform) = prepare(&camera);
                (count, uniform, None)
            };
            let mut near = crate::clouds::near::Near::default();
            near.prepare(
                &device,
                &mut encoder,
                &mut uploads,
                &camera,
                &mut uniform,
                true,
            )
            .expect("near cloud list");
            let expected = reference_instances(
                &camera,
                uniform.offset(),
                crate::clouds::radius_cells(range) + 6,
                true,
            );
            let vanilla = buffer(expected.len() as u64 * 4, wgpu::BufferUsages::VERTEX);
            uploads.buffer(&mut encoder, &vanilla, 0, bytemuck::cast_slice(&expected));
            for target in [&scene, &reference_scene] {
                uploads.buffer(&mut encoder, &target.info, 0, bytemuck::bytes_of(&uniform));
            }
            uploads.finish(&encoder);
            queue.submit([encoder.finish()]);
            let looks = if !line_case {
                [
                    [1., 0.],
                    [-1., 0.],
                    [0., 1.],
                    [0., -1.],
                    [1., 1.],
                    [1., -1.],
                    [-1., 1.],
                    [-1., -1.],
                ]
                .map(|[x, z]| Vec3::new(x, if y > height + 4. { -0.04 } else { 0.04 }, z))
                .to_vec()
            } else {
                let d = if y > height { -1. } else { 1. };
                vec![
                    Vec3::new(0., d * 0.04, -1.),
                    Vec3::new(0.15, d * 0.05, -1.),
                    Vec3::new(-0.15, d * 0.05, -1.),
                    Vec3::new(0., d * 0.15, -1.),
                ]
            };
            for look in looks {
                let mut encoder = device.create_command_encoder(&Default::default());
                for target in [&scene, &reference_scene] {
                    target.view(&mut uploads, &mut encoder, look, (16 * range) as f32);
                }
                let actual = match &draw {
                    Some(draw) => Stream::Indirect(draw),
                    None => Stream::Direct(&instances, count),
                };
                scene.draw_with_near(&mut encoder, actual, Some(&near), &result, 0);
                reference_scene.draw(
                    &mut encoder,
                    Stream::Direct(&vanilla, expected.len() as u32),
                    &result,
                    PIXELS,
                );
                uploads.finish(&encoder);
                queue.submit([encoder.finish()]);
                result
                    .slice(..)
                    .map_async(wgpu::MapMode::Read, |r| r.unwrap());
                device.poll(wgpu::PollType::wait_indefinitely()).unwrap();
                {
                    let data = result.slice(..).get_mapped_range().unwrap();
                    let (actual, vanilla) = data.split_at(PIXELS as usize);
                    let (actual, actual_tail) = actual.as_chunks::<4>();
                    let (vanilla, vanilla_tail) = vanilla.as_chunks::<4>();
                    assert!(actual_tail.is_empty() && vanilla_tail.is_empty());
                    assert!(vanilla.iter().any(|p| p[3] != 0));
                    let differing = actual.iter().zip(vanilla).filter(|(a, b)| a != b).count();
                    assert_eq!(
                        differing, 0,
                        "camera ({x},{y},{z}), look {look}, compute {gpu}"
                    );
                }
                result.unmap();
            }
        }
    }
}
