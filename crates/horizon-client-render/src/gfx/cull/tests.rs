use super::*;
use crate::gfx::{frame_targets, test_gpu, upload};

/// Culling while the newest result hid enough; else one frame in `PROBE`
/// tests every section. GPU culling's frames take the same gate.
#[test]
fn the_gate_culls_while_enough_is_hidden_and_probes_else() {
    assert_eq!(gate(MIN_SHARE, 3), (true, false));
    assert_eq!(gate(MIN_SHARE / 2.0, 3), (false, true));
    assert_eq!(gate(MIN_SHARE / 2.0, PROBE), (true, true));
}

fn translate_compute_entry(
    source: &str,
    entry_name: &str,
    capabilities: naga::valid::Capabilities,
) {
    let module = naga::front::wgsl::parse_str(source).unwrap();
    let info = naga::valid::Validator::new(naga::valid::ValidationFlags::all(), capabilities)
        .validate(&module)
        .unwrap_or_else(|e| panic!("{entry_name}: {e:?}"));
    let stage = naga::ShaderStage::Compute;
    let mut hlsl = String::new();
    naga::back::hlsl::Writer::new(
        &mut hlsl,
        &naga::back::hlsl::Options::default(),
        &naga::back::hlsl::PipelineOptions {
            entry_point: Some((stage, entry_name.to_owned())),
            multisampled: false,
        },
    )
    .write(&module, &info, None)
    .unwrap_or_else(|e| panic!("{entry_name} HLSL: {e}"));
    assert!(!hlsl.is_empty());

    let (msl, _) = naga::back::msl::write_string(
        &module,
        &info,
        &naga::back::msl::Options {
            fake_missing_bindings: true,
            ..Default::default()
        },
        &naga::back::msl::PipelineOptions {
            entry_point: Some((stage, entry_name.to_owned())),
            ..Default::default()
        },
    )
    .unwrap_or_else(|e| panic!("{entry_name} MSL: {e}"));
    assert!(!msl.is_empty());

    let spv = naga::back::spv::write_vec(
        &module,
        &info,
        &naga::back::spv::Options::default(),
        Some(&naga::back::spv::PipelineOptions {
            shader_stage: stage,
            entry_point: entry_name.to_owned(),
        }),
    )
    .unwrap_or_else(|e| panic!("{entry_name} SPIR-V: {e}"));
    assert!(!spv.is_empty());
}

#[test]
fn shaders_validate() {
    let no_early = naga::valid::Capabilities::all() - naga::valid::Capabilities::EARLY_DEPTH_TEST;
    for (depth_test, capabilities) in [
        (DepthTest::Early, naga::valid::Capabilities::all()),
        // What wgpu's Metal backend allows: no early depth test.
        (DepthTest::InShader, no_early),
        (DepthTest::Compute, no_early),
    ] {
        let src = source(depth_test);
        let module = naga::front::wgsl::parse_str(&src).unwrap();
        naga::valid::Validator::new(naga::valid::ValidationFlags::all(), capabilities)
            .validate(&module)
            .unwrap_or_else(|e| panic!("{depth_test:?}: {e:?}"));
    }
    translate_compute_entry(
        HIZ_DOWNSAMPLE_SHADER,
        "hiz_downsample",
        naga::valid::Capabilities::empty(),
    );
    translate_compute_entry(
        HIZ_SPD_SHADER,
        "hiz_spd",
        naga::valid::Capabilities::empty(),
    );
    translate_compute_entry(&source(DepthTest::Compute), "cs_box_test", no_early);
}

#[test]
fn hiz_mip_dimensions_cover_even_odd_and_degenerate_sizes() {
    for (depth, expected_mip0, expected_levels) in [
        ([1, 1], [1, 1], 1),
        ([1, 5], [1, 2], 2),
        ([5, 1], [2, 1], 2),
        ([2, 2], [1, 1], 1),
        ([3, 5], [1, 2], 2),
        ([1280, 720], [640, 360], 10),
        ([1366, 768], [683, 384], 10),
        ([1920, 1080], [960, 540], 10),
        ([2560, 1440], [1280, 720], 11),
        ([3840, 2160], [1920, 1080], 11),
    ] {
        let dims = hiz_mip_dimensions(depth);
        assert_eq!(dims[0], expected_mip0, "mip 0 for {depth:?}");
        assert_eq!(dims.len(), expected_levels, "levels for {depth:?}");
        assert_eq!(dims.last().copied(), Some([1, 1]), "tail for {depth:?}");
        // Matches WebGPU/wgpu's floor-halving mip dimensions at every level.
        let max_dim = expected_mip0[0].max(expected_mip0[1]);
        let expected_wgpu_mips = (u32::BITS - max_dim.leading_zeros()) as usize;
        assert_eq!(
            dims.len(),
            expected_wgpu_mips,
            "wgpu mip count for {depth:?}"
        );
        for (mip, &[w, h]) in dims.iter().enumerate() {
            assert_eq!(w, (expected_mip0[0] >> mip).max(1));
            assert_eq!(h, (expected_mip0[1] >> mip).max(1));
        }
    }
}

/// The box's 12 triangles, as cull.wgsl and gpu_occlusion.wgsl draw them: two per face,
/// counter-clockwise seen from outside, corners by bit (x 1, y 2, z 4).
#[test]
fn the_packed_box_corners_are_the_box_triangles() {
    let triangles = [
        0, 6, 2, 0, 4, 6, 1, 3, 7, 1, 7, 5, 0, 1, 5, 0, 5, 4, 2, 7, 3, 2, 6, 7, 0, 3, 1, 0, 2, 3,
        4, 5, 7, 4, 7, 6,
    ];
    for source in [
        include_str!("../cull.wgsl"),
        include_str!("../gpu_occlusion.wgsl"),
    ] {
        assert_eq!(packed_lookup(source, "box_triangle_corner", 36), triangles);
    }
}

#[test]
fn nouveau_is_detected_on_opengl_and_other_adapters_kept() {
    let mut info = wgpu::AdapterInfo {
        name: "NVC3".into(),
        vendor: 0,
        device: 0,
        device_type: wgpu::DeviceType::Other,
        device_pci_bus_id: String::new(),
        driver: "4.3 (Core Profile)".into(),
        driver_info: "Mesa 26.2.3-arch1.1".into(),
        backend: wgpu::Backend::Gl,
        subgroup_min_size: 0,
        subgroup_max_size: 0,
        transient_saves_memory: None,
        limit_bucket: None,
    };
    assert!(is_nouveau(&info));

    // Other Nouveau chipsets (Fermi, Kepler, Maxwell, Pascal)
    for name in ["NVC0", "NVD9", "NVE4", "NV117", "NV130"] {
        info.name = name.into();
        assert!(is_nouveau(&info));
    }

    // Intel on Mesa OpenGL is kept (crocus / iris)
    info.name = "Mesa Intel(R) HD Graphics 4400 (HSW GT2)".into();
    assert!(!is_nouveau(&info));

    // AMD on Mesa OpenGL is kept (radeonsi)
    info.name = "AMD Radeon RX 580 (radeonsi, ...)".into();
    assert!(!is_nouveau(&info));

    // Proprietary NVIDIA on OpenGL does not have Mesa in driver_info
    info.name = "NVIDIA GeForce RTX 3060".into();
    info.driver_info = "NVIDIA 550.54.14".into();
    assert!(!is_nouveau(&info));

    // Vulkan is not OpenGL
    info.name = "NVC3".into();
    info.driver_info = "Mesa 26.2.3-arch1.1".into();
    info.backend = wgpu::Backend::Vulkan;
    assert!(!is_nouveau(&info));
}

/// #28062: compute Hi-Z loses the device on Intel's Gen9 GPUs with Intel's Windows Vulkan
/// driver, so those test with raster by default. Everything else keeps compute.
#[test]
fn intel_gen9_on_windows_vulkan_tests_occlusion_with_raster() {
    let uhd_620 = wgpu::AdapterInfo {
        name: "Intel(R) UHD Graphics 620".into(),
        vendor: 0x8086,
        device: 0x3ea0,
        device_type: wgpu::DeviceType::IntegratedGpu,
        device_pci_bus_id: String::new(),
        driver: "Intel Corporation".into(),
        driver_info: "Intel driver".into(),
        backend: wgpu::Backend::Vulkan,
        subgroup_min_size: 0,
        subgroup_max_size: 0,
        transient_saves_memory: None,
        limit_bucket: None,
    };
    let early = Some(DepthTest::Early);
    let compute = Some(DepthTest::Compute);
    let choice = |os, info: &wgpu::AdapterInfo| default_test(os, info, true, early);
    let with = |change: fn(&mut wgpu::AdapterInfo)| {
        let mut info = uhd_620.clone();
        change(&mut info);
        choice("windows", &info)
    };

    assert_eq!(choice("windows", &uhd_620), early);
    // HD 520 (Skylake), HD 620 (Kaby Lake, the reporter's), UHD 630 (Coffee and Comet Lake).
    assert_eq!(with(|i| i.device = 0x1916), early);
    assert_eq!(with(|i| i.device = 0x5916), early);
    assert_eq!(with(|i| i.device = 0x3e92), early);
    assert_eq!(with(|i| i.device = 0x9bc5), early);
    // Without a raster test there is none, rather than the one that loses the device.
    assert_eq!(default_test("windows", &uhd_620, true, None), None);

    // Broadwell, Ice Lake, Tiger Lake and Arc A770.
    assert_eq!(with(|i| i.device = 0x1616), compute);
    assert_eq!(with(|i| i.device = 0x8a52), compute);
    assert_eq!(with(|i| i.device = 0x9a49), compute);
    assert_eq!(with(|i| i.device = 0x56a0), compute);
    // Another maker's GPU with the same device id, DirectX 12, Mesa's drivers and Linux.
    assert_eq!(with(|i| i.vendor = 0x10de), compute);
    assert_eq!(with(|i| i.backend = wgpu::Backend::Dx12), compute);
    assert_eq!(with(|i| i.driver_info = "Mesa 26.0.8".into()), compute);
    assert_eq!(choice("linux", &uhd_620), compute);
}

/// A device whose storage buffers cannot hold the pass's bindings gets no pass
/// rather than a panic (#17994). What it proves is the caught refusal and the
/// `None`, not the way r600 refused: the driver there links no pipeline at all
/// while its limits promise the bindings, which only a driver that refuses
/// reproduces.
#[test]
fn a_device_short_of_storage_buffers_gets_no_culling_pass() {
    let _gpu = test_gpu::lock();
    let Some(adapter) = test_gpu::adapter() else {
        return;
    };
    // Where the device has the storage buffers the pass is made, so the
    // refusal below is the shortfall and not something else on this machine.
    // An adapter that refuses the pass with its own limits (the r600 case)
    // leaves that half unproven instead of failing the test.
    let Some((device, _queue)) = test_gpu::request_device(&adapter, &Default::default()) else {
        return;
    };
    if Cull::new(
        &device,
        wgpu::TextureFormat::Rgba8UnormSrgb,
        DepthTest::InShader,
    )
    .is_none()
    {
        test_gpu::skip_or_fail("adapter does not make the pass with own limits");
        return;
    }
    drop(device);
    // The device is asked for two storage buffers per stage: the pass binds
    // three to its fragment stage and two to its vertex stage, so its layout
    // cannot be made.
    let limits = wgpu::Limits {
        max_storage_buffers_per_shader_stage: 2,
        max_storage_buffers_in_vertex_stage: 2,
        max_storage_buffers_in_fragment_stage: 2,
        ..Default::default()
    };
    let Some((device, _queue)) = test_gpu::request_device(
        &adapter,
        &wgpu::DeviceDescriptor {
            required_limits: limits,
            ..Default::default()
        },
    ) else {
        return;
    };
    assert!(
        Cull::new(
            &device,
            wgpu::TextureFormat::Rgba8UnormSrgb,
            DepthTest::InShader
        )
        .is_none(),
        "the pass is sidelined where the device is short of storage buffers"
    );
    assert!(
        Cull::new(
            &device,
            wgpu::TextureFormat::Rgba8UnormSrgb,
            DepthTest::Compute
        )
        .is_none(),
        "the compute Hi-Z pass is sidelined where the device is short of storage buffers"
    );
}

/// Minimal depth-only rect shader for GPU Hi-Z occlusion tests.
const DEPTH_RECT_SHADER: &str = "
struct Rect {
    bounds: vec4<f32>,
    depth: f32,
    pad0: f32,
    pad1: f32,
    pad2: f32,
}
@group(0) @binding(0) var<uniform> rect: Rect;
@vertex fn vs(@builtin(vertex_index) v: u32) -> @builtin(position) vec4<f32> {
    let x = select(rect.bounds.x, rect.bounds.z, v == 1u || v == 2u || v == 5u);
    let y = select(rect.bounds.y, rect.bounds.w, v == 2u || v == 4u || v == 5u);
    return vec4<f32>(x, y, rect.depth, 1.0);
}
";

#[repr(C)]
#[derive(Clone, Copy, bytemuck::Pod, bytemuck::Zeroable)]
struct DepthRect {
    bounds: [f32; 4],
    depth: f32,
    pad: [f32; 3],
}

fn read_u32_buffer(
    device: &wgpu::Device,
    queue: &wgpu::Queue,
    src: &wgpu::Buffer,
    words: usize,
) -> Vec<u32> {
    let bytes = (words * 4) as u64;
    let staging = device.create_buffer(&wgpu::BufferDescriptor {
        label: Some("cull test readback"),
        size: bytes,
        usage: wgpu::BufferUsages::MAP_READ | wgpu::BufferUsages::COPY_DST,
        mapped_at_creation: false,
    });
    let mut encoder = device.create_command_encoder(&Default::default());
    encoder.copy_buffer_to_buffer(src, 0, &staging, 0, bytes);
    queue.submit([encoder.finish()]);
    let slice = staging.slice(..);
    slice.map_async(wgpu::MapMode::Read, |res| res.unwrap());
    device.poll(wgpu::PollType::wait_indefinitely()).unwrap();
    let data = slice.get_mapped_range().unwrap();
    let out = bytemuck::pod_collect_to_vec(&data);
    drop(data);
    staging.unmap();
    out
}

type TestBox = ([f32; 3], [[f32; 3]; 2]);

fn deferred_draws(cull: &mut Cull, boxes: &[TestBox]) -> Vec<[u32; 5]> {
    let mut phase2 = Vec::with_capacity(boxes.len());
    for (i, &(_, bounds)) in boxes.iter().enumerate() {
        let test = cull
            .deferred(i, i as u32, 1, 6, bounds)
            .expect("deferred test");
        cull.place(test, 0, i as u32, 1);
        phase2.push([6, 0, 0, 0, i as u32]);
    }
    phase2
}

fn test_depth(device: &wgpu::Device, label: &str, w: u32, h: u32) -> wgpu::Texture {
    device.create_texture(&wgpu::TextureDescriptor {
        label: Some(label),
        size: wgpu::Extent3d {
            width: w,
            height: h,
            depth_or_array_layers: 1,
        },
        mip_level_count: 1,
        sample_count: 1,
        dimension: wgpu::TextureDimension::D2,
        format: wgpu::TextureFormat::Depth32Float,
        usage: wgpu::TextureUsages::RENDER_ATTACHMENT | wgpu::TextureUsages::TEXTURE_BINDING,
        view_formats: &[],
        texture_binding_view_dimension: None,
    })
}

fn indirect_device() -> Option<(wgpu::Adapter, wgpu::Device, wgpu::Queue)> {
    let adapter = test_gpu::adapter()?;
    let features =
        (adapter.features() & wgpu::Features::INDIRECT_FIRST_INSTANCE) | Cull::features(&adapter);
    if !features.contains(wgpu::Features::INDIRECT_FIRST_INSTANCE) {
        test_gpu::skip_or_fail("adapter lacks INDIRECT_FIRST_INSTANCE");
        return None;
    }
    let (device, queue) = test_gpu::request_device(
        &adapter,
        &wgpu::DeviceDescriptor {
            required_features: features,
            ..Default::default()
        },
    )?;
    Some((adapter, device, queue))
}

// Depth-only rect writer used to populate synthetic reversed-Z depth buffers.
fn depth_rect_pipeline(
    device: &wgpu::Device,
    label: &str,
) -> (wgpu::BindGroupLayout, wgpu::RenderPipeline) {
    let rect_layout = device.create_bind_group_layout(&wgpu::BindGroupLayoutDescriptor {
        label: Some(label),
        entries: &[wgpu::BindGroupLayoutEntry {
            binding: 0,
            visibility: wgpu::ShaderStages::VERTEX,
            ty: wgpu::BindingType::Buffer {
                ty: wgpu::BufferBindingType::Uniform,
                has_dynamic_offset: false,
                min_binding_size: None,
            },
            count: None,
        }],
    });
    let rect_module = device.create_shader_module(wgpu::ShaderModuleDescriptor {
        label: Some(label),
        source: wgpu::ShaderSource::Wgsl(DEPTH_RECT_SHADER.into()),
    });
    let rect_pl = device.create_pipeline_layout(&wgpu::PipelineLayoutDescriptor {
        label: Some(label),
        bind_group_layouts: &[Some(&rect_layout)],
        ..Default::default()
    });
    let rect_pipeline = device.create_render_pipeline(&wgpu::RenderPipelineDescriptor {
        label: Some(label),
        layout: Some(&rect_pl),
        vertex: wgpu::VertexState {
            module: &rect_module,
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
        fragment: None,
        multiview_mask: None,
        cache: None,
    });
    (rect_layout, rect_pipeline)
}

#[test]
fn compute_hiz_gpu_verdicts_visible_occluded_near_plane_and_odd_sizes() {
    let _gpu = test_gpu::lock();
    let Some(adapter) = test_gpu::adapter() else {
        return;
    };
    if !test_gpu::supports_depth_load(&adapter) {
        test_gpu::skip_or_fail("adapter lacks depth textureLoad");
        return;
    }
    let Some((device, queue)) = test_gpu::request_device(&adapter, &Default::default()) else {
        return;
    };
    if !compute_hiz_supported(&adapter, &device) {
        test_gpu::skip_or_fail("adapter lacks compute Hi-Z support");
        return;
    }
    let mut cull = Cull::try_new(&device, wgpu::TextureFormat::Rgba8Unorm, DepthTest::Compute)
        .unwrap_or_else(|e| panic!("Cull::new(Compute) failed on qualifying adapter: {e}"));
    cull.always = true;

    let (rect_layout, rect_pipeline) = depth_rect_pipeline(&device, "depth rect");
    let rect_buf = device.create_buffer(&wgpu::BufferDescriptor {
        label: Some("depth rect"),
        size: std::mem::size_of::<DepthRect>() as u64,
        usage: wgpu::BufferUsages::UNIFORM | wgpu::BufferUsages::COPY_DST,
        mapped_at_creation: false,
    });
    let rect_group = device.create_bind_group(&wgpu::BindGroupDescriptor {
        label: Some("depth rect"),
        layout: &rect_layout,
        entries: &[wgpu::BindGroupEntry {
            binding: 0,
            resource: rect_buf.as_entire_binding(),
        }],
    });

    let make_depth = |w: u32, h: u32, clear: f32, draw: Option<DepthRect>| -> wgpu::TextureView {
        let view = test_depth(&device, "test depth", w, h).create_view(&Default::default());
        if let Some(rect) = draw {
            queue.write_buffer(&rect_buf, 0, bytemuck::bytes_of(&rect));
        }
        let mut encoder = device.create_command_encoder(&Default::default());
        {
            let mut pass = encoder.begin_render_pass(&wgpu::RenderPassDescriptor {
                label: Some("fill depth"),
                depth_stencil_attachment: Some(wgpu::RenderPassDepthStencilAttachment {
                    view: &view,
                    depth_ops: Some(wgpu::Operations {
                        load: wgpu::LoadOp::Clear(clear),
                        store: wgpu::StoreOp::Store,
                    }),
                    stencil_ops: None,
                }),
                ..Default::default()
            });
            if draw.is_some() {
                pass.set_pipeline(&rect_pipeline);
                pass.set_bind_group(0, &rect_group, &[]);
                pass.draw(0..6, 0..1);
            }
        }
        queue.submit([encoder.finish()]);
        view
    };

    let mut uploads = upload::Uploads::new(&device);
    let run_case = |cull: &mut Cull,
                    uploads: &mut upload::Uploads,
                    depth: &wgpu::TextureView,
                    view_proj: glam::Mat4,
                    boxes: &[TestBox]|
     -> (u32, Vec<u32>, Vec<[u32; 3]>) {
        assert!(cull.begin(&device, false));
        let stamp = cull.stamp;
        let origins_data: Vec<[f32; 4]> = boxes
            .iter()
            .chain(boxes)
            .map(|([x, y, z], _)| [*x, *y, *z, 0.0])
            .collect();
        let origins = device.create_buffer(&wgpu::BufferDescriptor {
            label: Some("test origins"),
            size: (origins_data.len().max(1) * 16) as u64,
            usage: wgpu::BufferUsages::STORAGE | wgpu::BufferUsages::COPY_DST,
            mapped_at_creation: false,
        });
        queue.write_buffer(&origins, 0, bytemuck::cast_slice(&origins_data));
        let globals = device.create_buffer(&wgpu::BufferDescriptor {
            label: Some("test globals"),
            size: 64,
            usage: wgpu::BufferUsages::UNIFORM | wgpu::BufferUsages::COPY_DST,
            mapped_at_creation: false,
        });
        queue.write_buffer(&globals, 0, bytemuck::bytes_of(&view_proj.to_cols_array()));

        let mut phase2 = deferred_draws(cull, boxes);
        // In reverse order, each mixed section followed by a glass-only section with
        // the same bounds. Unbounded water in front and a tile last must stay live.
        let n = boxes.len() as u32;
        let mut water = vec![[3072, 1, 0, 0, 2 * n]];
        for i in (0..n).rev() {
            water.push([12, 1, 0, 0, i]);
            water.push([3072, 1, 0, 0, n + i]);
        }
        water.push([3072, 1, 0, 0, 2 * n + 1]);
        assert!(cull.attach_translucent(
            &device,
            &mut phase2,
            &water,
            origins_data.len() + 1,
            &mut Vec::new(),
            |i| boxes.get(i - boxes.len()).map(|&(_, bounds)| bounds),
        ));
        cull.bind_depth(&device, depth);
        let mut encoder = device.create_command_encoder(&Default::default());
        let size = depth.texture().size();
        assert!(cull.upload(
            &device,
            uploads,
            &mut encoder,
            &phase2,
            &origins,
            &globals,
            [size.width, size.height],
        ));
        cull.test_pass(&mut encoder, None);
        uploads.finish(&encoder);
        queue.submit([encoder.finish()]);

        let results = read_u32_buffer(&device, &queue, &cull.results, boxes.len());
        let draws = read_u32_buffer(&device, &queue, &cull.phase2, phase2.len() * 5);
        let (solid, translucent) = draws.as_chunks::<5>().0.split_at(boxes.len());
        assert_eq!(translucent.first(), water.first());
        assert_eq!(translucent.last(), water.last());
        let pairs = translucent[1..=2 * boxes.len()].as_chunks::<2>().0;
        let instances = solid
            .iter()
            .zip(pairs.iter().rev())
            .enumerate()
            .map(|(i, (draw, pair))| {
                assert_eq!([pair[0][4], pair[1][4]], [i as u32, n + i as u32]);
                [draw[1], pair[0][1], pair[1][1]]
            })
            .collect();
        (stamp, results, instances)
    };
    // The solid, paired translucent and standalone translucent counts for each box.
    let hidden = [0; 3];
    let seen = [1; 3];

    // Case 1: Even 64x36 reversed-Z perspective with a right-half wall at z = 0.002.
    let depth_even = make_depth(
        64,
        36,
        0.0,
        Some(DepthRect {
            bounds: [0.0, -1.0, 1.0, 1.0],
            depth: 0.002,
            pad: [0.0; 3],
        }),
    );
    let proj = glam::Mat4::perspective_rh(70f32.to_radians(), 64.0 / 36.0, 256.0, 0.05);
    let unit = [[-2.0; 3], [2.0; 3]];
    let small = [[-1.0; 3], [1.0; 3]];
    let (stamp, results, instances) = run_case(
        &mut cull,
        &mut uploads,
        &depth_even,
        proj,
        &[
            // 0: occluded behind right-half wall (max_z ~ 0.00085 < 0.002)
            ([24.0, 0.0, -50.0], unit),
            // 1: visible in front of right-half wall (max_z ~ 0.00536 > 0.002)
            ([4.0, 0.0, -10.0], small),
            // 2: visible over clear sky (0.0) on left half
            ([-16.0, 0.0, -50.0], unit),
            // 3: camera inside inflated box -> always visible
            ([0.0, 0.0, 0.0], small),
            // 4: camera outside box, one corner behind camera (near-plane crossing) -> always visible
            ([5.0, 0.0, -1.0], unit),
            // 5: strictly off-screen to the right -> culled
            ([200.0, 0.0, -50.0], unit),
        ],
    );
    let verdicts: Vec<bool> = results.iter().map(|&r| r == stamp).collect();
    assert_eq!(verdicts, vec![false, true, true, true, true, false]);
    assert_eq!(instances, vec![hidden, seen, seen, seen, seen, hidden]);

    // Case 2: Odd 67x39 depth buffer filled to 0.875 (exact dyadic f32 so -10.0 + 0.875 + 10.0
    // roundtrips bit-exact for the depth-tie box) with a single-pixel sky hole (0.0) at the odd
    // bottom-right corner (66, 38). Uses a z+10 translation matrix so boxes at origin z = -10
    // map directly to NDC without triggering the 1-block camera-inside guard.
    let depth_odd = make_depth(
        67,
        39,
        0.875,
        Some(DepthRect {
            bounds: [1.0 - 2.0 / 67.0, -1.0, 1.0, -1.0 + 2.0 / 39.0],
            depth: 0.0,
            pad: [0.0; 3],
        }),
    );
    let clip_mat = glam::Mat4::from_translation(glam::Vec3::new(0.0, 0.0, 10.0));
    let (stamp, results, instances) = run_case(
        &mut cull,
        &mut uploads,
        &depth_odd,
        clip_mat,
        &[
            // 0: occluded behind 0.875 wall (away from the corner hole)
            ([0.0, 0.0, -10.0], [[-0.5, 0.0, 0.25], [0.0, 0.5, 0.5]]),
            // 1: bit-exact depth tie (0.875 >= 0.875) -> visible
            ([0.0, 0.0, -10.0], [[-0.5, 0.0, 0.25], [0.0, 0.5, 0.875]]),
            // 2: broad box overlapping the 1-pixel sky hole at odd corner (66, 38) -> visible
            ([0.0, 0.0, -10.0], [[0.8, -1.0, 0.125], [1.0, -0.8, 0.25]]),
            // 3: tight single-pixel box directly on odd corner (66, 38) at mip 0 -> visible
            (
                [0.0, 0.0, -10.0],
                [
                    [1.0 - 1.5 / 67.0, -1.0, 0.125],
                    [1.0, -1.0 + 1.5 / 39.0, 0.25],
                ],
            ),
        ],
    );
    let verdicts: Vec<bool> = results.iter().map(|&r| r == stamp).collect();
    assert_eq!(
        verdicts,
        vec![false, true, true, true],
        "odd 67x39 hole verdict"
    );
    assert_eq!(instances, vec![hidden, seen, seen, seen]);

    // Case 3: OOM during pyramid allocation falls back to the 1x1 zeroed texture,
    // backs off repeated attempts at the same size, retries immediately when size
    // changes, and recovers at the same size once the bounded delay elapses.
    let occluded_odd = [([0.0, 0.0, -10.0], [[-0.5, 0.0, 0.2], [0.0, 0.5, 0.5]])];
    let occluded_even = [([24.0, 0.0, -50.0], unit)];
    cull.forget_depth();
    frame_targets::NO_ROOM.set(1);
    let (stamp, results, instances) =
        run_case(&mut cull, &mut uploads, &depth_odd, clip_mat, &occluded_odd);
    assert_eq!(frame_targets::NO_ROOM.get(), 0);
    frame_targets::begin_frame();
    assert!(cull.hiz.as_ref().is_some_and(|h| h.pyramid.is_none()));
    assert_eq!(results, vec![stamp]);
    assert_eq!(instances, vec![seen]);

    // Same size during backoff: no retry attempt (`NO_ROOM` stays unspent) and
    // fallback remains active.
    frame_targets::NO_ROOM.set(1);
    let (stamp, results, instances) =
        run_case(&mut cull, &mut uploads, &depth_odd, clip_mat, &occluded_odd);
    assert_eq!(
        frame_targets::NO_ROOM.get(),
        1,
        "same-size bind during OOM backoff must not retry pyramid allocation"
    );
    frame_targets::NO_ROOM.set(0);
    assert!(cull.hiz.as_ref().is_some_and(|h| h.pyramid.is_none()));
    assert_eq!(results, vec![stamp]);
    assert_eq!(instances, vec![seen]);

    // Size change clears backoff and retries immediately.
    let (stamp, results, instances) =
        run_case(&mut cull, &mut uploads, &depth_even, proj, &occluded_even);
    assert!(cull.hiz.as_ref().is_some_and(|h| h.pyramid.is_some()));
    assert_ne!(results[0], stamp);
    assert_eq!(instances, vec![hidden]);

    // Same-size recovery after the bounded retry delay elapses.
    frame_targets::NO_ROOM.set(1);
    let (stamp, results, instances) =
        run_case(&mut cull, &mut uploads, &depth_odd, clip_mat, &occluded_odd);
    assert_eq!(frame_targets::NO_ROOM.get(), 0);
    frame_targets::begin_frame();
    assert!(cull.hiz.as_ref().is_some_and(|h| h.pyramid.is_none()));
    assert_eq!(results, vec![stamp]);
    assert_eq!(instances, vec![seen]);
    for frame in 0..HIZ_OOM_RETRY_MIN {
        if frame + 1 == HIZ_OOM_RETRY_MIN {
            frame_targets::NO_ROOM.set(1);
        }
        cull.bind_depth(&device, &depth_odd);
        assert!(cull.hiz.as_ref().is_some_and(|h| h.pyramid.is_none()));
    }
    assert_eq!(
        frame_targets::NO_ROOM.get(),
        1,
        "final backoff frame must not retry allocation"
    );
    frame_targets::NO_ROOM.set(0);
    let (stamp, results, instances) =
        run_case(&mut cull, &mut uploads, &depth_odd, clip_mat, &occluded_odd);
    assert!(
        cull.hiz.as_ref().is_some_and(|h| h.pyramid.is_some()),
        "pyramid allocation must recover at the same size after backoff expires"
    );
    assert_ne!(results[0], stamp);
    assert_eq!(instances, vec![hidden]);

    // Case 4: Same-size depth rebind under OOM is error-scoped, drops the stale
    // pyramid instead of caching a failed bind group, keeps the zero-depth fallback
    // active on the next frame, and recovers cleanly once reset.
    let depth_odd_rebind = make_depth(67, 39, 0.875, None);
    frame_targets::NO_ROOM.set(1);
    let (stamp, results, instances) = run_case(
        &mut cull,
        &mut uploads,
        &depth_odd_rebind,
        clip_mat,
        &occluded_odd,
    );
    assert_eq!(frame_targets::NO_ROOM.get(), 0);
    frame_targets::begin_frame();
    assert!(cull.hiz.as_ref().is_some_and(|h| h.pyramid.is_none()));
    assert_eq!(results, vec![stamp]);
    assert_eq!(instances, vec![seen]);

    // Next frame with the same target never reuses a failed binding and stays backed off.
    frame_targets::NO_ROOM.set(1);
    let (stamp, results, instances) = run_case(
        &mut cull,
        &mut uploads,
        &depth_odd_rebind,
        clip_mat,
        &occluded_odd,
    );
    assert_eq!(frame_targets::NO_ROOM.get(), 1);
    frame_targets::NO_ROOM.set(0);
    assert!(cull.hiz.as_ref().is_some_and(|h| h.pyramid.is_none()));
    assert_eq!(results, vec![stamp]);
    assert_eq!(instances, vec![seen]);

    cull.forget_depth();
    let (stamp, results, instances) = run_case(
        &mut cull,
        &mut uploads,
        &depth_odd_rebind,
        clip_mat,
        &occluded_odd,
    );
    assert!(cull.hiz.as_ref().is_some_and(|h| h.pyramid.is_some()));
    assert_ne!(results[0], stamp);
    assert_eq!(instances, vec![hidden]);
}

#[test]
fn compute_hiz_setup_oom_falls_back_to_supported_raster_backend() {
    let _gpu = test_gpu::lock();
    let Some((adapter, device, _queue)) = indirect_device() else {
        return;
    };
    if !compute_hiz_supported(&adapter, &device) {
        test_gpu::skip_or_fail("adapter lacks compute Hi-Z support");
        return;
    }
    let Some(raster) = Cull::supported_raster(&adapter, &device) else {
        test_gpu::skip_or_fail("adapter lacks raster occlusion fallback");
        return;
    };

    // Simulated OOM during optional Hi-Z pipeline/fallback texture creation causes
    // Cull::new(Compute) to fail cleanly instead of panicking, and Cull::pick falls
    // back to the adapter's supported raster mode (`Early` or `InShader`).
    frame_targets::NO_ROOM.set(1);
    let fallback = Cull::pick(
        &adapter,
        &device,
        wgpu::TextureFormat::Rgba8Unorm,
        DepthTest::Compute,
    )
    .expect("Cull::pick must fall back to supported raster backend when Compute setup fails");
    assert_eq!(frame_targets::NO_ROOM.get(), 0);
    assert_eq!(fallback.depth_test, raster);
    assert!(fallback.hiz_read_layout().is_none());

    // Without OOM, Compute remains the primary choice.
    let compute = Cull::pick(
        &adapter,
        &device,
        wgpu::TextureFormat::Rgba8Unorm,
        DepthTest::Compute,
    )
    .expect("Cull::pick(Compute) must succeed on qualifying adapter");
    assert_eq!(compute.depth_test, DepthTest::Compute);
    assert!(compute.hiz_read_layout().is_some());
}

#[test]
fn apply_readback_matches_pod_collect_aligned_and_unaligned() {
    let stamp = 42u32;
    let words: [u32; 6] = [stamp, 0, stamp, 7, 41, stamp];
    let slots: [u32; 6] = [0, 3, TILE | 1, 5, TILE | 4, 2];
    let indices: [u32; 6] = [120, 60, 240, 180, 90, 30];
    let total = 720u64;

    let raw_aligned: Vec<u8> = words.iter().flat_map(|w| w.to_ne_bytes()).collect();
    // Reference calculation using `bytemuck::pod_collect_to_vec`.
    let ref_results: Vec<u32> = bytemuck::pod_collect_to_vec(&raw_aligned);
    let (mut ref_hidden, mut ref_indices) = (0usize, 0u64);
    for (&r, &n) in ref_results.iter().zip(&indices) {
        if r != stamp {
            ref_hidden += 1;
            ref_indices += u64::from(n);
        }
    }
    let ref_share = ref_indices as f32 / total.max(1) as f32;
    let mut ref_seen = Vec::new();
    let mut ref_tiles = Vec::new();
    for (&slot, &r) in slots.iter().zip(&ref_results) {
        let (v, idx) = if slot & TILE != 0 {
            (&mut ref_tiles, (slot & !TILE) as usize)
        } else {
            (&mut ref_seen, slot as usize)
        };
        if idx >= v.len() {
            v.resize(idx + 1, false);
        }
        v[idx] = r == stamp;
    }

    // Test aligned (offset 0) and every unaligned offset (1, 2, 3).
    let mut padded = vec![0xAAu8; 3 + raw_aligned.len()];
    let mut seen = Vec::new();
    let mut seen_tiles = Vec::new();
    for offset in 0..4 {
        padded[offset..offset + raw_aligned.len()].copy_from_slice(&raw_aligned);
        let slice = &padded[offset..offset + raw_aligned.len()];
        let (counts, share, hidden) = apply_readback(
            slice,
            &slots,
            &indices,
            stamp,
            total,
            &mut seen,
            &mut seen_tiles,
        );
        assert_eq!(counts, [ref_hidden, ref_results.len()]);
        assert_eq!(hidden, ref_indices);
        assert_eq!(share.to_bits(), ref_share.to_bits());
        assert_eq!(seen, ref_seen);
        assert_eq!(seen_tiles, ref_tiles);
    }

    // Steady-state capacity/pointer stability after warmup.
    let (seen_cap, seen_ptr) = (seen.capacity(), seen.as_ptr());
    let (tile_cap, tile_ptr) = (seen_tiles.capacity(), seen_tiles.as_ptr());
    let _ = apply_readback(
        &raw_aligned,
        &slots,
        &indices,
        stamp,
        total,
        &mut seen,
        &mut seen_tiles,
    );
    assert_eq!((seen.capacity(), seen.as_ptr()), (seen_cap, seen_ptr));
    assert_eq!(
        (seen_tiles.capacity(), seen_tiles.as_ptr()),
        (tile_cap, tile_ptr)
    );
}

/// A result that hid few quads doesn't pay for the next test, however large its share.
#[test]
fn a_small_hidden_count_leaves_the_gate_probing() {
    assert_eq!(gate(worth(0.9, 60_000), 3), (false, true));
    assert_eq!(gate(worth(0.9, 6_000_000), 3), (true, false));

    // With one near section, the second draw is a far tile and cannot pay for a test.
    let draws = [[60_000, 1, 0, 0, 0], [120_000, 1, 0, 0, 1]];
    assert!(!worth_translucent(0.9, &draws, 1));
    assert!(!worth_translucent(0.2, &draws, 2));
    assert!(worth_translucent(0.9, &draws, 2));
}

#[test]
fn supported_prefers_compute_hiz_over_hardware_early_depth() {
    let _gpu = test_gpu::lock();
    let Some((adapter, device, _queue)) = indirect_device() else {
        return;
    };
    // Compute stays the default wherever it runs, even on an adapter whose
    // raster path would be `Early`, but where it loses the device.
    let loses_device = compute_hiz_loses_device(std::env::consts::OS, &adapter.get_info());
    if compute_hiz_supported(&adapter, &device) && !loses_device {
        assert_eq!(Cull::supported(&adapter, &device), Some(DepthTest::Compute));
    } else if Cull::supported_raster(&adapter, &device) == Some(DepthTest::Early) {
        assert_eq!(Cull::supported(&adapter, &device), Some(DepthTest::Early));
    }
}

/// A world that left gives its cull buffers back (#19332): `release` returns the
/// phase 2, test and result buffers the world grew to the sizes `new` made and drops
/// the bind group and seen slots it held; the next world's upload grows them again.
#[test]
fn a_world_that_left_gives_its_cull_buffers_back() {
    let _gpu = test_gpu::lock();
    let Some(adapter) = test_gpu::adapter() else {
        return;
    };
    let features =
        (adapter.features() & wgpu::Features::INDIRECT_FIRST_INSTANCE) | Cull::features(&adapter);
    if !features.contains(wgpu::Features::INDIRECT_FIRST_INSTANCE) {
        eprintln!("skipped: adapter lacks INDIRECT_FIRST_INSTANCE");
        return;
    }
    let (device, queue) = pollster::block_on(adapter.request_device(&wgpu::DeviceDescriptor {
        required_features: features,
        ..Default::default()
    }))
    .expect("GPU test device creation failed");
    let Some(mut cull) = Cull::pick(
        &adapter,
        &device,
        wgpu::TextureFormat::Rgba8Unorm,
        DepthTest::Compute,
    ) else {
        eprintln!("skipped: occlusion culling unavailable");
        return;
    };
    let (phase2_start, tests_start, results_start) =
        (cull.phase2.size(), cull.tests.size(), cull.results.size());
    let origins = device.create_buffer(&wgpu::BufferDescriptor {
        label: Some("test origins"),
        size: 16 * 16,
        usage: wgpu::BufferUsages::STORAGE | wgpu::BufferUsages::COPY_DST,
        mapped_at_creation: false,
    });
    let globals = device.create_buffer(&wgpu::BufferDescriptor {
        label: Some("test globals"),
        size: 64,
        usage: wgpu::BufferUsages::UNIFORM | wgpu::BufferUsages::COPY_DST,
        mapped_at_creation: false,
    });
    let mut uploads = upload::Uploads::new(&device);
    let frame = |cull: &mut Cull, uploads: &mut upload::Uploads, count: usize, water: bool| {
        frame_targets::begin_frame();
        let _ = cull.begin(&device, false);
        let mut phase2 = Vec::new();
        for i in 0..count {
            let test = cull
                .deferred(i, i as u32, 1, 6, [[-0.5, 0.0, 0.25], [0.5, 1.0, 0.5]])
                .unwrap();
            cull.place(test, 0, i as u32, 1);
            phase2.push([6, 0, 0, 0, i as u32]);
        }
        let paired = water
            && cull.attach_translucent(
                &device,
                &mut phase2,
                &[[12, 1, 0, 0, 0]],
                count,
                &mut Vec::new(),
                |_| None,
            );
        assert_eq!(phase2.len(), count + usize::from(paired));
        let mut encoder = device.create_command_encoder(&Default::default());
        assert!(cull.upload(
            &device,
            uploads,
            &mut encoder,
            &phase2,
            &origins,
            &globals,
            [64, 36],
        ));
        uploads.finish(&encoder);
        queue.submit([encoder.finish()]);
        paired
    };
    // A world at its peak: more tests and phase 2 draws than the start buffers hold.
    frame(&mut cull, &mut uploads, 8, false);
    assert_eq!((cull.phase2_capacity, cull.tests_capacity), (8, 8));
    assert_eq!(cull.phase2.size(), 8 * WORDS);
    assert_eq!(cull.tests.size(), 8 * TEST_BYTES);
    assert_eq!(cull.results.size(), 8 * 4);
    assert!(cull.group.is_some());

    // One water draw would grow the buffer from eight to sixteen. With no room for
    // it, this frame and the next smaller frame must still use the original eight.
    let old = cull.phase2.clone();
    let group = cull.group.as_ref().unwrap().group.clone();
    frame_targets::NO_ROOM.set(1);
    assert!(!frame(&mut cull, &mut uploads, 8, true));
    assert_eq!(frame_targets::NO_ROOM.get(), 0);
    assert!(cull.test_data.iter().all(|test| test.data[2] == 1));
    assert_eq!(cull.phase2, old);
    assert_eq!(cull.phase2_capacity, 8);
    frame(&mut cull, &mut uploads, 4, false);
    assert_eq!(cull.phase2, old);
    assert_eq!(cull.group.as_ref().unwrap().group, group);
    assert!(frame(&mut cull, &mut uploads, 8, true));
    assert_eq!(cull.phase2_capacity, 16);
    assert_ne!(cull.group.as_ref().unwrap().group, group);
    let draws = read_u32_buffer(&device, &queue, &cull.phase2, 9 * 5);
    assert_eq!(&draws[8 * 5..], &[12, 0, 0, 0, 0]);

    cull.release(&device);
    assert!(cull.group.is_none(), "the bind group that held the origins");
    assert_eq!((cull.phase2_capacity, cull.tests_capacity), (1, 1));
    assert_eq!(cull.phase2.size(), phase2_start);
    assert_eq!(cull.tests.size(), tests_start);
    assert_eq!(cull.results.size(), results_start);
    assert!(
        cull.test_data.is_empty() && cull.test_slots.is_empty() && cull.test_indices.is_empty(),
        "the frame's test lists are empty"
    );
    // The next world's frame grows them again from the start.
    frame(&mut cull, &mut uploads, 2, false);
    assert_eq!((cull.phase2_capacity, cull.tests_capacity), (2, 2));
    assert_eq!(cull.phase2.size(), 2 * WORDS);
    assert_eq!(cull.tests.size(), 2 * TEST_BYTES);
    assert_eq!(cull.results.size(), 2 * 4);
    assert!(cull.group.is_some(), "the next world binds its origins");
}

/// `Early` marks a box around the camera as seen on every target size: its triangle once had
/// legs of one pixel at 40x30 and covered no pixel centre there. The depth is the nearest
/// everywhere, so that only the triangle passes the depth test.
#[test]
fn early_sees_a_box_around_the_camera_on_tiny_targets() {
    let _gpu = test_gpu::lock();
    let Some((_adapter, device, queue)) = indirect_device() else {
        return;
    };
    if !device
        .features()
        .contains(wgpu::Features::SHADER_EARLY_DEPTH_TEST)
    {
        test_gpu::skip_or_fail("adapter lacks SHADER_EARLY_DEPTH_TEST");
        return;
    }
    let format = wgpu::TextureFormat::Rgba8Unorm;
    let mut cull = Cull::try_new(&device, format, DepthTest::Early).expect("Cull::try_new(Early)");
    let mut uploads = upload::Uploads::new(&device);
    // The first box is around the camera, the second one behind the depth.
    let boxes: [TestBox; 2] = [
        ([0.0, 0.0, 0.0], [[-1.0; 3], [1.0; 3]]),
        ([0.0, 0.0, -50.0], [[-2.0; 3], [2.0; 3]]),
    ];
    for (w, h) in [(1, 1), (3, 200), (40, 30), (67, 39), (640, 360)] {
        assert!(cull.begin(&device, true));
        let origins = device.create_buffer(&wgpu::BufferDescriptor {
            label: Some("early test origins"),
            size: 32,
            usage: wgpu::BufferUsages::STORAGE | wgpu::BufferUsages::COPY_DST,
            mapped_at_creation: false,
        });
        let data = boxes.map(|([x, y, z], _)| [x, y, z, 0.0f32]);
        queue.write_buffer(&origins, 0, bytemuck::cast_slice(&data));
        let globals = device.create_buffer(&wgpu::BufferDescriptor {
            label: Some("early test globals"),
            size: 64,
            usage: wgpu::BufferUsages::UNIFORM | wgpu::BufferUsages::COPY_DST,
            mapped_at_creation: false,
        });
        let proj = glam::Mat4::perspective_rh(70f32.to_radians(), w as f32 / h as f32, 256.0, 0.05);
        queue.write_buffer(&globals, 0, bytemuck::bytes_of(&proj.to_cols_array()));
        let phase2 = deferred_draws(&mut cull, &boxes);
        let depth = test_depth(&device, "early test depth", w, h);
        let color = device.create_texture(&wgpu::TextureDescriptor {
            label: Some("early test color"),
            size: depth.size(),
            mip_level_count: 1,
            sample_count: 1,
            dimension: wgpu::TextureDimension::D2,
            format,
            usage: wgpu::TextureUsages::RENDER_ATTACHMENT,
            view_formats: &[],
            texture_binding_view_dimension: None,
        });
        let mut encoder = device.create_command_encoder(&Default::default());
        assert!(cull.upload(
            &device,
            &mut uploads,
            &mut encoder,
            &phase2,
            &origins,
            &globals,
            [w, h],
        ));
        {
            let mut pass = encoder.begin_render_pass(&wgpu::RenderPassDescriptor {
                label: Some("early test"),
                color_attachments: &[Some(wgpu::RenderPassColorAttachment {
                    view: &color.create_view(&Default::default()),
                    depth_slice: None,
                    resolve_target: None,
                    ops: wgpu::Operations {
                        load: wgpu::LoadOp::Clear(wgpu::Color::BLACK),
                        store: wgpu::StoreOp::Store,
                    },
                })],
                depth_stencil_attachment: Some(wgpu::RenderPassDepthStencilAttachment {
                    view: &depth.create_view(&Default::default()),
                    depth_ops: Some(wgpu::Operations {
                        load: wgpu::LoadOp::Clear(1.0),
                        store: wgpu::StoreOp::Store,
                    }),
                    stencil_ops: None,
                }),
                ..Default::default()
            });
            cull.test(&mut pass);
        }
        uploads.finish(&encoder);
        queue.submit([encoder.finish()]);
        let results = read_u32_buffer(&device, &queue, &cull.results, boxes.len());
        let seen: Vec<bool> = results.iter().map(|&r| r == cull.stamp).collect();
        assert_eq!(seen, [true, false], "{w}x{h}");
    }
}

#[test]
fn compute_hiz_spd_gpu_verdicts_exercise_multi_mip_downsample() {
    let _gpu = test_gpu::lock();
    let Some(adapter) = test_gpu::adapter() else {
        return;
    };
    if !test_gpu::supports_depth_load(&adapter) {
        return;
    }
    let limits = adapter.limits();
    if limits.max_storage_textures_per_shader_stage < 5
        || limits.max_compute_invocations_per_workgroup < 256
        || limits.max_compute_workgroup_size_x < 16
        || limits.max_compute_workgroup_size_y < 16
    {
        eprintln!("skipped: adapter lacks Hi-Z SPD compute limits");
        return;
    }
    let features =
        (adapter.features() & wgpu::Features::INDIRECT_FIRST_INSTANCE) | Cull::features(&adapter);
    if !features.contains(wgpu::Features::INDIRECT_FIRST_INSTANCE) {
        eprintln!("skipped: adapter lacks INDIRECT_FIRST_INSTANCE");
        return;
    }
    let (device, queue) = pollster::block_on(adapter.request_device(&wgpu::DeviceDescriptor {
        required_features: features,
        required_limits: limits,
        ..Default::default()
    }))
    .expect("GPU test device creation failed");
    if !compute_hiz_supported(&adapter, &device) {
        eprintln!("skipped: adapter lacks compute Hi-Z support");
        return;
    }
    let mut cull = Cull::try_new(&device, wgpu::TextureFormat::Rgba8Unorm, DepthTest::Compute)
        .expect("Cull::try_new(Compute) failed");
    assert!(
        cull.hiz.as_ref().is_some_and(|h| h.spd.is_some()),
        "HizSpd must be active when max_storage_textures_per_shader_stage >= 5"
    );
    cull.always = true;

    let (rect_layout, rect_pipeline) = depth_rect_pipeline(&device, "spd depth rect");

    let make_depth = |w: u32, h: u32, clear: f32, rect: DepthRect| -> wgpu::TextureView {
        use wgpu::util::DeviceExt as _;
        let tex = test_depth(&device, "spd test depth", w, h);
        let view = tex.create_view(&Default::default());
        let mut encoder = device.create_command_encoder(&Default::default());
        {
            let mut pass = encoder.begin_render_pass(&wgpu::RenderPassDescriptor {
                label: Some("spd test depth fill"),
                depth_stencil_attachment: Some(wgpu::RenderPassDepthStencilAttachment {
                    view: &view,
                    depth_ops: Some(wgpu::Operations {
                        load: wgpu::LoadOp::Clear(clear),
                        store: wgpu::StoreOp::Store,
                    }),
                    stencil_ops: None,
                }),
                ..Default::default()
            });
            let buf = device.create_buffer_init(&wgpu::util::BufferInitDescriptor {
                label: Some("spd depth rect"),
                contents: bytemuck::bytes_of(&rect),
                usage: wgpu::BufferUsages::UNIFORM,
            });
            let bg = device.create_bind_group(&wgpu::BindGroupDescriptor {
                label: Some("spd depth rect"),
                layout: &rect_layout,
                entries: &[wgpu::BindGroupEntry {
                    binding: 0,
                    resource: buf.as_entire_binding(),
                }],
            });
            pass.set_pipeline(&rect_pipeline);
            pass.set_bind_group(0, &bg, &[]);
            pass.draw(0..6, 0..1);
        }
        queue.submit([encoder.finish()]);
        view
    };

    let mut uploads = upload::Uploads::new(&device);
    let unit = [[-2.0; 3], [2.0; 3]];
    let small = [[-1.0; 3], [1.0; 3]];
    for (w, h) in [(128u32, 64u32), (64u32, 36u32)] {
        let depth = make_depth(
            w,
            h,
            0.0,
            DepthRect {
                bounds: [0.0, -1.0, 1.0, 1.0],
                depth: 0.002,
                pad: [0.0; 3],
            },
        );
        let proj = glam::Mat4::perspective_rh(70f32.to_radians(), w as f32 / h as f32, 256.0, 0.05);
        let boxes = [
            ([24.0, 0.0, -50.0], unit),
            ([4.0, 0.0, -10.0], small),
            ([-16.0, 0.0, -50.0], unit),
            ([0.0, 0.0, 0.0], small),
            ([5.0, 0.0, -1.0], unit),
            ([200.0, 0.0, -50.0], unit),
        ];
        assert!(cull.begin(&device, false));
        let stamp = cull.stamp;
        let origins_data: Vec<[f32; 4]> = boxes
            .iter()
            .map(|([x, y, z], _)| [*x, *y, *z, 0.0])
            .collect();
        let origins = device.create_buffer(&wgpu::BufferDescriptor {
            label: Some("spd test origins"),
            size: (origins_data.len() * 16) as u64,
            usage: wgpu::BufferUsages::STORAGE | wgpu::BufferUsages::COPY_DST,
            mapped_at_creation: false,
        });
        queue.write_buffer(&origins, 0, bytemuck::cast_slice(&origins_data));
        let globals = device.create_buffer(&wgpu::BufferDescriptor {
            label: Some("spd test globals"),
            size: 64,
            usage: wgpu::BufferUsages::UNIFORM | wgpu::BufferUsages::COPY_DST,
            mapped_at_creation: false,
        });
        queue.write_buffer(&globals, 0, bytemuck::bytes_of(&proj.to_cols_array()));

        let phase2 = deferred_draws(&mut cull, &boxes);
        cull.bind_depth(&device, &depth);
        let mut encoder = device.create_command_encoder(&Default::default());
        assert!(cull.upload(
            &device,
            &mut uploads,
            &mut encoder,
            &phase2,
            &origins,
            &globals,
            [w, h],
        ));
        cull.test_pass(&mut encoder, None);
        uploads.finish(&encoder);
        queue.submit([encoder.finish()]);
        assert!(
            cull.hiz
                .as_ref()
                .and_then(|h| h.pyramid.as_ref())
                .is_some_and(|p| p
                    .steps
                    .iter()
                    .any(|s| matches!(s, DownsampleStep::Spd { .. }))),
            "expected at least one DownsampleStep::Spd for {w}x{h}"
        );
        let results = read_u32_buffer(&device, &queue, &cull.results, boxes.len());
        let verdicts: Vec<bool> = results.iter().map(|&r| r == stamp).collect();
        assert_eq!(
            verdicts,
            vec![false, true, true, true, true, false],
            "{w}x{h}"
        );
    }
}
