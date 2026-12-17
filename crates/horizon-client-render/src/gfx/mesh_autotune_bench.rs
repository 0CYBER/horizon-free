//! On-device GPU micro-benchmark harness for [`super::resolve_mesh_tune`].
//!
//! Eliminates two biases that skewed earlier 24-section cold-start measurements:
//! 1. **Pre-compilation & steady-clock warmup:** All pruned mesh-shader candidate pipelines are
//!    compiled up front before any GPU clock warmup or timing begins, preventing CPU compilation
//!    gaps from letting GPU boost clocks drop between candidates.
//! 2. **Far-render-distance scaling & 3x3 Latin-square shootout:** Measures `{MDI, Flat, Mesh}`
//!    on a shared 256-section, variable-density (~246k quads / 3,840 meshlets) multi-distance
//!    scene spanning near/mid/far terrain bands at up to 1080p, using a balanced 3x3 Latin-square
//!    order so every backend runs 1st, 2nd, and 3rd exactly once at steady boost clocks.

use std::time::Instant;

use super::{BenchmarkReport, CALIBRATION_TIMEOUT, CandidateTiming, MeshTuneConfig};

const WARMUP_ITERS: usize = 2;
const TIMED_ITERS: usize = 6;
/// Number of sections in the far-RD scaling fixture (16x larger draw count than the old 24-section
/// micro-fixture so MDI draw-call overhead, Flat index-buffer streaming, and Meshlet packing all
/// scale realistically).
pub(super) const BENCH_SECTIONS: usize = 256;
/// Realistic per-section quad counts cycling sparse to dense (all exact multiples of 64 quads = 1
/// meshlet, averaging 960 quads/section -> 245,760 quads / 3,840 meshlets total).
const SECTION_QUAD_PATTERN: [usize; 4] = [256, 512, 1024, 2048];
const MAX_SECTION_QUADS: usize = 2048;

/// Inputs needed to benchmark candidates and baselines on a live `wgpu::Device`.
pub(super) struct BenchRequest<'a> {
    pub device: &'a wgpu::Device,
    pub queue: &'a wgpu::Queue,
    pub group0: &'a wgpu::BindGroupLayout,
    pub group1: &'a wgpu::BindGroupLayout,
    pub mdi_pipeline: Option<&'a wgpu::RenderPipeline>,
    pub flat_pipeline: Option<&'a wgpu::RenderPipeline>,
    pub multi_draw: bool,
    pub cull: Option<&'a mut crate::gfx::cull::Cull>,
    pub color_cfg: (wgpu::TextureFormat, bool),
    pub sprite_constants: &'a [(&'a str, f64)],
    pub candidates: &'a [MeshTuneConfig],
}

/// Synthetic multi-distance packed terrain fixture shared across MDI, Flat, and Mesh runs.
struct BenchScene {
    width: u32,
    height: u32,
    vp: glam::Mat4,
    total_quads: usize,
    sec_starts: Vec<usize>,
    sec_quads: Vec<usize>,
    arena_words: Vec<[u32; 2]>,
    group0_bg: wgpu::BindGroup,
    group1_bg: wgpu::BindGroup,
    origins_buf: wgpu::Buffer,
    color_view: wgpu::TextureView,
    depth_view: wgpu::TextureView,
}

struct TimestampRing {
    query_set: wgpu::QuerySet,
    resolve_buf: wgpu::Buffer,
    readback_buf: wgpu::Buffer,
    query_count: u32,
    query_bytes: u64,
    ts_period: f64,
}

struct CompiledMeshCandidate {
    cfg: MeshTuneConfig,
    pipeline: wgpu::RenderPipeline,
    group2_bg: wgpu::BindGroup,
    dispatch: (u32, u32, u32),
}

struct MdiResources<'a> {
    pipeline: &'a wgpu::RenderPipeline,
    sec_index_buf: wgpu::Buffer,
    indirect_buf: Option<wgpu::Buffer>,
    draw_args: Vec<(u32, i32, u32)>,
}

struct FlatResources<'a> {
    pipeline: &'a wgpu::RenderPipeline,
    index_buf: wgpu::Buffer,
    index_count: u32,
    base_vertex: i32,
}

/// Computes the deterministic per-section quad count for `sec`.
pub(super) fn section_quad_count(sec: usize) -> usize {
    SECTION_QUAD_PATTERN[sec % SECTION_QUAD_PATTERN.len()]
}

/// Computes the median of `samples` (returns `None` when empty).
pub(super) fn median_u64(samples: &mut [u64]) -> Option<u64> {
    if samples.is_empty() {
        return None;
    }
    samples.sort_unstable();
    Some(samples[samples.len() / 2])
}

/// Records candidate 0's post-sweep retry timing against its own config, inserting an entry if
/// candidate 0 produced no valid timestamps during the sweep and keeping the lower median when
/// both attempts measured it.
pub(super) fn record_candidate0_retry(
    candidates: &mut Vec<CandidateTiming>,
    cand0_cfg: MeshTuneConfig,
    warm_ns: u64,
    best_idx: &mut Option<(usize, u64)>,
) {
    let updated_ns = if let Some(entry0) = candidates.iter_mut().find(|c| c.config == cand0_cfg) {
        if warm_ns < entry0.median_gpu_ns {
            entry0.median_gpu_ns = warm_ns;
            Some(warm_ns)
        } else {
            None
        }
    } else {
        candidates.insert(
            0,
            CandidateTiming {
                config: cand0_cfg,
                median_gpu_ns: warm_ns,
            },
        );
        Some(warm_ns)
    };
    if let Some(ns) = updated_ns
        && best_idx.is_none_or(|(_, best_ns)| ns < best_ns)
    {
        *best_idx = Some((0, ns));
    }
}

/// Polls `device` until `submission` completes or `deadline` expires.
fn poll_before_deadline(
    device: &wgpu::Device,
    submission: Option<wgpu::SubmissionIndex>,
    deadline: Instant,
) -> bool {
    let Some(remaining) = deadline.checked_duration_since(Instant::now()) else {
        return false;
    };
    device
        .poll(wgpu::PollType::Wait {
            submission_index: submission,
            timeout: Some(remaining),
        })
        .is_ok()
}

/// Reads back `pair_count` `(begin, end)` timestamp pairs from `ring.readback_buf` before
/// `deadline` and returns all valid positive GPU durations in nanoseconds.
fn read_gpu_samples_ns(
    device: &wgpu::Device,
    submission: Option<wgpu::SubmissionIndex>,
    ring: &TimestampRing,
    pair_count: usize,
    deadline: Instant,
    label: &str,
) -> Option<Vec<u64>> {
    let slice = ring.readback_buf.slice(..);
    let (tx, rx) = std::sync::mpsc::channel();
    slice.map_async(wgpu::MapMode::Read, move |res| {
        let _ = tx.send(res);
    });
    if !poll_before_deadline(device, submission, deadline) {
        log::warn!(
            "Horizon mesh autotune: timed pass poll timed out for {label} after {}s",
            CALIBRATION_TIMEOUT.as_secs()
        );
        return None;
    }
    let remaining = deadline
        .checked_duration_since(Instant::now())
        .unwrap_or_default();
    match rx.recv_timeout(remaining) {
        Ok(Ok(())) => {
            let samples = slice.get_mapped_range().ok().and_then(|data| {
                let raw: Vec<u64> = data
                    .as_chunks::<8>()
                    .0
                    .iter()
                    .copied()
                    .map(u64::from_le_bytes)
                    .collect();
                drop(data);
                let out: Vec<u64> = (0..pair_count)
                    .filter_map(|i| {
                        let s = raw.get(i * 2).copied()?;
                        let e = raw.get(i * 2 + 1).copied()?;
                        (e > s).then(|| ((e - s) as f64 * ring.ts_period).round() as u64)
                    })
                    .collect();
                (!out.is_empty()).then_some(out)
            });
            ring.readback_buf.unmap();
            samples
        }
        Ok(Err(err)) => {
            log::warn!("Horizon mesh autotune: timestamp readback map failed for {label}: {err}");
            None
        }
        Err(_) => {
            log::warn!(
                "Horizon mesh autotune: timestamp readback timed out for {label} after {}s",
                CALIBRATION_TIMEOUT.as_secs()
            );
            None
        }
    }
}

fn build_scene(req: &BenchRequest<'_>) -> BenchScene {
    let device = req.device;
    let queue = req.queue;
    let max_tex = device.limits().max_texture_dimension_2d;
    let (width, height) = if max_tex >= 2048 {
        (1920u32, 1080u32)
    } else {
        (1280u32, 720u32)
    };

    let mut sec_starts = Vec::with_capacity(BENCH_SECTIONS);
    let mut sec_quads = Vec::with_capacity(BENCH_SECTIONS);
    let mut total_quads = 0usize;
    for sec in 0..BENCH_SECTIONS {
        let count = section_quad_count(sec);
        sec_starts.push(total_quads);
        sec_quads.push(count);
        total_quads += count;
    }

    let mut arena_words: Vec<[u32; 2]> = Vec::with_capacity(total_quads * 3);
    let mut block_slots: Vec<u32> = Vec::with_capacity((total_quads >> 6) + 1);
    let mut slot_origins: Vec<[f32; 4]> = Vec::with_capacity(BENCH_SECTIONS);

    // Arrange 256 sections front-to-back across near (36..108m), mid (124..268m), and far
    // (284..560m) distance tiers with realistic lateral spread and vertical rolling hills.
    for (sec, &count) in sec_quads.iter().enumerate() {
        let tier = if sec < 52 {
            0usize
        } else if sec < 140 {
            1usize
        } else {
            2usize
        };
        let (tier_idx, tier_cols, dist_base, dist_step, lateral_span, y_base) = match tier {
            0 => (sec, 13usize, 36.0f32, 18.0f32, 18.0f32, -16.0f32),
            1 => (sec - 52, 16usize, 124.0f32, 24.0f32, 24.0f32, -36.0f32),
            _ => (sec - 140, 20usize, 284.0f32, 40.0f32, 32.0f32, -64.0f32),
        };
        let col = (tier_idx % tier_cols) as f32 - (tier_cols as f32 - 1.0) * 0.5;
        let row = (tier_idx / tier_cols) as f32;
        let lateral = col * lateral_span;
        let dist = dist_base + row * dist_step;
        let hill = ((sec as f32) * 0.73).sin() * 10.0;
        let y = y_base - row * 6.0 + hill;
        slot_origins.push([lateral, y, -dist, 1.0]);

        let sec_blocks = count >> 6;
        block_slots.extend(std::iter::repeat_n(sec as u32, sec_blocks));

        for q in 0..count {
            let bx = (q & 15) as u32;
            let bz = ((q >> 4) & 15) as u32;
            let by = ((q >> 8) & 15) as u32;
            // Alternate +Y ground tops (axis=1, side=1) and +Z vertical faces (axis=2, side=1),
            // both front-facing toward our camera looking down -Z and -Y.
            let axis = if (q & 1) == 0 { 2u32 } else { 1u32 };
            let orient = bx | (by << 4) | (bz << 8) | (axis << 12) | (1u32 << 14);
            let lo_x = 0xff_ff_ff_ffu32;
            let lo_y = 0xff_ff_ff_ffu32;
            let lo_z = (16u32 << 6) | (16u32 << 18) | (0b11_10_00_01u32 << 24);
            let hi_x = 0x0fff_0000u32 | u32::from(crate::mesher::OPAQUE_LAYER);
            let hi_y = 0x00ff_ffffu32;
            let hi_z = 0x0000_0fffu32 | (orient << 12);
            arena_words.push([lo_x, lo_y]);
            arena_words.push([lo_z, hi_x]);
            arena_words.push([hi_y, hi_z]);
        }
    }

    let arena_buf = device.create_buffer(&wgpu::BufferDescriptor {
        label: Some("Mesh autotune arena"),
        size: (arena_words.len() * std::mem::size_of::<[u32; 2]>()) as u64,
        usage: wgpu::BufferUsages::STORAGE | wgpu::BufferUsages::COPY_DST,
        mapped_at_creation: false,
    });
    queue.write_buffer(&arena_buf, 0, bytemuck::cast_slice(&arena_words));

    let block_slots_buf = device.create_buffer(&wgpu::BufferDescriptor {
        label: Some("Mesh autotune block_slots"),
        size: (block_slots.len() * std::mem::size_of::<u32>()) as u64,
        usage: wgpu::BufferUsages::STORAGE | wgpu::BufferUsages::COPY_DST,
        mapped_at_creation: false,
    });
    queue.write_buffer(&block_slots_buf, 0, bytemuck::cast_slice(&block_slots));

    let origins_buf = device.create_buffer(&wgpu::BufferDescriptor {
        label: Some("Mesh autotune slot_origins"),
        size: (slot_origins.len() * std::mem::size_of::<[f32; 4]>()) as u64,
        usage: wgpu::BufferUsages::STORAGE
            | wgpu::BufferUsages::VERTEX
            | wgpu::BufferUsages::COPY_DST,
        mapped_at_creation: false,
    });
    queue.write_buffer(&origins_buf, 0, bytemuck::cast_slice(&slot_origins));

    let aspect = width as f32 / height as f32;
    let proj = glam::Mat4::perspective_infinite_reverse_rh(70.0_f32.to_radians(), aspect, 0.05);
    let view = glam::Mat4::look_at_rh(
        glam::Vec3::ZERO,
        glam::Vec3::new(0.0, -0.30, -1.0).normalize(),
        glam::Vec3::Y,
    );
    let vp = proj * view;
    let globals = crate::gfx::Globals {
        view_proj: vp.to_cols_array_2d(),
        fog_color: [0.5, 0.7, 1.0, 1.0],
        fog: [0.0, 1e6, 0.0, 1e6],
        sky_color: [0.5, 0.7, 1.0, 1.0],
        misc: [0.0, 0.0, aspect, 0.7],
        inverse_view: view.inverse().to_cols_array_2d(),
        sunrise: [0.0; 4],
        sun: [0.0, 1.0, 0.0, 0.0],
        fog_ends: [1e6, 1e6, 0.0, 0.0],
        end_portal_sprites: [[0.0; 4]; 2],
        time: [0.0; 4],
        crumbling_sprite: [0.0; 4],
        outline_params: [0.0; 4],
        dynamic_lights: [[0.0; 4]; 16],
        colored_lights: [[[0.0; 4]; 2]; 16],
        colored_count: [0; 4],
        emissive_layers: [[0; 4]; 128],
        emissive_count: [0; 4],
        sunrise_fan: [[0.0; 4]; 32],
        filtering: [0.0, 16.0, 0.0, 4.0],
        hdr_light: [0.0; 4],
        hdr_settings: [0.0; 4],
        view_origin: [0.0; 4],
        world_view: [0.0; 4],
        world_warp: crate::gfx::WorldWarp::uniform(None),
    };
    let globals_buf = device.create_buffer(&wgpu::BufferDescriptor {
        label: Some("Mesh autotune globals"),
        size: std::mem::size_of::<crate::gfx::Globals>() as u64,
        usage: wgpu::BufferUsages::UNIFORM | wgpu::BufferUsages::COPY_DST,
        mapped_at_creation: false,
    });
    queue.write_buffer(&globals_buf, 0, bytemuck::bytes_of(&globals));

    let sprite_tex = device.create_texture(&wgpu::TextureDescriptor {
        label: Some("Mesh autotune sprite"),
        size: wgpu::Extent3d {
            width: 16,
            height: 16,
            depth_or_array_layers: 2,
        },
        mip_level_count: 1,
        sample_count: 1,
        dimension: wgpu::TextureDimension::D2,
        format: wgpu::TextureFormat::Rgba8UnormSrgb,
        usage: wgpu::TextureUsages::TEXTURE_BINDING | wgpu::TextureUsages::COPY_DST,
        view_formats: &[],
        texture_binding_view_dimension: None,
    });
    let sprite_views: Vec<wgpu::TextureView> = (0..crate::gfx::bound_sprite_arrays())
        .map(|_| {
            sprite_tex.create_view(&wgpu::TextureViewDescriptor {
                dimension: Some(wgpu::TextureViewDimension::D2Array),
                ..Default::default()
            })
        })
        .collect();
    let light_tex = device.create_texture(&wgpu::TextureDescriptor {
        label: Some("Mesh autotune lightmap"),
        size: wgpu::Extent3d {
            width: 16,
            height: 16,
            depth_or_array_layers: 1,
        },
        mip_level_count: 1,
        sample_count: 1,
        dimension: wgpu::TextureDimension::D2,
        format: wgpu::TextureFormat::Rgba8Unorm,
        usage: wgpu::TextureUsages::TEXTURE_BINDING | wgpu::TextureUsages::COPY_DST,
        view_formats: &[],
        texture_binding_view_dimension: None,
    });
    let light_view = light_tex.create_view(&Default::default());
    let thresh_tex = device.create_texture(&wgpu::TextureDescriptor {
        label: Some("Mesh autotune thresholds"),
        size: wgpu::Extent3d {
            width: 1,
            height: 1,
            depth_or_array_layers: 1,
        },
        mip_level_count: 1,
        sample_count: 1,
        dimension: wgpu::TextureDimension::D2,
        format: wgpu::TextureFormat::Rgba8Unorm,
        usage: wgpu::TextureUsages::TEXTURE_BINDING | wgpu::TextureUsages::COPY_DST,
        view_formats: &[],
        texture_binding_view_dimension: None,
    });
    let thresh_view = thresh_tex.create_view(&Default::default());
    let sampler = device.create_sampler(&wgpu::SamplerDescriptor::default());

    let group0_bg = crate::gfx::terrain_group(
        device,
        "Mesh autotune group 0",
        req.group0,
        &globals_buf,
        &sprite_views,
        &sampler,
        &light_view,
        &sampler,
        &thresh_view,
    );
    let group1_bg = device.create_bind_group(&wgpu::BindGroupDescriptor {
        label: Some("Mesh autotune group 1"),
        layout: req.group1,
        entries: &[
            wgpu::BindGroupEntry {
                binding: 0,
                resource: block_slots_buf.as_entire_binding(),
            },
            wgpu::BindGroupEntry {
                binding: 1,
                resource: origins_buf.as_entire_binding(),
            },
            wgpu::BindGroupEntry {
                binding: crate::gfx::flat::ARENA_BINDING,
                resource: arena_buf.as_entire_binding(),
            },
        ],
    });

    let color_tex = device.create_texture(&wgpu::TextureDescriptor {
        label: Some("Mesh autotune color"),
        size: wgpu::Extent3d {
            width,
            height,
            depth_or_array_layers: 1,
        },
        mip_level_count: 1,
        sample_count: 1,
        dimension: wgpu::TextureDimension::D2,
        format: req.color_cfg.0,
        usage: wgpu::TextureUsages::RENDER_ATTACHMENT,
        view_formats: &[],
        texture_binding_view_dimension: None,
    });
    let color_view = color_tex.create_view(&Default::default());
    let depth_tex = device.create_texture(&wgpu::TextureDescriptor {
        label: Some("Mesh autotune depth"),
        size: wgpu::Extent3d {
            width,
            height,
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
    let depth_view = depth_tex.create_view(&Default::default());

    BenchScene {
        width,
        height,
        vp,
        total_quads,
        sec_starts,
        sec_quads,
        arena_words,
        group0_bg,
        group1_bg,
        origins_buf,
        color_view,
        depth_view,
    }
}

fn compile_mesh_candidates(
    req: &BenchRequest<'_>,
    scene: &BenchScene,
    deadline: Instant,
) -> Vec<CompiledMeshCandidate> {
    if req.candidates.is_empty() {
        return Vec::new();
    }
    let device = req.device;
    let queue = req.queue;
    let limits = device.limits();
    let max_dim = limits.max_mesh_workgroups_per_dimension.clamp(1, 65_535);
    let max_total = limits.max_mesh_workgroup_total_count.max(1);
    let packed_base = crate::mesher::packed::PACKED_BASE;

    let pipeline_cache =
        horizon_hdr::empty_pipeline_cache(device, Some("Horizon mesh autotune pipeline cache"));
    let group2_layout = super::super::mesh_shader::bind_group_layout(device);
    let pipe_layout =
        super::super::mesh_shader::pipeline_layout(device, req.group0, req.group1, &group2_layout);
    let (color_format, linear_light) = req.color_cfg;
    let frame_consts = crate::gfx::linear_blend::frame_constants(color_format, linear_light);
    let mut plain_constants =
        Vec::with_capacity(req.sprite_constants.len() + frame_consts.len() + 1);
    plain_constants.extend_from_slice(req.sprite_constants);
    plain_constants.push(("HDR_LIGHTING", 0.0));
    plain_constants.extend_from_slice(&frame_consts);

    let draw_params = super::super::mesh_shader::MeshDrawParams::new(
        super::super::mesh_shader::PASS_OPAQUE,
        0,
        scene.width as f32,
        scene.height as f32,
    );
    let draw_uniform = device.create_buffer(&wgpu::BufferDescriptor {
        label: Some("Mesh autotune draw uniform"),
        size: std::mem::size_of::<super::super::mesh_shader::MeshDrawParams>() as u64,
        usage: wgpu::BufferUsages::UNIFORM | wgpu::BufferUsages::COPY_DST,
        mapped_at_creation: false,
    });
    queue.write_buffer(&draw_uniform, 0, bytemuck::bytes_of(&draw_params));

    // Reuse slice/meta bind groups across candidates that share the same `slice_quads`.
    let mut slice_groups: std::collections::HashMap<u32, (wgpu::BindGroup, (u32, u32, u32))> =
        std::collections::HashMap::new();
    let mut compiled = Vec::with_capacity(req.candidates.len());

    for &cfg in req.candidates {
        if Instant::now() >= deadline {
            log::warn!(
                "Horizon mesh autotune: calibration deadline ({}s) exceeded during pre-compilation \
                 after {} candidates",
                CALIBRATION_TIMEOUT.as_secs(),
                compiled.len()
            );
            break;
        }
        let (group2_bg, dispatch) = slice_groups
            .entry(cfg.slice_quads)
            .or_insert_with(|| {
                let sq = cfg.slice_quads as usize;
                let mut slices: Vec<[u32; 4]> = Vec::with_capacity(scene.total_quads.div_ceil(sq));
                for (sec, (&start, &sec_quads)) in
                    scene.sec_starts.iter().zip(&scene.sec_quads).enumerate()
                {
                    let mut off = 0usize;
                    while off < sec_quads {
                        let count = (sec_quads - off).min(sq) as u32;
                        let vbase = packed_base + ((start + off) as u32) * 4;
                        slices.push([vbase, count, sec as u32, 0]);
                        off += count as usize;
                    }
                }
                let total_slices = slices.len() as u32;
                let (wg_x, wg_y, wg_z) =
                    super::super::mesh_shader::dispatch_2d(total_slices, max_dim, max_total);
                let clamped_slices = total_slices.min(wg_x.saturating_mul(wg_y));
                let mut meta = [0u32; 32];
                meta[3] = clamped_slices;
                meta[8] = wg_x.max(1);

                let slices_buf = device.create_buffer(&wgpu::BufferDescriptor {
                    label: Some("Mesh autotune slices"),
                    size: (slices.len() * 16) as u64,
                    usage: wgpu::BufferUsages::STORAGE | wgpu::BufferUsages::COPY_DST,
                    mapped_at_creation: false,
                });
                queue.write_buffer(&slices_buf, 0, bytemuck::cast_slice(&slices));

                let meta_buf = device.create_buffer(&wgpu::BufferDescriptor {
                    label: Some("Mesh autotune meta"),
                    size: (meta.len() * 4) as u64,
                    usage: wgpu::BufferUsages::STORAGE | wgpu::BufferUsages::COPY_DST,
                    mapped_at_creation: false,
                });
                queue.write_buffer(&meta_buf, 0, bytemuck::cast_slice(&meta));

                let bg = device.create_bind_group(&wgpu::BindGroupDescriptor {
                    label: Some("Mesh autotune group 2"),
                    layout: &group2_layout,
                    entries: &[
                        wgpu::BindGroupEntry {
                            binding: 0,
                            resource: slices_buf.as_entire_binding(),
                        },
                        wgpu::BindGroupEntry {
                            binding: 1,
                            resource: wgpu::BindingResource::Buffer(wgpu::BufferBinding {
                                buffer: &draw_uniform,
                                offset: 0,
                                size: std::num::NonZeroU64::new(std::mem::size_of::<
                                    super::super::mesh_shader::MeshDrawParams,
                                >()
                                    as u64),
                            }),
                        },
                        wgpu::BindGroupEntry {
                            binding: 2,
                            resource: meta_buf.as_entire_binding(),
                        },
                    ],
                });
                (bg, (wg_x, wg_y, wg_z))
            })
            .clone();

        let module = device.create_shader_module(wgpu::ShaderModuleDescriptor {
            label: Some("Mesh autotune candidate shader"),
            source: wgpu::ShaderSource::Wgsl(super::super::mesh_shader::shader_with(cfg).into()),
        });
        let pipeline = super::super::mesh_shader::create_mesh_terrain_pipeline_cached(
            device,
            Some(&pipe_layout),
            &module,
            "fs_opaque",
            color_format,
            Some(wgpu::TextureFormat::Depth32Float),
            &plain_constants,
            pipeline_cache.as_ref(),
        );
        compiled.push(CompiledMeshCandidate {
            cfg,
            pipeline,
            group2_bg,
            dispatch,
        });
    }
    compiled
}

fn build_mdi_resources<'a>(req: &BenchRequest<'a>, scene: &BenchScene) -> Option<MdiResources<'a>> {
    let pipeline = req.mdi_pipeline?;
    let device = req.device;
    let queue = req.queue;
    let packed_base = crate::mesher::packed::PACKED_BASE;

    let mut sec_indices: Vec<u32> = Vec::with_capacity(MAX_SECTION_QUADS * 6);
    for q in 0..MAX_SECTION_QUADS as u32 {
        let v = q * 4;
        sec_indices.extend_from_slice(&[v, v + 1, v + 2, v + 2, v + 3, v]);
    }
    let sec_index_buf = device.create_buffer(&wgpu::BufferDescriptor {
        label: Some("Mesh autotune per-section MDI indices"),
        size: (sec_indices.len() * std::mem::size_of::<u32>()) as u64,
        usage: wgpu::BufferUsages::INDEX | wgpu::BufferUsages::COPY_DST,
        mapped_at_creation: false,
    });
    queue.write_buffer(&sec_index_buf, 0, bytemuck::cast_slice(&sec_indices));

    let draw_args: Vec<(u32, i32, u32)> = scene
        .sec_starts
        .iter()
        .zip(&scene.sec_quads)
        .enumerate()
        .map(|(sec, (&start, &quads))| {
            let base_v = packed_base + (start as u32) * 4;
            ((quads * 6) as u32, base_v as i32, sec as u32)
        })
        .collect();

    let indirect_buf = req.multi_draw.then(|| {
        let args: Vec<[u32; 5]> = draw_args
            .iter()
            .map(|&(idx_count, base_v, sec)| [idx_count, 1, 0, base_v as u32, sec])
            .collect();
        let buf = device.create_buffer(&wgpu::BufferDescriptor {
            label: Some("Mesh autotune MDI indirect args"),
            size: (args.len() * std::mem::size_of::<[u32; 5]>()) as u64,
            usage: wgpu::BufferUsages::INDIRECT | wgpu::BufferUsages::COPY_DST,
            mapped_at_creation: false,
        });
        queue.write_buffer(&buf, 0, bytemuck::cast_slice(&args));
        buf
    });

    Some(MdiResources {
        pipeline,
        sec_index_buf,
        indirect_buf,
        draw_args,
    })
}

fn build_flat_resources<'a>(
    req: &BenchRequest<'a>,
    scene: &BenchScene,
) -> Option<FlatResources<'a>> {
    let pipeline = req.flat_pipeline?;
    let mut indices: Vec<u32> = Vec::with_capacity(scene.total_quads * 6);
    for q in 0..scene.total_quads as u32 {
        let v = q * 4;
        indices.extend_from_slice(&[v, v + 1, v + 2, v + 2, v + 3, v]);
    }
    let index_buf = req.device.create_buffer(&wgpu::BufferDescriptor {
        label: Some("Mesh autotune Flat indices"),
        size: (indices.len() * std::mem::size_of::<u32>()) as u64,
        usage: wgpu::BufferUsages::INDEX | wgpu::BufferUsages::COPY_DST,
        mapped_at_creation: false,
    });
    req.queue
        .write_buffer(&index_buf, 0, bytemuck::cast_slice(&indices));
    Some(FlatResources {
        pipeline,
        index_buf,
        index_count: indices.len() as u32,
        base_vertex: crate::mesher::packed::PACKED_BASE as i32,
    })
}

fn draw_mesh_pass(
    encoder: &mut wgpu::CommandEncoder,
    scene: &BenchScene,
    cand: &CompiledMeshCandidate,
    ts_writes: Option<wgpu::RenderPassTimestampWrites<'_>>,
) {
    let mut pass = encoder.begin_render_pass(&wgpu::RenderPassDescriptor {
        label: Some("Mesh autotune pass"),
        color_attachments: &[Some(wgpu::RenderPassColorAttachment {
            view: &scene.color_view,
            depth_slice: None,
            resolve_target: None,
            ops: wgpu::Operations {
                load: wgpu::LoadOp::Clear(wgpu::Color::BLACK),
                store: wgpu::StoreOp::Store,
            },
        })],
        depth_stencil_attachment: Some(wgpu::RenderPassDepthStencilAttachment {
            view: &scene.depth_view,
            depth_ops: Some(wgpu::Operations {
                load: wgpu::LoadOp::Clear(0.0),
                store: wgpu::StoreOp::Store,
            }),
            stencil_ops: None,
        }),
        timestamp_writes: ts_writes,
        occlusion_query_set: None,
        multiview_mask: None,
    });
    pass.set_pipeline(&cand.pipeline);
    pass.set_bind_group(0, &scene.group0_bg, &[]);
    pass.set_bind_group(1, &scene.group1_bg, &[]);
    pass.set_bind_group(2, &cand.group2_bg, &[0]);
    pass.draw_mesh_tasks(cand.dispatch.0, cand.dispatch.1, cand.dispatch.2);
}

fn draw_mdi_pass(
    encoder: &mut wgpu::CommandEncoder,
    scene: &BenchScene,
    mdi: &MdiResources<'_>,
    ts_writes: Option<wgpu::RenderPassTimestampWrites<'_>>,
) {
    let mut pass = encoder.begin_render_pass(&wgpu::RenderPassDescriptor {
        label: Some("Mesh autotune MDI pass"),
        color_attachments: &[Some(wgpu::RenderPassColorAttachment {
            view: &scene.color_view,
            depth_slice: None,
            resolve_target: None,
            ops: wgpu::Operations {
                load: wgpu::LoadOp::Clear(wgpu::Color::BLACK),
                store: wgpu::StoreOp::Store,
            },
        })],
        depth_stencil_attachment: Some(wgpu::RenderPassDepthStencilAttachment {
            view: &scene.depth_view,
            depth_ops: Some(wgpu::Operations {
                load: wgpu::LoadOp::Clear(0.0),
                store: wgpu::StoreOp::Store,
            }),
            stencil_ops: None,
        }),
        timestamp_writes: ts_writes,
        occlusion_query_set: None,
        multiview_mask: None,
    });
    pass.set_pipeline(mdi.pipeline);
    pass.set_bind_group(0, &scene.group0_bg, &[]);
    pass.set_bind_group(1, &scene.group1_bg, &[]);
    pass.set_vertex_buffer(1, scene.origins_buf.slice(..));
    pass.set_index_buffer(mdi.sec_index_buf.slice(..), wgpu::IndexFormat::Uint32);
    if let Some(ref indirect) = mdi.indirect_buf {
        pass.multi_draw_indexed_indirect(indirect, 0, mdi.draw_args.len() as u32);
    } else {
        for &(idx_count, base_v, sec) in &mdi.draw_args {
            pass.draw_indexed(0..idx_count, base_v, sec..sec + 1);
        }
    }
}

fn draw_flat_pass(
    encoder: &mut wgpu::CommandEncoder,
    scene: &BenchScene,
    flat: &FlatResources<'_>,
    ts_writes: Option<wgpu::RenderPassTimestampWrites<'_>>,
) {
    let mut pass = encoder.begin_render_pass(&wgpu::RenderPassDescriptor {
        label: Some("Mesh autotune Flat pass"),
        color_attachments: &[Some(wgpu::RenderPassColorAttachment {
            view: &scene.color_view,
            depth_slice: None,
            resolve_target: None,
            ops: wgpu::Operations {
                load: wgpu::LoadOp::Clear(wgpu::Color::BLACK),
                store: wgpu::StoreOp::Store,
            },
        })],
        depth_stencil_attachment: Some(wgpu::RenderPassDepthStencilAttachment {
            view: &scene.depth_view,
            depth_ops: Some(wgpu::Operations {
                load: wgpu::LoadOp::Clear(0.0),
                store: wgpu::StoreOp::Store,
            }),
            stencil_ops: None,
        }),
        timestamp_writes: ts_writes,
        occlusion_query_set: None,
        multiview_mask: None,
    });
    pass.set_pipeline(flat.pipeline);
    pass.set_bind_group(0, &scene.group0_bg, &[]);
    pass.set_bind_group(1, &scene.group1_bg, &[]);
    pass.set_index_buffer(flat.index_buf.slice(..), wgpu::IndexFormat::Uint32);
    pass.draw_indexed(0..flat.index_count, flat.base_vertex, 0..1);
}

/// Wakes GPU boost clocks (holding sustained GPU work for ~120 ms so dynamic P-states settle)
/// and primes the timestamp query pool before any timed passes run.
fn warm_gpu_clocks(
    device: &wgpu::Device,
    queue: &wgpu::Queue,
    scene: &BenchScene,
    ring: &TimestampRing,
    first_mesh: Option<&CompiledMeshCandidate>,
    mdi: Option<&MdiResources<'_>>,
    flat: Option<&FlatResources<'_>>,
    deadline: Instant,
) -> bool {
    const MIN_RAMP_TIME: std::time::Duration = std::time::Duration::from_millis(120);
    const MAX_RAMP_BATCHES: usize = 16;
    const RAMP_PASSES: usize = 12;
    let ramp_start = Instant::now();
    for batch in 0..MAX_RAMP_BATCHES {
        let mut enc = device.create_command_encoder(&wgpu::CommandEncoderDescriptor {
            label: Some("Mesh autotune clock ramp"),
        });
        for i in 0..RAMP_PASSES {
            let dummy_ts = (batch == 0 && i == 0).then_some(wgpu::RenderPassTimestampWrites {
                query_set: &ring.query_set,
                beginning_of_pass_write_index: Some(0),
                end_of_pass_write_index: Some(1),
            });
            if let Some(m) = first_mesh {
                draw_mesh_pass(&mut enc, scene, m, dummy_ts);
            } else if let Some(d) = mdi {
                draw_mdi_pass(&mut enc, scene, d, dummy_ts);
            } else if let Some(f) = flat {
                draw_flat_pass(&mut enc, scene, f, dummy_ts);
            } else {
                return true;
            }
        }
        if batch == 0 {
            enc.resolve_query_set(&ring.query_set, 0..2, &ring.resolve_buf, 0);
        }
        let sub = queue.submit(Some(enc.finish()));
        if !poll_before_deadline(device, sub, deadline) {
            return false;
        }
        if batch >= 2 && ramp_start.elapsed() >= MIN_RAMP_TIME {
            break;
        }
    }
    true
}

/// Records `WARMUP_ITERS` untimed passes + `TIMED_ITERS` timestamped passes for one backend,
/// returning all valid positive GPU sample durations in nanoseconds.
fn time_pass_samples<F>(
    device: &wgpu::Device,
    queue: &wgpu::Queue,
    ring: &TimestampRing,
    deadline: Instant,
    label: &str,
    mut draw_one: F,
) -> Option<Vec<u64>>
where
    F: FnMut(&mut wgpu::CommandEncoder, Option<wgpu::RenderPassTimestampWrites<'_>>),
{
    if Instant::now() >= deadline {
        return None;
    }
    let mut enc =
        device.create_command_encoder(&wgpu::CommandEncoderDescriptor { label: Some(label) });
    for _ in 0..WARMUP_ITERS {
        draw_one(&mut enc, None);
    }
    for i in 0..TIMED_ITERS {
        let ts = Some(wgpu::RenderPassTimestampWrites {
            query_set: &ring.query_set,
            beginning_of_pass_write_index: Some((i * 2) as u32),
            end_of_pass_write_index: Some((i * 2 + 1) as u32),
        });
        draw_one(&mut enc, ts);
    }
    enc.resolve_query_set(&ring.query_set, 0..ring.query_count, &ring.resolve_buf, 0);
    enc.copy_buffer_to_buffer(
        &ring.resolve_buf,
        0,
        &ring.readback_buf,
        0,
        ring.query_bytes,
    );
    let sub = queue.submit(Some(enc.finish()));
    read_gpu_samples_ns(device, sub, ring, TIMED_ITERS, deadline, label)
}

#[derive(Clone, Copy)]
enum ShootoutSlot {
    Mdi,
    Flat,
    Mesh,
}

/// Runs the on-device far-RD scaling benchmark across pruned mesh-shader candidates, MDI, Flat,
/// and two-phase Mesh Hi-Z occlusion under a single shared wall-clock deadline.
pub(super) fn benchmark_candidates(req: BenchRequest<'_>) -> BenchmarkReport {
    let device = req.device;
    let queue = req.queue;
    let ts_period = f64::from(queue.get_timestamp_period());
    if !ts_period.is_finite() || ts_period <= 0.0 {
        log::warn!(
            "Horizon terrain autotune: invalid timestamp period ({ts_period}); skipping calibration"
        );
        return BenchmarkReport::default();
    }

    let deadline = Instant::now() + CALIBRATION_TIMEOUT;
    let scene = build_scene(&req);
    let query_count = (TIMED_ITERS * 2) as u32;
    let query_bytes = u64::from(query_count) * 8;
    let ring = TimestampRing {
        query_set: device.create_query_set(&wgpu::QuerySetDescriptor {
            label: Some("Mesh autotune timestamps"),
            ty: wgpu::QueryType::Timestamp,
            count: query_count,
        }),
        resolve_buf: device.create_buffer(&wgpu::BufferDescriptor {
            label: Some("Mesh autotune query resolve"),
            size: query_bytes,
            usage: wgpu::BufferUsages::QUERY_RESOLVE | wgpu::BufferUsages::COPY_SRC,
            mapped_at_creation: false,
        }),
        readback_buf: device.create_buffer(&wgpu::BufferDescriptor {
            label: Some("Mesh autotune query readback"),
            size: query_bytes,
            usage: wgpu::BufferUsages::COPY_DST | wgpu::BufferUsages::MAP_READ,
            mapped_at_creation: false,
        }),
        query_count,
        query_bytes,
        ts_period,
    };

    // 1. Pre-compile ALL candidate mesh pipelines and prepare MDI/Flat buffers BEFORE warming
    //    GPU clocks so no CPU shader compilation stalls occur between timed runs.
    let compiled = compile_mesh_candidates(&req, &scene, deadline);
    let mdi = build_mdi_resources(&req, &scene);
    let flat = build_flat_resources(&req, &scene);

    let mut report = BenchmarkReport {
        candidates: Vec::with_capacity(compiled.len()),
        ..Default::default()
    };

    if !warm_gpu_clocks(
        device,
        queue,
        &scene,
        &ring,
        compiled.first(),
        mdi.as_ref(),
        flat.as_ref(),
        deadline,
    ) {
        log::warn!(
            "Horizon mesh autotune: clock warmup timed out after {}s; falling back",
            CALIBRATION_TIMEOUT.as_secs()
        );
        return report;
    }

    // 2. Sweep all pre-compiled mesh candidates back-to-back at steady boost clocks.
    let mut best_idx: Option<(usize, u64)> = None;
    for (idx, cand) in compiled.iter().enumerate() {
        let tag = cand.cfg.tag();
        if let Some(mut samples) =
            time_pass_samples(device, queue, &ring, deadline, &tag, |enc, ts| {
                draw_mesh_pass(enc, &scene, cand, ts)
            })
            && let Some(median) = median_u64(&mut samples)
        {
            report.candidates.push(CandidateTiming {
                config: cand.cfg,
                median_gpu_ns: median,
            });
            if best_idx.is_none_or(|(_, best_ns)| median < best_ns) {
                best_idx = Some((idx, median));
            }
        }
    }

    // Re-time candidate 0 once after the sweep so any residual first-dispatch clock ramp or
    // driver JIT warmup cannot unfairly penalize the first pruned candidate.
    if compiled.len() > 1
        && let Some(cand0) = compiled.first()
        && let Some(mut samples) = time_pass_samples(
            device,
            queue,
            &ring,
            deadline,
            &cand0.cfg.tag(),
            |enc, ts| draw_mesh_pass(enc, &scene, cand0, ts),
        )
        && let Some(warm_ns) = median_u64(&mut samples)
    {
        record_candidate0_retry(&mut report.candidates, cand0.cfg, warm_ns, &mut best_idx);
    }

    // 3. Balanced 3x3 Latin-square backend shootout on the exact same 256-section far-RD scene
    //    so every backend runs 1st, 2nd, and 3rd exactly once at steady boost clocks.
    let best_cand = best_idx.map(|(idx, _)| &compiled[idx]);
    let mut mdi_samples: Vec<u64> = Vec::with_capacity(TIMED_ITERS * 3);
    let mut flat_samples: Vec<u64> = Vec::with_capacity(TIMED_ITERS * 3);
    let mut mesh_samples: Vec<u64> = Vec::with_capacity(TIMED_ITERS * 3);
    let mut shootout_complete = true;

    let order = [
        ShootoutSlot::Mdi,
        ShootoutSlot::Flat,
        ShootoutSlot::Mesh,
        ShootoutSlot::Flat,
        ShootoutSlot::Mesh,
        ShootoutSlot::Mdi,
        ShootoutSlot::Mesh,
        ShootoutSlot::Mdi,
        ShootoutSlot::Flat,
    ];
    for slot in order {
        if Instant::now() >= deadline {
            shootout_complete = false;
            break;
        }
        match slot {
            ShootoutSlot::Mdi => {
                if let Some(ref mdi_res) = mdi
                    && let Some(s) = time_pass_samples(
                        device,
                        queue,
                        &ring,
                        deadline,
                        "mdi-shootout",
                        |enc, ts| draw_mdi_pass(enc, &scene, mdi_res, ts),
                    )
                {
                    mdi_samples.extend(s);
                }
            }
            ShootoutSlot::Flat => {
                if let Some(ref flat_res) = flat
                    && let Some(s) = time_pass_samples(
                        device,
                        queue,
                        &ring,
                        deadline,
                        "flat-shootout",
                        |enc, ts| draw_flat_pass(enc, &scene, flat_res, ts),
                    )
                {
                    flat_samples.extend(s);
                }
            }
            ShootoutSlot::Mesh => {
                if let Some(cand) = best_cand
                    && let Some(s) = time_pass_samples(
                        device,
                        queue,
                        &ring,
                        deadline,
                        "mesh-shootout",
                        |enc, ts| draw_mesh_pass(enc, &scene, cand, ts),
                    )
                {
                    mesh_samples.extend(s);
                }
            }
        }
    }

    report.shootout_complete = shootout_complete;
    report.mdi_baseline_ns = median_u64(&mut mdi_samples);
    report.flat_baseline_ns = median_u64(&mut flat_samples);
    report.mesh_shootout = best_cand.and_then(|cand| {
        median_u64(&mut mesh_samples).map(|median_gpu_ns| CandidateTiming {
            config: cand.cfg,
            median_gpu_ns,
        })
    });

    // 4. Optional Mesh Hi-Z A/B benchmark on an RD-32-scale occluded fixture comparing single-pass
    //    mesh rendering vs steady-state two-phase Mesh+Hi-Z occlusion.
    if let (Some(cand), Some(cull_ref)) = (best_cand, req.cull)
        && cull_ref.hiz_read_layout().is_some()
        && Instant::now() < deadline
    {
        let (hiz_on, hiz_off) = benchmark_mesh_hiz(
            device,
            queue,
            cull_ref,
            cand,
            (req.group1, req.color_cfg.0),
            &scene,
            &ring,
            deadline,
        );
        report.hiz_on_ns = hiz_on;
        report.hiz_off_ns = hiz_off;
    }

    report
}

/// Benchmarks single-pass mesh rendering vs steady-state two-phase Mesh+Hi-Z occlusion on an
/// occluded 78-section (6 near wall + 72 occluded far) fixture using mirrored rounds.
fn benchmark_mesh_hiz(
    device: &wgpu::Device,
    queue: &wgpu::Queue,
    cull: &mut crate::gfx::cull::Cull,
    best: &CompiledMeshCandidate,
    (group1, color_format): (&wgpu::BindGroupLayout, wgpu::TextureFormat),
    scene: &BenchScene,
    ring: &TimestampRing,
    deadline: Instant,
) -> (Option<u64>, Option<u64>) {
    const HIZ_NEAR_SECTIONS: usize = 6;
    const HIZ_FAR_SECTIONS: usize = 72;
    const HIZ_TOTAL_SECTIONS: usize = HIZ_NEAR_SECTIONS + HIZ_FAR_SECTIONS;
    const HIZ_QUADS_PER_SECTION: usize = MAX_SECTION_QUADS; // 2,048 quads = 32 meshlets/sec -> 159,744 quads total
    const HIZ_MESHLETS_PER_SECTION: usize = HIZ_QUADS_PER_SECTION / 64;

    let Some(hiz_layout) = cull.hiz_read_layout() else {
        return (None, None);
    };
    let Some(mut store) = super::super::mesh_shader::new_store(device, Some(hiz_layout), best.cfg)
    else {
        return (None, None);
    };

    // Grab one dense 2,048-quad section from the scene arena (section index 3 in the pattern).
    let dense_sec = SECTION_QUAD_PATTERN
        .iter()
        .position(|&q| q == HIZ_QUADS_PER_SECTION)
        .unwrap_or(0);
    let src_start = scene.sec_starts[dense_sec] * 3;
    let sec_words = HIZ_QUADS_PER_SECTION * 3;
    let one_sec = &scene.arena_words[src_start..src_start + sec_words];

    let mut occl_arena: Vec<[u32; 2]> = Vec::with_capacity(HIZ_TOTAL_SECTIONS * sec_words);
    let mut occl_blocks: Vec<u32> =
        Vec::with_capacity(HIZ_TOTAL_SECTIONS * HIZ_MESHLETS_PER_SECTION + 1);
    let mut occl_origins: Vec<[f32; 4]> = Vec::with_capacity(HIZ_TOTAL_SECTIONS);
    let mut descs: Vec<crate::mesher::meshlet::MeshletDesc> =
        Vec::with_capacity(HIZ_MESHLETS_PER_SECTION);
    for m in 0..HIZ_MESHLETS_PER_SECTION as u32 {
        descs.push(crate::mesher::meshlet::MeshletDesc {
            quad_offset: m * 64,
            quad_count: 64,
            bucket: 2,
            flags: 0,
            plane_quant: 0,
            sub_aabb: [0, 0, 0, 16, 16, 16],
            padding: [0; 2],
        });
    }
    let packed_base = crate::mesher::packed::PACKED_BASE;
    for sec in 0..HIZ_TOTAL_SECTIONS {
        occl_arena.extend_from_slice(one_sec);
        occl_blocks.extend(std::iter::repeat_n(sec as u32, HIZ_MESHLETS_PER_SECTION));
        let (x, y, z) = if sec < HIZ_NEAR_SECTIONS {
            let col = (sec % 3) as f32 - 1.0;
            let row = (sec / 3) as f32;
            (col * 16.0 - 8.0, -24.0 + row * 16.0, -24.0)
        } else {
            let idx = sec - HIZ_NEAR_SECTIONS;
            let col = (idx % 3) as f32 - 1.0;
            let layer = (idx / 3) as f32;
            (
                col * 12.0 - 6.0,
                -22.0 + (layer % 2.0) * 10.0,
                -96.0 - layer * 10.0,
            )
        };
        occl_origins.push([x, y, z, 1.0]);
        let solid_base = packed_base + (sec * HIZ_QUADS_PER_SECTION * 4) as u32;
        store.insert_section_at(0, solid_base, [sec as i32, 0, 0], &descs);
    }

    let occl_arena_buf = device.create_buffer(&wgpu::BufferDescriptor {
        label: Some("Mesh autotune Hi-Z arena"),
        size: (occl_arena.len() * std::mem::size_of::<[u32; 2]>()) as u64,
        usage: wgpu::BufferUsages::STORAGE | wgpu::BufferUsages::COPY_DST,
        mapped_at_creation: false,
    });
    queue.write_buffer(&occl_arena_buf, 0, bytemuck::cast_slice(&occl_arena));
    let occl_blocks_buf = device.create_buffer(&wgpu::BufferDescriptor {
        label: Some("Mesh autotune Hi-Z block_slots"),
        size: (occl_blocks.len() * std::mem::size_of::<u32>()) as u64,
        usage: wgpu::BufferUsages::STORAGE | wgpu::BufferUsages::COPY_DST,
        mapped_at_creation: false,
    });
    queue.write_buffer(&occl_blocks_buf, 0, bytemuck::cast_slice(&occl_blocks));
    let occl_origins_buf = device.create_buffer(&wgpu::BufferDescriptor {
        label: Some("Mesh autotune Hi-Z origins"),
        size: (occl_origins.len() * std::mem::size_of::<[f32; 4]>()) as u64,
        usage: wgpu::BufferUsages::STORAGE | wgpu::BufferUsages::COPY_DST,
        mapped_at_creation: false,
    });
    queue.write_buffer(&occl_origins_buf, 0, bytemuck::cast_slice(&occl_origins));
    let group1_occl = device.create_bind_group(&wgpu::BindGroupDescriptor {
        label: Some("Mesh autotune Hi-Z group 1"),
        layout: group1,
        entries: &[
            wgpu::BindGroupEntry {
                binding: 0,
                resource: occl_blocks_buf.as_entire_binding(),
            },
            wgpu::BindGroupEntry {
                binding: 1,
                resource: occl_origins_buf.as_entire_binding(),
            },
            wgpu::BindGroupEntry {
                binding: crate::gfx::flat::ARENA_BINDING,
                resource: occl_arena_buf.as_entire_binding(),
            },
        ],
    });

    let marker_mod = device.create_shader_module(wgpu::ShaderModuleDescriptor {
        label: Some("Mesh autotune timestamp marker"),
        source: wgpu::ShaderSource::Wgsl(crate::gfx::timing::MARKER.into()),
    });
    let marker_pipe = crate::gfx::timing::end_pipeline(device, &marker_mod, color_format);
    let mark = |enc: &mut wgpu::CommandEncoder, idx: u32, is_end: bool| {
        let mut pass = enc.begin_render_pass(&wgpu::RenderPassDescriptor {
            label: Some("Mesh autotune frame mark"),
            color_attachments: &[Some(wgpu::RenderPassColorAttachment {
                view: &scene.color_view,
                depth_slice: None,
                resolve_target: None,
                ops: wgpu::Operations {
                    load: wgpu::LoadOp::Load,
                    store: wgpu::StoreOp::Store,
                },
            })],
            depth_stencil_attachment: None,
            timestamp_writes: Some(wgpu::RenderPassTimestampWrites {
                query_set: &ring.query_set,
                beginning_of_pass_write_index: (!is_end).then_some(idx),
                end_of_pass_write_index: is_end.then_some(idx),
            }),
            occlusion_query_set: None,
            multiview_mask: None,
        });
        pass.set_pipeline(&marker_pipe);
        pass.set_scissor_rect(0, 0, 1, 1);
        pass.draw(0..3, 0..1);
    };

    cull.bind_depth(device, &scene.depth_view);
    let mut uploads = crate::gfx::upload::Uploads::new(device);
    let planes = [[0.0f32, 0.0, -1.0, 1000.0]; 6];
    let vp_arr = scene.vp.to_cols_array_2d();
    let viewport = [scene.width as f32, scene.height as f32];

    let mut run_mode = |occlude: bool, warmup: usize, label: &str| -> Option<Vec<u64>> {
        if Instant::now() >= deadline {
            return None;
        }
        let mut record_step = |enc: &mut wgpu::CommandEncoder,
                               uploads: &mut crate::gfx::upload::Uploads|
         -> Option<()> {
            store.prepare_gpu_cull_pages(
                device,
                uploads,
                enc,
                |p| (p == 0).then_some(&group1_occl),
                glam::DVec3::ZERO,
                planes,
                vp_arr,
                [0.0; 4],
                viewport,
                true,
                occlude,
                None,
            )?;
            let draw_phase = |enc: &mut wgpu::CommandEncoder, clear: bool| {
                let mut rpass = enc.begin_render_pass(&wgpu::RenderPassDescriptor {
                    label: Some("Mesh autotune Hi-Z phase"),
                    color_attachments: &[Some(wgpu::RenderPassColorAttachment {
                        view: &scene.color_view,
                        depth_slice: None,
                        resolve_target: None,
                        ops: wgpu::Operations {
                            load: if clear {
                                wgpu::LoadOp::Clear(wgpu::Color::BLACK)
                            } else {
                                wgpu::LoadOp::Load
                            },
                            store: wgpu::StoreOp::Store,
                        },
                    })],
                    depth_stencil_attachment: Some(wgpu::RenderPassDepthStencilAttachment {
                        view: &scene.depth_view,
                        depth_ops: Some(wgpu::Operations {
                            load: if clear {
                                wgpu::LoadOp::Clear(0.0)
                            } else {
                                wgpu::LoadOp::Load
                            },
                            store: wgpu::StoreOp::Store,
                        }),
                        stencil_ops: None,
                    }),
                    timestamp_writes: None,
                    occlusion_query_set: None,
                    multiview_mask: None,
                });
                rpass.set_pipeline(&best.pipeline);
                rpass.set_bind_group(0, &scene.group0_bg, &[]);
                rpass.set_bind_group(1, &group1_occl, &[]);
                if let Some(draw) = store.page_draw(0, super::super::mesh_shader::PASS_OPAQUE) {
                    rpass.set_bind_group(2, draw.bind_group, &[draw.uniform_offset]);
                    rpass.draw_mesh_tasks_indirect(draw.indirect_buffer, draw.indirect_offset);
                }
            };
            draw_phase(enc, true);
            if occlude {
                cull.build_hiz(enc, None);
                if let Some(hiz_bg) = cull.hiz_read_group() {
                    store.run_phase2_hiz(enc, |p| (p == 0).then_some(&group1_occl), hiz_bg, None);
                    draw_phase(enc, false);
                }
            }
            Some(())
        };

        let mut warm_enc = device.create_command_encoder(&wgpu::CommandEncoderDescriptor {
            label: Some("Mesh autotune Hi-Z warmup"),
        });
        for _ in 0..warmup {
            record_step(&mut warm_enc, &mut uploads)?;
        }
        uploads.finish(&warm_enc);
        let warm_sub = queue.submit(Some(warm_enc.finish()));
        if !poll_before_deadline(device, warm_sub, deadline) {
            return None;
        }

        let mut enc = device.create_command_encoder(&wgpu::CommandEncoderDescriptor {
            label: Some("Mesh autotune Hi-Z bench"),
        });
        for i in 0..TIMED_ITERS {
            mark(&mut enc, (i * 2) as u32, false);
            record_step(&mut enc, &mut uploads)?;
            mark(&mut enc, (i * 2 + 1) as u32, true);
        }
        enc.resolve_query_set(&ring.query_set, 0..ring.query_count, &ring.resolve_buf, 0);
        enc.copy_buffer_to_buffer(
            &ring.resolve_buf,
            0,
            &ring.readback_buf,
            0,
            ring.query_bytes,
        );
        uploads.finish(&enc);
        let sub = queue.submit(Some(enc.finish()));
        read_gpu_samples_ns(device, sub, ring, TIMED_ITERS, deadline, label)
    };

    let mut off_samples = Vec::with_capacity(TIMED_ITERS * 2);
    let mut on_samples = Vec::with_capacity(TIMED_ITERS * 2);
    for (occlude, warmup, label) in [
        (false, 2, "mesh-hiz-off"),
        (true, 5, "mesh-hiz-on"),
        (true, 2, "mesh-hiz-on"),
        (false, 2, "mesh-hiz-off"),
    ] {
        if let Some(s) = run_mode(occlude, warmup, label) {
            if occlude {
                on_samples.extend(s);
            } else {
                off_samples.extend(s);
            }
        }
    }
    (median_u64(&mut on_samples), median_u64(&mut off_samples))
}
