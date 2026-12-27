use super::{
    Counters, DetailSupport, FragmentUnit, PartsMode, PassCounters, PassTiming, compute_parts,
    counted, counters_by_pass_json, detail_json, entry_times, frame_span, record,
};
use serde_json::json;
use std::collections::VecDeque;

fn interleave(pairs: &[(f32, f32)]) -> Vec<u64> {
    let ns = |ms: f32| (ms * 1e6) as u64;
    pairs.iter().flat_map(|p| [ns(p.0), ns(p.1)]).collect()
}

fn assert_times(got: Vec<Option<f32>>, want: &[f32]) {
    assert_eq!(got.len(), want.len(), "{got:?}");
    for (g, w) in got.iter().zip(want) {
        assert!((g.expect("timed") - w).abs() < 1e-4, "{got:?} vs {want:?}");
    }
}

#[test]
fn passes_of_one_name_count_as_their_sum() {
    let names = ["terrain", "sky", "terrain", "", "water"].map(String::from);
    let times = [Some(1.0), Some(2.0), Some(3.0), Some(9.0), None];
    let mut samples: Vec<(String, VecDeque<f32>)> = Vec::new();
    record(&mut samples, names.iter().zip(times));
    let got: Vec<(&str, Vec<f32>)> = samples
        .iter()
        .map(|(n, w)| (n.as_str(), w.iter().copied().collect()))
        .collect();
    assert_eq!(got, [("terrain", vec![4.0]), ("sky", vec![2.0])]);
}

#[test]
fn overlapping_passes_cost_from_the_previous_end() {
    // Pass 2 begins before pass 1 ends; pass 3 was never stamped.
    let stamps = [1_000_000, 3_000_000, 2_000_000, 5_000_000, 0, 0];
    let entries = [(Some(0), None), (Some(1), None), (Some(2), None)];
    assert_eq!(
        entry_times(&stamps, &entries, 1.0),
        [Some(2.0), Some(2.0), None]
    );
}

#[test]
fn parts_chain_inside_their_pass_and_the_next_pass_counts_from_its_end() {
    let stamps = interleave(&[(1.0, 5.0), (1.0, 1.5), (1.5, 4.0), (4.0, 5.0), (4.5, 9.0)]);
    let entries = [
        (Some(0), None),
        (Some(1), Some(0)),
        (Some(2), Some(0)),
        (Some(3), Some(0)),
        (Some(4), None),
    ];
    assert_times(
        entry_times(&stamps, &entries, 1.0),
        &[4.0, 0.5, 2.5, 1.0, 4.0],
    );
}

#[test]
fn a_pass_of_separate_passes_is_the_sum_of_its_parts() {
    let stamps = interleave(&[(1.0, 1.2), (1.1, 3.0), (3.0, 6.0)]);
    let entries = [
        (None, None),
        (Some(0), Some(0)),
        (Some(1), Some(0)),
        (Some(2), None),
    ];
    assert_times(entry_times(&stamps, &entries, 1.0), &[2.0, 0.2, 1.8, 3.0]);
}

#[test]
fn an_unstamped_part_loses_only_its_own_time() {
    let stamps = interleave(&[(1.0, 5.0), (1.0, 1.5), (0.0, 0.0), (4.0, 5.0)]);
    let entries = [
        (Some(0), None),
        (Some(1), Some(0)),
        (Some(2), Some(0)),
        (Some(3), Some(0)),
    ];
    assert_eq!(
        entry_times(&stamps, &entries, 1.0),
        [Some(4.0), Some(0.5), None, Some(1.0)]
    );
}

#[test]
fn a_frame_spans_its_first_stamp_to_its_last_whole_pair() {
    // A pass, its part inside it, a later pass, and one never stamped.
    let stamps = interleave(&[(1.0, 3.0), (1.5, 2.0), (2.5, 5.0), (0.0, 0.0)]);
    let entries = [
        (Some(0), None),
        (Some(1), Some(0)),
        (Some(2), None),
        (Some(3), None),
    ];
    let span = frame_span(&stamps, &entries, 1.0).expect("timed");
    assert!((span - 4.0).abs() < 1e-4, "{span}");
    assert_eq!(frame_span(&stamps, &[(None, None)], 1.0), None);
}

fn support(unit: Option<FragmentUnit>) -> DetailSupport {
    DetailSupport {
        parts: PartsMode::InsidePasses,
        encoder_stamps: true,
        counters: true,
        fragment_unit: unit,
    }
}

#[test]
fn detail_json_has_the_documented_fields_and_nesting() {
    let c = |v, f| Counters {
        vertex_shader_invocations: v,
        clipper_invocations: 2_050_000,
        clipper_primitives_out: 1_200_000,
        fragment_shader_invocations: f,
    };
    let counters = vec![
        (
            "World".to_owned(),
            PassCounters {
                total: c(4_100_000, 6_300_000),
                pixels: 2_073_600,
                parts: vec![
                    ("before translucent".into(), c(3_000_000, 5_100_000)),
                    ("translucent terrain".into(), c(1_100_000, 1_200_000)),
                ],
            },
        ),
        (
            "Visibility IDs".to_owned(),
            PassCounters {
                total: c(10, 20),
                pixels: 100,
                parts: Vec::new(),
            },
        ),
    ];
    let parts = vec![("GPU culling".to_owned(), vec![("cull".to_owned(), 0.31049)])];
    let got = detail_json(&parts, &counters, support(Some(FragmentUnit::Pixel)));
    let want = json!({
        "gpu_pass_detail": {"parts_mode": "inside_passes", "counters": true, "fragment_unit": "pixel"},
        "gpu_pass_parts": {"GPU culling": {"cull": 0.31}},
        "gpu_counters": {
            "World": {
                "vertex_shader_invocations": 4_100_000, "clipper_invocations": 2_050_000,
                "clipper_primitives_out": 1_200_000, "fragment_shader_invocations": 6_300_000,
                "pixels": 2_073_600, "fragments_per_pixel": 3.04,
                "parts": {
                    "before translucent": {
                        "vertex_shader_invocations": 3_000_000, "clipper_invocations": 2_050_000,
                        "clipper_primitives_out": 1_200_000, "fragment_shader_invocations": 5_100_000
                    },
                    "translucent terrain": {
                        "vertex_shader_invocations": 1_100_000, "clipper_invocations": 2_050_000,
                        "clipper_primitives_out": 1_200_000, "fragment_shader_invocations": 1_200_000
                    }
                }
            },
            "Visibility IDs": {
                "vertex_shader_invocations": 10, "clipper_invocations": 2_050_000,
                "clipper_primitives_out": 1_200_000, "fragment_shader_invocations": 20,
                "pixels": 100, "fragments_per_pixel": 0.2
            }
        }
    });
    assert_eq!(got, want);
}

#[test]
fn quad_counting_devices_scale_fragments_per_pixel_and_unknown_ones_omit_it() {
    let counted = vec![(
        "World".to_owned(),
        PassCounters {
            total: Counters {
                fragment_shader_invocations: 1000,
                ..Default::default()
            },
            pixels: 2000,
            parts: Vec::new(),
        },
    )];
    let per_pixel =
        |unit| counters_by_pass_json(&counted, unit)["World"]["fragments_per_pixel"].clone();
    assert_eq!(per_pixel(Some(FragmentUnit::Pixel)), json!(0.5));
    assert_eq!(per_pixel(Some(FragmentUnit::Quad)), json!(2.0));
    assert!(per_pixel(None).is_null());
}

#[test]
fn calibration_counts_name_the_unit() {
    let pixels = 64 * 64;
    // 4096 is NVIDIA's pixel count, 1056 RADV's quads of two triangles over a diagonal.
    for (count, unit) in [
        (4096, Some(FragmentUnit::Pixel)),
        (1024, Some(FragmentUnit::Quad)),
        (1056, Some(FragmentUnit::Quad)),
        (2048, None),
        (0, None),
        (8192, None),
    ] {
        assert_eq!(FragmentUnit::of_calibration(count, pixels), unit, "{count}");
    }
}

const SHADER: &str = "
@group(0) @binding(0) var<storage, read_write> out: array<u32>;
@compute @workgroup_size(256) fn light(@builtin(global_invocation_id) id: vec3<u32>) {
    if (id.x == 0u) { out[0] = 1u; }
}
@compute @workgroup_size(256) fn heavy(@builtin(global_invocation_id) id: vec3<u32>) {
    var a = id.x;
    for (var i = 0u; i < 16384u; i++) { a = (a ^ (a >> 3u)) * 1664525u + i; }
    out[id.x] = a;
}";

fn device() -> Option<(wgpu::Device, wgpu::Queue)> {
    let adapter = crate::gfx::test_gpu::adapter()?;
    let needed = wgpu::Features::TIMESTAMP_QUERY | wgpu::Features::TIMESTAMP_QUERY_INSIDE_PASSES;
    if !adapter.features().contains(needed) {
        crate::gfx::test_gpu::skip_or_fail("adapter lacks timestamp queries inside passes");
        return None;
    }
    eprintln!("pass parts on {}", adapter.get_info().name);
    crate::gfx::test_gpu::request_device(
        &adapter,
        &wgpu::DeviceDescriptor {
            required_features: needed,
            ..Default::default()
        },
    )
}

/// The pass's median and its parts' medians after 20 timed frames of light, heavy, light2.
fn timed_parts(
    device: &wgpu::Device,
    queue: &wgpu::Queue,
    mode: Option<PartsMode>,
) -> (f32, Vec<(String, f32)>) {
    let mut timing = match mode {
        Some(mode) => PassTiming::with_parts_mode(device, queue, mode),
        None => PassTiming::new(device, queue),
    }
    .unwrap();
    timing.set_detail(true);
    let module = device.create_shader_module(wgpu::ShaderModuleDescriptor {
        label: None,
        source: wgpu::ShaderSource::Wgsl(SHADER.into()),
    });
    let pipeline = |entry| {
        device.create_compute_pipeline(&wgpu::ComputePipelineDescriptor {
            label: None,
            layout: None,
            module: &module,
            entry_point: Some(entry),
            compilation_options: Default::default(),
            cache: None,
        })
    };
    let (light, heavy) = (pipeline("light"), pipeline("heavy"));
    let buffer = device.create_buffer(&wgpu::BufferDescriptor {
        label: None,
        size: 256 * 256 * 4,
        usage: wgpu::BufferUsages::STORAGE,
        mapped_at_creation: false,
    });
    let bind = |pipeline: &wgpu::ComputePipeline| {
        device.create_bind_group(&wgpu::BindGroupDescriptor {
            label: None,
            layout: &pipeline.get_bind_group_layout(0),
            entries: &[wgpu::BindGroupEntry {
                binding: 0,
                resource: buffer.as_entire_binding(),
            }],
        })
    };
    let (light_group, heavy_group) = (bind(&light), bind(&heavy));
    let run = |pass: &mut wgpu::ComputePass<'_>, pipeline, group, n| {
        pass.set_bind_group(0, group, &[]);
        pass.set_pipeline(pipeline);
        pass.dispatch_workgroups(n, 1, 1);
    };
    // A timed frame takes two iterations: record it, then resolve and map its times.
    for _ in 0..60 {
        timing.begin(device, queue);
        let mut encoder = device.create_command_encoder(&Default::default());
        compute_parts(
            &mut encoder,
            Some(&mut timing),
            "parts",
            &mut [
                ("light", &mut |p| run(p, &light, &light_group, 1)),
                ("heavy", &mut |p| run(p, &heavy, &heavy_group, 256)),
                ("light2", &mut |p| run(p, &light, &light_group, 1)),
            ],
        );
        queue.submit([encoder.finish()]);
        timing.submitted(queue);
        device.poll(wgpu::PollType::wait_indefinitely()).unwrap();
    }
    let parent = timing.medians().into_iter().find(|m| m.0 == "parts");
    let mut parts = timing.part_medians();
    assert_eq!(parts.len(), 1, "{parts:?}");
    (parent.expect("the pass has a time").1, parts.remove(0).1)
}

#[test]
#[ignore = "daily"]
fn the_heavy_part_of_a_pass_has_the_largest_time() {
    let _gpu = crate::gfx::test_gpu::lock();
    let Some((device, queue)) = device() else {
        eprintln!("no GPU with timestamps inside passes: skipped");
        return;
    };
    for mode in [None, Some(PartsMode::SeparatePasses)] {
        let (parent, parts) = timed_parts(&device, &queue, mode);
        let names: Vec<_> = parts.iter().map(|p| p.0.as_str()).collect();
        assert_eq!(names, ["light", "heavy", "light2"], "{mode:?}");
        let heavy = parts[1].1;
        assert!(parts.iter().all(|p| p.1 <= heavy), "{mode:?} {parts:?}");
        let sum: f32 = parts.iter().map(|p| p.1).sum();
        assert!(parent >= sum * 0.95, "{mode:?} {parent} < {parts:?}");
        eprintln!("{mode:?}: parent {parent:.4} ms, parts {parts:?}");
    }
}

const QUADS: &str = "
@vertex fn vs(@builtin(vertex_index) v: u32, @builtin(instance_index) k: u32) -> @builtin(position) vec4<f32> {
    var xy = array<vec2<f32>, 6>(vec2(-1.0, -1.0), vec2(1.0, -1.0), vec2(1.0, 1.0), vec2(-1.0, -1.0), vec2(1.0, 1.0), vec2(-1.0, 1.0));
    return vec4<f32>(xy[v], f32(k + 1u) / 9.0, 1.0);
}
@early_depth_test(force)
@fragment fn fs() -> @location(0) vec4<f32> { return vec4<f32>(1.0); }";
const QUAD_COUNT: u32 = 8;
const SIDE: u32 = 64;

fn timestamp_device() -> Option<(wgpu::Device, wgpu::Queue)> {
    let adapter = crate::gfx::test_gpu::adapter()?;
    let needed = wgpu::Features::TIMESTAMP_QUERY
        | wgpu::Features::TIMESTAMP_QUERY_INSIDE_PASSES
        | wgpu::Features::SHADER_EARLY_DEPTH_TEST;
    if !adapter.features().contains(needed) {
        crate::gfx::test_gpu::skip_or_fail("no GPU with timestamps inside passes");
        return None;
    }
    let (device, queue) = crate::gfx::test_gpu::request_device(
        &adapter,
        &wgpu::DeviceDescriptor {
            required_features: needed,
            ..Default::default()
        },
    )?;
    device.on_uncaptured_error(std::sync::Arc::new(|e| panic!("{e}")));
    Some((device, queue))
}

fn stats_device() -> Option<(wgpu::Device, wgpu::Queue)> {
    let adapter = crate::gfx::test_gpu::adapter()?;
    let needed = wgpu::Features::TIMESTAMP_QUERY
        | wgpu::Features::PIPELINE_STATISTICS_QUERY
        | wgpu::Features::SHADER_EARLY_DEPTH_TEST;
    if adapter.get_info().backend != wgpu::Backend::Vulkan || !adapter.features().contains(needed) {
        crate::gfx::test_gpu::skip_or_fail(
            "adapter lacks Vulkan pipeline statistics and timestamp queries",
        );
        return None;
    }
    eprintln!("pass counters on {}", adapter.get_info().name);
    crate::gfx::test_gpu::request_device(
        &adapter,
        &wgpu::DeviceDescriptor {
            required_features: needed,
            ..Default::default()
        },
    )
}

struct Scene {
    color: wgpu::TextureView,
    depth: wgpu::TextureView,
    pipeline: wgpu::RenderPipeline,
}

impl Scene {
    fn new(device: &wgpu::Device) -> Self {
        let target = |format, label| {
            device
                .create_texture(&wgpu::TextureDescriptor {
                    label: Some(label),
                    size: wgpu::Extent3d {
                        width: SIDE,
                        height: SIDE,
                        depth_or_array_layers: 1,
                    },
                    mip_level_count: 1,
                    sample_count: 1,
                    dimension: wgpu::TextureDimension::D2,
                    format,
                    usage: wgpu::TextureUsages::RENDER_ATTACHMENT,
                    view_formats: &[],
                    texture_binding_view_dimension: None,
                })
                .create_view(&Default::default())
        };
        let module = device.create_shader_module(wgpu::ShaderModuleDescriptor {
            label: None,
            source: wgpu::ShaderSource::Wgsl(QUADS.into()),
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
                depth_compare: Some(wgpu::CompareFunction::Less),
                stencil: Default::default(),
                bias: Default::default(),
            }),
            multisample: Default::default(),
            fragment: Some(wgpu::FragmentState {
                module: &module,
                entry_point: Some("fs"),
                compilation_options: Default::default(),
                targets: &[Some(wgpu::TextureFormat::Rgba8Unorm.into())],
            }),
            multiview_mask: None,
            cache: None,
        });
        Self {
            color: target(wgpu::TextureFormat::Rgba8Unorm, "color"),
            depth: target(wgpu::TextureFormat::Depth32Float, "depth"),
            pipeline,
        }
    }

    fn pass<'e>(
        &self,
        encoder: &'e mut wgpu::CommandEncoder,
        timestamp_writes: Option<wgpu::RenderPassTimestampWrites<'_>>,
    ) -> wgpu::RenderPass<'e> {
        let mut pass = encoder.begin_render_pass(&wgpu::RenderPassDescriptor {
            timestamp_writes,
            color_attachments: &[Some(wgpu::RenderPassColorAttachment {
                view: &self.color,
                depth_slice: None,
                resolve_target: None,
                ops: wgpu::Operations {
                    load: wgpu::LoadOp::Clear(wgpu::Color::BLACK),
                    store: wgpu::StoreOp::Store,
                },
            })],
            depth_stencil_attachment: Some(wgpu::RenderPassDepthStencilAttachment {
                view: &self.depth,
                depth_ops: Some(wgpu::Operations {
                    load: wgpu::LoadOp::Clear(1.0),
                    store: wgpu::StoreOp::Discard,
                }),
                stencil_ops: None,
            }),
            ..Default::default()
        });
        pass.set_pipeline(&self.pipeline);
        pass
    }
}

fn near_first(pass: &mut wgpu::RenderPass<'_>) {
    for k in 0..QUAD_COUNT {
        pass.draw(0..6, k..k + 1);
    }
}

fn far_first(pass: &mut wgpu::RenderPass<'_>) {
    for k in (0..QUAD_COUNT).rev() {
        pass.draw(0..6, k..k + 1);
    }
}

/// Starts the next frame of the wanted kind (frames alternate), and returns it recording.
fn frame_of_kind(
    timing: &mut PassTiming,
    device: &wgpu::Device,
    queue: &wgpu::Queue,
    counts: bool,
) {
    for _ in 0..6 {
        timing.begin(device, queue);
        if timing.recording() && (timing.counters_frame() == counts) {
            return;
        }
        device.poll(wgpu::PollType::wait_indefinitely()).unwrap();
    }
    panic!("no frame of the wanted kind");
}

fn finish(
    timing: &mut PassTiming,
    device: &wgpu::Device,
    queue: &wgpu::Queue,
    encoder: wgpu::CommandEncoder,
) {
    queue.submit([encoder.finish()]);
    timing.submitted(queue);
    device.poll(wgpu::PollType::wait_indefinitely()).unwrap();
}

#[test]
fn counters_see_the_overdraw_that_draw_order_makes() {
    let _gpu = crate::gfx::test_gpu::lock();
    let Some((device, queue)) = stats_device() else {
        eprintln!("no GPU with pipeline statistics: skipped");
        return;
    };
    device.on_uncaptured_error(std::sync::Arc::new(|e| panic!("{e}")));
    let scene = Scene::new(&device);
    let mut timing = PassTiming::new(&device, &queue).unwrap();
    timing.set_detail(true);
    let pixels = u64::from(SIDE * SIDE);

    // Out of its frame, a counted pass counts nothing and still ends cleanly.
    frame_of_kind(&mut timing, &device, &queue, false);
    let mut encoder = device.create_command_encoder(&Default::default());
    let pass = scene.pass(&mut encoder, timing.writes("parts frame"));
    let mut pass = counted(Some(&mut timing), pass, pixels, "all");
    assert!(!pass.counting);
    near_first(&mut pass);
    drop(pass);
    finish(&mut timing, &device, &queue, encoder);

    frame_of_kind(&mut timing, &device, &queue, true);
    let mut encoder = device.create_command_encoder(&Default::default());
    let pass = scene.pass(&mut encoder, timing.writes("near first"));
    let mut pass = counted(Some(&mut timing), pass, pixels, "all");
    assert!(pass.counting);
    near_first(&mut pass);
    drop(pass);
    let pass = scene.pass(&mut encoder, timing.writes("far first"));
    let mut pass = counted(Some(&mut timing), pass, pixels, "all");
    far_first(&mut pass);
    drop(pass);
    let pass = scene.pass(&mut encoder, timing.writes("split"));
    let mut pass = counted(Some(&mut timing), pass, pixels, "a");
    far_first(&mut pass);
    pass.split(Some(&mut timing), "b");
    drop(pass);
    finish(&mut timing, &device, &queue, encoder);
    for _ in 0..4 {
        timing.begin(&device, &queue);
        device.poll(wgpu::PollType::wait_indefinitely()).unwrap();
    }

    let counters = timing.counter_medians();
    let get = |name: &str| {
        let found = counters.iter().find(|c| c.0 == name);
        &found
            .unwrap_or_else(|| panic!("{name} missing from {counters:?}"))
            .1
    };
    let (near, far, split) = (get("near first"), get("far first"), get("split"));
    eprintln!("near first {near:?}\nfar first {far:?}\nsplit {split:?}");
    // RADV counts shaded 2x2 quads (1056 per full-screen layer here), NVIDIA counts pixels.
    let full = u64::from(QUAD_COUNT) * pixels / 4;
    assert!(far.total.fragment_shader_invocations >= full, "{far:?}");
    let unit = timing.detail_support().fragment_unit.expect("calibrated");
    // The unit the calibration draw found must turn this scene's count back into its pixels.
    assert!(
        unit.pixels_of(far.total.fragment_shader_invocations) >= u64::from(QUAD_COUNT) * pixels,
        "{unit:?} {far:?}"
    );
    assert!(
        near.total.fragment_shader_invocations <= 2 * pixels,
        "{near:?}"
    );
    assert!(
        far.total.fragment_shader_invocations
            >= near.total.fragment_shader_invocations * u64::from(QUAD_COUNT) / 2
    );
    assert_eq!(
        near.total.vertex_shader_invocations,
        far.total.vertex_shader_invocations
    );
    assert_eq!(
        near.total.clipper_primitives_out,
        far.total.clipper_primitives_out
    );
    assert!(near.total.clipper_primitives_out >= 2 * u64::from(QUAD_COUNT));
    assert_eq!((near.pixels, near.parts.len()), (pixels, 0));
    let [(a, a_count), (b, b_count)] = &split.parts[..] else {
        panic!("two segments expected: {split:?}");
    };
    assert_eq!((a.as_str(), b.as_str()), ("a", "b"));
    assert!(a_count.fragment_shader_invocations >= full);
    assert_eq!(b_count.fragment_shader_invocations, 0);
    assert_eq!(split.total, *a_count);
}

#[test]
#[ignore = "daily"]
fn stages_split_a_render_pass_in_a_plain_frame_and_kept_frames_hold_them() {
    let _gpu = crate::gfx::test_gpu::lock();
    let Some((device, queue)) = timestamp_device() else {
        return;
    };
    let scene = Scene::new(&device);
    let mut timing = PassTiming::new(&device, &queue).unwrap();
    timing.keep_frames(true);
    for _ in 0..12 {
        timing.begin(&device, &queue);
        let mut encoder = device.create_command_encoder(&Default::default());
        let pass = scene.pass(&mut encoder, timing.writes("World"));
        let mut pass = counted(Some(&mut timing), pass, 0, "all");
        pass.stage(Some(&mut timing), "near first");
        near_first(&mut pass);
        pass.stage(Some(&mut timing), "far first");
        far_first(&mut pass);
        drop(pass);
        finish(&mut timing, &device, &queue, encoder);
    }
    let parts = timing.part_medians();
    let names: Vec<_> = parts
        .iter()
        .flat_map(|(pass, list)| {
            list.iter()
                .map(move |(part, _)| (pass.as_str(), part.as_str()))
        })
        .collect();
    assert_eq!(names, [("World", "near first"), ("World", "far first")]);
    let frames = timing.take_frames();
    assert!(!frames.is_empty());
    let f = &frames[0];
    let world = f
        .passes
        .iter()
        .find(|p| p.0 == "World")
        .expect("World timed")
        .1;
    let total = f.total_ms.expect("a total");
    assert!(total >= world * 0.999, "{total} < {world}");
    let staged: f32 = f.parts[0].1.iter().map(|p| p.1).sum();
    assert!(staged <= world * 1.001, "{staged} > {world}");
    assert!(timing.take_frames().is_empty());

    timing.clear_samples();
    assert!(timing.medians().is_empty());
    assert!(timing.part_medians().is_empty());
    assert!(timing.counter_medians().is_empty());
}

/// A reset while a timed frame is on its way back: its times stay out of the medians once
/// it is read, and the frames after it are recorded.
#[test]
#[ignore = "daily"]
fn a_reset_leaves_out_the_frame_in_flight_and_records_the_next() {
    let _gpu = crate::gfx::test_gpu::lock();
    let Some((device, queue)) = timestamp_device() else {
        return;
    };
    let scene = Scene::new(&device);
    let mut timing = PassTiming::new(&device, &queue).unwrap();
    timing.gap = std::time::Duration::ZERO;
    let frame = |timing: &mut PassTiming, name: &str| {
        timing.begin(&device, &queue);
        let mut encoder = device.create_command_encoder(&Default::default());
        drop(scene.pass(&mut encoder, timing.writes(name)));
        finish(timing, &device, &queue, encoder);
    };
    frame(&mut timing, "Before");
    timing.clear_samples();
    for _ in 0..6 {
        frame(&mut timing, "After");
    }
    let names: Vec<String> = timing.medians().into_iter().map(|m| m.0).collect();
    assert_eq!(names, ["After"]);
}
