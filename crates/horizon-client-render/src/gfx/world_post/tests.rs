use super::*;

#[test]
fn reprojection_finds_where_a_block_was_last_frame() {
    let projection = DMat4::perspective_rh(1.2, 16.0 / 9.0, 1024.0, 0.05);
    let previous = projection * DMat4::from_rotation_y(0.3);
    let current = projection * DMat4::from_rotation_y(0.35);
    let (previous_camera, camera) = (DVec3::new(10.0, 64.0, 5.0), DVec3::new(10.5, 64.2, 4.0));
    let block = DVec3::new(14.0, 66.0, -8.0);
    let clip = |m: DMat4, eye: DVec3| m * (block - eye).extend(1.0);
    let now = clip(current, camera);
    let then = reprojection(previous, previous_camera, current, camera) * (now / now.w);
    let expected = clip(previous, previous_camera);
    assert!((then.truncate() / then.w - expected.truncate() / expected.w).length() < 1e-9);
}

/// A native (API 0.2) pack's kept resources are made before its first frame at the size
/// it draws at: TAA's render size where TAA upscales it, else none of TAA's upscaling
/// (`hold_upscale`), and the scale applied with or without a target yet.
#[test]
fn a_pack_draws_at_the_scaled_window_without_taa_s_upscaling() {
    for (window, scale, upscale, before, pack) in [
        ([1280, 720], 1.0, 2.0, [640, 360], [1280, 720]),
        ([1281, 721], 0.5, 2.0, [321, 181], [641, 361]),
        ([1920, 1080], 0.75, 1.0, [1440, 810], [1440, 810]),
        ([10000, 10000], 2.0, 4.0, [2048, 2048], [8192, 8192]),
    ] {
        assert_eq!(sizes(window, scale, upscale).0, before);
        assert_eq!(sizes(window, scale, 1.0).0, pack);
    }
}

/// A `shaders/` pack's own copy of the world stretches the smaller picture back to the
/// window, so the world renders at the Upscaling ratio's share of it: 1280×720 at
/// Performance's 2 is 640×360 (#16757). Without the pack the sizes stay what they were.
#[test]
fn a_shaders_pack_s_world_renders_at_the_upscaling_ratio() {
    let _gpu = crate::gfx::test_gpu::lock();
    let Some((device, _)) = test_device() else {
        eprintln!("Upscaling pack GPU skipped: no test device");
        return;
    };
    let mut post = Post::new(&device, wgpu::TextureFormat::Rgba8Unorm);
    post.upscale = 2.0;
    let _ = post.prepare(&device, [1280, 720], true, true);
    assert_eq!(post.size(), Some([640, 360]));
    let _ = post.prepare(&device, [1280, 720], true, false);
    assert_eq!(post.size(), Some([1280, 720]));
}

#[test]
fn jitter_stays_inside_the_pixel() {
    for i in 1..=128 {
        let (x, y) = (halton(i, 2), halton(i, 3));
        assert!((0.0..1.0).contains(&x) && (0.0..1.0).contains(&y));
    }
    assert_eq!(
        [halton(1, 2), halton(2, 2), halton(3, 2)],
        [0.5, 0.25, 0.75]
    );
}

#[test]
fn culling_uses_the_next_taa_size_before_the_first_jitter_or_resize() {
    let _gpu = crate::gfx::test_gpu::lock();
    let Some((device, _)) = test_device() else {
        return;
    };
    let mut post = Post::new(&device, wgpu::TextureFormat::Rgba8Unorm);
    assert!(!post.taa_on);
    assert!(post.size().is_none());
    for (window, scale, upscale, expected) in [
        ([1280, 720], 1.0, 1.0, [1280, 720]),
        ([1281, 721], 0.5, 2.0, [321, 181]),
        ([3840, 2160], 0.25, 4.0, [240, 135]),
        ([10000, 10000], 2.0, 4.0, [2048, 2048]),
        ([0, 0], 0.5, 4.0, [1, 1]),
    ] {
        post.scale = scale;
        post.upscale = upscale;
        post.taa_on = false;
        assert_eq!(post.taa_render_size(window), expected);
        post.taa_on = true;
        assert_eq!(post.sizes(window, false).0, expected);
        // A native pack's frame without TAA: what its kept resources are made for.
        post.taa_on = false;
        assert_eq!(
            post.pack_render_size(window, false),
            post.sizes(window, false).0
        );
        // One TAA upscales: they are made at TAA's render size.
        assert_eq!(post.pack_render_size(window, true), expected);
    }
}

/// Under a native pack the renderer resolves, TAA's upscaling is held at 1 from the pack's
/// install on (#16126): the world draws, TAA's history keeps and the culling widens for
/// the scaled window, the size the pack's kept resources are made for.
#[test]
fn a_resolved_pack_gets_taa_at_its_world_s_size() {
    let _gpu = crate::gfx::test_gpu::lock();
    let Some((device, _)) = test_device() else {
        eprintln!("TAA upscale hold GPU skipped: no test device");
        return;
    };
    let mut post = Post::new(&device, wgpu::TextureFormat::Rgba16Float);
    post.taa = post.supports_taa();
    let (window, scaled) = ([1281, 721], [641, 361]);
    post.scale = 0.5;
    post.upscale = 2.0;
    assert_eq!(post.taa_render_size(window), [321, 181]);
    post.hold_upscale(true);
    assert_eq!(post.taa_render_size(window), scaled);
    assert_eq!(post.pack_render_size(window, false), scaled);
    post.jitter(window, true, false, Mat4::IDENTITY, DVec3::ZERO, None);
    let _ = post.prepare(&device, window, true, false);
    assert_eq!(post.size(), Some(scaled));
    let history = post.target.as_ref().and_then(|t| t.taa.as_ref());
    assert_eq!(history.map(|h| h.size), post.taa.then_some(scaled));
    // A `shaders/` pack's world keeps the Upscaling ratio's share of the window.
    assert_eq!(post.sizes(window, true).0, [321, 181]);
    post.hold_upscale(false);
    assert_eq!(post.taa_render_size(window), [321, 181]);
}

/// Under a native pack TAA may upscale (`Capabilities::engine_upscale`, #16126), the
/// world draws at TAA's render size, the size the pack's kept resources are made for,
/// while TAA's history and the sharpened picture it resolves to keep the scaled window's.
/// At the Upscaling ratio 1 nothing is sharpened: the pack reads the history itself.
#[test]
fn an_upscaled_pack_draws_small_and_resolves_sharpened_at_the_scaled_window() {
    let _gpu = crate::gfx::test_gpu::lock();
    let Some((device, queue)) = test_device() else {
        eprintln!("TAA upscaling under a pack GPU skipped: no test device");
        return;
    };
    let mut post = Post::new(&device, wgpu::TextureFormat::Rgba8Unorm);
    if !post.supports_taa() {
        crate::gfx::test_gpu::skip_or_fail("TAA unsupported");
        return;
    }
    post.taa = true;
    let (window, scaled, drawn) = ([1281, 721], [641, 361], [321, 181]);
    post.scale = 0.5;
    let resolve = |post: &mut Post, upscale| {
        post.upscale = upscale;
        post.jitter(window, true, false, Mat4::IDENTITY, DVec3::ZERO, None);
        let _ = post.prepare(&device, window, true, false);
        let mut encoder = device.create_command_encoder(&Default::default());
        let resolved = post.resolve_taa(&device, &queue, &mut encoder, None);
        queue.submit([encoder.finish()]);
        let view = resolved.expect("TAA resolves the pack's world");
        let texture = view.texture();
        ([texture.width(), texture.height()], texture.format())
    };
    post.upscale = 2.0;
    assert_eq!(post.pack_render_size(window, true), drawn);
    let sharpened = resolve(&mut post, 2.0);
    assert_eq!(post.size(), Some(drawn));
    assert_eq!(post.resolved_size(), Some(scaled));
    // The sharpening's target is in the world's format; the history is `Rgba16Float`.
    assert_eq!(sharpened, (scaled, wgpu::TextureFormat::Rgba8Unorm));
    let history = resolve(&mut post, 1.0);
    assert_eq!(post.size(), Some(scaled));
    assert_eq!(history, (scaled, HISTORY_FORMAT));
}

/// A native pack that resolves its own world and asks for the offset (`[frame] jitter`)
/// gets TAA's Halton offset at the world's size, the player's TAA on or off, and says it in
/// `frame.jitter`, without TAA's history, upscaling or resolve.
#[test]
fn a_pack_that_resolves_its_world_gets_the_jitter_alone() {
    let _gpu = crate::gfx::test_gpu::lock();
    let Some((device, _)) = test_device() else {
        eprintln!("pack jitter GPU skipped: no test device");
        return;
    };
    let mut post = Post::new(&device, wgpu::TextureFormat::Rgba16Float);
    let (window, scaled) = ([1281, 721], [641, 361]);
    post.scale = 0.5;
    post.upscale = 2.0;
    for taa in [false, true] {
        post.taa = taa;
        post.forget_history();
        let mut seen = Vec::new();
        for _ in 0..8 {
            let m = post.jitter(window, false, true, Mat4::IDENTITY, DVec3::ZERO, None);
            let clip = post.jitter_clip();
            assert_eq!(m, Mat4::from_translation(Vec2::from(clip).extend(0.0)));
            // Within half a pixel of the scaled window's, the size the world draws at.
            assert!(clip[0].abs() <= 1.0 / scaled[0] as f32);
            assert!(clip[1].abs() <= 1.0 / scaled[1] as f32);
            assert!(!post.taa_on);
            seen.push(clip);
        }
        seen.dedup();
        assert_eq!(seen.len(), 8, "a new offset every frame");
        let _ = post.prepare(&device, window, true, false);
        assert_eq!(post.size(), Some(scaled));
        assert!(post.target.as_ref().is_some_and(|t| t.taa.is_none()));
        assert!(post.taa_frame().is_none());
        assert_ne!(post.jitter_pixels(), [0.0; 2]);
    }
    // Without the pack's ask the world stands still.
    assert_eq!(
        post.jitter(window, false, false, Mat4::IDENTITY, DVec3::ZERO, None),
        Mat4::IDENTITY
    );
    assert_eq!(post.jitter_clip(), [0.0; 2]);
    assert_eq!(post.jitter_pixels(), [0.0; 2]);
}

#[test]
fn baked_light_changes_and_returning_from_a_pack_reject_taa_history() {
    let _gpu = crate::gfx::test_gpu::lock();
    let Some((device, _)) = test_device() else {
        eprintln!("TAA baked-light GPU skipped: no test device");
        return;
    };
    let mut post = Post::new(&device, wgpu::TextureFormat::Rgba16Float);
    post.taa = true;
    if !post.supports_taa() {
        crate::gfx::test_gpu::skip_or_fail("TAA unsupported");
        return;
    }
    let key = [5.0, 4.0, 1.0, 0.0];
    for gain in [true, false, true] {
        post.baked_light(LightKey::engine(gain, key));
        post.jitter([32, 32], true, false, Mat4::IDENTITY, DVec3::ZERO, None);
        assert_eq!(post.taa_this_frame.jitter[2], 1.0);
        post.baked_light(LightKey::engine(gain, key));
        post.jitter([32, 32], true, false, Mat4::IDENTITY, DVec3::ZERO, None);
        assert_eq!(post.taa_this_frame.jitter[2], 0.0);
    }
    for field in 0..4 {
        let mut changed = key;
        changed[field] += 0.01;
        post.baked_light(LightKey::engine(true, changed));
        post.jitter([32, 32], true, false, Mat4::IDENTITY, DVec3::ZERO, None);
        assert_eq!(post.taa_this_frame.jitter[2], 1.0);
    }
    post.baked_light(LightKey::engine(false, key));
    post.jitter([32, 32], true, false, Mat4::IDENTITY, DVec3::ZERO, None);
    assert_eq!(post.taa_this_frame.jitter[2], 1.0);
    post.baked_light(LightKey::engine(false, [0.0; 4]));
    post.jitter([32, 32], true, false, Mat4::IDENTITY, DVec3::ZERO, None);
    assert_eq!(post.taa_this_frame.jitter[2], 0.0);
    // A pack disables TAA even when the light settings stay the same. Its first
    // world frame after the pack is dropped must not reuse the pre-pack history.
    post.jitter([32, 32], false, false, Mat4::IDENTITY, DVec3::ZERO, None);
    post.jitter([32, 32], true, false, Mat4::IDENTITY, DVec3::ZERO, None);
    assert_eq!(post.taa_this_frame.jitter[2], 1.0);
    post.jitter([32, 32], true, false, Mat4::IDENTITY, DVec3::ZERO, None);
    assert_eq!(post.taa_this_frame.jitter[2], 0.0);
    // A pack the renderer resolves keeps TAA on: its install, the display's values and
    // the return to no pack each drop the history, and its frames alone keep it.
    let display = super::super::output::DisplayValues::SDR;
    post.forget_history();
    post.baked_light(LightKey::engine(false, [0.0; 4]));
    post.jitter([32, 32], true, false, Mat4::IDENTITY, DVec3::ZERO, None);
    assert_eq!(post.taa_this_frame.jitter[2], 1.0);
    for (key, reset) in [
        (LightKey::Pack(display), 1.0),
        (LightKey::Pack(display), 0.0),
        (
            LightKey::Pack(super::super::output::DisplayValues {
                hdr: true,
                ..display
            }),
            1.0,
        ),
        (LightKey::engine(false, [0.0; 4]), 1.0),
    ] {
        post.baked_light(key);
        post.jitter([32, 32], true, false, Mat4::IDENTITY, DVec3::ZERO, None);
        assert_eq!(post.taa_this_frame.jitter[2], reset, "{key:?}");
    }
    // A camera cut (a teleport, a respawn) drops the history; walking keeps it, and so
    // does a ride that gathers speed to 12 blocks a frame and stops.
    let key = LightKey::engine(false, [0.0; 4]);
    for (camera, reset) in [
        (1.0, 0.0),
        (2.0, 0.0),
        (2.0 + CAMERA_CUT + 0.1, 1.0),
        (1000.0, 1.0),
        (1001.0, 0.0),
        (1007.0, 0.0),
        (1019.0, 0.0),
        (1031.0, 0.0),
        (1031.0, 0.0),
    ] {
        post.baked_light(key);
        post.jitter(
            [32, 32],
            true,
            false,
            Mat4::IDENTITY,
            DVec3::new(camera, 0.0, 0.0),
            None,
        );
        assert_eq!(post.taa_this_frame.jitter[2], reset, "camera at {camera}");
    }
    // A frame given up wrote no history.
    post.drop_motion();
    let camera = DVec3::new(1031.0, 0.0, 0.0);
    post.jitter([32, 32], true, false, Mat4::IDENTITY, camera, None);
    assert_eq!(post.taa_this_frame.jitter[2], 1.0, "after a frame given up");
    eprintln!(
        "TAA baked-light GPU checked gain, all settings, a pack's display and the first frame after a pack"
    );
}

fn test_device() -> Option<(wgpu::Device, wgpu::Queue)> {
    let (_, device, queue) = crate::gfx::test_gpu::optional_device()?;
    Some((device, queue))
}

#[test]
fn world_post_pipelines_compile_or_fall_back() {
    let _gpu = crate::gfx::test_gpu::lock();
    let Some((device, _)) = test_device() else {
        return;
    };
    let post = Post::new(&device, wgpu::TextureFormat::Rgba8Unorm);
    // Copy and FXAA pipelines always compile; TAA compiles if supported by backend.
    let _ = post.supports_taa();
}

#[test]
fn will_replace_target_tracks_scale_and_target_changes() {
    let _gpu = crate::gfx::test_gpu::lock();
    let Some((device, _)) = test_device() else {
        return;
    };
    let mut post = Post::new(&device, wgpu::TextureFormat::Rgba8Unorm);
    let window = [64, 36];
    // No allocated target yet.
    assert!(!post.will_replace_target(window, false, false));
    post.scale = 1.5;
    assert!(!post.will_replace_target(window, false, false));
    assert!(post.prepare(&device, window, false, false).is_some());
    // Unchanged inputs keep the existing target and its Hi-Z depth binding.
    assert!(!post.will_replace_target(window, false, false));
    // Changing resolution scale will drop and recreate the target.
    post.scale = 2.0;
    assert!(post.will_replace_target(window, false, false));
    assert!(post.prepare(&device, window, false, false).is_some());
    assert!(!post.will_replace_target(window, false, false));
    // Turning scaling off drops the existing target.
    post.scale = 1.0;
    assert!(post.will_replace_target(window, false, false));
    assert!(post.prepare(&device, window, false, false).is_none());
    assert!(!post.will_replace_target(window, false, false));
}

static EXTERNAL_SEEN_LINEAR_LIGHT: std::sync::atomic::AtomicBool =
    std::sync::atomic::AtomicBool::new(true);
static EXTERNAL_SEEN_RESET: std::sync::atomic::AtomicBool =
    std::sync::atomic::AtomicBool::new(false);
static EXTERNAL_SEEN_MOTION: std::sync::atomic::AtomicBool =
    std::sync::atomic::AtomicBool::new(false);
static EXTERNAL_SHOULD_HANDLE: std::sync::atomic::AtomicBool =
    std::sync::atomic::AtomicBool::new(true);
static EXTERNAL_LISTENER_CALLS: std::sync::atomic::AtomicU32 = std::sync::atomic::AtomicU32::new(0);

fn recording_upscale_listener(frame: &mut crate::render_slots::upscale::NativeUpscale<'_>) {
    EXTERNAL_SEEN_LINEAR_LIGHT.store(frame.linear_light, std::sync::atomic::Ordering::SeqCst);
    EXTERNAL_SEEN_RESET.store(frame.reset, std::sync::atomic::Ordering::SeqCst);
    EXTERNAL_SEEN_MOTION.store(frame.motion.is_some(), std::sync::atomic::Ordering::SeqCst);
    EXTERNAL_LISTENER_CALLS.fetch_add(1, std::sync::atomic::Ordering::SeqCst);
    if EXTERNAL_SHOULD_HANDLE.load(std::sync::atomic::Ordering::SeqCst) {
        frame.mark_handled();
        frame.skip_sharpen();
    }
}

/// The external upscaler's output, as `prepare` allocates it while a hook is installed.
fn add_external_output(device: &wgpu::Device, post: &mut Post) {
    let external = {
        let target = post.target.as_ref().unwrap();
        let taa = target.taa.as_ref().unwrap();
        let texture = device.create_texture(&wgpu::TextureDescriptor {
            label: None,
            size: wgpu::Extent3d {
                width: taa.size[0],
                height: taa.size[1],
                depth_or_array_layers: 1,
            },
            mip_level_count: 1,
            sample_count: 1,
            dimension: wgpu::TextureDimension::D2,
            format: HISTORY_FORMAT,
            usage: wgpu::TextureUsages::RENDER_ATTACHMENT
                | wgpu::TextureUsages::TEXTURE_BINDING
                | wgpu::TextureUsages::STORAGE_BINDING
                | wgpu::TextureUsages::COPY_SRC
                | wgpu::TextureUsages::COPY_DST,
            view_formats: &[],
            texture_binding_view_dimension: None,
        });
        let view = texture.create_view(&Default::default());
        let show = post.bind(device, &view);
        ExternalOutput {
            texture,
            view,
            show,
        }
    };
    post.target.as_mut().unwrap().taa.as_mut().unwrap().external = Some(external);
}

#[test]
fn unhooked_external_upscaler_allocates_nothing_and_handoff_resets_history() {
    let _gpu = crate::gfx::test_gpu::lock();
    let Some((device, queue)) = test_device() else {
        return;
    };
    let mut post = Post::new(&device, wgpu::TextureFormat::Rgba16Float);
    if !post.supports_taa() {
        return;
    }
    post.taa = true;
    post.upscale = 2.0;
    let window = [64, 36];
    post.jitter(window, true, false, Mat4::IDENTITY, DVec3::ZERO, None);
    let _ = post.prepare(&device, window, true, false);
    assert!(
        post.target
            .as_ref()
            .and_then(|t| t.taa.as_ref())
            .is_some_and(|h| h.external.is_none()),
        "no external output texture allocated when no upscaler mod is hooked"
    );

    // Exercise ExternalUpscaler via UpscalerBackend with a recording listener: the
    // dispatch must report the TAA target's true gamma encoding, and the listener's
    // handled/skip_sharpen choices must reach the caller.
    add_external_output(&device, &mut post);
    EXTERNAL_SEEN_LINEAR_LIGHT.store(true, std::sync::atomic::Ordering::SeqCst);
    EXTERNAL_SEEN_RESET.store(false, std::sync::atomic::Ordering::SeqCst);
    EXTERNAL_SHOULD_HANDLE.store(true, std::sync::atomic::Ordering::SeqCst);
    EXTERNAL_LISTENER_CALLS.store(0, std::sync::atomic::Ordering::SeqCst);

    // 1. First handled frame through `resolve_upscaler_with`: requests reset on handoff,
    //    reports 2.2-encoded target (`linear_light == false`), and returns external output.
    {
        let (taa_res, mut frame, taa) = post.taa_frame().expect("TAA frame after jitter+prepare");
        // The listener gets the per-pixel motion the frame carries, and none otherwise.
        let motion = device
            .create_texture(&wgpu::TextureDescriptor {
                label: None,
                size: wgpu::Extent3d::default(),
                mip_level_count: 1,
                sample_count: 1,
                dimension: wgpu::TextureDimension::D2,
                format: wgpu::TextureFormat::Rgba16Float,
                usage: wgpu::TextureUsages::TEXTURE_BINDING,
                view_formats: &[],
                texture_binding_view_dimension: None,
            })
            .create_view(&Default::default());
        frame.motion_field = Some(&motion);
        let target = post.target.as_ref().unwrap();
        let mut encoder = device.create_command_encoder(&Default::default());
        let mut uploads = crate::gfx::upload::Uploads::new(&device);
        let (shown, handled, skip_sharpen) = post.resolve_upscaler_with(
            &device,
            &queue,
            &mut uploads,
            &mut encoder,
            target,
            taa_res,
            frame,
            taa,
            None,
            Some(recording_upscale_listener),
        );
        let external_show = &taa.external.as_ref().unwrap().show;
        assert!(
            std::ptr::eq(shown, external_show),
            "external output is shown"
        );
        assert!(handled, "listener's mark_handled reached resolve_upscaler");
        assert!(
            skip_sharpen,
            "listener's skip_sharpen reached resolve_upscaler"
        );
        assert_eq!(
            EXTERNAL_LISTENER_CALLS.load(std::sync::atomic::Ordering::SeqCst),
            1
        );
        assert!(
            !EXTERNAL_SEEN_LINEAR_LIGHT.load(std::sync::atomic::Ordering::SeqCst),
            "dispatch reports the 2.2-encoded TAA target, not linear light"
        );
        assert!(
            EXTERNAL_SEEN_RESET.load(std::sync::atomic::Ordering::SeqCst),
            "first external handoff sets frame.reset = true"
        );
        assert!(
            EXTERNAL_SEEN_MOTION.load(std::sync::atomic::Ordering::SeqCst),
            "the frame's per-pixel motion reaches the listener"
        );
        assert!(post.external_was_active.get());
    }

    // 2. Second handled frame: external remains active, so reset is false.
    post.jitter(window, true, false, Mat4::IDENTITY, DVec3::ZERO, None);
    {
        let (taa_res, frame, taa) = post.taa_frame().expect("TAA frame");
        let target = post.target.as_ref().unwrap();
        let mut encoder = device.create_command_encoder(&Default::default());
        let mut uploads = crate::gfx::upload::Uploads::new(&device);
        let (_, handled, _) = post.resolve_upscaler_with(
            &device,
            &queue,
            &mut uploads,
            &mut encoder,
            target,
            taa_res,
            frame,
            taa,
            None,
            Some(recording_upscale_listener),
        );
        assert!(handled);
        assert!(!EXTERNAL_SEEN_RESET.load(std::sync::atomic::Ordering::SeqCst));
        assert!(!EXTERNAL_SEEN_MOTION.load(std::sync::atomic::Ordering::SeqCst));
    }

    // 3. Listener declines: falls back to TAA and clears `external_was_active`.
    EXTERNAL_SHOULD_HANDLE.store(false, std::sync::atomic::Ordering::SeqCst);
    post.jitter(window, true, false, Mat4::IDENTITY, DVec3::ZERO, None);
    {
        let (taa_res, frame, taa) = post.taa_frame().expect("TAA frame");
        let target = post.target.as_ref().unwrap();
        let mut encoder = device.create_command_encoder(&Default::default());
        let mut uploads = crate::gfx::upload::Uploads::new(&device);
        let (shown, handled, skip_sharpen) = post.resolve_upscaler_with(
            &device,
            &queue,
            &mut uploads,
            &mut encoder,
            target,
            taa_res,
            frame,
            taa,
            None,
            Some(recording_upscale_listener),
        );
        assert!(
            taa.show.iter().any(|s| std::ptr::eq(shown, s)),
            "declined frame falls back to TAA"
        );
        assert!(!handled);
        assert!(!skip_sharpen);
        assert!(!post.external_was_active.get());
    }

    // 4. Re-activate external, then send a world-warped frame: listener is skipped and TAA runs.
    EXTERNAL_SHOULD_HANDLE.store(true, std::sync::atomic::Ordering::SeqCst);
    post.external_was_active.set(true);
    post.jitter(
        window,
        true,
        false,
        Mat4::IDENTITY,
        DVec3::new(1000.0, 0.0, 0.0),
        None,
    );
    let calls_before_warp = EXTERNAL_LISTENER_CALLS.load(std::sync::atomic::Ordering::SeqCst);
    {
        let (taa_res, mut frame, taa) = post.taa_frame().expect("warped TAA frame");
        frame.motion.warp[0][0] = 1.0;
        assert!(frame.motion.is_warped());
        let target = post.target.as_ref().unwrap();
        let mut encoder = device.create_command_encoder(&Default::default());
        let mut uploads = crate::gfx::upload::Uploads::new(&device);
        let (shown, handled, skip_sharpen) = post.resolve_upscaler_with(
            &device,
            &queue,
            &mut uploads,
            &mut encoder,
            target,
            taa_res,
            frame,
            taa,
            None,
            Some(recording_upscale_listener),
        );
        assert!(
            taa.show.iter().any(|s| std::ptr::eq(shown, s)),
            "warped frame falls back to TAA"
        );
        assert!(!handled);
        assert!(!skip_sharpen);
        assert_eq!(
            EXTERNAL_LISTENER_CALLS.load(std::sync::atomic::Ordering::SeqCst),
            calls_before_warp,
            "listener is not invoked on warped frames"
        );
        assert!(!post.external_was_active.get());
    }

    post.external_was_active.set(true);
    post.forget_history();
    assert!(!post.external_was_active.get());
}

/// Mid and destination of the copy [`inserting_upscale_listener`] inserts.
static INSERTED: std::sync::OnceLock<(wgpu::Buffer, wgpu::Buffer)> = std::sync::OnceLock::new();

fn inserting_upscale_listener(frame: &mut crate::render_slots::upscale::NativeUpscale<'_>) {
    let (from, to) = INSERTED.get().expect("set by the test");
    let mut own = frame.device.create_command_encoder(&Default::default());
    own.copy_buffer_to_buffer(from, 0, to, 0, 4);
    frame.insert([own.finish()]);
    frame.mark_handled();
}

/// An `Rgba16Float` texture of greys.
fn picture(
    device: &wgpu::Device,
    queue: &wgpu::Queue,
    size: [u32; 2],
    texel: impl Fn(u32, u32) -> f32,
) -> wgpu::TextureView {
    let extent = wgpu::Extent3d {
        width: size[0],
        height: size[1],
        depth_or_array_layers: 1,
    };
    let texture = device.create_texture(&wgpu::TextureDescriptor {
        label: None,
        size: extent,
        mip_level_count: 1,
        sample_count: 1,
        dimension: wgpu::TextureDimension::D2,
        format: HISTORY_FORMAT,
        usage: wgpu::TextureUsages::TEXTURE_BINDING
            | wgpu::TextureUsages::RENDER_ATTACHMENT
            | wgpu::TextureUsages::COPY_SRC
            | wgpu::TextureUsages::COPY_DST,
        view_formats: &[],
        texture_binding_view_dimension: None,
    });
    let texels: Vec<u16> = (0..size[1])
        .flat_map(|y| (0..size[0]).map(move |x| (x, y)))
        .flat_map(|(x, y)| [texel(x, y), texel(x, y), texel(x, y), 1.0])
        .map(|v| half::f16::from_f32(v).to_bits())
        .collect();
    queue.write_texture(
        texture.as_image_copy(),
        bytemuck::cast_slice(&texels),
        wgpu::TexelCopyBufferLayout {
            offset: 0,
            bytes_per_row: Some(size[0] * 8),
            rows_per_image: None,
        },
        extent,
    );
    texture.create_view(&Default::default())
}

/// An `Rgba16Float` texture 32 texels wide (a row is 256 bytes).
fn pixels(device: &wgpu::Device, queue: &wgpu::Queue, texture: &wgpu::Texture) -> Vec<[f32; 4]> {
    let size = texture.size();
    assert_eq!(size.width, 32);
    let buffer = device.create_buffer(&wgpu::BufferDescriptor {
        label: None,
        size: u64::from(256 * size.height),
        usage: wgpu::BufferUsages::COPY_DST | wgpu::BufferUsages::MAP_READ,
        mapped_at_creation: false,
    });
    let mut encoder = device.create_command_encoder(&Default::default());
    encoder.copy_texture_to_buffer(
        texture.as_image_copy(),
        wgpu::TexelCopyBufferInfo {
            buffer: &buffer,
            layout: wgpu::TexelCopyBufferLayout {
                offset: 0,
                bytes_per_row: Some(256),
                rows_per_image: None,
            },
        },
        size,
    );
    queue.submit([encoder.finish()]);
    buffer
        .slice(..)
        .map_async(wgpu::MapMode::Read, |r| r.expect("map"));
    device
        .poll(wgpu::PollType::wait_indefinitely())
        .expect("poll");
    let bytes = buffer
        .slice(..)
        .get_mapped_range()
        .expect("mapped")
        .to_vec();
    bytemuck::pod_collect_to_vec::<u8, u16>(&bytes)
        .as_chunks::<4>()
        .0
        .iter()
        .map(|c| c.map(|v| half::f16::from_bits(v).to_f32()))
        .collect()
}

fn reds(device: &wgpu::Device, queue: &wgpu::Queue, texture: &wgpu::Texture) -> Vec<f32> {
    pixels(device, queue, texture)
        .into_iter()
        .map(|c| c[0])
        .collect()
}

/// Native TAA presents the resolved frame and retains the same HDR colour and alpha for
/// the next frame. Check both slots across a cut, including the fallback on older devices.
#[test]
fn native_taa_keeps_the_picture_it_displays() {
    let _gpu = crate::gfx::test_gpu::lock();
    let Some((device, queue)) = test_device() else {
        return;
    };
    let mut post = Post::new(&device, HISTORY_FORMAT);
    if !post.supports_taa() {
        return;
    }
    post.taa = true;
    post.upscale = 1.0;
    let size = [32, 16];
    let screen = picture(&device, &queue, size, |_, _| 0.0);
    let mut uploads = crate::gfx::upload::Uploads::new(&device);
    let bright = picture(&device, &queue, size, |_, _| 2.5);
    // History still fits the neighbourhood of the dark stripe. A copy would
    // show 0.5 immediately, whereas a resolve retains some of the old light.
    let stripe = picture(
        &device,
        &queue,
        size,
        |x, _| if x == 16 { 0.5 } else { 2.5 },
    );
    for (frame_no, source) in [&bright, &stripe, &stripe].into_iter().enumerate() {
        if frame_no == 2 {
            post.forget_history();
        }
        post.jitter(size, true, false, Mat4::IDENTITY, DVec3::ZERO, None);
        let (world, _) = post.prepare(&device, size, true, false).unwrap();
        let mut encoder = device.create_command_encoder(&Default::default());
        post.finish_with(&mut encoder, &world, &post.bind(&device, source), None);
        post.finish(&device, &queue, &mut uploads, &mut encoder, &screen, None);
        uploads.finish(&encoder);
        queue.submit([encoder.finish()]);
        let (_, frame, history) = post.taa_frame().unwrap();
        let saved = &history.history[(frame.index % 2) as usize];
        let shown = pixels(&device, &queue, screen.texture());
        let centre = shown[8 * 32 + 16];
        match frame_no {
            0 => assert_eq!(centre, [2.5, 2.5, 2.5, 1.0]),
            1 => assert!((2.2..2.49).contains(&centre[0]), "{centre:?}"),
            _ => assert_eq!(centre, [0.5, 0.5, 0.5, 1.0]),
        }
        assert_eq!(pixels(&device, &queue, saved.texture()), shown);
    }
}

/// Under `[frame] antialiasing = "engine"` TAA, and a hooked upscaler, read the pack's
/// linear picture; once the pack is gone (`forget_history`) TAA reads the world again.
#[test]
fn a_chain_s_picture_is_resolved_as_linear_light_until_the_pack_goes() {
    let _gpu = crate::gfx::test_gpu::lock();
    let Some((device, queue)) = test_device() else {
        return;
    };
    let mut post = Post::new(&device, wgpu::TextureFormat::Rgba16Float);
    if !post.supports_taa() {
        return;
    }
    post.taa = true;
    post.upscale = 2.0;
    let window = [32, 16];
    let onto = picture(&device, &queue, window, |_, _| 0.0);
    // A dark wall with one lamp's texel, a thousand times brighter, that some frames miss.
    let lamp = picture(&device, &queue, [16, 8], |x, y| {
        if (x, y) == (8, 4) { 1000.0 } else { 0.25 }
    });
    let wall = picture(&device, &queue, [16, 8], |_, _| 0.25);
    let frame = |post: &mut Post, source: &wgpu::TextureView, hook| {
        post.jitter(window, true, false, Mat4::IDENTITY, DVec3::ZERO, None);
        let _ = post.prepare(&device, window, true, false);
        assert_eq!(post.taa_output(), Some(window));
        post.set_taa_source(&device, source);
        assert!(post.taa_frame().unwrap().1.linear);
        let mut encoder = device.create_command_encoder(&Default::default());
        let mut uploads = crate::gfx::upload::Uploads::new(&device);
        let gpu = (&device, &queue);
        let texture = onto.texture();
        assert!(post.resolve_taa_onto_with(gpu, &mut uploads, &mut encoder, texture, None, hook));
        uploads.finish(&encoder);
        queue.submit([encoder.finish()]);
        reds(&device, &queue, texture)
    };
    for i in 0..8 {
        let shown = frame(&mut post, &wall, None);
        assert!(
            shown.iter().all(|r| (r - 0.25).abs() < 0.001),
            "a flat picture stays itself, frame {i}"
        );
    }
    // The lamp comes in by its share of a tone-mapped blend, not of its light: the plain
    // blend's share of 1000 is tens at once.
    let shown = frame(&mut post, &lamp, None);
    let peak = shown.iter().copied().fold(0.0, f32::max);
    assert!((0.25..5.0).contains(&peak), "one bright frame: {peak}");
    assert!(shown.iter().all(|r| r.is_finite()));

    // Light past a half float's range doesn't stay in the history.
    let blown = picture(&device, &queue, [16, 8], |x, _| {
        if x == 8 { f32::INFINITY } else { 0.25 }
    });
    assert!(frame(&mut post, &blown, None).iter().all(|r| r.is_finite()));
    assert!(frame(&mut post, &wall, None).iter().all(|r| r.is_finite()));

    add_external_output(&device, &mut post);
    EXTERNAL_SEEN_LINEAR_LIGHT.store(false, std::sync::atomic::Ordering::SeqCst);
    EXTERNAL_SHOULD_HANDLE.store(true, std::sync::atomic::Ordering::SeqCst);
    let shown = frame(&mut post, &lamp, Some(recording_upscale_listener));
    assert!(EXTERNAL_SEEN_LINEAR_LIGHT.load(std::sync::atomic::Ordering::SeqCst));
    assert!(
        shown.iter().all(|r| *r == 0.0),
        "the hook's own (here blank) output is the picture"
    );

    post.forget_history();
    post.jitter(window, true, false, Mat4::IDENTITY, DVec3::ZERO, None);
    assert!(!post.taa_frame().unwrap().1.linear, "the world again");
}

/// A moving HDR picture under `[frame] antialiasing = "engine"`: the camera pans past a lamp
/// and a patch a post pass left negative or NaN. From the reset frame on the patch is
/// black, the lamp bright, and neither leaves a trail.
#[test]
fn a_chain_s_moving_hdr_picture_leaves_no_trail_and_nothing_out_of_range() {
    let _gpu = crate::gfx::test_gpu::lock();
    let Some((device, queue)) = test_device() else {
        return;
    };
    let mut post = Post::new(&device, wgpu::TextureFormat::Rgba16Float);
    if !post.supports_taa() {
        return;
    }
    post.taa = true;
    post.upscale = 2.0;
    let window = [32, 16];
    let onto = picture(&device, &queue, window, |_, _| 0.0);
    const PATCH: std::ops::Range<u32> = 7..12;
    const LAMP: u32 = 17;
    for pan in 0..7 {
        // One rendered pixel to the right a frame.
        let source = picture(&device, &queue, [16, 8], |x, y| match x + pan {
            at if PATCH.contains(&at) => [-1.0, -2.0, -1000.0, f32::NAN][(y % 4) as usize],
            LAMP => 1000.0,
            _ => 0.25,
        });
        let view = Mat4::from_translation(glam::Vec3::X * (pan as f32 * -2.0 / 16.0));
        post.jitter(window, true, false, view, DVec3::ZERO, None);
        let _ = post.prepare(&device, window, true, false);
        post.set_taa_source(&device, &source);
        let mut encoder = device.create_command_encoder(&Default::default());
        let mut uploads = crate::gfx::upload::Uploads::new(&device);
        let gpu = (&device, &queue);
        assert!(post.resolve_taa_onto_with(
            gpu,
            &mut uploads,
            &mut encoder,
            onto.texture(),
            None,
            None
        ));
        uploads.finish(&encoder);
        queue.submit([encoder.finish()]);
        let shown = reds(&device, &queue, onto.texture());
        // Half floats, and the tone curve's way there and back, round.
        assert!(
            shown.iter().all(|r| (0.0..=1010.0).contains(r)),
            "frame {pan}: {shown:?}"
        );
        for (i, r) in shown.iter().enumerate() {
            // Where the pixel is in the world. A pixel reads the 3x3 round a sample at most
            // one rendered pixel off, so past 2.5 from an edge only its own side shows.
            let at = (i as u32 % 32) as f32 * 0.5 + 0.25 + pan as f32;
            let (start, end) = (PATCH.start as f32, PATCH.end as f32);
            let lamp = (at - (LAMP as f32 + 0.5)).abs();
            let wall = at < start - 2.5 || at > end + 2.5;
            if at > start + 2.2 && at < end - 2.2 {
                assert_eq!(*r, 0.0, "frame {pan}, the patch at {at}");
            } else if wall && lamp > 3.0 {
                assert!((r - 0.25).abs() < 0.001, "frame {pan}, {r} at {at}");
            }
        }
        // On screen from the third frame on.
        let peak = shown.iter().copied().fold(0.0, f32::max);
        assert!(pan < 3 || peak > 1.0, "frame {pan}: the lamp shows {peak}");
    }
}

#[test]
fn a_hooks_own_command_buffers_run_between_the_frame_s_before_and_after() {
    use wgpu::BufferUsages as Usage;
    let _gpu = crate::gfx::test_gpu::lock();
    let Some((device, queue)) = test_device() else {
        return;
    };
    let mut post = Post::new(&device, wgpu::TextureFormat::Rgba16Float);
    if !post.supports_taa() {
        return;
    }
    let buffer = |usage| {
        device.create_buffer(&wgpu::BufferDescriptor {
            label: None,
            size: 4,
            usage,
            mapped_at_creation: false,
        })
    };
    let copied = Usage::COPY_SRC | Usage::COPY_DST;
    let (source, mid, inserted) = (buffer(copied), buffer(copied), buffer(copied));
    let end = buffer(Usage::MAP_READ | Usage::COPY_DST);
    queue.write_buffer(&source, 0, &[1, 2, 3, 4]);
    INSERTED
        .set((mid.clone(), inserted.clone()))
        .expect("set once");

    let window = [64, 36];
    post.taa = true;
    post.upscale = 2.0;
    post.jitter(window, true, false, Mat4::IDENTITY, DVec3::ZERO, None);
    let _ = post.prepare(&device, window, true, false);
    add_external_output(&device, &mut post);
    post.jitter(window, true, false, Mat4::IDENTITY, DVec3::ZERO, None);
    let mut encoder = device.create_command_encoder(&Default::default());
    // Before the hook: in the frame's own commands.
    encoder.copy_buffer_to_buffer(&source, 0, &mid, 0, 4);
    {
        let (taa_res, frame, taa) = post.taa_frame().expect("TAA frame");
        let target = post.target.as_ref().unwrap();
        let mut uploads = crate::gfx::upload::Uploads::new(&device);
        let (_, handled, _) = post.resolve_upscaler_with(
            &device,
            &queue,
            &mut uploads,
            &mut encoder,
            target,
            taa_res,
            frame,
            taa,
            None,
            Some(inserting_upscale_listener),
        );
        assert!(handled);
        uploads.finish(&encoder);
    }
    // After it: in the encoder the hook left.
    encoder.copy_buffer_to_buffer(&inserted, 0, &end, 0, 4);
    let mut commands = post.take_head();
    assert_eq!(commands.len(), 2, "the frame so far, then the hook's");
    commands.push(encoder.finish());
    queue.submit(commands);
    end.map_async(wgpu::MapMode::Read, .., |mapped| mapped.expect("mapped"));
    device
        .poll(wgpu::PollType::wait_indefinitely())
        .expect("polled");
    assert_eq!(*end.get_mapped_range(..).unwrap(), [1, 2, 3, 4]);
    // A frame given up runs none of them.
    let left = device.create_command_encoder(&Default::default()).finish();
    post.head.lock().unwrap().push(left);
    post.drop_motion();
    assert!(post.take_head().is_empty());
}
