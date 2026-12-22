//! Step 6 of #16011 item 4: the compute and `[[before_world]]` passes of a `[ray_tracing]` pack
//! trace the scene, as do the post passes of one that keeps resources. Each pack runs through
//! the renderer's own calls (`NativePack::new`, `install`, `write`, `before_world`, the chain)
//! against a scene of one opaque quad 4 blocks ahead of the camera, on a device with ray
//! queries (skipped without one: on DirectX 12 that needs `WGPU_DX12_COMPILER=dxc`).
use super::super::super::native_pack::NativePack;
use super::super::trace::Traced;
use super::install;
use horizon_shader_api::{MANIFEST, Pack, check};

const HEAD: &str = "schema = 1\nid = \"p\"\nname = \"P\"\nversion = \"1\"\napi = \"0.2\"\n";
const IDENTITY: &str = "fn tonemap(input: TonemapInput) -> vec3<f32> { return input.color; }\n";

/// A device with ray queries, as the game opens one for a `[ray_tracing]` pack.
pub(super) fn ray_device() -> Option<(wgpu::Instance, wgpu::Device, wgpu::Queue)> {
    ray_device_with_storage_limit(u32::MAX)
}

fn ray_device_with_storage_limit(
    storage_buffers: u32,
) -> Option<(wgpu::Instance, wgpu::Device, wgpu::Queue)> {
    let (instance, adapter) = crate::gfx::test_gpu::instance_and_adapter()?;
    let features = adapter.features() & wgpu::Features::EXPERIMENTAL_RAY_QUERY;
    let backend = adapter.get_info().backend;
    if features.is_empty() {
        crate::gfx::test_gpu::skip_or_fail(format_args!("no ray queries on {backend:?}"));
        return None;
    }
    let mut limits = adapter.limits();
    // wgpu takes the maximum of these three limits when opening the device.
    let budget = limits
        .max_storage_buffers_per_shader_stage
        .min(storage_buffers);
    limits.max_storage_buffers_per_shader_stage = budget;
    limits.max_storage_buffers_in_vertex_stage =
        limits.max_storage_buffers_in_vertex_stage.min(budget);
    limits.max_storage_buffers_in_fragment_stage =
        limits.max_storage_buffers_in_fragment_stage.min(budget);
    let desc = wgpu::DeviceDescriptor {
        required_features: features,
        required_limits: limits,
        experimental_features: horizon_hdr::experimental_features(),
        ..Default::default()
    };
    let (device, queue) = crate::gfx::test_gpu::request_device(&adapter, &desc)?;
    assert_eq!(device.limits().max_storage_buffers_per_shader_stage, budget);
    eprintln!("tracing on {backend:?}");
    Some((instance, device, queue))
}

/// A scene: one quad of solid terrain, 16 blocks square at `z` in front of the camera, its
/// layer marked as over opaque texels (bit 15) so a ray stops on it without reading a sprite,
/// with its own `generation`.
pub(super) struct Scene {
    generation: u64,
    tlas: wgpu::Tlas,
    store: wgpu::Buffer,
    _blas: wgpu::Blas,
    pub(super) sprites: Vec<wgpu::TextureView>,
}

impl Scene {
    pub(super) fn new(device: &wgpu::Device, queue: &wgpu::Queue, z: f32, generation: u64) -> Self {
        use crate::gfx::rt::query::{blas_input, quad_indices};
        let corners = [
            [-8.0, -8.0, z],
            [8.0, -8.0, z],
            [8.0, 8.0, z],
            [-8.0, 8.0, z],
        ];
        // `TerrainVertex`: the position, the uv, the layer and the light, the colour.
        // The colour's alpha carries light level 12 and HDR class 1.
        let words: Vec<u32> = (corners.iter())
            .flat_map(|p| {
                [
                    p[0].to_bits(),
                    p[1].to_bits(),
                    p[2].to_bits(),
                    0,
                    0x8000,
                    0x3eff_ffff,
                ]
            })
            .collect();
        let store = wgpu::util::DeviceExt::create_buffer_init(
            device,
            &wgpu::util::BufferInitDescriptor {
                label: Some("Test scene store"),
                contents: bytemuck::cast_slice(&words),
                usage: wgpu::BufferUsages::STORAGE | blas_input(device),
            },
        );
        let indices = quad_indices(device, 1).expect("quad indices");
        let size = wgpu::BlasTriangleGeometrySizeDescriptor {
            vertex_format: wgpu::VertexFormat::Float32x3,
            vertex_count: 4,
            index_format: Some(wgpu::IndexFormat::Uint32),
            index_count: Some(6),
            flags: wgpu::AccelerationStructureGeometryFlags::empty(),
        };
        let blas = device.create_blas(
            &wgpu::CreateBlasDescriptor {
                label: None,
                flags: wgpu::AccelerationStructureFlags::PREFER_FAST_TRACE,
                update_mode: wgpu::AccelerationStructureUpdateMode::Build,
            },
            wgpu::BlasGeometrySizeDescriptors::Triangles {
                descriptors: vec![size.clone()],
            },
        );
        let mut tlas = device.create_tlas(&wgpu::CreateTlasDescriptor {
            label: None,
            max_instances: 1,
            flags: wgpu::AccelerationStructureFlags::PREFER_FAST_TRACE,
            update_mode: wgpu::AccelerationStructureUpdateMode::Build,
        });
        let identity = [1.0, 0.0, 0.0, 0.0, 0.0, 1.0, 0.0, 0.0, 0.0, 0.0, 1.0, 0.0];
        tlas[0] = Some(wgpu::TlasInstance::new(
            &blas,
            identity,
            0,
            1,
            0,
            wgpu::AccelerationStructureInstanceFlags::empty(),
        ));
        let mut encoder = device.create_command_encoder(&Default::default());
        let entry = wgpu::BlasBuildEntry {
            blas: &blas,
            geometry: wgpu::BlasGeometries::TriangleGeometries(vec![wgpu::BlasTriangleGeometry {
                size: &size,
                vertex_buffer: &store,
                first_vertex: 0,
                vertex_stride: 24,
                index_buffer: Some(&indices),
                first_index: Some(0),
                transform_buffer: None,
                transform_buffer_offset: None,
            }]),
        };
        encoder.build_acceleration_structures(std::iter::once(&entry), std::iter::once(&tlas));
        queue.submit([encoder.finish()]);
        let sprite = || {
            device
                .create_texture(&wgpu::TextureDescriptor {
                    label: None,
                    size: wgpu::Extent3d {
                        width: 1,
                        height: 1,
                        depth_or_array_layers: 1,
                    },
                    mip_level_count: 1,
                    sample_count: 1,
                    dimension: wgpu::TextureDimension::D2,
                    format: wgpu::TextureFormat::Rgba8Unorm,
                    usage: wgpu::TextureUsages::TEXTURE_BINDING,
                    view_formats: &[],
                    texture_binding_view_dimension: None,
                })
                .create_view(&wgpu::TextureViewDescriptor {
                    dimension: Some(wgpu::TextureViewDimension::D2Array),
                    ..Default::default()
                })
        };
        Self {
            generation,
            tlas,
            store,
            _blas: blas,
            sprites: (0..8).map(|_| sprite()).collect(),
        }
    }

    /// The scene as a frame traces it, the camera at the scene's origin.
    pub(super) fn traced(&self) -> Traced<'_> {
        Traced {
            tlas: &self.tlas,
            solid_instances: 1,
            store: &self.store,
            looks: None,
            translucent_instances: 1,
            entities: None,
            generation: self.generation,
            camera: [0.0; 3],
            nether: false,
            distance: 64.0,
        }
    }
}

/// A pack of `manifest` (with the identity tone curve) and `files`, built by `NativePack::new`
/// against `scene`'s sprites and installed.
pub(super) fn pack(
    device: &wgpu::Device,
    queue: &wgpu::Queue,
    scene: &Scene,
    manifest: &str,
    files: &[(&str, &str)],
) -> NativePack {
    pack_with(device, queue, scene, manifest, files, Default::default())
}

/// `pack` with the light sources `sources` (`ray_lights::source`).
fn pack_with(
    device: &wgpu::Device,
    queue: &wgpu::Queue,
    scene: &Scene,
    manifest: &str,
    files: &[(&str, &str)],
    sources: crate::gfx::ray_lights::Sources,
) -> NativePack {
    let manifest = format!("{HEAD}{manifest}[tonemap]\nfile = \"t.wgsl\"\n");
    let mut all: std::collections::BTreeMap<String, Vec<u8>> = (files.iter())
        .chain(&[("t.wgsl", IDENTITY)])
        .map(|(n, t)| ((*n).to_owned(), t.as_bytes().to_vec()))
        .collect();
    all.insert(MANIFEST.into(), manifest.into_bytes());
    let report = check(&Pack::from_files(all).unwrap()).unwrap();
    let (globals, empty) = crate::gfx::native_pack::tests::terrain_layouts(device);
    let terrain = crate::gfx::native_material::TerrainShape {
        sprite_views: &scene.sprites,
        ..crate::gfx::native_pack::tests::terrain_shape(&globals, &empty)
    };
    let constants: Vec<_> = report
        .manifest
        .options
        .iter()
        .map(|o| (o.id.clone(), o.kind.default_constant()))
        .collect();
    let (mut pack, _) = NativePack::new(
        device,
        queue,
        &terrain,
        report,
        &constants,
        (Default::default(), sources),
    )
    .unwrap();
    install(device, Some(&mut pack.post), None, [1, 1]).unwrap();
    pack
}

/// The renderer's world (colour and depth) and screen, 4×4, kept across frames as the
/// renderer keeps them: the chain's groups hold the world's views.
pub(super) struct World {
    pub(super) color: wgpu::TextureView,
    pub(super) depth: wgpu::TextureView,
    pub(super) screen: wgpu::Texture,
}

impl World {
    pub(super) fn new(device: &wgpu::Device) -> Self {
        let target = |format, usage| {
            device.create_texture(&wgpu::TextureDescriptor {
                label: None,
                size: wgpu::Extent3d {
                    width: 4,
                    height: 4,
                    depth_or_array_layers: 1,
                },
                mip_level_count: 1,
                sample_count: 1,
                dimension: wgpu::TextureDimension::D2,
                format,
                usage,
                view_formats: &[],
                texture_binding_view_dimension: None,
            })
        };
        use wgpu::TextureUsages as T;
        let usage = T::RENDER_ATTACHMENT | T::TEXTURE_BINDING;
        let view = |t: wgpu::Texture| t.create_view(&Default::default());
        Self {
            color: view(target(wgpu::TextureFormat::Rgba8Unorm, usage)),
            depth: view(target(wgpu::TextureFormat::Depth32Float, usage)),
            screen: target(
                wgpu::TextureFormat::Rgba8Unorm,
                T::RENDER_ATTACHMENT | T::COPY_SRC,
            ),
        }
    }
}

/// Frame `n` of `pack` as the renderer draws it, with `scene` or without: its inputs, its
/// `[[before_world]]` passes, then its chain over `world` onto its screen; the screen's first
/// pixel.
fn frame(
    (device, queue, world): (&wgpu::Device, &wgpu::Queue, &World),
    pack: &mut NativePack,
    n: u32,
    scene: Option<&Traced<'_>>,
) -> [u8; 4] {
    let hud = crate::hud::HudBatch::scratch([4, 4]);
    let mut inputs = crate::gfx::pack_uniforms::initial_history_tests::frame(&hud);
    inputs.pack.frame_timing = Some(crate::gfx::pack_uniforms::FrameTiming::nth(n, 50.0));
    pack.write(
        queue,
        &inputs,
        [4, 4],
        crate::gfx::output::DisplayValues::SDR,
        scene,
    );
    let mut encoder = device.create_command_encoder(&Default::default());
    pack.before_world(device, &mut encoder, scene);
    pack.bind_terrain(device, scene);
    let screen = &world.screen;
    let view = screen.create_view(&Default::default());
    let world = (
        &world.color,
        &world.depth,
        &pack.frame.surface_view,
        &pack.frame.albedo_view,
        &pack.frame.translucent_surface_view,
    );
    pack.post
        .run(device, &mut encoder, world, &view, [4, 4], None, scene);
    let buffer = crate::gfx::copy_frame(device, &mut encoder, screen, [4, 4]);
    queue.submit([encoder.finish()]);
    (buffer.slice(..)).map_async(wgpu::MapMode::Read, |r| r.unwrap());
    device.poll(wgpu::PollType::wait_indefinitely()).unwrap();
    let pixel = buffer.slice(..).get_mapped_range().unwrap()[..4].try_into();
    pixel.unwrap()
}

/// `want` as the screen shows it (`horizon_encode`), within 1 of `got`.
fn shows(got: [u8; 4], want: [f32; 3]) -> bool {
    let shown = want.map(|v| (v.powf(1.0 / 2.2) * 255.0).round() as u8);
    got.iter().zip(shown).all(|(g, w)| g.abs_diff(w) <= 1)
}

/// The kept buffer `hit` of a pack that traces into it, and the last pass that shows it: red
/// the hit distance / 8 (0.5 for the quad, 0.25 on a miss), green `frame.has_ray_tracing`.
const HIT: &str = "[ray_tracing]\n[[resource]]\nname = \"hit\"\nbuffer = 16\nelement = \"f32\"\nkeep = \"view\"\n";
const SHOW: &str = "fn post(input: PostInput) -> vec4<f32> {\n    \
                    let d = hit[0];\n    \
                    return vec4<f32>(select(0.25, d / 8.0, d >= 0.0), f32(frame.has_ray_tracing), 0.0, 1.0);\n}\n";
/// `SHOW`'s colour for a hit at distance `d`, or a miss: red d / 8 or 0.25, green
/// `has_ray_tracing`.
fn hit_shown(d: Option<f32>) -> [f32; 3] {
    match d {
        Some(d) => [d / 8.0, 1.0, 0.0],
        None => [0.25, 0.0, 0.0],
    }
}

/// A compute file that traces straight ahead and keeps the hit's distance.
const TRACES: &str = "fn compute(input: ComputeInput) {\n    \
                      hit[0] = trace(vec3<f32>(0.0), vec3<f32>(0.0, 0.0, 1.0), 64.0).distance;\n}\n";

/// A pack's frames with the scene, twice, then with another (a TLAS regrown: the quad at
/// z = 6, a new generation), then without one (the stub: every ray misses), twice, with no
/// validation error. `shown(d)`: the colour for a hit at distance `d`, none for a miss.
fn traces(manifest: &str, files: &[(&str, &str)], shown: impl Fn(Option<f32>) -> [f32; 3]) {
    let Some((_, device, queue)) = ray_device() else {
        return;
    };
    let (first, second) = (
        Scene::new(&device, &queue, 4.0, 1),
        Scene::new(&device, &queue, 6.0, 2),
    );
    let world = World::new(&device);
    let scope = device.push_error_scope(wgpu::ErrorFilter::Validation);
    let mut pack = pack(&device, &queue, &first, manifest, files);
    let (near, far) = (first.traced(), second.traced());
    for (n, (scene, want)) in [
        (Some(&near), shown(Some(4.0))),
        (Some(&near), shown(Some(4.0))),
        (Some(&far), shown(Some(6.0))),
        (None, shown(None)),
        (None, shown(None)),
    ]
    .into_iter()
    .enumerate()
    {
        let got = frame((&device, &queue, &world), &mut pack, n as u32 + 1, scene);
        assert!(shows(got, want), "frame {n}: {got:?}, {want:?} expected");
    }
    let error = pollster::block_on(scope.pop());
    assert!(error.is_none(), "{error:?}");
}

#[test]
fn a_disabled_raster_pass_leaves_the_active_traced_module_in_order() {
    let manifest = "[ray_tracing]\n\
                    [[options]]\nid = \"extra\"\nname = \"Extra\"\ntype = \"bool\"\ndefault = false\n\
                    [[resource]]\nname = \"unused_data\"\nbuffer = 16\nelement = \"f32\"\nkeep = \"view\"\noption = \"extra\"\n\
                    [[resource]]\nname = \"active_data\"\nbuffer = 16\nelement = \"f32\"\nkeep = \"view\"\n\
                    [[post]]\nfile = \"extra.wgsl\"\noption = \"extra\"\nreads = [\"unused_data\"]\n\
                    [[post]]\nfile = \"last.wgsl\"\nreads = [\"active_data\"]\n";
    let extra = "fn post(input: PostInput) -> vec4<f32> {
        return vec4<f32>(unused_data[0], 0.0, 1.0, 1.0);
    }";
    let last = "fn post(input: PostInput) -> vec4<f32> {
        let d = trace(vec3<f32>(0.0), vec3<f32>(0.0, 0.0, 1.0), 8.0).distance;
        return vec4<f32>(select(0.25, d / 8.0, d >= 0.0) + active_data[0],
                         f32(frame.has_ray_tracing), 0.0, 1.0);
    }";
    traces(
        manifest,
        &[("extra.wgsl", extra), ("last.wgsl", last)],
        hit_shown,
    );
}

/// A compute `[[post]]` pass traces the scene and writes the hit's distance into a kept buffer
/// a later pass shows; without the scene its stub writes the miss. Run with
/// `WGPU_BACKEND=vulkan` and `WGPU_BACKEND=dx12 WGPU_DX12_COMPILER=dxc`.
#[test]
fn a_compute_pass_traces_the_scene_into_a_kept_buffer() {
    let manifest = format!(
        "{HIT}[[post]]\nfile = \"c.wgsl\"\ncompute = true\ndispatch = [1, 1, 1]\n\
         workgroup = [1, 1, 1]\nwrites = [\"hit\"]\n[[post]]\nfile = \"l.wgsl\"\nreads = [\"hit\"]\n"
    );
    let files = [("c.wgsl", TRACES), ("l.wgsl", SHOW)];
    traces(&manifest, &files, hit_shown);
}

/// The same from a `[[before_world]]` pass, which traces this frame's scene before the world
/// draws. Run with `WGPU_BACKEND=vulkan` and `WGPU_BACKEND=dx12 WGPU_DX12_COMPILER=dxc`.
#[test]
fn a_before_world_pass_traces_the_scene_into_a_kept_buffer() {
    let manifest = format!(
        "{HIT}[[before_world]]\nfile = \"w.wgsl\"\ndispatch = [1, 1, 1]\nworkgroup = [1, 1, 1]\n\
         writes = [\"hit\"]\n[[post]]\nfile = \"l.wgsl\"\nreads = [\"hit\"]\n"
    );
    let files = [("w.wgsl", TRACES), ("l.wgsl", SHOW)];
    traces(&manifest, &files, hit_shown);
}

/// A post pass of a pack that keeps resources reads its kept texture's `_previous` and traces
/// in one shader: red counts the frames by a quarter, green the hit's distance / 8 (0 on a
/// miss). Run with `WGPU_BACKEND=vulkan` and `WGPU_BACKEND=dx12 WGPU_DX12_COMPILER=dxc`.
#[test]
fn a_kept_post_pass_reads_its_previous_and_traces() {
    let manifest = "[ray_tracing]\n[[resource]]\nname = \"img\"\nformat = \"rgba16float\"\nscale = 1.0\n\
                    keep = \"view\"\n[[post]]\nfile = \"a.wgsl\"\noutput = \"img\"\n\
                    reads = [\"img_previous\"]\n[[post]]\nfile = \"l.wgsl\"\nreads = [\"img\"]\n";
    let a = "fn post(input: PostInput) -> vec4<f32> {\n    \
             let last = textureLoad(img_previous, vec2<i32>(input.pixel), 0).r;\n    \
             let d = trace(vec3<f32>(0.0), vec3<f32>(0.0, 0.0, 1.0), 64.0).distance;\n    \
             return vec4<f32>(last + 0.25, max(d, 0.0) / 8.0, 0.0, 1.0);\n}\n";
    let l = "fn post(input: PostInput) -> vec4<f32> {\n    \
             return vec4<f32>(textureLoad(img, vec2<i32>(input.pixel), 0).rgb, 1.0);\n}\n";
    let Some((_, device, queue)) = ray_device() else {
        return;
    };
    let scene = Scene::new(&device, &queue, 4.0, 1);
    let world = World::new(&device);
    let scope = device.push_error_scope(wgpu::ErrorFilter::Validation);
    let mut pack = pack(
        &device,
        &queue,
        &scene,
        manifest,
        &[("a.wgsl", a), ("l.wgsl", l)],
    );
    let traced = scene.traced();
    let frames = [
        (Some(&traced), [0.25, 0.5, 0.0]),
        (Some(&traced), [0.5, 0.5, 0.0]),
        (None, [0.75, 0.0, 0.0]),
    ];
    for (n, (scene, want)) in frames.into_iter().enumerate() {
        let got = frame((&device, &queue, &world), &mut pack, n as u32 + 1, scene);
        assert!(shows(got, want), "frame {n}: {got:?}, {want:?} expected");
    }
    let error = pollster::block_on(scope.pop());
    assert!(error.is_none(), "{error:?}");
}

/// What a pack makes, counted with `Instance::generate_report`, built and then over five
/// frames: three with a scene, two with another (a TLAS regrown). A `[ray_tracing]` pack without
/// kept resources makes what it made before them: the frame's layout, the chain's and the one
/// with the scene; its passes' pipelines twice, the decode's and the tonemap's; its groups (a
/// pass's and the tonemap's) on the first frame, and again for the other scene. One that keeps resources and traces from a
/// `[[before_world]]` pass and a compute pass makes a layout a pass, each again with the scene,
/// and its groups for both parities once, then once for the other scene. Nothing else, ever.
#[test]
fn a_traced_pack_makes_its_layouts_and_groups_once() {
    let Some((_instance, device, queue)) = ray_device() else {
        return;
    };
    let scene = Scene::new(&device, &queue, 4.0, 1);
    let other = Scene::new(&device, &queue, 6.0, 2);
    let (traced, regrown) = (scene.traced(), other.traced());
    let world = World::new(&device);
    let count = || {
        device.as_core()?;
        let hal = device.get_internal_counters().hal;
        let counts = [
            &hal.bind_group_layouts,
            &hal.bind_groups,
            &hal.render_pipelines,
            &hal.compute_pipelines,
        ];
        Some(counts.map(|c| c.read() as usize))
    };
    // The counts are of live objects: every frame's groups are held to the end, so a group
    // remade counts as made rather than netting to nothing.
    let mut held = Vec::new();
    let mut made = |manifest: &str, files: &[(&str, &str)]| {
        let mut counts = vec![count()?];
        let mut pack = pack(&device, &queue, &scene, manifest, files);
        counts.push(count()?);
        let frames = [&traced, &traced, &traced, &regrown, &regrown];
        for (n, scene) in frames.into_iter().enumerate() {
            frame(
                (&device, &queue, &world),
                &mut pack,
                n as u32 + 1,
                Some(scene),
            );
            let chain = pack.post.groups.iter().flat_map(|(_, g)| g.iter().cloned());
            let worlds = pack.post.kept.iter().flat_map(|k| k.worlds.iter().cloned());
            held.extend(chain.chain(worlds));
            counts.push(count()?);
        }
        let delta = |(a, b): (&[usize; 4], &[usize; 4])| [0, 1, 2, 3].map(|i| b[i] - a[i]);
        Some(
            counts
                .iter()
                .zip(&counts[1..])
                .map(delta)
                .collect::<Vec<_>>(),
        )
    };
    let post = "fn post(input: PostInput) -> vec4<f32> {\n    \
                return vec4<f32>(trace(vec3<f32>(0.0), vec3<f32>(0.0, 0.0, 1.0), 8.0).distance);\n}\n";
    let plain = "[ray_tracing]\n[[post]]\nfile = \"a.wgsl\"\n[[post]]\nfile = \"b.wgsl\"\n";
    // Without a report (a backend outside wgpu-core) there is nothing to count.
    let Some(plain) = made(plain, &[("a.wgsl", post), ("b.wgsl", post)]) else {
        crate::gfx::test_gpu::skip_or_fail("backend provides no instance report");
        return;
    };
    eprintln!("traced chain: {plain:?}");
    let manifest = format!(
        "{HIT}[[before_world]]\nfile = \"w.wgsl\"\ndispatch = [1, 1, 1]\nworkgroup = [1, 1, 1]\n\
         writes = [\"hit\"]\n[[post]]\nfile = \"c.wgsl\"\ncompute = true\ndispatch = [1, 1, 1]\n\
         workgroup = [1, 1, 1]\nwrites = [\"hit\"]\n[[post]]\nfile = \"l.wgsl\"\nreads = [\"hit\"]\n"
    );
    let files = [("w.wgsl", TRACES), ("c.wgsl", TRACES), ("l.wgsl", SHOW)];
    let kept = made(&manifest, &files).unwrap();
    assert_eq!(
        plain,
        [
            [3, 1, 6, 0],
            [0, 3, 0, 0],
            [0, 0, 0, 0],
            [0, 0, 0, 0],
            [0, 3, 0, 0],
            [0, 0, 0, 0]
        ]
    );
    // The frame's and the chain's layouts, a kept layout a pass (before-world, compute, post),
    // each again with the scene; the post pass's pipeline twice, the decode's and the tonemap's;
    // the two compute passes' pipelines twice. Groups: the chain's three for each parity and the
    // before-world pass's for each parity.
    assert_eq!(
        kept,
        [
            [8, 1, 4, 4],
            [0, 8, 0, 0],
            [0, 0, 0, 0],
            [0, 0, 0, 0],
            [0, 8, 0, 0],
            [0, 0, 0, 0]
        ]
    );
}

/// A pack whose only tracer is a `[[before_world]]` pass (no `[[post]]` at all) builds that
/// pass against the scene and runs with and without one, with no validation error.
#[test]
fn a_pack_that_traces_only_before_the_world_runs() {
    let Some((_, device, queue)) = ray_device() else {
        return;
    };
    let scene = Scene::new(&device, &queue, 4.0, 1);
    let manifest = format!(
        "{HIT}[[before_world]]\nfile = \"w.wgsl\"\ndispatch = [1, 1, 1]\nworkgroup = [1, 1, 1]\n\
         writes = [\"hit\"]\n"
    );
    let world = World::new(&device);
    let scope = device.push_error_scope(wgpu::ErrorFilter::Validation);
    let mut pack = pack(&device, &queue, &scene, &manifest, &[("w.wgsl", TRACES)]);
    let trace = pack.post.trace.as_ref().expect("the scene's join");
    assert!(trace.computes.iter().any(Option::is_some));
    let traced = scene.traced();
    for (n, scene) in [Some(&traced), Some(&traced), None].into_iter().enumerate() {
        frame((&device, &queue, &world), &mut pack, n as u32 + 1, scene);
    }
    let error = pollster::block_on(scope.pop());
    assert!(error.is_none(), "{error:?}");
}

/// A pack at `MAX_RESOURCES`, half buffers and half textures, whose two compute passes write
/// every one between them (each half, so a pass binds as many storage textures as the device's
/// limits have always allowed) and trace, and whose post pass reads every one and traces: its
/// layouts, with the scene's bindings beside the kept ones, fit the device's limits and draw
/// without a validation error.
#[test]
fn a_pack_with_every_kept_resource_traces() {
    // The post pass reads every texture and buffer in the fragment stage, beside the scene's.
    const SCENE_BINDINGS: u32 = 8;
    let Some((_, device, queue)) = ray_device() else {
        return;
    };
    let max = horizon_shader_api::kept::MAX_RESOURCES;
    let limits = device.limits();
    let reads = (max / 2) as u32 + SCENE_BINDINGS;
    if limits.max_sampled_textures_per_shader_stage < reads
        || limits.max_storage_buffers_per_shader_stage < reads
    {
        return;
    }
    let scene = Scene::new(&device, &queue, 4.0, 1);
    let mut manifest = String::from("[ray_tracing]\n");
    let names: Vec<String> = (0..max).map(|i| format!("r{i}")).collect();
    for (i, name) in names.iter().enumerate() {
        manifest += &if i % 2 == 0 {
            format!(
                "[[resource]]\nname = \"{name}\"\nbuffer = 16\nelement = \"f32\"\nkeep = \"view\"\n"
            )
        } else {
            format!(
                "[[resource]]\nname = \"{name}\"\nformat = \"rgba16float\"\nsize = [1, 1]\nkeep = \"view\"\n"
            )
        };
    }
    let list = |names: &[String]| {
        names
            .iter()
            .map(|n| format!("\"{n}\""))
            .collect::<Vec<_>>()
            .join(", ")
    };
    let (first, second) = names.split_at(max / 2);
    for (file, half) in [("c0.wgsl", first), ("c1.wgsl", second)] {
        manifest += &format!(
            "[[post]]\nfile = \"{file}\"\ncompute = true\ndispatch = [1, 1, 1]\n\
             workgroup = [1, 1, 1]\nwrites = [{}]\n",
            list(half)
        );
    }
    manifest += &format!("[[post]]\nfile = \"l.wgsl\"\nreads = [{}]\n", list(&names));
    let d = "trace(vec3<f32>(0.0), vec3<f32>(0.0, 0.0, 1.0), 64.0).distance";
    let compute_for = |half: &[String]| {
        let mut compute = format!("fn compute(input: ComputeInput) {{\n    let d = {d};\n");
        for name in half {
            let index: usize = name[1..].parse().unwrap();
            compute += &if index.is_multiple_of(2) {
                format!("    {name}[0] = d;\n")
            } else {
                format!("    textureStore({name}, vec2<i32>(0), vec4<f32>(d));\n")
            };
        }
        compute + "}\n"
    };
    let (first_compute, second_compute) = (compute_for(first), compute_for(second));
    let mut post = format!("fn post(input: PostInput) -> vec4<f32> {{\n    var d = {d};\n");
    for (i, name) in names.iter().enumerate() {
        post += &if i % 2 == 0 {
            format!("    d += {name}[0];\n")
        } else {
            format!("    d += textureLoad({name}, vec2<i32>(0), 0).x;\n")
        };
    }
    post += "    return vec4<f32>(d / 256.0, 0.0, 0.0, 1.0);\n}\n";
    let world = World::new(&device);
    let scope = device.push_error_scope(wgpu::ErrorFilter::Validation);
    let mut pack = pack(
        &device,
        &queue,
        &scene,
        &manifest,
        &[
            ("c0.wgsl", &first_compute),
            ("c1.wgsl", &second_compute),
            ("l.wgsl", &post),
        ],
    );
    let traced = scene.traced();
    // Four into each resource, and four traced here, of 256 for red.
    let got = frame((&device, &queue, &world), &mut pack, 1, Some(&traced));
    let red = (4 * max + 4) as f32 / 256.0;
    assert!(shows(got, [red, 0.0, 0.0]), "{got:?}");
    let error = pollster::block_on(scope.pop());
    assert!(error.is_none(), "{error:?}");
}

/// An entity layer's bindings with nothing in the TLAS: a vertex buffer, a 1×1 atlas, a
/// sampler and an empty retained block entity store, as the renderer binds them for a pack that
/// names `RAY_ENTITY`.
struct EntityLayer {
    vertices: wgpu::Buffer,
    atlas: wgpu::TextureView,
    sampler: wgpu::Sampler,
    retained: wgpu::Buffer,
}

impl EntityLayer {
    fn new(device: &wgpu::Device) -> Self {
        let vertices = device.create_buffer(&wgpu::BufferDescriptor {
            label: None,
            // One quad of 44-byte vertices.
            size: 176,
            usage: wgpu::BufferUsages::STORAGE,
            mapped_at_creation: false,
        });
        let atlas = device.create_texture(&wgpu::TextureDescriptor {
            label: None,
            size: wgpu::Extent3d {
                width: 1,
                height: 1,
                depth_or_array_layers: 1,
            },
            mip_level_count: 1,
            sample_count: 1,
            dimension: wgpu::TextureDimension::D2,
            format: wgpu::TextureFormat::Rgba8Unorm,
            usage: wgpu::TextureUsages::TEXTURE_BINDING,
            view_formats: &[],
            texture_binding_view_dimension: None,
        });
        Self {
            vertices,
            atlas: atlas.create_view(&Default::default()),
            sampler: device.create_sampler(&Default::default()),
            retained: device.create_buffer(&wgpu::BufferDescriptor {
                label: None,
                size: 176,
                usage: wgpu::BufferUsages::STORAGE,
                mapped_at_creation: false,
            }),
        }
    }

    /// `scene` as a frame with this layer traces it.
    fn traced<'a>(&'a self, scene: &'a Scene) -> Traced<'a> {
        use crate::gfx::rt::scene::TracedEntities;
        Traced {
            entities: Some(TracedEntities {
                vertices: self.vertices.as_entire_buffer_binding(),
                atlas: &self.atlas,
                sampler: &self.sampler,
                bases: [0; 3],
                retained: &self.retained,
                retained_instances: 0,
            }),
            ..scene.traced()
        }
    }
}

/// A pack whose `[[before_world]]`, compute and post passes trace with `RAY_ENTITY` in the mask
/// and read `RayHit::entity`: every pass's layout has the entity layer's bindings beside its kept
/// ones, compute and fragment alike, and each finds the terrain quad (not an entity), with no
/// validation error. The layer's own hits are #16254's (`rt/entity_tests.rs`), the same WGSL.
#[test]
fn passes_that_name_the_entity_layer_trace_beside_kept_resources() {
    let Some((_, device, queue)) = ray_device() else {
        return;
    };
    let scene = Scene::new(&device, &queue, 4.0, 1);
    let layer = EntityLayer::new(&device);
    let manifest = format!(
        "{HIT}[[before_world]]\nfile = \"w.wgsl\"\ndispatch = [1, 1, 1]\nworkgroup = [1, 1, 1]\n\
         writes = [\"hit\"]\n[[post]]\nfile = \"c.wgsl\"\ncompute = true\ndispatch = [1, 1, 1]\n\
         workgroup = [1, 1, 1]\nwrites = [\"hit\"]\n[[post]]\nfile = \"l.wgsl\"\nreads = [\"hit\"]\n"
    );
    let ray =
        "trace_layers(vec3<f32>(0.0), vec3<f32>(0.0, 0.0, 1.0), 64.0, RAY_SOLID | RAY_ENTITY)";
    // The before-world pass writes the distance, the compute pass adds its own; an entity hit
    // anywhere would add 100.
    let world = format!(
        "fn compute(input: ComputeInput) {{\n    let h = {ray};\n    \
         hit[0] = h.distance + select(0.0, 100.0, h.entity);\n}}\n"
    );
    let compute = format!(
        "fn compute(input: ComputeInput) {{\n    let h = {ray};\n    \
         hit[1] = h.distance + select(0.0, 100.0, h.entity);\n}}\n"
    );
    let post = format!(
        "fn post(input: PostInput) -> vec4<f32> {{\n    let h = {ray};\n    \
         let d = hit[0] + hit[1] + h.distance + select(0.0, 100.0, h.entity);\n    \
         return vec4<f32>(d / 16.0, f32(frame.has_ray_tracing), 0.0, 1.0);\n}}\n"
    );
    let files = [
        ("w.wgsl", world.as_str()),
        ("c.wgsl", &compute),
        ("l.wgsl", &post),
    ];
    let world = World::new(&device);
    let scope = device.push_error_scope(wgpu::ErrorFilter::Validation);
    let mut pack = pack(&device, &queue, &scene, &manifest, &files);
    assert!(
        pack.capabilities().ray_entities,
        "the passes read the entity layer"
    );
    let traced = layer.traced(&scene);
    for n in 1..=2 {
        let got = frame((&device, &queue, &world), &mut pack, n, Some(&traced));
        // Three hits on the quad 4 blocks ahead: 12 / 16.
        assert!(shows(got, [0.75, 1.0, 0.0]), "frame {n}: {got:?}");
    }
    let error = pollster::block_on(scope.pop());
    assert!(error.is_none(), "{error:?}");
}

/// A post pass that reads a hit's looks, built by `NativePack::new`: its group binds the
/// scene's look store, and a stand-in without one (a frame before the store is there), each
/// frame as the scene has it. The white quad's tint and shade follow the look store. Its
/// emission comes from the vertex, and an emission-only pack has no look binding.
#[test]
fn a_pack_that_reads_hit_looks_binds_the_scene_s_or_none() {
    let Some((_, device, queue)) = ray_device() else {
        return;
    };
    let scene = Scene::new(&device, &queue, 4.0, 1);
    let world = World::new(&device);
    let scope = device.push_error_scope(wgpu::ErrorFilter::Validation);
    let manifest = "[ray_tracing]\n[[post]]\nfile = \"p.wgsl\"\n";
    let shows_hit = "fn post(input: PostInput) -> vec4<f32> {\n    \
                     let h = trace(vec3<f32>(0.0), vec3<f32>(0.0, 0.0, 1.0), 64.0);\n    \
                     return vec4<f32>(h.tint.r, h.shade, h.emission, 1.0);\n}\n";
    let mut looking = pack(&device, &queue, &scene, manifest, &[("p.wgsl", shows_hit)]);
    assert!(looking.traces_looks());
    let look = crate::mesher::QuadLook([1 << 24 | 0x40, !0]);
    let looks = wgpu::util::DeviceExt::create_buffer_init(
        &device,
        &wgpu::util::BufferInitDescriptor {
            label: None,
            contents: bytemuck::bytes_of(&look),
            usage: wgpu::BufferUsages::STORAGE,
        },
    );
    let at = |generation, looks| Traced {
        generation,
        looks,
        ..scene.traced()
    };
    let none = [1.0, 1.0, 12.0 / 15.0];
    let decode = |c: f32| c.powf(2.2);
    let looked = [decode(64.0 / 255.0), decode(0.5), 12.0 / 15.0];
    for (n, (traced, want)) in [
        (at(1, None), none),
        (at(2, Some(&looks)), looked),
        (at(3, None), none),
    ]
    .into_iter()
    .enumerate()
    {
        let got = frame(
            (&device, &queue, &world),
            &mut looking,
            n as u32 + 1,
            Some(&traced),
        );
        assert!(shows(got, want), "frame {n}: {got:?}, {want:?} expected");
    }
    let error = pollster::block_on(scope.pop());
    assert!(error.is_none(), "{error:?}");
    let plain = shows_hit.replace("h.tint.r, h.shade, h.emission", "vec3<f32>(h.emission)");
    let mut plain = pack(&device, &queue, &scene, manifest, &[("p.wgsl", &plain)]);
    assert!(!plain.traces_looks());
    let got = frame((&device, &queue, &world), &mut plain, 1, Some(&at(1, None)));
    assert!(shows(got, [12.0 / 15.0; 3]), "{got:?}");
}

/// A pack whose `[[before_world]]`, compute `[[post]]` and fragment post passes each read a
/// hit's `tint`, `shade` and `emission`: every pass binds the scene's look store, or the stand-in
/// without one, beside its kept resources. The first two write theirs into `hit`, the last shows
/// the three passes' mean, which is the look's only when each read it, with no validation error.
#[test]
fn every_kind_of_pass_reads_a_hit_s_looks() {
    let Some((_, device, queue)) = ray_device() else {
        return;
    };
    let scene = Scene::new(&device, &queue, 4.0, 1);
    // `hit` of six floats (`buffer` is in bytes): the two writing passes' three each.
    let manifest = format!(
        "{}[[before_world]]\nfile = \"w.wgsl\"\ndispatch = [1, 1, 1]\nworkgroup = [1, 1, 1]\n\
         writes = [\"hit\"]\n[[post]]\nfile = \"c.wgsl\"\ncompute = true\ndispatch = [1, 1, 1]\n\
         workgroup = [1, 1, 1]\nwrites = [\"hit\"]\n[[post]]\nfile = \"l.wgsl\"\nreads = [\"hit\"]\n",
        HIT.replace("buffer = 16", "buffer = 24")
    );
    let ray = "trace(vec3<f32>(0.0), vec3<f32>(0.0, 0.0, 1.0), 64.0)";
    let writes = |at: usize| {
        format!(
            "fn compute(input: ComputeInput) {{\n    let h = {ray};\n    \
             hit[{at}] = h.tint.r;\n    hit[{}] = h.shade;\n    hit[{}] = h.emission;\n}}\n",
            at + 1,
            at + 2
        )
    };
    let post = format!(
        "fn post(input: PostInput) -> vec4<f32> {{\n    let h = {ray};\n    \
         let mine = vec3<f32>(h.tint.r, h.shade, h.emission);\n    \
         let theirs = vec3<f32>(hit[0], hit[1], hit[2]) + vec3<f32>(hit[3], hit[4], hit[5]);\n    \
         return vec4<f32>((mine + theirs) / 3.0, 1.0);\n}}\n"
    );
    let files = [
        ("w.wgsl", writes(0)),
        ("c.wgsl", writes(3)),
        ("l.wgsl", post),
    ];
    let files = files.each_ref().map(|(n, t)| (*n, t.as_str()));
    let world = World::new(&device);
    let scope = device.push_error_scope(wgpu::ErrorFilter::Validation);
    let mut pack = pack(&device, &queue, &scene, &manifest, &files);
    assert!(pack.traces_looks(), "the passes read hit looks");
    let look = crate::mesher::QuadLook([1 << 24 | 0x40, !0]);
    let looks = wgpu::util::DeviceExt::create_buffer_init(
        &device,
        &wgpu::util::BufferInitDescriptor {
            label: None,
            contents: bytemuck::bytes_of(&look),
            usage: wgpu::BufferUsages::STORAGE,
        },
    );
    let at = |generation, looks| Traced {
        generation,
        looks,
        ..scene.traced()
    };
    let decode = |c: f32| c.powf(2.2);
    let (none, looked) = (
        [1.0, 1.0, 12.0 / 15.0],
        [decode(64.0 / 255.0), decode(0.5), 12.0 / 15.0],
    );
    for (n, (traced, want)) in [
        (at(1, None), none),
        (at(2, Some(&looks)), looked),
        (at(3, None), none),
    ]
    .into_iter()
    .enumerate()
    {
        let got = frame(
            (&device, &queue, &world),
            &mut pack,
            n as u32 + 1,
            Some(&traced),
        );
        assert!(shows(got, want), "frame {n}: {got:?}, {want:?} expected");
    }
    let error = pollster::block_on(scope.pop());
    assert!(error.is_none(), "{error:?}");
}

#[test]
fn a_pass_that_skips_hit_looks_keeps_its_storage_buffer_budget() {
    let Some((_, device, queue)) = ray_device_with_storage_limit(8) else {
        return;
    };
    let mut manifest = HIT.to_owned();
    for i in 1..=5 {
        manifest += &format!(
            "[[resource]]\nname = \"b{i}\"\nbuffer = 16\nelement = \"f32\"\nkeep = \"view\"\n"
        );
    }
    manifest += "[[before_world]]\nfile = \"w.wgsl\"\ndispatch = [1, 1, 1]\nworkgroup = [1, 1, 1]\n\
                 reads = [\"b1\", \"b2\", \"b3\", \"b4\", \"b5\"]\nwrites = [\"hit\"]\n\
                 [[post]]\nfile = \"l.wgsl\"\nreads = [\"hit\"]\n";
    // The compute stage fills all eight slots with two scene buffers and six kept buffers.
    // Its unused helper must not request another binding. The fragment stage reads the looks.
    let writes = "fn unused_look(hit: RayHit) -> f32 { return hit.tint.r; }\n\
                  fn compute(input: ComputeInput) {\n    \
                  var seen = trace(vec3<f32>(0.0), vec3<f32>(0.0, 0.0, 1.0), 64.0);\n    \
                  seen.ao = 1.0;\n    \
                  hit[0] = seen.distance + b1[0] + b2[0] + b3[0] + b4[0] + b5[0];\n}\n";
    let show = SHOW.replace(
        "0.0, 1.0);",
        "trace(vec3<f32>(0.0), vec3<f32>(0.0, 0.0, 1.0), 64.0).tint.r, 1.0);",
    );
    let scene = Scene::new(&device, &queue, 4.0, 1);
    let world = World::new(&device);
    let mut pack = pack(
        &device,
        &queue,
        &scene,
        &manifest,
        &[("w.wgsl", writes), ("l.wgsl", &show)],
    );
    let look = crate::mesher::QuadLook([1 << 24 | 0x40, !0]);
    let looks = wgpu::util::DeviceExt::create_buffer_init(
        &device,
        &wgpu::util::BufferInitDescriptor {
            label: None,
            contents: bytemuck::bytes_of(&look),
            usage: wgpu::BufferUsages::STORAGE,
        },
    );
    let traced = Traced {
        looks: Some(&looks),
        ..scene.traced()
    };
    let got = frame((&device, &queue, &world), &mut pack, 1, Some(&traced));
    assert!(
        shows(got, [0.5, 1.0, (64.0_f32 / 255.0).powf(2.2)]),
        "{got:?}"
    );
}

/// Under `[ray_tracing] lights = true`, a `[[before_world]]` pass and a compute `[[post]]` pass
/// read a torch through the light functions (its level and material, and its cell's list), and
/// a fragment post pass of the same pack that names none of them traces with exactly the 8
/// storage buffers the device takes: it has no binding 80, or its rays would miss.
#[test]
fn only_the_passes_that_name_the_light_sources_bind_them() {
    let Some((_, device, queue)) = ray_device_with_storage_limit(8) else {
        return;
    };
    let mut manifest = HIT.replace("[ray_tracing]\n", "[ray_tracing]\nlights = true\n");
    for i in 1..=5 {
        manifest += &format!(
            "[[resource]]\nname = \"b{i}\"\nbuffer = 16\nelement = \"f32\"\nkeep = \"view\"\n"
        );
    }
    manifest += "[[before_world]]\nfile = \"w.wgsl\"\ndispatch = [1, 1, 1]\nworkgroup = [1, 1, 1]\n\
                 writes = [\"hit\"]\n[[post]]\nfile = \"c.wgsl\"\ncompute = true\n\
                 dispatch = [1, 1, 1]\nworkgroup = [1, 1, 1]\nwrites = [\"hit\"]\n[[post]]\n\
                 file = \"l.wgsl\"\nreads = [\"hit\", \"b1\", \"b2\", \"b3\", \"b4\", \"b5\"]\n";
    let level = "fn compute(input: ComputeInput) {\n    \
                 let l = ray_light(0u);\n    \
                 hit[1] = l.level + f32(l.material) * f32(ray_light_count());\n}\n";
    let near = "fn compute(input: ComputeInput) {\n    \
                hit[2] = f32(ray_lights_near(ray_light(0u).position).y);\n}\n";
    // Red the pass's own hit's distance / 8, green `has_ray_tracing`, blue the light passes'.
    let show = "fn post(input: PostInput) -> vec4<f32> {\n    \
                let d = trace(vec3<f32>(0.0), vec3<f32>(0.0, 0.0, 1.0), 64.0).distance;\n    \
                let kept = b1[0] + b2[0] + b3[0] + b4[0] + b5[0];\n    \
                let lights = (hit[1] + hit[2]) / 32.0 + kept;\n    \
                return vec4<f32>(d / 8.0, f32(frame.has_ray_tracing), lights, 1.0);\n}\n";
    let mut sources = crate::gfx::ray_lights::Sources::default();
    let torch = crate::gfx::ray_lights::Source {
        color: [1.0; 3],
        level: 14,
        material: 3,
    };
    sources.insert(1, torch);
    let scene = Scene::new(&device, &queue, 4.0, 1);
    let world = World::new(&device);
    let scope = device.push_error_scope(wgpu::ErrorFilter::Validation);
    let files = [("w.wgsl", level), ("c.wgsl", near), ("l.wgsl", show)];
    let mut pack = pack_with(&device, &queue, &scene, &manifest, &files, sources);
    let camera = glam::DVec3::new(0.5, 64.5, 0.5);
    let key = (0, (64 - crate::chunk::MIN_Y) / 16, 0);
    let sections = [(key, vec![([2, 64, 0], 1)].into())].into_iter().collect();
    let lights = pack.frame.ray_lights.as_mut().expect("the light sources");
    lights.update(&queue, camera, (&sections, crate::chunk::MIN_Y), 1);
    lights.settle(&queue);
    let got = frame(
        (&device, &queue, &world),
        &mut pack,
        1,
        Some(&scene.traced()),
    );
    // Level 14 plus material 3 of the one source, and the one source its cell lists.
    assert!(shows(got, [0.5, 1.0, 18.0 / 32.0]), "{got:?}");
    let error = pollster::block_on(scope.pop());
    assert!(error.is_none(), "{error:?}");
}

/// Both stages fit with the scene's two storage buffers. Binding terrain hit looks takes a
/// third slot, which the entity stage cannot use on this device.
#[test]
fn refusing_entity_look_bindings_makes_the_post_stage_miss_too() {
    let _gpu = crate::gfx::test_gpu::lock();
    let Some((_, device, queue)) = ray_device_with_storage_limit(2) else {
        return;
    };
    let scene = Scene::new(&device, &queue, 4.0, 1);
    let world = World::new(&device);
    let scope = device.push_error_scope(wgpu::ErrorFilter::Validation);
    let manifest = "[ray_tracing]\n[entity]\nfile = \"e.wgsl\"\n[[post]]\nfile = \"p.wgsl\"\n";
    let post = "fn post(input: PostInput) -> vec4<f32> {
        let hit = trace(vec3<f32>(0.0), vec3<f32>(0.0, 0.0, 1.0), 64.0);
        return vec4<f32>(select(0.25, hit.distance / 8.0, hit.distance >= 0.0),
                        f32(frame.has_ray_tracing), 0.0, 1.0);
    }";
    let entity = "fn entity(input: EntityInput) -> Surface {
        let hit = trace(input.position, input.normal, 16.0);
        return Surface(vec4<f32>(vec3<f32>(hit.distance), 1.0));
    }";
    let looks = entity.replace("vec3<f32>(hit.distance)", "hit.tint.rgb");
    let traced = scene.traced();
    for (entity, enabled) in [(entity, true), (&looks, false)] {
        let (mut pack, _) = super::material_tests::built(
            &device,
            &queue,
            Some(&scene),
            manifest,
            &[("e.wgsl", entity), ("p.wgsl", post)],
        )
        .unwrap();
        let pixel = frame((&device, &queue, &world), &mut pack, 1, Some(&traced));
        let expected = hit_shown(enabled.then_some(4.0));
        assert!(shows(pixel, expected), "{pixel:?}, expected {expected:?}");
        let stage = pack.entity.as_ref().unwrap();
        let selected = stage.scene.as_ref().and_then(|trace| trace.drawn(0));
        assert_eq!(selected.is_some(), enabled);
    }
    let error = pollster::block_on(scope.pop());
    assert!(error.is_none(), "{error:?}");
}

/// Under `lights = true` an entity stage that names the light sources binds them in its scene
/// group: a third storage buffer, past a device that takes two, so its scene is refused and
/// the post stage misses too; on one that takes three it traces with them, and the pack keeps
/// the list.
#[test]
fn the_entity_stage_binds_the_light_sources_it_names() {
    let _gpu = crate::gfx::test_gpu::lock();
    let manifest =
        "[ray_tracing]\nlights = true\n[entity]\nfile = \"e.wgsl\"\n[[post]]\nfile = \"p.wgsl\"\n";
    let post = "fn post(input: PostInput) -> vec4<f32> {
        let hit = trace(vec3<f32>(0.0), vec3<f32>(0.0, 0.0, 1.0), 64.0);
        return vec4<f32>(select(0.25, hit.distance / 8.0, hit.distance >= 0.0),
                        f32(frame.has_ray_tracing), 0.0, 1.0);
    }";
    let entity = "fn entity(input: EntityInput) -> Surface {
        let hit = trace(input.position, input.normal, 16.0);
        let near = ray_lights_near(input.position);
        return Surface(vec4<f32>(vec3<f32>(hit.distance + f32(near.y)), 1.0));
    }";
    for (limit, traces) in [(2, false), (3, true)] {
        let Some((_, device, queue)) = ray_device_with_storage_limit(limit) else {
            return;
        };
        let scene = Scene::new(&device, &queue, 4.0, 1);
        let world = World::new(&device);
        let scope = device.push_error_scope(wgpu::ErrorFilter::Validation);
        let files = [("e.wgsl", entity), ("p.wgsl", post)];
        let built = super::material_tests::built(&device, &queue, Some(&scene), manifest, &files);
        let (mut pack, _) = built.unwrap();
        let pixel = frame(
            (&device, &queue, &world),
            &mut pack,
            1,
            Some(&scene.traced()),
        );
        let expected = hit_shown(traces.then_some(4.0));
        assert!(
            shows(pixel, expected),
            "{limit}: {pixel:?}, expected {expected:?}"
        );
        let stage = pack.entity.as_ref().unwrap();
        let lit = stage.scene.as_ref().is_some_and(|t| t.traces_lights());
        assert_eq!(
            (lit, pack.frame.ray_lights.is_some()),
            (traces, traces),
            "{limit}"
        );
        let error = pollster::block_on(scope.pop());
        assert!(error.is_none(), "{error:?}");
    }
}
