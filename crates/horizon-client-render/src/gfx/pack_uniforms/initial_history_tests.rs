use super::*;
use crate::hud::HudBatch;
fn float(u: &FrameUniforms, name: &str) -> [f32; 16] {
    match u.values[index(name).unwrap()] {
        Value::F(v) => v,
        _ => panic!("float uniform expected"),
    }
}
fn int3(u: &FrameUniforms, name: &str) -> [i32; 3] {
    match u.values[index(name).unwrap()] {
        Value::I(v) => v,
        _ => panic!("integer uniform expected"),
    }
}
/// The bits of a matrix uniform.
fn bits(u: &FrameUniforms, name: &str) -> [u32; 16] {
    float(u, name).map(f32::to_bits)
}
fn sky_uniforms(f: &mut Frame<'_>, tilt: f32, sun: u32, moon: u32) -> FrameUniforms {
    f.sky.sun_angle = f32::from_bits(sun);
    f.sky.moon_angle = f32::from_bits(moon);
    let mut u = FrameUniforms {
        shadow: Shadow {
            sun_path_rotation: tilt,
            ..Shadow::default()
        },
        ..FrameUniforms::default()
    };
    u.update(f, &PackInputs::default(), [1280, 720]);
    u
}

include!("projection_tests.rs");

#[test]
fn first_history_is_current_then_tracks_the_actual_previous_frame() {
    let hud = HudBatch::scratch([800, 450]);
    let mut f = frame(&hud);
    let mut u = FrameUniforms::default();
    f.camera = DVec3::new(1024.25, -3.5, 11.75);
    f.yaw = 21.0;
    f.pitch = -16.0;
    u.update(&f, &PackInputs::default(), [800, 450]);
    assert_eq!(
        float(&u, "previousCameraPosition"),
        float(&u, "cameraPosition")
    );
    for (prior, current) in [
        ("gbufferPreviousProjection", "gbufferProjection"),
        ("gbufferPreviousModelView", "gbufferModelView"),
    ] {
        assert_eq!(float(&u, prior), float(&u, current));
        assert!(float(&u, prior).iter().any(|v| *v != 0.0));
    }
    let camera = float(&u, "cameraPosition");
    let view = float(&u, "gbufferModelView");
    let projection = float(&u, "gbufferProjection");
    // Stay below the teleport threshold so the origin stays fixed.
    f.camera = DVec3::new(100.0, 20.0, 40.0);
    f.yaw = 90.0;
    f.pitch = 50.0;
    f.fov_degrees = 100.0;
    u.update(&f, &PackInputs::default(), [1000, 500]);
    assert_eq!(float(&u, "previousCameraPosition"), camera);
    assert_eq!(float(&u, "gbufferPreviousModelView"), view);
    assert_eq!(float(&u, "gbufferPreviousProjection"), projection);
    assert_ne!(
        float(&u, "previousCameraPosition"),
        float(&u, "cameraPosition")
    );
}

/// Far from the origin `cameraPosition` and `previousCameraPosition` are wrapped by whole
/// blocks, so a small step still gives a precise float difference for temporal reprojection
/// while `cameraPositionInt`/`Fract` and `eyePosition` keep their meanings.
#[test]
fn camera_positions_wrap_by_whole_blocks_to_keep_the_previous_frame_delta_precise() {
    let hud = HudBatch::scratch([800, 450]);
    let mut f = frame(&hud);
    let mut u = FrameUniforms::default();
    f.camera = DVec3::new(100_000.25, 64.5, -250_000.125);
    f.eye = f.camera - DVec3::new(0.5, 0.0, 0.0);
    u.update(&f, &PackInputs::default(), [800, 450]);
    let camera = float(&u, "cameraPosition");
    assert_eq!(camera[..3], [10_000.25, 64.5, -10_000.125]);
    assert_eq!(int3(&u, "cameraPositionInt")[..3], [100_000, 64, -250_001]);
    assert_eq!(
        int3(&u, "previousCameraPositionInt")[..3],
        [100_000, 64, -250_001]
    );
    let eye = float(&u, "eyePosition");
    assert_eq!(eye[0], 9999.75);
    assert_eq!(float(&u, "relativeEyePosition")[0], 0.5);
    assert_eq!(float(&u, "eyeAltitude")[0], 64.5);

    let delta = DVec3::new(0.02, 0.0, -0.013);
    f.camera += delta;
    f.eye += delta;
    u.update(&f, &PackInputs::default(), [800, 450]);
    let camera = float(&u, "cameraPosition");
    let previous = float(&u, "previousCameraPosition");
    assert_eq!(previous[..3], [10_000.25, 64.5, -10_000.125]);
    for (axis, expected) in delta.to_array().into_iter().enumerate() {
        let actual = camera[axis] - previous[axis];
        assert!(
            (actual - expected as f32).abs() < 0.0005,
            "axis {axis}: {actual} != {expected}"
        );
    }
}

/// Crossing a wrap boundary shifts the current and previous camera uniforms together, so
/// the frame-to-frame difference stays the real movement rather than the wrap period.
#[test]
fn a_camera_wrap_keeps_the_previous_position_on_the_same_side_of_the_boundary() {
    let hud = HudBatch::scratch([800, 450]);
    let mut f = frame(&hud);
    let mut u = FrameUniforms::default();
    f.camera = DVec3::new(29_999.875, 1600.5, -1536.125);
    f.eye = f.camera;
    u.update(&f, &PackInputs::default(), [800, 450]);
    assert_eq!(
        float(&u, "cameraPosition")[..3],
        [29_999.875, 1600.5, -1536.125]
    );
    f.camera.x += 0.25;
    f.eye = f.camera - DVec3::new(0.5, 1.0, 0.0);
    u.update(&f, &PackInputs::default(), [800, 450]);
    assert_eq!(float(&u, "cameraPosition")[..3], [0.125, 1600.5, -1536.125]);
    assert_eq!(
        float(&u, "previousCameraPosition")[..3],
        [-0.125, 1600.5, -1536.125]
    );
    assert_eq!(float(&u, "eyePosition")[..3], [-0.375, 1599.5, -1536.125]);
    assert_eq!(float(&u, "eyeAltitude")[0], 1600.5);

    // Walking back across the same line must not move the origin again.
    f.camera.x -= 0.25;
    u.update(&f, &PackInputs::default(), [800, 450]);
    assert_eq!(float(&u, "cameraPosition")[0], -0.125);
}

#[test]
fn reverse_camera_crossing_preserves_history_at_a_far_negative_wrap() {
    let hud = HudBatch::scratch([800, 450]);
    let mut f = frame(&hud);
    let mut u = FrameUniforms::default();

    // Both world positions round to the same f32 at this distance.
    f.camera = DVec3::new(0.5, -2000.25, -3_029_999.937_5);
    u.update(&f, &PackInputs::default(), [800, 450]);
    assert_eq!(float(&u, "cameraPosition")[2], -30_000.0 + 0.0625);

    f.camera.z = -3_030_000.062_5;
    u.update(&f, &PackInputs::default(), [800, 450]);
    let camera = float(&u, "cameraPosition");
    let previous = float(&u, "previousCameraPosition");
    assert_eq!(camera[..3], [0.5, -2000.25, -0.0625]);
    assert_eq!(previous[..3], [0.5, -2000.25, 0.0625]);
    assert_eq!(camera[2] - previous[2], -0.125);
    assert_eq!(int3(&u, "cameraPositionInt")[2], -3_030_001);
    assert_eq!(int3(&u, "previousCameraPositionInt")[2], -3_030_000);
    assert_eq!(float(&u, "cameraPositionFract")[2], 0.9375);
    assert_eq!(float(&u, "previousCameraPositionFract")[2], 0.0625);
}

#[test]
fn only_per_axis_horizontal_teleports_over_a_thousand_blocks_snap_to_wrap_multiples() {
    let hud = HudBatch::scratch([800, 450]);
    let mut f = frame(&hud);
    let mut u = FrameUniforms::default();
    // Walk across +30,000 on X so X's origin sits at 30,000 while Z's stays at 0.
    f.camera = DVec3::new(29_999.75, 1600.0, -10.5);
    u.update(&f, &PackInputs::default(), [800, 450]);
    f.camera.x = 30_000.25;
    u.update(&f, &PackInputs::default(), [800, 450]);
    assert_eq!(float(&u, "cameraPosition")[..3], [0.25, 1600.0, -10.5]);

    // Exactly 1,000 on both horizontal axes (diagonal > 1,000) and a large vertical move:
    // neither axis exceeds 1,000, so both origins stay put.
    f.camera += DVec3::new(-1_000.0, -3600.0, -1_000.0);
    u.update(&f, &PackInputs::default(), [800, 450]);
    assert_eq!(
        float(&u, "cameraPosition")[..3],
        [-999.75, -2000.0, -1_010.5]
    );

    // Teleport > 1,000 on X only: X snaps back to a whole multiple of 30,000 (0), while Z
    // moves <= 1,000 and keeps its origin.
    f.camera += DVec3::new(-1_000.25, 0.0, -500.0);
    f.eye = f.camera + DVec3::new(0.5, 1.0, -0.5);
    u.update(&f, &PackInputs::default(), [800, 450]);
    assert_eq!(
        float(&u, "cameraPosition")[..3],
        [28_000.0, -2000.0, -1_510.5]
    );
    assert_eq!(
        float(&u, "previousCameraPosition")[..3],
        [29_000.25, -2000.0, -1_010.5]
    );
    assert_eq!(float(&u, "eyePosition")[..3], [28_000.5, -1999.0, -1_511.0]);

    // Teleport > 1,000 on both axes: each snaps to `v - v.rem_euclid(30_000)`, keeping
    // world-anchored pack patterns aligned to the 30,000-block grid.
    f.camera = DVec3::new(61_210.25, -2000.0, -2_610.75);
    f.eye = f.camera + DVec3::new(0.5, 1.0, -0.5);
    u.update(&f, &PackInputs::default(), [800, 450]);
    assert_eq!(
        float(&u, "cameraPosition")[..3],
        [1_210.25, -2000.0, 27_389.25]
    );
    assert_eq!(
        float(&u, "previousCameraPosition")[..3],
        [-32_000.0, -2000.0, 28_489.5]
    );
    assert_eq!(
        float(&u, "eyePosition")[..3],
        [1_210.75, -1999.0, 27_388.75]
    );
    assert_eq!(int3(&u, "cameraPositionInt"), [61_210, -2000, -2_611]);
    assert_eq!(
        int3(&u, "previousCameraPositionInt"),
        [28_000, -2000, -1_511]
    );

    f.camera.x += 0.125;
    u.update(&f, &PackInputs::default(), [800, 450]);
    assert_eq!(float(&u, "cameraPosition")[0], 1_210.375);
    assert_eq!(float(&u, "previousCameraPosition")[0], 1_210.25);

    u.reset_history();
    f.camera = DVec3::new(10.25, 64.0, -10.5);
    u.update(&f, &PackInputs::default(), [800, 450]);
    assert_eq!(float(&u, "cameraPosition")[..3], [10.25, 64.0, -10.5]);
    assert_eq!(
        float(&u, "previousCameraPosition"),
        float(&u, "cameraPosition")
    );
}

/// Iris 1.11.7 (probe pack, a world saved at game time 5073 and loaded about ten seconds
/// before): `cloudTime` read 157.98, 160.56 and 163.11, four seconds apart. That is the
/// clouds' drift at 0.03 blocks a tick, 5266 ticks in.
#[test]
fn cloud_time_is_how_far_the_clouds_drifted() {
    let hud = HudBatch::scratch([800, 450]);
    let f = frame(&hud);
    let mut u = FrameUniforms::default();
    let drift = crate::clouds::drift(5266, 0.0, 256);
    let input = PackInputs {
        cloud_time: drift as f32 * 0.030_000_001,
        ..Default::default()
    };
    u.update(&f, &input, [800, 450]);
    assert!((float(&u, "cloudTime")[0] - 157.98).abs() < 1e-3);
    // A trip across the 256-cell texture takes 256 * 400 ticks, then starts again.
    assert_eq!(crate::clouds::drift(256 * 400 + 3, 0.25, 256), 3.25);
}

/// `bossBattle` (spec 5.2) reaches the pack as the `int` the game classified, and a
/// custom uniform reading it resolves instead of reading 0 as an unknown name.
#[test]
fn boss_battle_is_the_games_int_and_resolves_in_custom_uniforms() {
    let hud = HudBatch::scratch([800, 450]);
    let f = frame(&hud);
    let mut u = FrameUniforms::default();
    let input = PackInputs {
        boss_battle: 3,
        ..Default::default()
    };
    u.update(&f, &input, [800, 450]);
    assert_eq!(int(&u, index("bossBattle").unwrap()), 3);
    assert!(Value::i(&[3]).read_as("bossBattle", "int"));
    assert!(!Value::i(&[3]).read_as("bossBattle", "float"));
    assert_eq!(zero("bossBattle").map(|v| v.n), Some(1));
    let properties = horizon_shaders::Properties::parse(
        "uniform.int.battle = bossBattle\n",
        &horizon_shaders::Macros::standard(),
    );
    let mut custom = horizon_shaders::Custom::parse(&properties);
    u.eval_custom(&mut custom);
    assert!(custom.notes.is_empty(), "{:?}", custom.notes);
    match u.values[NAMES.len()] {
        Value::F(v) => assert_eq!(v[0], 3.0, "the custom uniform after the frame's"),
        other => panic!("the custom uniform reads {other:?}"),
    }
}

/// `lightningBoltPosition` (spec 5.2): the last bolt drawn, camera-relative in double
/// precision with `w` 1, and all zero when none was drawn.
#[test]
fn lightning_bolt_position_is_the_last_drawn_bolt_relative_to_the_camera() {
    let camera = DVec3::new(1000.5, 64.5, -2000.25);
    let bolt = |at: [f64; 3]| super::super::lightning::Bolt { at, seed: 0 };
    assert_eq!(lightning_bolt_position(camera, &[]), [0.0; 4]);
    assert_eq!(
        lightning_bolt_position(camera, &[bolt([1002.5, 66.5, -1994.25])]),
        [2.0, 2.0, 6.0, 1.0]
    );
    // Several drawn: the last drawn wins, as the renderer draws them in order.
    assert_eq!(
        lightning_bolt_position(
            camera,
            &[
                bolt([0.0, 0.0, 0.0]),
                bolt([999.5, 63.5, -2001.25]),
                bolt([1002.5, 66.5, -1994.25]),
            ],
        ),
        [2.0, 2.0, 6.0, 1.0]
    );
}

/// `lightningBoltPosition` reaches the pack as the `vec4` the game computed, and a custom
/// uniform reading it resolves instead of reading 0 as an unknown name.
#[test]
fn lightning_bolt_position_is_the_games_vec4_and_resolves_in_custom_uniforms() {
    let hud = HudBatch::scratch([800, 450]);
    let f = frame(&hud);
    let mut u = FrameUniforms::default();
    let input = PackInputs {
        lightning_bolt_position: [2.0, -3.0, 6.0, 1.0],
        ..Default::default()
    };
    u.update(&f, &input, [800, 450]);
    assert_eq!(
        float(&u, "lightningBoltPosition")[..4],
        [2.0, -3.0, 6.0, 1.0]
    );
    assert!(Value::f(&[2.0, -3.0, 6.0, 1.0]).read_as("lightningBoltPosition", "vec4"));
    assert!(!Value::f(&[2.0, -3.0, 6.0, 1.0]).read_as("lightningBoltPosition", "vec3"));
    assert!(!Value::f(&[2.0, -3.0, 6.0, 1.0]).read_as("lightningBoltPosition", "float"));
    assert_eq!(zero("lightningBoltPosition").map(|v| v.n), Some(4));
    let properties = horizon_shaders::Properties::parse(
        "uniform.vec4.p = lightningBoltPosition\nuniform.float.w = lightningBoltPosition.w\n",
        &horizon_shaders::Macros::standard(),
    );
    let mut custom = horizon_shaders::Custom::parse(&properties);
    u.eval_custom(&mut custom);
    assert!(custom.notes.is_empty(), "{:?}", custom.notes);
    match u.values[NAMES.len()] {
        Value::F(v) => assert_eq!(&v[..4], &[2.0, -3.0, 6.0, 1.0]),
        other => panic!("the custom vec4 reads {other:?}"),
    }
    match u.values[NAMES.len() + 1] {
        Value::F(v) => assert_eq!(v[0], 1.0, "the custom uniform after the vec4's"),
        other => panic!("the custom uniform reads {other:?}"),
    }
    // No bolt drawn (the default): all zero, `w` included.
    u.update(&f, &PackInputs::default(), [800, 450]);
    assert_eq!(float(&u, "lightningBoltPosition")[..4], [0.0; 4]);
}

#[test]
fn the_dynamic_lights_reach_the_pack_nearest_first() {
    let hud = HudBatch::new(
        [800, 450],
        crate::hud::GuiScale {
            requested: 0,
            unicode: false,
        },
    );
    let mut f = frame(&hud);
    let lights = [[1.0, 2.0, 3.0, 14.0], [-4.0, 0.5, 6.0, 7.0]];
    f.dynamic_lights = &lights;
    let mut u = FrameUniforms::default();
    u.update(&f, &PackInputs::default(), [800, 450]);
    let count = index("horizonDynamicLightCount").unwrap();
    assert_eq!(int(&u, count), 2);
    assert_eq!(float(&u, "horizonDynamicLight0")[..4], lights[0]);
    assert_eq!(float(&u, "horizonDynamicLight1")[..4], lights[1]);
    // Past the count, and the last of the sixteen: zeros.
    assert_eq!(float(&u, "horizonDynamicLight2")[..4], [0.0; 4]);
    assert_eq!(float(&u, "horizonDynamicLight15")[..4], [0.0; 4]);
    assert_eq!(index("horizonDynamicLight16"), None);
    // Off (no lights): none.
    f.dynamic_lights = &[];
    u.update(&f, &PackInputs::default(), [800, 450]);
    assert_eq!(int(&u, count), 0);
    assert_eq!(float(&u, "horizonDynamicLight0")[..4], [0.0; 4]);
}

#[test]
fn a_boats_water_patch_becomes_its_box() {
    let vertex = |pos: [f32; 3], layer: u32| super::super::Vertex {
        pos,
        layer,
        ..bytemuck::Zeroable::zeroed()
    };
    // A patch 1.75 by 1 block, 0.2 thick, turned 30 degrees, at the hull's water line;
    // a hull quad on each side of it.
    let (c, s) = (30f32.to_radians().cos(), 30f32.to_radians().sin());
    let at = |x: f32, y: f32, z: f32| [2.0 + x * c - z * s, y, 3.0 + x * s + z * c];
    let mask = super::super::WATER_MASK_OVERLAY;
    let mut quads = vec![vertex([0.0; 3], 0); 4];
    for y in [-1.2, -1.0] {
        quads.extend(
            [(0.0, 0.0), (1.75, 0.0), (1.75, 1.0), (0.0, 1.0)]
                .map(|(x, z)| vertex(at(x, y, z), mask)),
        );
    }
    quads.extend(vec![vertex([5.0; 3], 0); 4]);
    let boxes = water_patches(&quads);
    assert_eq!(boxes.len(), 1);
    let [[x, z, low, high], [ax, az, bx, bz]] = boxes[0];
    let close = |a: f32, b: f32| (a - b).abs() < 1e-4;
    assert!(close(x, 2.0) && close(z, 3.0) && close(low, -1.2) && close(high, -1.0));
    // The edges: the 1-block one first (nearer), then the 1.75-block one.
    assert!(close(ax, -s) && close(az, c), "{boxes:?}");
    assert!(close(bx, 1.75 * c) && close(bz, 1.75 * s), "{boxes:?}");
    assert!(water_patches(&quads[..4]).is_empty());
}

#[test]
fn environmental_smoothing_starts_at_the_first_inputs_without_resetting_each_frame() {
    let hud = HudBatch::scratch([800, 450]);
    let f = frame(&hud);
    let mut u = FrameUniforms::default();
    let mut input = PackInputs {
        rain: 0.75,
        eye_light: [3, 14],
        ..Default::default()
    };
    u.update(&f, &input, [800, 450]);
    assert_eq!(float(&u, "wetness")[0], 0.75);
    match u.values[index("eyeBrightnessSmooth").unwrap()] {
        Value::I(v) => assert_eq!(&v[..2], &[48, 224]),
        _ => panic!("integer uniform expected"),
    }
    input.rain = 0.0;
    input.eye_light = [0, 0];
    u.update(&f, &input, [800, 450]);
    assert!(float(&u, "wetness")[0] > 0.0);
    assert!(u.eye_smooth.iter().all(|v| *v > 0.0));
}
/// Actual provider bytes through translated GLSL and a GPU pixel, with a nonidentity
/// model-view/projection and a distant camera. Geometry is already camera-relative.
#[test]
#[ignore = "requires a host GPU; run with --ignored --nocapture"]
fn core_matrix_inputs_render_provider_values() {
    let _gpu = crate::gfx::test_gpu::lock();
    let Some(adapter) = crate::gfx::test_gpu::adapter() else {
        return;
    };
    eprintln!("Core matrix GPU: {:?}", adapter.get_info());
    let Some((device, queue)) = crate::gfx::test_gpu::request_device(&adapter, &Default::default())
    else {
        return;
    };
    let hud = HudBatch::scratch([800, 400]);
    let mut f = frame(&hud);
    f.camera = DVec3::new(1024.25, 100.5, -2048.75);
    f.yaw = 180.0;
    f.pitch = 0.0;
    f.fov_degrees = 90.0;
    f.bob = Mat4::from_translation(Vec3::new(0.5, -0.25, 0.0));
    let mut values = FrameUniforms::default();
    values.update(&f, &PackInputs::default(), [800, 400]);
    for (declaration, setup, projection, view, expected) in [
        (
            "",
            "",
            "projectionMatrix",
            "modelViewMatrix",
            [64u8, 64, 128, 255],
        ),
        (
            "uniform mat4 projectionMatrix, modelViewMatrix;",
            "",
            "projectionMatrix",
            "modelViewMatrix",
            [64, 64, 128, 255],
        ),
        (
            "",
            "",
            "gl_ProjectionMatrix",
            "gl_ModelViewMatrix",
            [64, 64, 128, 255],
        ),
        (
            "",
            "mat4 projectionMatrix = mat4(2.0); mat4 modelViewMatrix = mat4(3.0);",
            "projectionMatrix",
            "modelViewMatrix",
            [128, 191, 255, 255],
        ),
        (
            "mat4 projectionMatrix = mat4(2.0), modelViewMatrix = mat4(3.0);",
            "",
            "projectionMatrix",
            "modelViewMatrix",
            [128, 191, 255, 255],
        ),
    ] {
        let vertex = format!(
            "#version 330 compatibility\n{declaration}\nout vec3 result;\n\
                 void main() {{\n{setup}\n\
                 vec4 q = {projection} * {view} * vec4(0.5, 0.75, -2.0, 1.0);\n\
                 result = vec3(q.xy / q.w, q.w / 4.0);\n\
                 vec2 p = vec2((gl_VertexID << 1) & 2, gl_VertexID & 2);\n\
                 gl_Position = vec4(p * 2.0 - 1.0, 0.0, 1.0);\n}}"
        );
        let mapped = draw_line_program(&device, &queue, &values, &vertex);
        // Independent result: translated point (1, .5, -2), perspective (aspect 2,
        // vertical FOV 90): clip (.5, .5, z, 2), hence (.25, .25, .5, 1).
        for (actual, expected) in mapped[..4].iter().zip(expected) {
            assert!(
                actual.abs_diff(expected) <= 1,
                "{projection}: {:?}",
                &mapped[..4]
            );
        }
    }
}

/// `normalMatrix` in a core-profile gbuffers program is the view's rotation; in the
/// compatibility profile it stays zero (the issue's Iris 1.11.7 probes, #9136).
#[test]
#[ignore = "daily"]
fn core_normal_matrix_renders_the_view_rotation() {
    let _gpu = crate::gfx::test_gpu::lock();
    let Some(adapter) = crate::gfx::test_gpu::adapter() else {
        return;
    };
    eprintln!("Normal matrix GPU: {:?}", adapter.get_info());
    let Some((device, queue)) = crate::gfx::test_gpu::request_device(&adapter, &Default::default())
    else {
        return;
    };
    let hud = HudBatch::scratch([800, 400]);
    let mut f = frame(&hud);
    // Facing west (-X), level: view space looks down -Z with +X to the right (north).
    f.yaw = 90.0;
    f.pitch = 0.0;
    let mut values = FrameUniforms::default();
    values.update(&f, &PackInputs::default(), [800, 400]);
    for (profile, world, expected) in [
        // East (behind the camera) is view +Z.
        ("330 core", "vec3(1.0, 0.0, 0.0)", [128u8, 128, 255, 255]),
        // South (to the left) is view -X; up stays up.
        ("330 core", "vec3(0.0, 0.0, 1.0)", [0, 128, 128, 255]),
        ("330 core", "vec3(0.0, 1.0, 0.0)", [128, 255, 128, 255]),
        (
            "330 compatibility",
            "vec3(1.0, 0.0, 0.0)",
            [128, 128, 128, 255],
        ),
    ] {
        let vertex = format!(
            "#version {profile}\nuniform mat3 normalMatrix;\nout vec3 result;\n\
                 void main() {{\n\
                 result = normalMatrix * {world} * 0.5 + 0.5;\n\
                 vec2 p = vec2((gl_VertexID << 1) & 2, gl_VertexID & 2);\n\
                 gl_Position = vec4(p * 2.0 - 1.0, 0.0, 1.0);\n}}"
        );
        let pixel = draw_line_program(&device, &queue, &values, &vertex);
        eprintln!("{profile} {world}: {pixel:?}");
        for (actual, expected) in pixel.iter().zip(expected) {
            assert!(
                actual.abs_diff(expected) <= 1,
                "{profile} {world}: {pixel:?}"
            );
        }
    }
}

/// Draws one fragment through a translated `gbuffers_line` program with `vertex` and the
/// provider's `values`, and reads it back.
fn draw_line_program(
    device: &wgpu::Device,
    queue: &wgpu::Queue,
    values: &FrameUniforms,
    vertex: &str,
) -> [u8; 4] {
    use horizon_shaders::{GbuffersInputs, Macros, Pack, Target, preprocess, translate_gbuffers};
    use std::io::Write;
    use wgpu::util::DeviceExt;
    let mut zip = zip::ZipWriter::new(std::io::Cursor::new(Vec::new()));
    for (path, source) in [
        ("shaders/gbuffers_line.vsh", vertex),
        (
            "shaders/gbuffers_line.fsh",
            "#version 330\nin vec3 result; out vec4 color; void main() { color = vec4(result, 1.0); }",
        ),
    ] {
        zip.start_file(path, zip::write::SimpleFileOptions::default())
            .unwrap();
        zip.write_all(source.as_bytes()).unwrap();
    }
    let pack =
        Pack::from_zip_bytes("matrix-probe.zip", zip.finish().unwrap().into_inner()).unwrap();
    let macros = Macros::standard();
    let program = translate_gbuffers(
        &preprocess(&pack, "gbuffers_line.vsh", &macros),
        &preprocess(&pack, "gbuffers_line.fsh", &macros),
        Target::Buffers,
        &GbuffersInputs::default(),
    )
    .unwrap();
    let mut bytes = vec![0; program.interface.uniform_size as usize];
    for uniform in &program.interface.uniforms {
        if let Some(i) = index(&uniform.name) {
            values.values[i].write(&uniform.ty, &mut bytes, uniform.offset as usize);
        }
    }
    let uniform = device.create_buffer_init(&wgpu::util::BufferInitDescriptor {
        label: None,
        contents: &bytes,
        usage: wgpu::BufferUsages::UNIFORM,
    });
    let module = |module| {
        device.create_shader_module(wgpu::ShaderModuleDescriptor {
            label: None,
            source: wgpu::ShaderSource::Naga(std::borrow::Cow::Owned(module)),
        })
    };
    let vs = module(program.vertex);
    let fs = module(program.fragment);
    let pipeline = device.create_render_pipeline(&wgpu::RenderPipelineDescriptor {
        label: None,
        layout: None,
        vertex: wgpu::VertexState {
            module: &vs,
            entry_point: Some("main"),
            compilation_options: Default::default(),
            buffers: &[],
        },
        primitive: Default::default(),
        depth_stencil: None,
        multisample: Default::default(),
        fragment: Some(wgpu::FragmentState {
            module: &fs,
            entry_point: Some("main"),
            compilation_options: Default::default(),
            targets: &[Some(wgpu::ColorTargetState {
                format: wgpu::TextureFormat::Rgba8Unorm,
                blend: None,
                write_mask: wgpu::ColorWrites::ALL,
            })],
        }),
        multiview_mask: None,
        cache: None,
    });
    let group = device.create_bind_group(&wgpu::BindGroupDescriptor {
        label: None,
        layout: &pipeline.get_bind_group_layout(0),
        entries: &[wgpu::BindGroupEntry {
            binding: 0,
            resource: uniform.as_entire_binding(),
        }],
    });
    let texture = device.create_texture(&wgpu::TextureDescriptor {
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
        usage: wgpu::TextureUsages::RENDER_ATTACHMENT | wgpu::TextureUsages::COPY_SRC,
        view_formats: &[],
        texture_binding_view_dimension: None,
    });
    let view = texture.create_view(&Default::default());
    let read = device.create_buffer(&wgpu::BufferDescriptor {
        label: None,
        size: 256,
        usage: wgpu::BufferUsages::COPY_DST | wgpu::BufferUsages::MAP_READ,
        mapped_at_creation: false,
    });
    let mut encoder = device.create_command_encoder(&Default::default());
    {
        let mut pass = encoder.begin_render_pass(&wgpu::RenderPassDescriptor {
            color_attachments: &[Some(wgpu::RenderPassColorAttachment {
                view: &view,
                resolve_target: None,
                depth_slice: None,
                ops: wgpu::Operations {
                    load: wgpu::LoadOp::Clear(wgpu::Color::BLACK),
                    store: wgpu::StoreOp::Store,
                },
            })],
            ..Default::default()
        });
        pass.set_pipeline(&pipeline);
        pass.set_bind_group(0, &group, &[]);
        pass.draw(0..3, 0..1);
    }
    encoder.copy_texture_to_buffer(
        texture.as_image_copy(),
        wgpu::TexelCopyBufferInfo {
            buffer: &read,
            layout: wgpu::TexelCopyBufferLayout {
                offset: 0,
                bytes_per_row: Some(256),
                rows_per_image: None,
            },
        },
        texture.size(),
    );
    queue.submit([encoder.finish()]);
    read.slice(..)
        .map_async(wgpu::MapMode::Read, |result| result.unwrap());
    device.poll(wgpu::PollType::wait_indefinitely()).unwrap();
    let mapped = read.slice(..).get_mapped_range().unwrap();
    let pixel = mapped[..4].try_into().unwrap();
    drop(mapped);
    read.unmap();
    pixel
}

fn int(u: &FrameUniforms, at: usize) -> i32 {
    match u.values[at] {
        Value::I(v) => v[0],
        _ => panic!("integer uniform expected"),
    }
}

/// The upscaler's uniforms (#16757): a window 1280×720 at Performance upscaling (ratio 2)
/// leaves the world 640×360, and a pack that reads it is given that size to draw at
/// (`screenSize`, `fsrScreenSize`), with `fsrRenderScale` 1 — the world is already
/// scaled, so the pack's own FSR pass scales nothing.
#[test]
fn the_upscaler_s_uniforms_tell_the_pack_the_size_it_draws_at() {
    let hud = HudBatch::scratch([1280, 720]);
    let mut u = FrameUniforms::default();
    u.update(&frame(&hud), &PackInputs::default(), [640, 360]);
    assert_eq!(float(&u, "screenSize")[..2], [640.0, 360.0]);
    assert_eq!(float(&u, "fsrScreenSize")[..2], [640.0, 360.0]);
    assert_eq!(float(&u, "fsrRenderScale")[0], 1.0);
    // A custom uniform checks their shapes before the first frame, at their sizes (#9086).
    let shape = |name| zero(name).map(|v| v.n);
    assert_eq!(shape("screenSize"), Some(2));
    assert_eq!(shape("fsrScreenSize"), Some(2));
    assert_eq!(shape("fsrRenderScale"), Some(1));
}

/// Iris 1.11.7, read back exactly with a probe pack on a clear day (render distance 12,
/// cloud range 64): fogStart 0 and fogEnd 1024 (the environmental fog, not the render
/// distance's 172.8 to 192), fogDensity 0; composite and final programs read alphaTestRef
/// 0.1, blockEntityId -1, fogMode 0 and fogShape -1.
#[test]
fn fog_and_draw_uniforms_outside_a_draw_follow_iris() {
    let hud = HudBatch::scratch([800, 450]);
    let mut f = frame(&hud);
    f.fog = Some(crate::fog::FogData {
        color: [0.7, 0.8, 1.0, 1.0],
        environmental_start: 0.0,
        environmental_end: 1024.0,
        render_distance_start: 172.8,
        render_distance_end: 192.0,
        sky_end: 192.0,
        cloud_end: 1024.0,
    });
    let mut u = FrameUniforms::default();
    u.update(&f, &PackInputs::default(), [800, 450]);
    assert_eq!(float(&u, "fogStart")[0], 0.0);
    assert_eq!(float(&u, "fogEnd")[0], 1024.0);
    assert_eq!(float(&u, "fogDensity")[0], 0.0);
    assert_eq!(float(&u, "alphaTestRef")[0], 0.1);
    assert_eq!(int(&u, index("blockEntityId").unwrap()), -1);
    assert_eq!(int(&u, index("entityId").unwrap()), 0);
    assert_eq!(int(&u, index("fogMode").unwrap()), 0);
    assert_eq!(int(&u, index("fogShape").unwrap()), -1);
}

/// Iris 1.11.7, read back with a probe pack in gbuffers_terrain and in deferred, in a cave
/// (fog 0 to 1024) and in the Nether (fog 10 to 96): `gl_Fog` holds the fog's colour, start
/// and end, a scale of 1 / (end - start), and a density of 0, not 1.
#[test]
fn the_compatibility_gl_fog_has_no_density() {
    let hud = HudBatch::scratch([800, 450]);
    let mut f = frame(&hud);
    f.fog = Some(crate::fog::FogData {
        color: [0.09, 0.24, 0.23, 1.0],
        environmental_start: 10.0,
        environmental_end: 96.0,
        render_distance_start: 172.8,
        render_distance_end: 192.0,
        sky_end: 192.0,
        cloud_end: 1024.0,
    });
    let mut u = FrameUniforms::default();
    u.update(&f, &PackInputs::default(), [800, 450]);
    let [color, fog] = u.fog();
    assert_eq!(color.truncate(), Vec3::new(0.09, 0.24, 0.23));
    assert_eq!(fog, Vec4::new(0.0, 10.0, 96.0, 1.0 / 86.0));
}

/// Iris 1.11.7 (probe pack): gbuffers programs read fogMode GL_LINEAR (9729) and fogShape 1
/// (cylinder) where composite and final programs read 0 and -1.
#[test]
fn programs_that_draw_geometry_read_their_own_fog_and_centre_depth() {
    let hud = HudBatch::scratch([800, 450]);
    let mut u = FrameUniforms::default();
    u.update(&frame(&hud), &PackInputs::default(), [800, 450]);
    let at = |name, geometry| index_in(name, geometry).unwrap();
    assert_eq!(int(&u, at("fogMode", true)), 9729);
    assert_eq!(int(&u, at("fogShape", true)), 1);
    assert_eq!(int(&u, at("fogMode", false)), 0);
    assert_eq!(int(&u, at("fogShape", false)), -1);
    assert_eq!(at("fogStart", true), at("fogStart", false));
    // Iris 1.11.7 (probe pack): `centerDepthSmooth` reads 0 in gbuffers programs.
    let depth = |geometry| match u.values[at("centerDepthSmooth", geometry)] {
        Value::F(v) => v[0],
        _ => panic!("float uniform expected"),
    };
    assert_eq!(depth(true), 0.0);
    assert_eq!(depth(false), 1.0);
}

/// Iris 1.11.7, read frame by frame with a probe pack: eyeBrightnessSmooth falls by half
/// in 1 s and is rounded down; wetness takes 60 s to rise halfway and 20 s to fall; the
/// centre depth 0.1 s.
#[test]
fn smoothed_uniforms_take_iris_half_lives() {
    let hud = HudBatch::scratch([800, 450]);
    let f = frame(&hud);
    let mut u = FrameUniforms::default();
    // A scripted clock: the next frame comes exactly `seconds` after the last, however long
    // the test itself takes (a wall-clock gap of a millisecond moved centerDepthSmooth by
    // more than the tolerance on a busy CI runner).
    let mut counter = 1;
    let mut elapsed = 0.0;
    let mut after = |input: &mut PackInputs, seconds: f32| {
        counter += 1;
        elapsed += seconds;
        input.frame_timing = Some(FrameTiming {
            counter,
            elapsed,
            delta: seconds,
        });
    };
    let mut input = PackInputs {
        eye_light: [0, 15],
        frame_timing: Some(FrameTiming::nth(1, 0.0)),
        ..Default::default()
    };
    u.center_depth_raw = Some(1.0);
    u.update(&f, &input, [800, 450]);
    input.eye_light = [0, 0];
    u.center_depth_raw = Some(0.0);
    after(&mut input, 0.1);
    u.update(&f, &input, [800, 450]);
    assert!((float(&u, "centerDepthSmooth")[0] - 0.5).abs() < 1e-3);
    after(&mut input, 0.6);
    u.update(&f, &input, [800, 450]);
    // 240 falling toward 0 for 0.7 s: 147.8, read as 147.
    match u.values[index("eyeBrightnessSmooth").unwrap()] {
        Value::I(v) => assert_eq!(v[1], 147),
        _ => panic!("integer uniform expected"),
    }
    input.rain = 1.0;
    after(&mut input, 60.0);
    u.update(&f, &input, [800, 450]);
    assert!((float(&u, "wetness")[0] - 0.5).abs() < 1e-3);
    input.rain = 0.0;
    after(&mut input, 20.0);
    u.update(&f, &input, [800, 450]);
    assert!((float(&u, "wetness")[0] - 0.25).abs() < 1e-3);
}

/// A pack's `const float wetnessHalflife = 30.0;` (and its dryness) replace the defaults:
/// wetness reaches half the rain in 3 s instead of 60 s.
#[test]
fn a_pack_s_half_lives_replace_the_defaults() {
    let hud = HudBatch::new(
        [800, 450],
        crate::hud::GuiScale {
            requested: 0,
            unicode: false,
        },
    );
    let f = frame(&hud);
    let mut u = FrameUniforms {
        half_lives: [Some(30.0), Some(10.0), None, None],
        ..Default::default()
    };
    // A scripted clock, as in `smoothed_uniforms_take_iris_half_lives`: the wall clock's gap
    // between two updates is not exact on a busy runner.
    let mut input = PackInputs {
        frame_timing: Some(FrameTiming::nth(1, 0.0)),
        ..Default::default()
    };
    u.update(&f, &input, [800, 450]);
    input.rain = 1.0;
    input.frame_timing = Some(FrameTiming {
        counter: 2,
        elapsed: 3.0,
        delta: 3.0,
    });
    u.update(&f, &input, [800, 450]);
    assert!((float(&u, "wetness")[0] - 0.5).abs() < 1e-3);
    input.rain = 0.0;
    input.frame_timing = Some(FrameTiming {
        counter: 3,
        elapsed: 4.0,
        delta: 1.0,
    });
    u.update(&f, &input, [800, 450]);
    assert!((float(&u, "wetness")[0] - 0.25).abs() < 1e-3);
}

/// Under `HORIZON_STILL` the pack's clock is the world's ticks, whenever and however often
/// the frame is drawn, and smoothed values are at their targets.
#[test]
fn a_still_frame_takes_the_world_ticks_as_its_clock() {
    let hud = HudBatch::scratch([800, 450]);
    let f = frame(&hud);
    let mut u = FrameUniforms::default();
    let mut input = PackInputs {
        eye_light: [0, 15],
        still_ticks: Some(47_811),
        ..Default::default()
    };
    u.center_depth_raw = Some(1.0);
    u.update(&f, &input, [800, 450]);
    input.eye_light = [0, 0];
    input.rain = 1.0;
    u.center_depth_raw = Some(0.0);
    u.last = Some(std::time::Instant::now() - std::time::Duration::from_secs(3));
    u.update(&f, &input, [800, 450]);
    assert_eq!(
        float(&u, "frameTimeCounter")[0],
        (47_811.0f32 / 20.0) % 3600.0
    );
    assert_eq!(float(&u, "frameTime")[0], 0.05);
    match u.values[index("frameCounter").unwrap()] {
        Value::I(v) => assert_eq!(v[0], 47_811),
        _ => panic!("integer uniform expected"),
    }
    match u.values[index("eyeBrightnessSmooth").unwrap()] {
        Value::I(v) => assert_eq!(v[1], 0),
        _ => panic!("integer uniform expected"),
    }
    assert_eq!(float(&u, "wetness")[0], 1.0);
    assert_eq!(float(&u, "centerDepthSmooth")[0], 0.0);
}

/// A scripted clock's values reach the pack as they are, before STILL's ticks.
#[test]
fn a_scripted_clock_comes_before_the_still_ticks() {
    let hud = HudBatch::scratch([800, 450]);
    let f = frame(&hud);
    for still_ticks in [None, Some(47_811)] {
        let mut u = FrameUniforms::default();
        for (n, elapsed, delta) in [(1, 0.0, 0.0), (64, 3.15, 0.05)] {
            let input = PackInputs {
                day_time: 6_001,
                still_ticks,
                frame_timing: Some(FrameTiming {
                    counter: n,
                    elapsed,
                    delta,
                }),
                ..Default::default()
            };
            u.update(&f, &input, [800, 450]);
            match u.values[index("frameCounter").unwrap()] {
                Value::I(v) => assert_eq!(v[0], n as i32),
                _ => panic!("integer uniform expected"),
            }
            assert_eq!(float(&u, "frameTimeCounter")[0], elapsed);
            assert_eq!(float(&u, "frameTime")[0], delta);
            match u.values[index("worldTime").unwrap()] {
                Value::I(v) => assert_eq!(v[0], 6_001),
                _ => panic!("integer uniform expected"),
            }
        }
    }
}

/// Smoothed values move by a scripted clock's delta, also under STILL, which would
/// otherwise put them at their targets.
#[test]
fn a_scripted_clock_moves_smoothed_values_by_its_delta() {
    let hud = HudBatch::scratch([800, 450]);
    let f = frame(&hud);
    let mut u = FrameUniforms::default();
    let mut input = PackInputs {
        rain: 1.0,
        eye_light: [0, 15],
        still_ticks: Some(47_811),
        frame_timing: Some(FrameTiming::nth(1, 1000.0)),
        ..Default::default()
    };
    u.center_depth_raw = Some(1.0);
    u.update(&f, &input, [800, 450]);
    input.rain = 0.0;
    input.eye_light = [0, 0];
    u.center_depth_raw = Some(0.0);
    // A second each: eyeBrightnessSmooth halves (1 s half-life),
    // centerDepthSmooth halves ten times (0.1 s), wetness falls by 0.5^(1/20) (20 s).
    for (n, eye, depth, wetness) in [
        (2, 120, 1.0 / 1_024.0, 0.965_936_3),
        (3, 60, 1.0 / 1_048_576.0, 0.933_033),
    ] {
        input.frame_timing = Some(FrameTiming::nth(n, 1000.0));
        u.update(&f, &input, [800, 450]);
        match u.values[index("eyeBrightnessSmooth").unwrap()] {
            Value::I(v) => assert_eq!(v[1], eye),
            _ => panic!("integer uniform expected"),
        }
        assert_eq!(float(&u, "centerDepthSmooth")[0], depth);
        assert!((float(&u, "wetness")[0] - wetness).abs() < 1e-6);
    }
}

/// Custom uniforms start over on a scripted clock's frame 1 and carry their smoothing
/// and randoms through the frames after it, so a sequence drawn again repeats.
#[test]
fn custom_uniforms_start_over_on_a_scripted_frame_1() {
    let properties = horizon_shaders::Properties::parse(
        "uniform.float.s = smooth(rainStrength, 10.0)
             uniform.float.r = random()
",
        &horizon_shaders::Macros::standard(),
    );
    let mut custom = horizon_shaders::Custom::parse(&properties);
    let hud = HudBatch::scratch([800, 450]);
    let f = frame(&hud);
    let mut u = FrameUniforms::default();
    let mut run = |u: &mut FrameUniforms| -> Vec<[u32; 2]> {
        (1..=3)
            .map(|n| {
                let input = PackInputs {
                    rain: if n == 1 { 0.0 } else { 1.0 },
                    still_ticks: Some(47_811),
                    frame_timing: Some(FrameTiming::nth(n, 1000.0)),
                    ..Default::default()
                };
                u.update(&f, &input, [800, 450]);
                u.eval_custom(&mut custom);
                std::array::from_fn(|i| match u.values[NAMES.len() + i] {
                    Value::F(v) => v[0].to_bits(),
                    _ => panic!("float uniform expected"),
                })
            })
            .collect()
    };
    let first = run(&mut u);
    // The smoothed rain moves toward 1 over frames 2 and 3; the randoms differ
    // each frame.
    let s: Vec<f32> = first.iter().map(|v| f32::from_bits(v[0])).collect();
    assert!(
        s[0] == 0.0 && s[0] < s[1] && s[1] < s[2] && s[2] < 1.0,
        "{s:?}"
    );
    assert!(first[0][1] != first[1][1] && first[1][1] != first[2][1]);
    assert_eq!(run(&mut u), first);
}

#[test]
fn the_nth_scripted_frame_counts_from_1() {
    assert_eq!(
        FrameTiming::nth(1, 50.0),
        FrameTiming {
            counter: 1,
            elapsed: 0.0,
            delta: 0.0
        }
    );
    assert_eq!(
        FrameTiming::nth(2, 50.0),
        FrameTiming {
            counter: 2,
            elapsed: 0.05,
            delta: 0.05
        }
    );
    assert_eq!(FrameTiming::nth(64, 50.0).elapsed, 3.15);
    assert_eq!(FrameTiming::nth(10_000, 50.0).elapsed, 499.95);
    assert_eq!(FrameTiming::nth(3, 1.0).elapsed, 0.002);
    // 60 fps: frame 61 is one second in, not 61 × 16 ms or 61 × 17 ms.
    let sixty = FrameTiming::nth(61, 1000.0 / 60.0);
    assert_eq!((sixty.elapsed, sixty.delta), (1.0, 1.0 / 60.0));
}

/// A reset pack draws its next frame as its first: no previous camera, smoothed values
/// at their targets, the clock from 0; the atlas size it was given stays.
#[test]
fn a_reset_forgets_the_uniforms_history_and_keeps_the_pack_s_settings() {
    let hud = HudBatch::new(
        [16, 16],
        crate::hud::GuiScale {
            requested: 0,
            unicode: false,
        },
    );
    let mut f = frame(&hud);
    let mut uniforms = FrameUniforms {
        atlas: [256, 128],
        ..Default::default()
    };
    let mut inputs = PackInputs {
        rain: 1.0,
        eye_light: [15, 15],
        frame_timing: Some(FrameTiming {
            counter: 800,
            elapsed: 99.0,
            delta: 1.0,
        }),
        ..Default::default()
    };
    uniforms.center_depth_raw = Some(0.25);
    uniforms.update(&f, &inputs, [16, 16]);
    f.camera = glam::DVec3::new(7.0, 12.0, -30.0);
    f.yaw = 77.0;
    inputs.rain = 0.25;
    inputs.eye_light = [3, 8];
    inputs.frame_timing = None;
    uniforms.reset_history();
    uniforms.update(&f, &inputs, [16, 16]);
    let float = |name| match uniforms.values[index(name).unwrap()] {
        Value::F(v) => v,
        _ => panic!("float uniform expected"),
    };
    let int = |name| match uniforms.values[index(name).unwrap()] {
        Value::I(v) => v,
        _ => panic!("integer uniform expected"),
    };
    assert_eq!(int("frameCounter")[0], 0);
    assert_eq!(float("frameTime")[0], 0.0);
    assert_eq!(int("atlasSize")[..2], [256, 128]);
    assert_eq!(float("wetness")[0], 0.25);
    assert_eq!(int("eyeBrightnessSmooth")[..2], [48, 128]);
    assert_eq!(float("centerDepthSmooth")[0], 1.0);
    for (previous, current) in [
        ("previousCameraPosition", "cameraPosition"),
        ("gbufferPreviousModelView", "gbufferModelView"),
        ("gbufferPreviousProjection", "gbufferProjection"),
    ] {
        assert_eq!(
            float(previous).map(f32::to_bits),
            float(current).map(f32::to_bits)
        );
    }
}

/// `atlasSize` follows the atlas a draw binds: the shared HUD atlas for entity, hand and
/// sky-sprite draws, the block atlas for terrain.
#[test]
fn atlas_size_follows_the_bound_atlas() {
    let uniforms = FrameUniforms {
        atlas: [256, 128],
        ..FrameUniforms::default()
    };
    let size = |v: Value| match v {
        Value::I(i) => [i[0], i[1]],
        Value::F(_) => panic!("atlasSize is an ivec2"),
    };
    assert_eq!(size(uniforms.atlas_size(None)), [256, 128]);
    assert_eq!(
        size(uniforms.atlas_size(Some([4096, 12288]))),
        [4096, 12288]
    );
}

/// Iris 1.11.7 (probe pack): `ambientLight` is the dimension type's (0.1 in the Nether,
/// 0.25 in the End), and `playerMood` and `constantMood` both the cave mood.
#[test]
fn ambient_light_and_mood_come_from_the_inputs() {
    let hud = HudBatch::scratch([800, 450]);
    let mut u = FrameUniforms::default();
    let input = PackInputs {
        ambient_light: 0.25,
        mood: 0.0235,
        ..Default::default()
    };
    u.update(&frame(&hud), &input, [800, 450]);
    assert_eq!(float(&u, "ambientLight")[0], 0.25);
    assert_eq!(float(&u, "playerMood")[0], 0.0235);
    assert_eq!(float(&u, "constantMood")[0], 0.0235);
}

#[test]
fn world_look_gives_the_frames_sun_fog_and_water() {
    let hud = HudBatch::scratch([1280, 720]);
    let mut f = frame(&hud);
    f.sky.sun_angle = 0.0;
    f.sky.moon_angle = 180.0;
    f.underwater = true;
    f.water_fog = [0.1, 0.2, 0.6];
    let look = world_look(&f, None);
    // Noon: the sun straight up, the moon straight down, the sun lights the frame.
    assert!(
        look.sun_direction.abs_diff_eq(Vec3::Y, 1e-5),
        "{:?}",
        look.sun_direction
    );
    assert!(look.moon_direction.abs_diff_eq(-Vec3::Y, 1e-5));
    assert_eq!(look.light_direction, look.sun_direction);
    assert_eq!(look.sun_angle, 0.25);
    let (color, fog) = super::super::fog_uniform(&f);
    assert_eq!((look.fog_color, look.fog), (color, fog));
    assert!(look.underwater && !look.shader_pack);
    assert_eq!(look.water_fog_color, [0.1, 0.2, 0.6]);
    // A pack's sunPathRotation turns the noon sun toward -Z (north), and says a pack drew.
    let tilted = world_look(&f, Some((30.0, 180.0)));
    assert!(tilted.shader_pack);
    assert!(tilted.sun_direction.z < -0.4 && tilted.sun_direction.y > 0.8);
    assert!((tilted.sun_direction.length() - 1.0).abs() < 1e-5);
    // A native pack's own moon (`[sky] moon_period`): its direction, and by night its light.
    let orbit = world_look(&f, Some((0.0, 90.0)));
    assert!(
        orbit
            .moon_direction
            .abs_diff_eq(body(90.0, 0.0).normalize(), 1e-5)
    );
    assert_eq!(orbit.sun_direction, look.sun_direction);
    f.sky.sun_angle = 180.0;
    let night = world_look(&f, Some((0.0, 90.0)));
    assert_eq!(night.light_direction, night.moon_direction);
}

#[test]
fn a_native_light_moves_in_steps_only_with_the_shadow_cache() {
    let hud = HudBatch::scratch([1280, 720]);
    let mut f = frame(&hud);
    let shadow = Shadow::default();
    let at = |f: &mut Frame<'_>, sun: f32| {
        f.sky.sun_angle = sun;
        f.sky.moon_angle = sun + 180.0;
        native_light(f, &shadow, f.sky.moon_angle, true)
    };
    f.shadow_cache = true;
    // within one step the light holds still, so the kept shadow map stays valid
    assert_eq!(at(&mut f, 30.01), at(&mut f, 30.12));
    assert_ne!(at(&mut f, 30.01), at(&mut f, 30.2));
    // on a step it is the plain light
    assert!((at(&mut f, 30.25) - shadow_light(&f, &shadow)).length() < 1e-6);
    // a pack whose terrain is never kept gets the plain light
    assert!(
        (native_light(&f, &shadow, f.sky.moon_angle, false) - shadow_light(&f, &shadow)).length()
            < 1e-6
    );
    f.shadow_cache = false;
    assert_ne!(at(&mut f, 30.01), at(&mut f, 30.12));
}

pub(in crate::gfx) fn frame(hud: &HudBatch) -> Frame<'_> {
    Frame {
        eye: glam::DVec3::ZERO,
        eye_rotation: [0.0; 2],
        first_person: true,
        shadow_scene_revision: (0, 0),
        shadow_cache: false,
        water_plane: None,
        weather: &[],
        weather_time: crate::weather::Time::new(0, 0.0),
        camera: glam::DVec3::new(0.5, 100.0, 0.5),
        yaw: 0.0,
        pitch: 10.0,
        fov_degrees: 85.0,
        bob: glam::Mat4::IDENTITY,
        spin: glam::Mat4::IDENTITY,
        sky: crate::environment::Sky::default(),
        celestial_visibility: Default::default(),
        distance: 12.0,
        detail_distance: 12.0,
        world_warp: None,
        depth_far: 1000.0,
        underwater: false,
        cave_culling: false,
        title: true,
        gui_only: false,
        sky_blocked: false,
        skybox: false,
        end_sky: false,
        end_sky_sprite: None,
        boss_world_fog: false,
        environment_fog: None,
        water_fog: [0.0; 3],
        fog: None,
        dark_disc: false,
        outline: Vec::new(),
        outline_after_terrain: false,
        outline_high_contrast: false,
        look: Default::default(),
        debug_lines: &[],
        debug_lines_on_top: &[],
        debug_crosshair: &[],
        hud,
        glint_alpha: 0.75,
        glint_ticks: 0.0,
        nether_lighting: false,
        entities: &[],
        static_block_entities: &[],
        visible_static_block_entity_sections: &[],
        static_block_entity_stats: crate::block_entity_render::StaticCacheFrameStats::default(),
        still_skulls: None,
        entity_motion: &[],
        entity_motion_posed: &[],
        colored_lights: &[],
        emissive_layers: &[],
        shadow_only: &[],
        entity_spans: &[],
        skin: None,
        glowing: &[],
        dynamic_lights: &[],
        clouds: None,
        lightning: Default::default(),
        additive: &[],
        see_through: &[],
        world_primitives: Default::default(),
        celestial: &[],
        stars: None,
        hand: &[],
        hand_items: &[],
        hand_fov_degrees: 70.0,
        screen: &[],
        pack: Default::default(),
        border: None,
        game_time: 0.0,
        shader_game_time: 0.0,
        end_portal_sprites: [[0.0; 4]; 2],
        crumbling_sprite: [0.0; 4],
        ticks: 0,
        darkness: (0.0, 0.0),
        night_vision: 0.0,
        block_flicker: 0.0,
        boss_darken: 0.0,
        menu_blur: None,
        chunk_fade: 0.0,
        post_effects: crate::post_chain::Request::none(),
    }
}
