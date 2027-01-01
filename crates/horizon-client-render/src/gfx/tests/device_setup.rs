use super::*;

#[test]
fn windows_vulkan_uses_wide_terrain_unless_explicitly_enabled() {
    use wgpu::Backend::{Dx12, Vulkan};

    assert!(!packed_wanted(Vulkan, true, None));
    assert!(packed_wanted(Vulkan, true, Some("1")));
    assert!(packed_wanted(Dx12, true, None));
    assert!(packed_wanted(Vulkan, false, None));
    assert!(!packed_wanted(Vulkan, false, Some("0")));
}

#[test]
fn flat_shader_pack_keeps_packed_layout() {
    assert!(want_packed_layout(true, false, false, true));
    assert!(want_packed_layout(true, true, true, true));
    assert!(!want_packed_layout(true, true, false, true));
    assert!(!want_packed_layout(false, false, false, true));
    assert!(!want_packed_layout(true, false, false, false));
}

#[test]
fn texture_limit_rejects_empty_and_oversized_textures() {
    assert!(!texture_within_limit("test", 0, 16, 8192));
    assert!(!texture_within_limit("test", 16, 0, 8192));
    assert!(texture_within_limit("test", 16, 16, 8192));
    assert!(texture_within_limit("test", 8192, 8192, 8192));
    assert!(!texture_within_limit("test", 8193, 16, 8192));
    assert!(!texture_within_limit("test", 16, 8193, 8192));
}
/// #16769: a graphics driver that never answers the device search must end the
/// start with a message, not hold it on the boot screen forever.
#[test]
fn an_unanswered_device_search_fires_the_watchdog() {
    let (fired, fired_back) = std::sync::mpsc::channel();
    let searched = Arc::new(std::sync::atomic::AtomicBool::new(false));
    let _armed = super::arm_search_watchdog(
        Duration::from_millis(20),
        Duration::from_millis(0),
        searched,
        || {},
        move || {
            let _ = fired.send(());
        },
    );
    fired_back
        .recv_timeout(Duration::from_secs(5))
        .expect("the watchdog fired at the timeout");
}

/// The disarm itself proves it: the watchdog thread is joined, not slept past.
#[test]
fn a_disarmed_watchdog_does_not_fire() {
    let fired = Arc::new(std::sync::atomic::AtomicBool::new(false));
    let also = fired.clone();
    let searched = Arc::new(std::sync::atomic::AtomicBool::new(false));
    let (disarm, watchdog) = super::arm_search_watchdog(
        Duration::from_millis(20),
        Duration::from_millis(0),
        searched,
        || {},
        move || {
            also.store(true, std::sync::atomic::Ordering::Relaxed);
        },
    );
    disarm.send(()).expect("the watchdog was there to disarm");
    watchdog
        .expect("the watchdog thread started")
        .join()
        .expect("the watchdog thread ends on its disarm");
    assert!(
        !fired.load(std::sync::atomic::Ordering::Relaxed),
        "a finished search is not reported as a hung driver"
    );
}

/// A search that answers inside the grace window was slow, not hung: it must not end
/// the start it had just finished (#16769).
#[test]
fn a_search_that_answers_inside_the_grace_runs_on() {
    let (timeout_tx, timeout_rx) = std::sync::mpsc::channel();
    let fired = Arc::new(std::sync::atomic::AtomicBool::new(false));
    let also = fired.clone();
    let searched = Arc::new(std::sync::atomic::AtomicBool::new(false));
    let (disarm, watchdog) = super::arm_search_watchdog(
        Duration::from_millis(20),
        Duration::from_millis(400),
        searched.clone(),
        move || {
            timeout_tx.send(()).unwrap();
        },
        move || {
            also.store(true, std::sync::atomic::Ordering::Relaxed);
        },
    );
    // Past the timeout, inside the grace: this is the window the grace exists for.
    timeout_rx
        .recv_timeout(Duration::from_secs(5))
        .expect("timeout reported before grace");
    assert!(!fired.load(std::sync::atomic::Ordering::Relaxed));
    searched.store(true, std::sync::atomic::Ordering::Release);
    drop(disarm);
    watchdog
        .expect("the watchdog thread started")
        .join()
        .expect("the watchdog thread ends");
    assert!(
        !fired.load(std::sync::atomic::Ordering::Relaxed),
        "a slow search that answered is not a hung driver"
    );
}

#[test]
fn the_timeout_message_names_the_stuck_api_and_the_remedy() {
    let message = super::device_search_timed_out(Duration::from_secs(30));
    assert!(message.contains("Horizon renderer:"), "{message}");
    assert!(message.contains("HORIZON_GRAPHICS_API"), "{message}");
}

/// A machine whose driver is slow but alive can be talked out of the default.
#[test]
fn the_timeout_can_be_raised_and_ignores_what_is_not_a_positive_whole_number() {
    use super::parse_device_open_timeout;
    use std::time::Duration;
    assert_eq!(
        parse_device_open_timeout(Some("90")),
        Duration::from_secs(90)
    );
    assert_eq!(
        parse_device_open_timeout(Some(" 45 ")),
        Duration::from_secs(45)
    );
    for bad in [
        None,
        Some(""),
        Some("0"),
        Some("-5"),
        Some("30s"),
        Some("soon"),
    ] {
        assert_eq!(
            parse_device_open_timeout(bad),
            super::DEVICE_OPEN_TIMEOUT,
            "{bad:?} keeps the default"
        );
    }
}

#[test]
fn taa_culling_covers_jittered_view_edges_but_still_rejects_behind_the_camera() {
    use super::*;

    let mut outside_unjittered = 0;
    for size in [[1, 1], [320, 180], [1280, 720], [3840, 2160]] {
        for (yaw, pitch) in [(0.0, 0.0), (73.0, -35.0), (-142.0, 79.0)] {
            let pose = Mat4::from_translation(Vec3::new(0.03, -0.02, 0.01))
                * Mat4::from_scale(Vec3::new(1.1, 0.9, 1.0))
                * crate::camera::view_matrix(yaw, pitch);
            let matrix = world_projection(70.0, 16.0 / 9.0, 512.0) * pose;
            let guarded = taa_frustum(matrix, size);
            let ordinary = Frustum::new(frustum(matrix));
            for x in [-1.0, 1.0] {
                for y in [-1.0, 1.0] {
                    let jitter = Mat4::from_translation(Vec3::new(
                        x / size[0] as f32,
                        y / size[1] as f32,
                        0.0,
                    ));
                    let inverse = (jitter * matrix).inverse();
                    for clip_x in [-1.0, 0.0, 1.0] {
                        for clip_y in [-1.0, 0.0, 1.0] {
                            for depth in [0.001, 0.5, 0.999] {
                                // Independent oracle: a point on an actual jittered
                                // viewport edge, transformed back into world space.
                                let point = inverse * Vec4::new(clip_x, clip_y, depth, 1.0);
                                let point = point.truncate() / point.w;
                                assert!(guarded.intersects_sphere(point, 1.0e-4));
                                let slack = Vec3::splat(1.0e-4);
                                assert!(guarded.intersects(point - slack, point + slack));
                                if !ordinary.intersects_sphere(point, 0.0) {
                                    outside_unjittered += 1;
                                }
                            }
                        }
                    }
                }
            }
            let behind = pose.inverse().transform_point3(Vec3::new(0.0, 0.0, 10.0));
            assert!(!guarded.intersects_sphere(behind, 0.3));
        }
    }
    assert!(
        outside_unjittered > 0,
        "the test must need the jitter guard"
    );
}

#[test]
fn depth_culling_keeps_jittered_edges_and_depth_crossing_models() {
    use super::*;
    for (yaw, pitch) in [(0.0, 0.0), (73.0, -35.0), (-142.0, 79.0)] {
        let pose = Mat4::from_translation(Vec3::new(0.03, -0.02, 0.01))
            * crate::camera::view_matrix(yaw, pitch);
        let matrix = world_projection(70.0, 16.0 / 9.0, 512.0) * pose;
        let view = Frustum::new(frustum(matrix));
        for size in [[1, 1], [320, 180], [1280, 720], [3840, 2160]] {
            for (x, y) in [(-1.0, 1.0), (1.0, -1.0)] {
                let jitter =
                    Mat4::from_translation(Vec3::new(x / size[0] as f32, y / size[1] as f32, 0.0));
                let inverse = (jitter * matrix).inverse();
                for (x, y) in [(-1.0, -1.0), (1.0, 1.0), (-1.0, 1.0), (1.0, -1.0)] {
                    for z in [0.001, 0.5, 0.999] {
                        let p = inverse * Vec4::new(x, y, z, 1.0);
                        let p = p.truncate() / p.w;
                        assert!(
                            view.intersects_depth(p - Vec3::splat(1.0e-4), p + Vec3::splat(1.0e-4))
                        );
                    }
                }
            }
        }
        let point = |p| pose.inverse().transform_point3(p);
        for z in [10.0, -600.0] {
            let p = point(Vec3::new(0.0, 0.0, z));
            assert!(!view.intersects_depth(p - Vec3::splat(0.1), p + Vec3::splat(0.1)));
        }
        // An oversized model straddling the eye must stay, even with its origin behind.
        let p = point(Vec3::ZERO);
        assert!(view.intersects_depth(p - Vec3::splat(10.0), p + Vec3::splat(10.0)));
        assert!(view.intersects_depth(Vec3::splat(f32::NAN), Vec3::ONE));
    }
}
#[test]
fn opaque_gizmo_lines_upload_first_for_the_depth_writing_pipeline() {
    let line = |argb: u32| [0.0, 0.0, 0.0, 1.0, 0.0, 0.0, f32::from_bits(argb), 2.5];
    // A hitbox's white, the chunk border's outer red columns (alpha 0x7F),
    // and the chunk border's yellow.
    let lines = [line(0xFFFF_FFFF), line(0x7FFF_0000), line(0xFFFF_FF00)];
    assert!(super::debug_line_opaque(&lines[0]));
    assert!(!super::debug_line_opaque(&lines[1]));
    assert!(!super::debug_line_opaque(&line(0xFE00_0000)));
    let order: Vec<u32> = super::debug_lines_opaque_first(&lines)
        .map(|l| l[6].to_bits())
        .collect();
    assert_eq!(order, [0xFFFF_FFFF, 0xFFFF_FF00, 0x7FFF_0000]);
}

fn adapter(device_type: wgpu::DeviceType) -> wgpu::AdapterInfo {
    wgpu::AdapterInfo {
        name: "test adapter".into(),
        vendor: 0,
        device: 0,
        device_type,
        device_pci_bus_id: String::new(),
        driver: String::new(),
        driver_info: String::new(),
        backend: wgpu::Backend::Vulkan,
        subgroup_min_size: 0,
        subgroup_max_size: 0,
        transient_saves_memory: None,
        limit_bucket: None,
    }
}

#[test]
fn software_occlusion_culling_is_opt_in() {
    let cpu = adapter(wgpu::DeviceType::Cpu);
    let discrete = adapter(wgpu::DeviceType::DiscreteGpu);
    assert!(!super::occlusion_culling_requested(&cpu, None));
    assert!(super::occlusion_culling_requested(&discrete, None));
    assert!(super::occlusion_culling_requested(&cpu, Some("all")));
    assert!(!super::occlusion_culling_requested(&discrete, Some("0")));
}

/// GL needs native lists as well as indirect first-instance support.
#[test]
fn translucent_batching_requires_native_lists_on_opengl() {
    let vulkan = adapter(wgpu::DeviceType::DiscreteGpu);
    let mut metal = adapter(wgpu::DeviceType::IntegratedGpu);
    metal.backend = wgpu::Backend::Metal;
    let mut gl = adapter(wgpu::DeviceType::DiscreteGpu);
    gl.backend = wgpu::Backend::Gl;
    let batchable = super::translucent_batchable;
    assert!(batchable(&vulkan, true, false));
    assert!(batchable(&metal, true, false));
    assert!(!batchable(&vulkan, false, false));
    assert!(!batchable(&gl, true, false));
    assert!(!batchable(&gl, false, true));
    assert!(batchable(&gl, true, true));
}

/// The tiled culling gate is for Apple's GPUs only:
/// Metal is merely the API on an Intel or AMD Mac, which has no tiled-memory
/// discard penalty. The name is the discriminator Metal leaves us.
#[test]
fn tiled_solid_passes_are_for_apple_gpus_on_metal_only() {
    let metal = |name: &str| {
        let mut info = adapter(wgpu::DeviceType::IntegratedGpu);
        info.backend = wgpu::Backend::Metal;
        info.name = name.into();
        info
    };
    let tiled = super::tiled_solid_gpu;
    assert!(tiled(&metal("Apple M4 Pro")));
    assert!(tiled(&metal("Apple M1")));
    assert!(!tiled(&metal("Intel(R) Iris(R) Pro Graphics 655")));
    assert!(!tiled(&metal("Intel Iris Xe Graphics")));
    assert!(!tiled(&metal("AMD Radeon Pro 560")));
    let mut vulkan = metal("Apple M4 Pro");
    vulkan.backend = wgpu::Backend::Vulkan;
    assert!(!tiled(&vulkan));
}

/// Solid terrain draws in two passes on Apple's GPUs and on Intel's integrated ones under
/// Vulkan, where it was measured to pay.
#[test]
fn solid_terrain_splits_on_apple_and_intel_integrated_gpus() {
    let gpu = |kind, backend, vendor, name: &str| {
        let mut info = adapter(kind);
        (info.backend, info.vendor, info.name) = (backend, vendor, name.into());
        info
    };
    use wgpu::{Backend, DeviceType};
    let splits = |info| super::splits_solid(&info);
    let (shared, discrete) = (DeviceType::IntegratedGpu, DeviceType::DiscreteGpu);
    let (vulkan, uhd) = (Backend::Vulkan, "Intel(R) UHD Graphics 620");
    assert!(splits(gpu(shared, Backend::Metal, 0, "Apple M1")));
    assert!(splits(gpu(shared, vulkan, 0x8086, uhd)));
    assert!(!splits(gpu(shared, Backend::Dx12, 0x8086, uhd)));
    assert!(!splits(gpu(shared, Backend::Gl, 0x8086, uhd)));
    assert!(!splits(gpu(shared, Backend::Metal, 0, uhd)));
    assert!(!splits(gpu(discrete, vulkan, 0x8086, "Intel Arc A770")));
    assert!(!splits(gpu(shared, vulkan, 0x1002, "AMD Radeon 780M")));
    assert!(!splits(gpu(discrete, vulkan, 0x10de, "GeForce RTX 4060")));
}

/// The hand's depth clears in a pass of its own on x86 desktops, except on Intel's integrated
/// GPUs under Vulkan, where the extra pass was measured to cost more than the draw.
#[test]
fn hand_depth_clears_in_a_pass_except_on_intel_integrated_vulkan() {
    use wgpu::{Backend, DeviceType};
    let clears = |kind, backend, vendor| {
        let mut info = adapter(kind);
        (info.backend, info.vendor) = (backend, vendor);
        super::hand_depth_clears_in_a_pass(&info)
    };
    let (shared, discrete) = (DeviceType::IntegratedGpu, DeviceType::DiscreteGpu);
    assert!(!clears(shared, Backend::Vulkan, 0x8086));
    let desktop = super::HAND_DEPTH_CLEARS_IN_A_PASS;
    assert_eq!(clears(shared, Backend::Dx12, 0x8086), desktop);
    assert_eq!(clears(discrete, Backend::Vulkan, 0x8086), desktop);
    assert_eq!(clears(shared, Backend::Vulkan, 0x1002), desktop);
    assert_eq!(clears(discrete, Backend::Vulkan, 0x10de), desktop);
}

/// GPU culling is offered where the device draws counts the GPU wrote and runs compute
/// shaders with storage buffers enough, outside OpenGL, where vanilla frames
/// are never drawn flat, and never
/// on Intel Gen11/Gen12's Vulkan driver, whose draws read instance-rate origins from the
/// wrong first instance, even with flat draws off there, nor on DX12 with flat page
/// groups, whose count draws leave the base vertex out of the pulled pipelines'
/// `vertex_index`.
#[test]
fn gpu_culling_is_offered_where_counts_are_drawn_and_vanilla_never_draws_flat() {
    let vulkan = adapter(wgpu::DeviceType::DiscreteGpu);
    let mut gl = adapter(wgpu::DeviceType::DiscreteGpu);
    gl.backend = wgpu::Backend::Gl;
    let mut dx12 = adapter(wgpu::DeviceType::DiscreteGpu);
    dx12.backend = wgpu::Backend::Dx12;
    let mut intel = adapter(wgpu::DeviceType::IntegratedGpu);
    (intel.vendor, intel.device) = (0x8086, 0x9a49); // Tiger Lake
    let counts = wgpu::Features::MULTI_DRAW_INDIRECT_COUNT;
    let compute = wgpu::DownlevelFlags::COMPUTE_SHADERS;
    let storage = |buffers| wgpu::Limits {
        max_storage_buffers_per_shader_stage: buffers,
        ..Default::default()
    };
    let offered = |info, features, downlevel, buffers, multi_draw, flat| {
        super::gpu_culling::supported(
            info,
            features,
            downlevel,
            &storage(buffers),
            multi_draw,
            flat,
        )
    };
    // No flat draws, or flat draws for a shader pack's terrain alone.
    assert!(offered(&vulkan, counts, compute, 8, true, None));
    assert!(offered(&vulkan, counts, compute, 8, true, Some(usize::MAX)));
    // Vanilla frames drawn flat past MIN_SECTIONS (Metal), or all of them.
    let min = super::flat::MIN_SECTIONS;
    assert!(!offered(&vulkan, counts, compute, 8, true, Some(min)));
    assert!(!offered(&vulkan, counts, compute, 8, true, Some(0)));
    let none = wgpu::Features::empty();
    assert!(!offered(&vulkan, none, compute, 8, true, None));
    let no_compute = wgpu::DownlevelFlags::empty();
    assert!(!offered(&vulkan, counts, no_compute, 8, true, None));
    assert!(!offered(&vulkan, counts, compute, 7, true, None));
    assert!(!offered(&vulkan, counts, compute, 8, false, None));
    assert!(!offered(&gl, counts, compute, 8, true, None));
    assert!(!offered(&intel, counts, compute, 8, true, None));
    assert!(offered(&dx12, counts, compute, 8, true, None));
    assert!(!offered(&dx12, counts, compute, 8, true, Some(usize::MAX)));
    // The settings offer it there, but not on a software adapter (WARP, lavapipe),
    // whose pass would run on the CPU, and they say why not on DX12 with flat page groups.
    use crate::graphics::GpuCullingOffer as O;
    let offer = super::gpu_culling::offer;
    assert_eq!(offer(&vulkan, true, true), O::Offered);
    assert_eq!(
        offer(&adapter(wgpu::DeviceType::IntegratedGpu), true, false),
        O::Offered
    );
    assert_eq!(
        offer(&adapter(wgpu::DeviceType::Cpu), true, false),
        O::Software
    );
    assert_eq!(offer(&vulkan, false, false), O::Unsupported);
    assert_eq!(
        offer(&adapter(wgpu::DeviceType::Cpu), false, false),
        O::Unsupported
    );
    assert_eq!(offer(&dx12, true, false), O::Offered);
    assert_eq!(offer(&dx12, false, true), O::Dx12);
}

/// The pack-flat rule: with Translucent Batching translucent quads have an arena of
/// their own, unless a shader pack's terrain programs or its shadow pass alone can
/// draw flat (a pack picked and not loaded yet counts as drawing terrain).
#[test]
fn translucent_quads_stay_in_the_section_arena_while_a_pack_can_draw_flat() {
    // (batching, flat draws, the pack's terrain, its shadow pass)
    let split = super::translucent_split;
    assert!(split(true, true, false, false));
    assert!(!split(true, true, true, false));
    assert!(!split(true, true, false, true));
    assert!(!split(true, true, true, true));
    // Without flat draws, or with them off, the pack draws per section, from either.
    assert!(split(true, false, true, true));
    assert!(!split(false, true, false, false));
    assert!(!split(false, false, false, false));
}

/// No large translucent page starts to shrink until `SHRINK_SETTLE` after terrain
/// last arrived, nor in a frame `compact_arena` copied in; terrain arriving after
/// a try that found no room does not cut its `SHRINK_RETRY` short. Only starts
/// wait: a move under way finishes, or its page would stay closed while the new
/// one fills.
#[test]
fn shrinking_starts_once_terrain_has_settled() {
    use super::{COMPACT_BUDGET, SHRINK_RETRY, SHRINK_SETTLE, ShrinkGate};
    use std::time::{Duration, Instant};
    let (now, ms) = (Instant::now(), Duration::from_millis(1));
    let mut gate = ShrinkGate::default();
    assert!(gate.may_start(now, COMPACT_BUDGET));
    assert!(!gate.may_start(now, COMPACT_BUDGET - 1));
    gate.wait(now, SHRINK_SETTLE);
    assert!(!gate.may_start(now + SHRINK_SETTLE - ms, COMPACT_BUDGET));
    assert!(gate.may_start(now + SHRINK_SETTLE, COMPACT_BUDGET));
    gate.wait(now, SHRINK_RETRY);
    gate.wait(now + ms, SHRINK_SETTLE);
    assert!(!gate.may_start(now + SHRINK_RETRY - ms, COMPACT_BUDGET));
    assert!(gate.may_start(now + SHRINK_RETRY, COMPACT_BUDGET));
}

#[test]
fn new_section_meshes_wait_but_remeshes_do_not_extend_the_gate() {
    use super::{COMPACT_BUDGET, SHRINK_SETTLE, ShrinkGate};
    use std::time::{Duration, Instant};
    let (now, ms) = (Instant::now(), Duration::from_millis(1));
    let mut gate = ShrinkGate::default();

    // This gate applies to every new section, including solid-only meshes.
    gate.mesh_arrived(now, false);
    let remesh = now + SHRINK_SETTLE - ms;
    gate.mesh_arrived(remesh, true);
    assert!(!gate.may_start(remesh, COMPACT_BUDGET));
    assert!(gate.may_start(now + SHRINK_SETTLE, COMPACT_BUDGET));
}

#[test]
fn the_mirror_sees_each_point_where_its_reflection_is() {
    use glam::{Mat4, Vec3, Vec4};
    let view_proj = super::world_projection(70.0, 1.5, 512.0)
        * Mat4::look_to_rh(Vec3::ZERO, Vec3::new(0.3, -0.4, -1.0), Vec3::Y);
    let plane = -3.25;
    let mirror = super::view::mirror_view_projection(view_proj, plane);
    for p in [Vec3::new(1.0, 2.0, -9.0), Vec3::new(-4.0, -1.5, -20.0)] {
        let reflected = Vec3::new(p.x, 2.0 * plane - p.y, p.z);
        let a = mirror * Vec4::from((p, 1.0));
        let b = view_proj * Vec4::from((reflected, 1.0));
        assert!((a - b).abs().max_element() < 1e-4, "{a} {b}");
    }
}
#[test]
fn the_mirrors_sky_rays_are_the_cameras_reflected() {
    use glam::{Mat4, Vec3, Vec4};
    // A camera looking down: its mirror looks up, by as much.
    let forward = Vec3::new(0.3, -0.64, -1.0).normalize();
    let view = Mat4::look_to_rh(Vec3::ZERO, forward, Vec3::Y);
    let mirrored = super::view::mirror_inverse_view(view.inverse().to_cols_array_2d(), -3.25);
    let ray = Mat4::from_cols_array_2d(&mirrored) * Vec4::new(0.0, 0.0, -1.0, 0.0);
    let reflected = Vec3::new(forward.x, -forward.y, forward.z);
    assert!((ray.truncate() - reflected).length() < 1e-5, "{ray}");
    // The view's origin, the camera, goes to the mirror's eye.
    let eye = Mat4::from_cols_array_2d(&mirrored) * Vec4::W;
    assert!(
        (eye.truncate() - Vec3::new(0.0, -6.5, 0.0)).length() < 1e-5,
        "{eye}"
    );
}
#[test]
fn scaled_screenshots_follow_resolution_scale_and_quality_within_limits() {
    use super::scaled_screenshot_factor as factor;
    let big = u64::MAX / 2;
    // The window's size at 100% and 1x; Resolution Scale below 100% stays the window's.
    assert_eq!(factor([1920, 1080], 1.0, 1, 16384, big), 1.0);
    assert_eq!(factor([1920, 1080], 0.5, 1, 16384, big), 1.0);
    // The game's resolution, times the quality.
    assert_eq!(factor([1920, 1080], 2.0, 1, 16384, big), 2.0);
    assert_eq!(factor([1920, 1080], 1.5, 4, 16384, big), 6.0);
    assert_eq!(factor([1920, 1080], 0.5, 8, 16384, big), 8.0);
    // Cut to the largest texture side: 3840 * 4.266 = 16384.
    let f = factor([3840, 2160], 1.0, 8, 16384, big);
    assert!(
        (3840.0 * f) as u32 <= 16384 && (3840.0 * f) as u32 > 16300,
        "{f}"
    );
    // Cut to the largest buffer: 256 MiB holds about 3.8x of 1080p's readback.
    let max = 256 << 20;
    let f = factor([1920, 1080], 1.0, 8, 16384, max);
    let [w, h] = [1920, 1080].map(|s| (s as f32 * f) as u32);
    assert!(u64::from(super::padded_row(w)) * u64::from(h) <= max, "{f}");
    assert!(f > 3.7, "{f}");
}
#[test]
fn a_windows_surface_retries_before_replacing_and_before_giving_up() {
    use SurfaceRetry::{Failed, Idle, Original, Replacement};
    let now = Instant::now();
    let later = |seconds| now + Duration::from_secs(seconds);
    let first = Idle.failed(now, true);
    assert_eq!(first.failed(later(1), true), Original(now));
    assert_eq!(first.failed(later(9), false), Idle);
    let second = first.failed(later(2), true);
    assert_eq!(second, Replacement(later(2)));
    assert_eq!(second.failed(later(3), true), second);
    assert_eq!(second.failed(later(4), true), Failed);
}

#[test]
fn drawable_size_skips_minimized_and_oversized_windows() {
    use super::drawable_size;
    assert!(drawable_size(1280, 720, 8192));
    assert!(drawable_size(1, 1, 8192));
    assert!(drawable_size(8192, 8192, 8192));
    // Minimized.
    assert!(!drawable_size(0, 720, 8192));
    assert!(!drawable_size(1280, 0, 8192));
    assert!(!drawable_size(0, 0, 8192));
    // One past the device's largest texture.
    assert!(!drawable_size(8193, 720, 8192));
    assert!(!drawable_size(1280, 8193, 8192));
    // The crash: a window `SetWindowPos` made 65535 pixels tall, on an RTX 5080 (32768).
    assert!(!drawable_size(984, 65496, 32768));
    assert!(!drawable_size(984, u32::MAX, 32768));
}

#[test]
fn same_size_resize_skips_reconfigure_when_configured() {
    use super::resize_needs_reconfigure;
    assert!(!resize_needs_reconfigure(
        [1920, 1080],
        [1920, 1080],
        false,
        true
    ));
    assert!(resize_needs_reconfigure(
        [1920, 1080],
        [1280, 1080],
        false,
        true
    ));
    assert!(resize_needs_reconfigure(
        [1920, 1080],
        [1920, 720],
        false,
        true
    ));
    // Retry if the last configure failed, or if an offscreen target hasn't been made yet.
    assert!(resize_needs_reconfigure(
        [1920, 1080],
        [1920, 1080],
        true,
        true
    ));
    assert!(resize_needs_reconfigure(
        [1920, 1080],
        [1920, 1080],
        false,
        false
    ));
}

#[test]
fn os_luminances_become_auto_values() {
    use super::os_reported;
    use crate::graphics::Reported;
    let info = |max, white| wgpu::DisplayHdrInfo {
        luminance: Some(wgpu::DisplayLuminance {
            max_nits: max,
            sdr_white_nits: white,
            ..Default::default()
        }),
        ..Default::default()
    };
    // Windows' SDR content brightness slider runs 80..480 nits.
    assert_eq!(
        os_reported(&info(Some(998.4), Some(240.0))),
        Some(Reported {
            paper_white: 240,
            peak: 998,
            peak_guessed: true,
        })
    );
    assert_eq!(
        os_reported(&info(Some(120.0), Some(1000.0))),
        Some(Reported {
            paper_white: 480,
            peak: 480,
            peak_guessed: true,
        })
    );
    // White above the calibrated peak (a Samsung QD-OLED's 380, the slider at 456).
    assert_eq!(
        os_reported(&info(Some(380.0), Some(456.0))),
        Some(Reported {
            paper_white: 456,
            peak: 456,
            peak_guessed: true,
        })
    );
    assert_eq!(os_reported(&info(Some(1000.0), None)), None);
    assert_eq!(os_reported(&info(Some(f32::NAN), Some(80.0))), None);
    assert_eq!(os_reported(&wgpu::DisplayHdrInfo::default()), None);
}
#[test]
fn system_hdr_changes_are_kept_without_luminance_changes() {
    let reading = |hdr| {
        super::DisplayReading::os(&wgpu::DisplayHdrInfo {
            coarse: Some(wgpu::DisplayCoarseRange {
                high_dynamic_range: hdr,
                ..Default::default()
            }),
            headroom: Some(wgpu::DisplayHeadroom {
                potential: hdr.map(|on| if on { 2.0 } else { 1.0 }),
                ..Default::default()
            }),
            ..Default::default()
        })
    };
    let off = reading(Some(false));
    let on = reading(Some(true));
    let unknown = reading(None);
    assert_eq!(on.hdr, Some(true));
    assert_eq!(off.hdr, Some(false));
    assert_eq!(unknown.hdr, None);
    assert_eq!(on.luminance, None); // macOS reports EDR headroom, not absolute nits.
    assert_ne!(on, off);
    assert_ne!(off, unknown);
}
#[test]
fn macos_hdr_uses_potential_instead_of_brightness_dependent_current() {
    let info = |current, potential| wgpu::DisplayHdrInfo {
        headroom: Some(wgpu::DisplayHeadroom {
            current: Some(current),
            potential,
            ..Default::default()
        }),
        coarse: Some(wgpu::DisplayCoarseRange {
            high_dynamic_range: Some(current > 1.0),
            ..Default::default()
        }),
        ..Default::default()
    };
    for current in [1.0, 2.0, 4.0] {
        assert_eq!(super::macos_hdr(&info(current, Some(2.0))), Some(true));
        assert_eq!(super::macos_hdr(&info(current, Some(1.0))), Some(false));
    }
    for potential in [
        None,
        Some(0.0),
        Some(-1.0),
        Some(f32::NAN),
        Some(f32::INFINITY),
    ] {
        assert_eq!(super::macos_hdr(&info(4.0, potential)), None);
    }
}
#[test]
fn surface_is_8_bit_and_not_srgb() {
    use super::surface_format;
    use wgpu::TextureFormat::{Bgra8Unorm, Bgra8UnormSrgb, Rgba8Unorm, Rgba16Float};
    // RADV's Wayland surfaces list the linear fp16 format first; choosing it makes the
    // compositor read gamma-encoded values as linear light.
    assert_eq!(
        surface_format(&[Rgba16Float, Bgra8UnormSrgb, Bgra8Unorm], Bgra8UnormSrgb),
        Bgra8Unorm
    );
    assert_eq!(
        surface_format(&[Bgra8UnormSrgb, Rgba8Unorm], Bgra8UnormSrgb),
        Rgba8Unorm
    );
    assert_eq!(surface_format(&[Rgba16Float], Bgra8UnormSrgb), Rgba16Float);
}
/// A Wayland surface on a compositor with colour management, as wgpu lists it (Mesa 26.2
/// ANV on an Intel HD 620 under weston 16): wide formats first. The pre-#1075 choice,
/// the first non-sRGB format, took `Rgba16Float` and the window looked washed out, as if
/// under a white overlay (#1007); XWayland lists no such format, which is why it looked fine.
#[test]
fn a_colour_managed_wayland_surface_still_gets_8_bit() {
    use super::surface_format;
    use wgpu::TextureFormat::*;
    let wayland = [
        Rgba16Float,
        Rgba16Unorm,
        Rgb10a2Unorm,
        Bgra8UnormSrgb,
        Bgra8Unorm,
        Rgba8UnormSrgb,
        Rgba8Unorm,
    ];
    assert_eq!(surface_format(&wayland, Bgra8UnormSrgb), Bgra8Unorm);
    // Without Bgra8: Rgba8, still not a 16- or 10-bit format.
    let without_bgra = [
        Rgba16Float,
        Rgba16Unorm,
        Rgb10a2Unorm,
        Rgba8UnormSrgb,
        Rgba8Unorm,
    ];
    assert_eq!(surface_format(&without_bgra, Rgba8UnormSrgb), Rgba8Unorm);
}
/// Without a 0.2 pack or the layered HDR frame, or on a device that draws no float frame,
/// the frame is the swapchain's 8-bit format, HDR offered or not.
#[test]
fn the_frame_is_the_swapchains_without_a_float_frame() {
    use super::frame_format;
    use wgpu::TextureFormat::{Bgra8Unorm, Bgra8UnormSrgb, Rgba8Unorm};
    for linear in [
        (false, false, false),
        (false, false, true),
        (true, false, false),
        (false, true, false),
        (true, true, false),
    ] {
        for hdr_offered in [false, true] {
            assert_eq!(
                frame_format(hdr_offered, Bgra8UnormSrgb, linear),
                Bgra8Unorm
            );
            assert_eq!(frame_format(hdr_offered, Rgba8Unorm, linear), Rgba8Unorm);
        }
    }
}
/// A shader API 0.2 pack picked gets the float frame wherever the device draws it, HDR on
/// or off.
#[test]
fn a_0_2_pack_gets_the_float_frame_where_the_device_draws_it() {
    use super::{LINEAR_FRAME, frame_format};
    use wgpu::TextureFormat::Bgra8UnormSrgb;
    for hdr_offered in [false, true] {
        assert_eq!(
            frame_format(hdr_offered, Bgra8UnormSrgb, (true, false, true)),
            LINEAR_FRAME
        );
    }
}
/// HDR on without a pack gets the float frame where the surface offers HDR output; where
/// it doesn't, the frame is the swapchain's.
#[test]
fn hdr_without_a_pack_gets_the_float_frame_where_hdr_output_is_offered() {
    use super::{LINEAR_FRAME, frame_format};
    use wgpu::TextureFormat::{Bgra8Unorm, Bgra8UnormSrgb};
    assert_eq!(
        frame_format(true, Bgra8UnormSrgb, (false, true, true)),
        LINEAR_FRAME
    );
    assert_eq!(
        frame_format(false, Bgra8UnormSrgb, (false, true, true)),
        Bgra8Unorm
    );
}
/// What `draws_frame` needs of the float frame: the usages and flags every pass takes of
/// it. Missing any one of them keeps the 8-bit frame.
#[test]
fn the_float_frame_needs_every_usage_and_flag_the_passes_take() {
    use super::draws_frame;
    use wgpu::{TextureFormatFeatureFlags as Fl, TextureUsages as U};
    let usages = U::RENDER_ATTACHMENT | U::TEXTURE_BINDING | U::COPY_SRC | U::COPY_DST;
    let flags = Fl::BLENDABLE | Fl::FILTERABLE;
    let format = |allowed_usages, flags| wgpu::TextureFormatFeatures {
        allowed_usages,
        flags,
    };
    // A desktop GPU: all of it, and more.
    assert!(draws_frame(format(
        usages | U::STORAGE_BINDING,
        flags | Fl::MULTISAMPLE_X4
    )));
    // A downlevel device reports no usages at all for a format it lacks.
    assert!(!draws_frame(format(U::empty(), Fl::empty())));
    for usage in [
        U::RENDER_ATTACHMENT,
        U::TEXTURE_BINDING,
        U::COPY_SRC,
        U::COPY_DST,
    ] {
        assert!(!draws_frame(format(usages - usage, flags)));
    }
    for flag in [Fl::BLENDABLE, Fl::FILTERABLE] {
        assert!(!draws_frame(format(usages, flags - flag)));
    }
}
#[test]
fn special_material_batches_preserve_quad_order_and_offsets() {
    let quad = |layer, id| {
        [super::Vertex {
            pos: [0.0; 3],
            uv: [0.0; 2],
            layer,
            color: 0xffff_ffff,
            light: id,
            normal: [0; 4],
            glint_uv: [0.0, 0.0],
        }; 4]
    };
    let entities: Vec<_> = [
        (0, 0),
        (14, 9),
        (4, 1),
        (11, 2),
        (15, 10),
        (7, 3),
        (35, 11),
        (4, 4),
        (12, 7),
    ]
    .into_iter()
    .flat_map(|(layer, id)| quad(layer, id))
    .collect();
    let mut batch = super::EntityBatch::default();
    let counts = batch.update(&entities, &quad(3, 5), &quad(0, 6), &quad(0, 8), false);
    let vertices = &batch.combined;
    assert_eq!(
        counts,
        [4, 1, 1, 1, 0, 0, 1, 1, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0]
    );
    assert_eq!(
        vertices
            .as_chunks::<4>()
            .0
            .iter()
            .map(|q| q[0].light)
            .collect::<Vec<_>>(),
        [0, 1, 3, 4, 11, 2, 7, 9, 10, 5, 6, 8]
    );
}
#[test]
fn software_adapters_are_last_resort() {
    use super::is_software;
    assert!(is_software(wgpu::DeviceType::Cpu));
    assert!(!is_software(wgpu::DeviceType::DiscreteGpu));
    assert!(!is_software(wgpu::DeviceType::IntegratedGpu));
    assert!(!is_software(wgpu::DeviceType::VirtualGpu));
}
#[test]
fn auto_uses_directx_12_first_on_windows_arm64() {
    use super::{GraphicsApi, backend_order};
    use wgpu::Backends;
    let order = |api, os, arch| backend_order(api, os, arch, false);
    assert_eq!(
        order(GraphicsApi::Auto, "windows", "x86_64"),
        [Backends::VULKAN, Backends::DX12, Backends::GL]
    );
    assert_eq!(
        order(GraphicsApi::Auto, "windows", "aarch64"),
        [Backends::DX12, Backends::VULKAN, Backends::GL]
    );
    assert_eq!(
        order(GraphicsApi::Vulkan, "windows", "aarch64"),
        [Backends::VULKAN]
    );
    assert_eq!(
        order(GraphicsApi::Dx12, "windows", "aarch64"),
        [Backends::DX12]
    );
    assert_eq!(
        order(GraphicsApi::OpenGl, "windows", "aarch64"),
        [Backends::GL]
    );
    assert_eq!(
        order(GraphicsApi::Auto, "linux", "x86_64"),
        [Backends::VULKAN, Backends::GL]
    );
    assert_eq!(
        order(GraphicsApi::Dx12, "linux", "x86_64"),
        [Backends::VULKAN]
    );
    assert_eq!(
        order(GraphicsApi::OpenGl, "linux", "x86_64"),
        [Backends::GL]
    );
    // WGPU_BACKEND picks the backends itself; macOS has Metal only.
    for api in GraphicsApi::ALL {
        assert_eq!(
            backend_order(api, "windows", "aarch64", true),
            [Backends::default()]
        );
        assert_eq!(order(api, "macos", "aarch64"), [Backends::default()]);
        assert_eq!(order(api, "ios", "aarch64"), [Backends::default()]);
    }
}
#[test]
fn a_chosen_api_without_a_gpu_tries_the_others_before_software() {
    use super::{GraphicsApi, device_search};
    use wgpu::Backends;
    let (v, d, g) = (Backends::VULKAN, Backends::DX12, Backends::GL);
    let search = |api, os, arch| device_search(api, os, arch, false, false, false);
    // #18291: DirectX 12, which the launcher picks after Vulkan or OpenGL crashed in the
    // driver, never goes back to either: its GPU, then WARP.
    assert_eq!(
        search(GraphicsApi::Dx12, "windows", "x86_64"),
        [(vec![d], false), (vec![d], true)]
    );
    assert_eq!(
        search(GraphicsApi::Vulkan, "windows", "x86_64"),
        [(vec![v], false), (vec![d, g], false), (vec![v], true)]
    );
    assert_eq!(
        search(GraphicsApi::Auto, "windows", "x86_64"),
        [(vec![v, d, g], false), (vec![v, d, g], true)]
    );
    assert_eq!(
        search(GraphicsApi::Auto, "windows", "aarch64"),
        [(vec![d, v, g], false), (vec![d, v, g], true)]
    );
    assert_eq!(
        search(GraphicsApi::OpenGl, "linux", "x86_64"),
        [(vec![g], false), (vec![v], false), (vec![g], true)]
    );
    // WGPU_BACKEND and macOS: one set of backends, nothing else to try.
    let all = Backends::default();
    for (os, env) in [("windows", true), ("macos", false)] {
        assert_eq!(
            device_search(GraphicsApi::Vulkan, os, "x86_64", env, false, false),
            [(vec![all], false), (vec![all], true)]
        );
    }
}
/// #32817: after an API hung or crashed in the search, Auto asks it last: a Fermi GPU goes from
/// DirectX 12, which has only WARP there, to OpenGL.
#[test]
fn a_held_api_asks_the_skipped_one_last() {
    use super::{GraphicsApi, device_search};
    use wgpu::Backends;
    let (v, d, g) = (Backends::VULKAN, Backends::DX12, Backends::GL);
    let held = |api, os| device_search(api, os, "x86_64", false, false, true);
    assert_eq!(
        held(GraphicsApi::Dx12, "windows"),
        [
            (vec![d], false),
            (vec![g], false),
            (vec![d], true),
            (vec![v], true)
        ]
    );
    // DirectX 12 hung.
    assert_eq!(
        held(GraphicsApi::OpenGl, "windows"),
        [
            (vec![g], false),
            (vec![v], false),
            (vec![g], true),
            (vec![d], true)
        ]
    );
    // Vulkan hung or crashed, and a PC without OpenGL has nothing else.
    assert_eq!(
        held(GraphicsApi::OpenGl, "linux"),
        [(vec![g], false), (vec![g], true), (vec![v], true)]
    );
}
#[test]
fn exclusive_recovery_skips_failed_backends_in_the_machines_auto_order() {
    use GraphicsApi::{Dx12, OpenGl, Vulkan};
    assert_eq!(remaining_windows_apis("x86_64", &[Vulkan]), [Dx12, OpenGl]);
    assert_eq!(remaining_windows_apis("aarch64", &[Dx12]), [Vulkan, OpenGl]);
    assert_eq!(remaining_windows_apis("aarch64", &[OpenGl]), [Dx12, Vulkan]);
    assert_eq!(remaining_windows_apis("x86_64", &[Vulkan, Dx12]), [OpenGl]);
}

#[test]
fn exclusive_recovery_never_reopens_a_failed_backend_inside_another_search() {
    use wgpu::Backends;
    for (api, backend) in [
        (GraphicsApi::Vulkan, Backends::VULKAN),
        (GraphicsApi::Dx12, Backends::DX12),
        (GraphicsApi::OpenGl, Backends::GL),
    ] {
        assert_eq!(
            device_search(api, "windows", "x86_64", false, true, false),
            [(vec![backend], false), (vec![backend], true)]
        );
    }
}

/// The second try at a backend shows the adapters wgpu hides for reporting
/// no Vulkan conformance version (Mesa's hasvk, which drives Ivy Bridge and
/// Haswell, reports 0.0.0.0 and works).
#[test]
fn the_second_try_at_a_backend_shows_nonconformant_adapters() {
    let shown = |allow| {
        super::instance_descriptor(wgpu::Backends::VULKAN, None, allow, wgpu::Dx12Compiler::Fxc)
            .flags
            .contains(wgpu::InstanceFlags::ALLOW_UNDERLYING_NONCOMPLIANT_ADAPTER)
    };
    assert!(shown(true));
    // The first try keeps wgpu's own filtering, unless `with_env` turns the
    // flag on from the environment (WGPU_ALLOW_UNDERLYING_NONCOMPLIANT_ADAPTER).
    if std::env::var_os("WGPU_ALLOW_UNDERLYING_NONCOMPLIANT_ADAPTER").is_none() {
        assert!(!shown(false));
    }
}
