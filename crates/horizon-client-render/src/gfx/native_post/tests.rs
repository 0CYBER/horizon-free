#[test]
fn a_pass_with_an_output_leaves_the_chain_as_it_was() {
    use super::{Writes, plan};
    // Bloom into a target, a pass of the chain, a kept texture, the picture.
    let (bloom, kept) = (Some(Writes::Target(0)), Some(Writes::Kept(1)));
    let p = plan(&[bloom, None, kept, None, None]);
    let writes: Vec<_> = p.iter().map(|p| p.writes).collect();
    assert!(writes[0] == Writes::Target(0));
    assert!(writes[1] == Writes::Chain(0));
    assert!(writes[2] == Writes::Kept(1));
    assert!(writes[3] == Writes::Chain(1));
    assert!(writes[4] == Writes::Picture);
    let reads: Vec<_> = p.iter().map(|p| p.reads).collect();
    assert_eq!(reads, [None, None, Some(0), Some(0), Some(1)]);
}
#[test]
fn a_chain_makes_only_the_targets_its_passes_draw_into() {
    use super::{Writes, chain_targets, plan};
    assert_eq!(chain_targets(&plan(&[None])), 0);
    assert_eq!(chain_targets(&plan(&[None, None])), 1);
    assert_eq!(chain_targets(&plan(&[None, None, None])), 2);
    assert_eq!(chain_targets(&plan(&[Some(Writes::Target(0)), None])), 0);
}
/// `[sky] sun_path_rotation` turns the sun and moon the stages read with the shadow light,
/// and without it the path stays overhead, in the X-Y plane.
#[test]
fn sun_path_rotation_tilts_the_sun_and_moon_with_the_shadow_light() {
    let hud = crate::hud::HudBatch::scratch([4, 4]);
    let mut frame = crate::gfx::pack_uniforms::initial_history_tests::frame(&hud);
    frame.sky.sun_angle = 20.0;
    frame.sky.moon_angle = 200.0;
    let flat = super::frame_inputs(&frame, [4, 4], Mat4::IDENTITY, 0.0, 0, None, (0.0, None));
    assert!(flat.sun_direction[2].abs() < 1e-6);
    let shadow = horizon_shaders::Shadow {
        sun_path_rotation: -40.0,
        ..horizon_shaders::Shadow::default()
    };
    let tilted = super::frame_inputs(
        &frame,
        [4, 4],
        Mat4::IDENTITY,
        0.0,
        0,
        Some(&shadow),
        (-40.0, None),
    );
    let sun = Vec3::from(tilted.sun_direction);
    assert!(sun.abs_diff_eq(Vec3::from(tilted.light_direction), 1e-5));
    assert!(
        sun.z > 0.5,
        "a negative tilt leans the path south (+Z): {sun}"
    );
    assert!(Vec3::from(tilted.moon_direction).abs_diff_eq(-sun, 1e-5));
}

/// `frame.day_count` is 0 before the world began and stops at `u32::MAX` instead of
/// wrapping: 4294967295 days is day time 103079215080000.
#[test]
fn the_day_count_saturates_at_the_u32_range() {
    assert_eq!(super::day_count(-1), 0);
    assert_eq!(super::day_count(i64::MIN), 0);
    assert_eq!(super::day_count(23_999), 0);
    assert_eq!(super::day_count(24_000), 1);
    assert_eq!(super::day_count(103_079_215_080_000), 4_294_967_295);
    assert_eq!(super::day_count(103_079_215_103_999), 4_294_967_295);
    // u32::MAX + 1 days
    assert_eq!(super::day_count(103_079_215_104_000), 4_294_967_295);
    assert_eq!(super::day_count(i64::MAX), 4_294_967_295);
}

/// `[sky] moon_period` 8: the moon is full (opposite the sun) at noon of day 0 and new (on
/// the sun) at noon of day 4, and by night the shadow camera and light follow that moon.
#[test]
fn a_moon_period_moves_the_moon_and_the_night_light_with_it() {
    let hud = crate::hud::HudBatch::scratch([4, 4]);
    let mut frame = crate::gfx::pack_uniforms::initial_history_tests::frame(&hud);
    let shadow = crate::gfx::native_shadow::camera(&Default::default());
    let inputs = |frame: &Frame| {
        super::frame_inputs(
            frame,
            [4, 4],
            Mat4::IDENTITY,
            0.0,
            0,
            Some(&shadow),
            (0.0, Some(8.0)),
        )
    };
    // Noon: the sun overhead, Minecraft's moon straight below.
    (frame.sky.sun_angle, frame.sky.moon_angle) = (0.0, 180.0);
    frame.pack.day_time = 6000;
    let full = inputs(&frame);
    assert!(Vec3::from(full.moon_direction).abs_diff_eq(Vec3::NEG_Y, 1e-5));
    assert_eq!(full.day_count, 0);
    frame.pack.day_time = 4 * 24000 + 6000;
    let new = inputs(&frame);
    assert!(Vec3::from(new.moon_direction).abs_diff_eq(Vec3::Y, 1e-5));
    assert_eq!(new.day_count, 4);
    // Midnight of day 1, Minecraft's moon overhead: 1.5 days of 8 behind full, 67.5° short
    // of the anti-sun, so 22.5° above the eastern (+x) horizon.
    (frame.sky.sun_angle, frame.sky.moon_angle) = (180.0, 0.0);
    frame.pack.day_time = 24000 + 18000;
    let night = inputs(&frame);
    let moon = Vec3::from(night.moon_direction);
    let east = 22.5f32.to_radians();
    assert!(
        moon.abs_diff_eq(Vec3::new(east.cos(), east.sin(), 0.0), 1e-5),
        "{moon}"
    );
    assert!(Vec3::from(night.light_direction).abs_diff_eq(moon, 1e-5));
    // Shadow camera matrix matches shadow_culling_at(moon, ...) rather than vanilla's moon.
    let expected_shadow =
        super::super::pack_uniforms::shadow_culling_at(moon.normalize(), frame.camera, &shadow);
    let vanilla_shadow = super::super::pack_uniforms::shadow_culling(&frame, &shadow);
    assert!(Mat4::from_cols_array_2d(&night.shadow_view_proj).abs_diff_eq(expected_shadow, 1e-6));
    assert!(!Mat4::from_cols_array_2d(&night.shadow_view_proj).abs_diff_eq(vanilla_shadow, 1e-3));
}
#[test]
fn world_and_darkness_fields_fill_from_frame() {
    let hud = crate::hud::HudBatch::scratch([4, 4]);
    let mut frame = crate::gfx::pack_uniforms::initial_history_tests::frame(&hud);
    frame.camera = glam::DVec3::new(-100_000.25, 64.75, 500_000.5);
    frame.darkness = (0.65, 0.0);
    frame.pack.min_y = -64;
    frame.pack.height = 384;
    frame.pack.logical_height = 256;
    frame.pack.has_skylight = true;
    frame.pack.has_ceiling = false;
    let inputs = super::frame_inputs(&frame, [4, 4], Mat4::IDENTITY, 0.0, 0, None, (0.0, None));
    assert_eq!(inputs.camera_block, [-100_001, 64, 500_000]);
    assert_eq!(inputs.camera_fraction, [0.75, 0.75, 0.5]);
    assert_eq!(inputs.darkness_factor, 0.65);
    assert_eq!(inputs.darkness, 0.0);
    assert_eq!(inputs.min_y, -64);
    assert_eq!(inputs.world_height, 384);
    assert_eq!(inputs.logical_height, 256);
    assert_eq!(inputs.has_skylight, 1);
    assert_eq!(inputs.has_ceiling, 0);
}

#[test]
fn selected_block_is_camera_relative_and_clears_when_the_hit_is_lost() {
    let hud = crate::hud::HudBatch::scratch([4, 4]);
    let mut frame = crate::gfx::pack_uniforms::initial_history_tests::frame(&hud);
    frame.camera = glam::DVec3::new(20_000_000.25, 65.5, -10.5);
    frame.pack.selected_block = Some(([20_000_002, 64, -13], Some(7)));
    let inputs = super::frame_inputs(&frame, [4, 4], Mat4::IDENTITY, 0.0, 0, None, (0.0, None));
    assert_eq!(inputs.selected_block, [1.75, -1.5, -2.5, 1.0]);

    frame.pack.selected_block = None;
    let inputs = super::frame_inputs(&frame, [4, 4], Mat4::IDENTITY, 0.0, 0, None, (0.0, None));
    assert_eq!(inputs.selected_block, [0.0; 4]);
    assert_eq!(inputs.selected_block_material, 0);
}

#[test]
fn selected_block_material_uses_the_built_packs_sprite_table() {
    use crate::gfx::native_pack::{
        NativePack,
        tests::{terrain_layouts, terrain_shape},
    };
    let _gpu = crate::gfx::test_gpu::lock();
    let Some((device, queue)) = device(true) else {
        return;
    };
    let (globals, empty) = terrain_layouts(&device);
    let mut terrain = terrain_shape(&globals, &empty);
    terrain.sprite_materials = &[(17, 7), (42, 9)];
    let manifest = r#"schema = 1
id = "selection"
name = "Selection"
version = "1"
api = "0.2"
[[post]]
file = "selection.wgsl"
"#;
    let post = "fn post(input: PostInput) -> vec4<f32> {
        return vec4<f32>(f32(frame.selected_block_material) / 255.0);
    }";
    let files = [(MANIFEST, manifest), ("selection.wgsl", post)]
        .map(|(name, text)| (name.to_owned(), text.as_bytes().to_vec()))
        .into();
    let report = check(&Pack::from_files(files).unwrap()).unwrap();
    let (mut pack, _) =
        NativePack::new(&device, &queue, &terrain, report, &[], Default::default()).unwrap();
    let hud = crate::hud::HudBatch::scratch([4, 4]);
    let mut frame = crate::gfx::pack_uniforms::initial_history_tests::frame(&hud);
    let pos = [3, 64, 5];
    for (hit, material) in [
        (Some((pos, Some(17))), 7),
        (Some((pos, Some(42))), 9),
        (Some((pos, Some(9))), 0),
        (Some((pos, None)), 0),
        (Some((pos, Some(42))), 9),
        (None, 0),
    ] {
        frame.pack.selected_block = hit;
        let inputs = pack.frame.next_inputs(&frame, [4, 4], SDR);
        assert_eq!(inputs.selected_block_material, material, "{hit:?}");
    }
}

#[test]
fn lightning_frame_input_selects_the_nearest_bolt_foot_in_world_axes() {
    let bolts = [
        crate::gfx::lightning::Bolt {
            at: [20_000_001.25, 120.0, -10.0],
            seed: 0,
        },
        crate::gfx::lightning::Bolt {
            at: [20_000_004.25, 64.0, -13.0],
            seed: 1,
        },
    ];
    let hud = crate::hud::HudBatch::scratch([4, 4]);
    let mut frame = crate::gfx::pack_uniforms::initial_history_tests::frame(&hud);
    frame.camera = glam::DVec3::new(20_000_000.5, 65.5, -10.5);
    frame.yaw = 45.0;
    frame.lightning.bolts = &bolts;
    let inputs = super::frame_inputs(&frame, [4, 4], Mat4::IDENTITY, 0.0, 0, None, (0.0, None));
    assert_eq!(inputs.lightning, [3.75, -1.5, -2.5, 1.0]);

    frame.lightning.bolts = &[];
    let inputs = super::frame_inputs(&frame, [4, 4], Mat4::IDENTITY, 0.0, 0, None, (0.0, None));
    assert_eq!(inputs.lightning, [0.0; 4]);
}

#[test]
fn dynamic_light_frame_inputs_copy_the_selected_lights_and_their_count() {
    let lights = [
        [1.5, -2.0, 0.25, 14.0],
        [-3.0, 0.0, 4.0, 7.0],
        [10.0, 5.0, -1.0, 15.0],
    ];
    let hud = crate::hud::HudBatch::scratch([4, 4]);
    let mut frame = crate::gfx::pack_uniforms::initial_history_tests::frame(&hud);
    frame.dynamic_lights = &lights;
    let inputs = super::frame_inputs(&frame, [4, 4], Mat4::IDENTITY, 0.0, 0, None, (0.0, None));
    assert_eq!(inputs.dynamic_light_count, 3);
    assert_eq!(&inputs.dynamic_lights[..3], &lights);
    assert!(inputs.dynamic_lights[3..].iter().all(|l| *l == [0.0; 4]));

    frame.dynamic_lights = &[];
    let inputs = super::frame_inputs(&frame, [4, 4], Mat4::IDENTITY, 0.0, 0, None, (0.0, None));
    assert_eq!(inputs.dynamic_light_count, 0);
    assert_eq!(inputs.dynamic_lights, [[0.0; 4]; 16]);
}

#[test]
fn end_flash_frame_inputs_are_world_space_and_clear_between_flashes() {
    let hud = crate::hud::HudBatch::scratch([4, 4]);
    let mut frame = crate::gfx::pack_uniforms::initial_history_tests::frame(&hud);
    frame.yaw = 45.0;
    frame.pack.end_flash_direction = Vec3::new(60.0, 80.0, 0.0);
    frame.pack.end_flash = 0.5;
    let inputs = super::frame_inputs(&frame, [4, 4], Mat4::IDENTITY, 0.0, 0, None, (0.0, None));
    assert_eq!(inputs.end_flash, 0.5);
    assert!(
        Vec3::from_array(inputs.end_flash_direction).abs_diff_eq(Vec3::new(0.6, 0.8, 0.0), 1e-6)
    );

    frame.pack.end_flash = 0.0;
    let inputs = super::frame_inputs(&frame, [4, 4], Mat4::IDENTITY, 0.0, 0, None, (0.0, None));
    assert_eq!(inputs.end_flash, 0.0);
    assert_eq!(inputs.end_flash_direction, [0.0; 3]);
}

#[test]
fn boss_battle_maps_iris_codes_to_shader_api_codes() {
    let hud = crate::hud::HudBatch::scratch([4, 4]);
    let mut frame = crate::gfx::pack_uniforms::initial_history_tests::frame(&hud);
    for (iris, expected) in [(0, 0), (2, 1), (3, 2), (4, 3), (1, 4)] {
        frame.pack.boss_battle = iris;
        let inputs = super::frame_inputs(&frame, [4, 4], Mat4::IDENTITY, 0.0, 0, None, (0.0, None));
        assert_eq!(inputs.boss_battle, expected, "iris bossBattle={iris}");
    }
}

#[test]
fn held_item_frame_inputs_copy_the_hands_material_ids() {
    let hud = crate::hud::HudBatch::scratch([4, 4]);
    let mut frame = crate::gfx::pack_uniforms::initial_history_tests::frame(&hud);
    frame.pack.native_held_light = [0, 14];
    frame.pack.held_item = [12, 0];
    let inputs = super::frame_inputs(&frame, [4, 4], Mat4::IDENTITY, 0.0, 0, None, (0.0, None));
    assert_eq!(inputs.held_item, [12, 0]);
    assert_eq!(inputs.held_light, [0, 14]);
    frame.pack.held_item = [0, 65535];
    let inputs = super::frame_inputs(&frame, [4, 4], Mat4::IDENTITY, 0.0, 0, None, (0.0, None));
    assert_eq!(inputs.held_item, [0, 65535]);
    frame.pack.held_item = [0, 0];
    let inputs = super::frame_inputs(&frame, [4, 4], Mat4::IDENTITY, 0.0, 0, None, (0.0, None));
    assert_eq!(inputs.held_item, [0, 0]);
}

#[test]
fn player_state_frame_inputs_match_survival_and_non_survival_modes() {
    let hud = crate::hud::HudBatch::scratch([4, 4]);
    let mut frame = crate::gfx::pack_uniforms::initial_history_tests::frame(&hud);
    frame.first_person = true;
    frame.pack.right_handed = true;
    frame.pack.on_ground = true;
    frame.pack.elytra_flying = true;
    frame.pack.mood = 0.42;
    frame.pack.status = crate::gfx::pack_uniforms::PlayerStatus {
        survival: true,
        health: 15.0,
        max_health: 20.0,
        food: 10.0,
        air: 150.0,
        armor: 25.0,
        spectator: false,
        riding: true,
        feet_in_water: true,
        swimming: true,
        burning: true,
        hurt: true,
        invisible: false,
        sneaking: true,
        sprinting: true,
    };
    let inputs = super::frame_inputs(&frame, [4, 4], Mat4::IDENTITY, 0.0, 0, None, (0.0, None));
    assert_eq!(inputs.health, 0.75);
    assert_eq!(inputs.max_health, 20.0);
    assert_eq!(inputs.food, 0.5);
    assert_eq!(inputs.air, 0.5);
    assert_eq!(inputs.armor, 0.5);
    assert_eq!(inputs.mood, 0.42);
    assert_eq!(inputs.is_hurt, 1);
    assert_eq!(inputs.is_burning, 1);
    assert_eq!(inputs.is_sneaking, 1);
    assert_eq!(inputs.is_sprinting, 1);
    assert_eq!(inputs.is_swimming, 1);
    assert_eq!(inputs.is_gliding, 1);
    assert_eq!(inputs.is_spectator, 0);
    assert_eq!(inputs.is_invisible, 0);
    assert_eq!(inputs.is_riding, 1);
    assert_eq!(inputs.is_on_ground, 1);
    assert_eq!(inputs.right_handed, 1);
    assert_eq!(inputs.first_person, 1);

    frame.pack.status.survival = false;
    frame.pack.status.spectator = true;
    frame.first_person = false;
    let inputs = super::frame_inputs(&frame, [4, 4], Mat4::IDENTITY, 0.0, 0, None, (0.0, None));
    assert_eq!(inputs.health, -1.0);
    assert_eq!(inputs.max_health, -1.0);
    assert_eq!(inputs.food, -1.0);
    assert_eq!(inputs.air, -1.0);
    assert_eq!(inputs.armor, -1.0);
    assert_eq!(inputs.mood, 0.42);
    assert_eq!(inputs.is_spectator, 1);
    assert_eq!(inputs.is_invisible, 1);
    assert_eq!(inputs.first_person, 0);

    frame.pack.status.survival = true;
    frame.pack.status.health = 0.5;
    frame.pack.status.max_health = 0.5;
    let inputs = super::frame_inputs(&frame, [4, 4], Mat4::IDENTITY, 0.0, 0, None, (0.0, None));
    assert_eq!(inputs.health, 1.0);
    assert_eq!(inputs.max_health, 0.5);

    frame.pack.status.max_health = 0.0;
    let inputs = super::frame_inputs(&frame, [4, 4], Mat4::IDENTITY, 0.0, 0, None, (0.0, None));
    assert_eq!(inputs.health, 0.0);
}

#[test]
fn eased_values_start_at_the_target_and_halve_the_distance() {
    use super::eased;
    assert_eq!(eased(f32::NAN, 0.25, 2.0, 0.0), 0.25);
    assert_eq!(eased(1.0, 0.0, 2.0, 2.0), 0.5);
    assert_eq!(eased(1.0, 0.0, 2.0, 0.0), 1.0);
}
use super::*;
use crate::gfx::output::DisplayValues;
use horizon_shader_api::{MANIFEST, Pack, check};

const SDR: DisplayValues = DisplayValues::SDR;

/// `light_direction` is the sun by day and the moon by night, as the same frame's
/// `sun_direction` and `moon_direction` have them, also for a pack without a shadow map; a
/// pack with `[shadow]` gets the shadow camera's light as before, to the bit.
#[test]
fn the_light_is_the_sun_by_day_and_the_moon_by_night_with_or_without_a_shadow_map() {
    let hud = crate::hud::HudBatch::scratch([4, 4]);
    let mut frame = crate::gfx::pack_uniforms::initial_history_tests::frame(&hud);
    let shadow = crate::gfx::native_shadow::camera(&Default::default());
    let light = |frame: &Frame, shadow| {
        frame_inputs(frame, [4, 4], Mat4::IDENTITY, 0.0, 0, shadow, (0.0, None))
            .light_direction
            .map(f32::to_bits)
    };
    // Morning and night, where the sun, the moon and straight up all differ.
    for (sun, moon, by_day, shadowed) in [
        (35.0, 215.0, true, [0xbf12_d5e7, 0x3f51_b3f3, 0xb2d7_5d86]),
        (200.0, 20.0, false, [0xbeaf_1d43, 0x3f70_8fb3, 0xb280_6bc8]),
    ] {
        (frame.sky.sun_angle, frame.sky.moon_angle) = (sun, moon);
        let inputs = frame_inputs(&frame, [4, 4], Mat4::IDENTITY, 0.0, 0, None, (0.0, None));
        let body = if by_day {
            inputs.sun_direction
        } else {
            inputs.moon_direction
        };
        assert_eq!(light(&frame, None), body.map(f32::to_bits), "{sun}");
        assert_eq!(light(&frame, Some(&shadow)), shadowed, "{sun}");
    }
}

/// A pack rebuilds positions from depth with the projection the world is drawn with
/// (unjittered): at an odd window with upscaling, the world's rounded size has another
/// aspect than the window's, and `frame.projection` still is the renderer's lens.
#[test]
fn the_pack_s_projection_is_the_renderer_s_at_an_odd_upscaled_size() {
    let hud = crate::hud::HudBatch::scratch([4, 4]);
    let mut frame = crate::gfx::pack_uniforms::initial_history_tests::frame(&hud);
    (frame.yaw, frame.pitch, frame.fov_degrees) = (30.0, -10.0, 70.0);
    // A 1281×721 window at scale 0.5 and the Upscaling ratio 2 draws its world at 321×181.
    let (window, drawn) = ([1281.0f32, 721.0], [321, 181]);
    let renderer = crate::gfx::view::View::screen(
        frame.yaw,
        frame.pitch,
        frame.fov_degrees,
        window[0] / window[1],
        frame.depth_far,
    );
    let redone = drawn[0] as f32 / drawn[1] as f32;
    let at_drawn = crate::gfx::world_projection(frame.fov_degrees, redone, frame.depth_far);
    assert_ne!(at_drawn, renderer.projection, "the sizes' aspects differ");
    let inputs = frame_inputs(
        &frame,
        drawn,
        renderer.projection,
        0.0,
        0,
        None,
        (0.0, None),
    );
    let m = Mat4::from_cols_array_2d;
    let pose = frame.bob * frame.spin;
    let pack = m(&inputs.projection) * m(&inputs.view);
    let drawn_with = renderer.view_proj(pose);
    assert!(pack.abs_diff_eq(drawn_with, 1e-6), "{pack} != {drawn_with}");
    let inverse = m(&inputs.projection_inverse) * m(&inputs.projection);
    assert!(inverse.abs_diff_eq(Mat4::IDENTITY, 1e-4), "{inverse}");
    assert_eq!(inputs.resolution, [321.0, 181.0]);
}

/// The dimension comes from where the camera is, not from which sky or lighting Horizon
/// draws: a mod's dimension is 2 under either, and the End is 1 with Horizon's sky off.
#[test]
fn the_dimension_is_where_the_camera_is_not_which_sky_draws() {
    let hud = crate::hud::HudBatch::scratch([4, 4]);
    let mut frame = crate::gfx::pack_uniforms::initial_history_tests::frame(&hud);
    for (dimension, end_sky, nether_lighting) in [
        (2, true, false),
        (2, false, true),
        (1, false, false),
        (0, false, false),
        (-1, false, true),
        // The Nether with Horizon's lighting off is still the Nether.
        (-1, false, false),
    ] {
        (frame.pack.dimension, frame.end_sky, frame.nether_lighting) =
            (dimension, end_sky, nether_lighting);
        let inputs = frame_inputs(&frame, [4, 4], Mat4::IDENTITY, 0.0, 0, None, (0.0, None));
        assert_eq!(inputs.dimension, dimension);
    }
}

#[test]
fn wetness_rises_slower_than_it_dries() {
    assert_eq!(wetness(0.0, 1.0, 30.0), 0.5);
    assert_eq!(wetness(1.0, 0.0, 10.0), 0.5);
    assert_eq!(wetness(0.25, 0.25, 5.0), 0.25);
}

/// `previous_jitter` is last frame's jitter where last frame carries over, as
/// `previous_view_projection` is, and zero after a gap or a reset (`last` is `None`).
#[test]
fn the_previous_jitter_is_last_frame_s_unless_a_gap_or_reset_came_between() {
    let now = std::time::Instant::now();
    let jitter = [0.25, -0.125];
    let drawn = |ago: f32| {
        let time = now - std::time::Duration::from_secs_f32(ago);
        Some((
            Mat4::IDENTITY.to_cols_array_2d(),
            glam::DVec3::ZERO,
            time,
            jitter,
        ))
    };
    let previous =
        |last, scripted| carried(last, now, scripted, MAX_FRAME_GAP).map_or([0.0; 2], |l| l.3);
    assert_eq!(previous(drawn(0.016), false), jitter);
    assert_eq!(previous(drawn(2.0), false), [0.0; 2]);
    assert_eq!(previous(drawn(2.0), true), jitter);
    assert_eq!(previous(None, false), [0.0; 2]);
    let slow = carried(drawn(1.0), now, false, pause_gap(1.0)).map_or([0.0; 2], |l| l.3);
    assert_eq!(slow, jitter, "a 1 fps renderer's last frame carries over");
}

/// #25313: a frame counts as a pause after half a second at 8 fps or faster, and after
/// four recent frame times on a slower renderer, which learns its pace within a frame or
/// two and doesn't count its own frames as pauses.
#[test]
fn a_slow_renderer_s_frames_are_not_pauses() {
    assert_eq!(pause_gap(0.0), MAX_FRAME_GAP);
    assert_eq!(pause_gap(1.0 / 60.0), MAX_FRAME_GAP);
    assert_eq!(pause_gap(1.0), 4.0);

    let frames = |start: f32, gaps: &[f32]| {
        let mut recent = start;
        gaps.iter()
            .map(|&gap| {
                let paused = gap >= pause_gap(recent);
                recent = eased_frame_gap(recent, gap);
                paused
            })
            .collect::<Vec<_>>()
    };
    // A software renderer at about 1 fps: only the very first gap, before it has a pace,
    // counts as a pause.
    assert_eq!(
        frames(0.0, &[1.0; 6]),
        [true, false, false, false, false, false]
    );
    // Hovering around 2 fps, as in the report.
    assert!(
        frames(0.0, &[0.45, 0.55, 0.5, 0.6, 0.48, 0.52])
            .iter()
            .all(|p| !p)
    );
    // A renderer that drops from 60 fps to 1 fps pauses once, then keeps its frames.
    let mut gaps: Vec<f32> = vec![1.0 / 60.0; 30];
    gaps.extend([1.0; 5]);
    let dropped = frames(0.0, &gaps);
    assert_eq!(dropped.iter().filter(|&&p| p).count(), 1);
    assert!(dropped[30], "the first slow frame");
    // At 60 fps a 10 s stop is a pause, as is a second one shortly after.
    let mut gaps: Vec<f32> = vec![1.0 / 60.0; 30];
    gaps.push(10.0);
    gaps.extend([1.0 / 60.0; 10]);
    gaps.push(10.0);
    let stops = frames(0.0, &gaps);
    assert!(stops[30] && stops[41]);
    assert_eq!(stops.iter().filter(|&&p| p).count(), 2);
    // At 1 fps a 10 s stop is still a pause.
    let mut gaps: Vec<f32> = vec![1.0; 10];
    gaps.push(10.0);
    assert!(frames(1.0, &gaps)[10]);
}

/// A scripted clock comes before STILL's ticks, eased values and wetness move by its
/// delta, and a long wait between its frames is not a gap that starts them over.
#[test]
fn a_scripted_clock_drives_time_frame_index_and_eased_values() {
    let _gpu = crate::gfx::test_gpu::lock();
    use crate::gfx::pack_uniforms::FrameTiming;
    let Some((device, _)) = device(false) else {
        return;
    };
    let hud = crate::hud::HudBatch::scratch([4, 4]);
    let mut frame = crate::gfx::pack_uniforms::initial_history_tests::frame(&hud);
    let mut native =
        NativeFrame::new(&device, None, Vec::new(), Default::default(), None, false).unwrap();
    frame.pack.still_ticks = Some(47_811);
    frame.pack.eye_light = [0, 15];
    frame.pack.rain = 1.0;
    frame.pack.frame_timing = Some(FrameTiming::nth(1, 2000.0));
    let first = native.next_inputs(&frame, [4, 4], SDR);
    assert_eq!(
        (first.time, first.frame_index, first.delta_time),
        (0.0, 1, 0.0)
    );
    // Wetness starts dry, as on a fresh pack; frame 1's delta of 0 leaves it there.
    assert_eq!((first.eye_light_smooth[1], first.wetness), (1.0, 0.0));
    native.last.as_mut().unwrap().2 -= std::time::Duration::from_secs(5);
    frame.pack.eye_light = [0, 0];
    frame.pack.frame_timing = Some(FrameTiming::nth(2, 2000.0));
    let second = native.next_inputs(&frame, [4, 4], SDR);
    assert_eq!(
        (second.time, second.frame_index, second.delta_time),
        (2.0, 2, 2.0)
    );
    // Two seconds: the eye light's 2 s half-life halves it, and wetness rises
    // by 1 - 0.5^(2/30) (a 30 s half-life while it rains harder).
    assert_eq!(second.eye_light_smooth[1], 0.5);
    assert!(
        (second.wetness - 0.045_158_4).abs() < 1e-6,
        "{}",
        second.wetness
    );
}

/// After a reset, the same frames give the same inputs, to the bit, as a pack just made,
/// however the frames before moved the eased values, wetness and the frame count, and
/// whatever their jitter (`previous_jitter` starts at zero).
#[test]
fn a_reset_frame_gives_a_fresh_pack_s_inputs() {
    let _gpu = crate::gfx::test_gpu::lock();
    use crate::gfx::pack_uniforms::FrameTiming;
    let Some((device, _)) = device(false) else {
        return;
    };
    let hud = crate::hud::HudBatch::new(
        [4, 4],
        crate::hud::GuiScale {
            requested: 0,
            unicode: false,
        },
    );
    let mut frame = crate::gfx::pack_uniforms::initial_history_tests::frame(&hud);
    let new =
        || NativeFrame::new(&device, None, Vec::new(), Default::default(), None, false).unwrap();
    let (mut used, mut fresh) = (new(), new());
    frame.pack.rain = 1.0;
    frame.pack.eye_light = [12, 3];
    frame.pack.eye_in = 1;
    used.jitter = [0.25, -0.125];
    for n in 1..=5 {
        frame.pack.frame_timing = Some(FrameTiming::nth(n, 700.0));
        used.next_inputs(&frame, [4, 4], SDR);
    }
    used.reset_history();
    frame.pack.eye_light = [2, 15];
    frame.pack.eye_in = 0;
    used.jitter = [0.5, 0.5];
    fresh.jitter = used.jitter;
    for n in 1..=3 {
        frame.pack.frame_timing = Some(FrameTiming::nth(n, 50.0));
        let inputs = [&mut used, &mut fresh].map(|f| f.next_inputs(&frame, [4, 4], SDR));
        assert_eq!(
            bytemuck::bytes_of(&inputs[0]),
            bytemuck::bytes_of(&inputs[1]),
            "frame {n}"
        );
    }
}

/// After a reset a pass reads its pack's own targets blank, as in a pack just made: here
/// `fb`, which a pass reads before the pass that writes it, so it holds last frame's.
#[test]
fn a_reset_post_reads_its_own_targets_blank() {
    let _gpu = crate::gfx::test_gpu::lock();
    let Some((device, queue)) = device(true) else {
        return;
    };
    let manifest = "schema = 1
id = \"t\"
name = \"T\"
version = \"1\"
api = \"0.2\"
        [[post]]
file = \"a.wgsl\"
[[post]]
file = \"b.wgsl\"
output = \"fb\"
        [[post]]
file = \"c.wgsl\"
";
    let a = "fn post(input: PostInput) -> vec4<f32> { return vec4<f32>(textureLoad(fb, vec2<i32>(input.pixel), 0).rgb + 0.25, 1.0); }
";
    let pass = "fn post(input: PostInput) -> vec4<f32> { return input.color; }
";
    let files = [
        (MANIFEST, manifest),
        ("a.wgsl", a),
        ("b.wgsl", pass),
        ("c.wgsl", pass),
    ]
    .map(|(n, t)| (n.to_owned(), t.as_bytes().to_vec()))
    .into();
    let report = check(&Pack::from_files(files).unwrap()).unwrap();
    let format = wgpu::TextureFormat::Rgba8Unorm;
    let frame = sdr_frame(&device, &queue);
    let mut post = NativePost::new(
        &device,
        report.stages,
        &report.manifest,
        &[],
        format,
        &frame,
        None,
    )
    .unwrap();
    let usage = wgpu::TextureUsages::RENDER_ATTACHMENT | wgpu::TextureUsages::TEXTURE_BINDING;
    let color = texture(&device, format, usage).create_view(&Default::default());
    let depth =
        texture(&device, wgpu::TextureFormat::Depth32Float, usage).create_view(&Default::default());
    let screen = texture(
        &device,
        format,
        wgpu::TextureUsages::RENDER_ATTACHMENT | wgpu::TextureUsages::COPY_SRC,
    );
    let view = screen.create_view(&Default::default());
    let buffer = device.create_buffer(&wgpu::BufferDescriptor {
        label: None,
        size: u64::from(wgpu::COPY_BYTES_PER_ROW_ALIGNMENT * 4),
        usage: wgpu::BufferUsages::MAP_READ | wgpu::BufferUsages::COPY_DST,
        mapped_at_creation: false,
    });
    let red = |post: &mut NativePost| {
        let mut encoder = device.create_command_encoder(&Default::default());
        let world = (
            &color,
            &depth,
            &frame.surface_view,
            &frame.albedo_view,
            &frame.translucent_surface_view,
        );
        post.run(&device, &mut encoder, world, &view, [4, 4], None, None);
        encoder.copy_texture_to_buffer(
            screen.as_image_copy(),
            wgpu::TexelCopyBufferInfo {
                buffer: &buffer,
                layout: wgpu::TexelCopyBufferLayout {
                    offset: 0,
                    bytes_per_row: Some(wgpu::COPY_BYTES_PER_ROW_ALIGNMENT),
                    rows_per_image: Some(4),
                },
            },
            screen.size(),
        );
        queue.submit([encoder.finish()]);
        buffer
            .slice(..)
            .map_async(wgpu::MapMode::Read, |r| r.unwrap());
        device.poll(wgpu::PollType::wait_indefinitely()).unwrap();
        let red = buffer.slice(..).get_mapped_range().unwrap()[0];
        buffer.unmap();
        red
    };
    let near = |got: u8, want: u8| got.abs_diff(want) <= 1;
    // A quarter, a half and three quarters of white in linear light, encoded.
    for want in [136, 186, 224] {
        let got = red(&mut post);
        assert!(near(got, want), "{got} before the reset, {want} expected");
    }
    post.reset_history();
    let got = red(&mut post);
    assert!(
        near(got, 136),
        "{got} after the reset: fb kept last frame's"
    );
}

fn device(needs_depth_load: bool) -> Option<(wgpu::Device, wgpu::Queue)> {
    let adapter = crate::gfx::test_gpu::adapter()?;
    if needs_depth_load && !crate::gfx::test_gpu::supports_depth_load(&adapter) {
        crate::gfx::test_gpu::skip_or_fail("adapter lacks depth textureLoad");
        return None;
    }
    crate::gfx::test_gpu::request_device(&adapter, &Default::default())
}

/// A pack's frame with nothing but an SDR display written (`headroom` 1): the tonemap
/// holds the picture to the headroom, and a zeroed buffer has none.
fn sdr_frame(device: &wgpu::Device, queue: &wgpu::Queue) -> NativeFrame {
    let frame =
        NativeFrame::new(device, None, Vec::new(), Default::default(), None, false).unwrap();
    let inputs = FrameInputs {
        headroom: 1.0,
        ..Default::default()
    };
    queue.write_buffer(&frame.buffer, 0, bytemuck::bytes_of(&inputs));
    frame
}

/// The world-sized targets a frame fits : where there is no room, the old ones stay
/// (a failed texture kept at the right size would be bound, invalid, by every frame after)
/// and the next call makes them; the mirror falls back to the blank.
#[test]
fn targets_without_room_keep_the_old_ones_and_are_made_on_the_next_call() {
    use crate::gfx::frame_targets::NO_ROOM;
    let _gpu = crate::gfx::test_gpu::lock();
    let Some((device, queue)) = device(false) else {
        return;
    };
    let mut frame = sdr_frame(&device, &queue);
    frame.reads_opaque = true;
    let usage = wgpu::TextureUsages::RENDER_ATTACHMENT
        | wgpu::TextureUsages::TEXTURE_BINDING
        | wgpu::TextureUsages::COPY_SRC;
    let depth = texture(&device, wgpu::TextureFormat::Depth32Float, usage);
    let color = texture(&device, INTERMEDIATE, usage);
    let side = |t: &wgpu::Texture| [t.width(), t.height()];
    let mirror = texture(&device, INTERMEDIATE, usage).create_view(&Default::default());
    let mut encoder = device.create_command_encoder(&Default::default());

    NO_ROOM.set(4);
    assert!(!frame.fit_opaque(&device, &depth, Some(&color)));
    assert_ne!(side(&frame.opaque_depth), [4, 4]);
    assert_ne!(side(&frame.opaque_color), [4, 4]);
    frame.fit_surface(&device, [4, 4]);
    assert_ne!(side(&frame.surface), [4, 4]);
    assert!(frame.linear_mirror(&device, &mut encoder, mirror.clone()) == frame.blank);
    assert_eq!(NO_ROOM.get(), 0);

    assert!(frame.fit_opaque(&device, &depth, Some(&color)));
    assert_eq!(side(&frame.opaque_depth), [4, 4]);
    assert_eq!(side(&frame.opaque_color), [4, 4]);
    frame.fit_surface(&device, [4, 4]);
    assert_eq!(side(&frame.surface), [4, 4]);
    let linear = frame.linear_mirror(&device, &mut encoder, mirror);
    assert!(linear != frame.blank);
    assert_eq!(side(linear.texture()), [4, 4]);
    queue.submit([encoder.finish()]);
}

fn texture(
    device: &wgpu::Device,
    format: wgpu::TextureFormat,
    usage: wgpu::TextureUsages,
) -> wgpu::Texture {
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
}

/// Even a raw load of either input must see opaque alpha. Replace the world
/// with another texture of the same size, with a different value above white.
#[test]
fn linear_posts_read_opaque_light_from_the_current_world() {
    use crate::gfx::test_gpu;
    let _gpu = test_gpu::lock();
    let Some(adapter) = test_gpu::adapter() else {
        return;
    };
    if !test_gpu::supports_depth_load(&adapter) {
        test_gpu::skip_or_fail("adapter lacks depth textureLoad");
        return;
    }
    let descriptor = wgpu::DeviceDescriptor {
        required_features: adapter.features() & wgpu::Features::TEXTURE_COMPONENT_SWIZZLE,
        ..Default::default()
    };
    let Some((device, queue)) = test_gpu::request_device(&adapter, &descriptor) else {
        return;
    };
    let manifest = r#"schema = 1
id = "linear"
name = "Linear"
version = "1"
api = "0.2"
[frame]
blend = "linear"
[[post]]
file = "check.wgsl"
"#;
    let check_alpha = "
fn post(input: PostInput) -> vec4<f32> {
let p = vec2<i32>(input.pixel);
let alpha = min(input.color.a, textureLoad(previous, p, 0).a);
return vec4<f32>(input.color.r * 0.25, textureLoad(scene_color, p, 0).a, alpha, 1.0);
}";
    let files = [(MANIFEST, manifest), ("check.wgsl", check_alpha)]
        .map(|(n, t)| (n.to_owned(), t.as_bytes().to_vec()))
        .into();
    let report = check(&Pack::from_files(files).unwrap()).unwrap();
    let format = wgpu::TextureFormat::Rgba8Unorm;
    let frame =
        NativeFrame::new(&device, None, Vec::new(), Default::default(), None, true).unwrap();
    let inputs = FrameInputs {
        headroom: 1.0,
        ..Default::default()
    };
    queue.write_buffer(&frame.buffer, 0, bytemuck::bytes_of(&inputs));
    let mut post = NativePost::new(
        &device,
        report.stages,
        &report.manifest,
        &[],
        format,
        &frame,
        None,
    )
    .unwrap();
    let usage = wgpu::TextureUsages::RENDER_ATTACHMENT | wgpu::TextureUsages::TEXTURE_BINDING;
    let depth =
        texture(&device, wgpu::TextureFormat::Depth32Float, usage).create_view(&Default::default());
    let screen = texture(&device, format, usage | wgpu::TextureUsages::COPY_SRC);
    let view = screen.create_view(&Default::default());
    // Half and three quarters of white, encoded for SDR.
    for (r, want) in [(2.0, 186), (3.0, 224)] {
        let world = texture(&device, INTERMEDIATE, usage | wgpu::TextureUsages::COPY_DST);
        let texel = [r, 0.0, 0.0, 0.25].map(|v| half::f16::from_f32(v).to_bits());
        queue.write_texture(
            world.as_image_copy(),
            bytemuck::cast_slice(&texel.repeat(16)),
            wgpu::TexelCopyBufferLayout {
                offset: 0,
                bytes_per_row: Some(32),
                rows_per_image: None,
            },
            world.size(),
        );
        let color = world.create_view(&Default::default());
        let mut encoder = device.create_command_encoder(&Default::default());
        post.run(
            &device,
            &mut encoder,
            (
                &color,
                &depth,
                &frame.surface_view,
                &frame.albedo_view,
                &frame.translucent_surface_view,
            ),
            &view,
            [4, 4],
            None,
            None,
        );
        let image = read_screen(&device, &queue, encoder, &screen, 4);
        assert_eq!(image.len(), 4 * 4 * 4);
        for pixel in image.as_chunks::<4>().0 {
            assert!(
                pixel[0].abs_diff(want) <= 1 && pixel[1..] == [255; 3],
                "{pixel:?}"
            );
        }
    }
}

/// Two passes: the first doubles the world's light (over 1, so the half-float target must
/// keep it) times an option, the second halves it and reads both depth snapshots.
#[test]
fn passes_chain_through_half_float_targets_with_options_and_depth() {
    let _gpu = crate::gfx::test_gpu::lock();
    let Some((device, queue)) = device(true) else {
        return;
    };
    let manifest = "schema = 1\nid = \"t\"\nname = \"T\"\nversion = \"1\"\napi = \"0.2\"\n\
        post_opaque = true\n\
        [[post]]\nfile = \"a.wgsl\"\n[[post]]\nfile = \"b.wgsl\"\n\
        [[options]]\nid = \"gain\"\nname = \"Gain\"\ntype = \"float\"\ndefault = 0.0\nmin = 0.0\nmax = 2.0\n";
    let a = "override gain: f32;\nfn post(input: PostInput) -> vec4<f32> { return vec4<f32>(input.color.rgb * 2.0 * gain, 1.0); }\n";
    let b = "
        fn post(input: PostInput) -> vec4<f32> {
            if input.pixel.x < 1.0 {
                return vec4<f32>(input.color.rg * 0.5, input.depth, 1.0);
            }
            let texel = vec2<i32>(input.pixel);
            let color = textureLoad(opaque_color, texel, 0);
            let depth = textureLoad(opaque_depth, texel, 0);
            return vec4<f32>(color.r, depth, input.depth, 1.0);
        }";
    let files = [(MANIFEST, manifest), ("a.wgsl", a), ("b.wgsl", b)]
        .map(|(n, t)| (n.to_owned(), t.as_bytes().to_vec()))
        .into();
    let report = check(&Pack::from_files(files).unwrap()).unwrap();
    let format = wgpu::TextureFormat::Rgba8Unorm;
    let mut frame = sdr_frame(&device, &queue);
    frame.reads_opaque = true;
    let mut post = NativePost::new(
        &device,
        report.stages,
        &report.manifest,
        &[("gain".into(), 1.0)],
        format,
        &frame,
        None,
    )
    .unwrap();
    assert_eq!(post.labels(), ["a.wgsl", "b.wgsl"]);

    let usage = wgpu::TextureUsages::RENDER_ATTACHMENT | wgpu::TextureUsages::TEXTURE_BINDING;
    let color = texture(&device, format, usage).create_view(&Default::default());
    let depth_texture = texture(
        &device,
        wgpu::TextureFormat::Depth32Float,
        usage | wgpu::TextureUsages::COPY_SRC,
    );
    let depth = depth_texture.create_view(&Default::default());
    let screen = texture(
        &device,
        format,
        wgpu::TextureUsages::RENDER_ATTACHMENT | wgpu::TextureUsages::COPY_SRC,
    );
    let mut encoder = device.create_command_encoder(&Default::default());
    let clear = |encoder: &mut wgpu::CommandEncoder, r, z| {
        encoder.begin_render_pass(&wgpu::RenderPassDescriptor {
            color_attachments: &[Some(wgpu::RenderPassColorAttachment {
                view: &color,
                resolve_target: None,
                depth_slice: None,
                ops: wgpu::Operations {
                    load: wgpu::LoadOp::Clear(wgpu::Color {
                        r,
                        g: 0.4,
                        b: 0.2,
                        a: 1.0,
                    }),
                    store: wgpu::StoreOp::Store,
                },
            })],
            depth_stencil_attachment: Some(wgpu::RenderPassDepthStencilAttachment {
                view: &depth,
                depth_ops: Some(wgpu::Operations {
                    load: wgpu::LoadOp::Clear(z),
                    store: wgpu::StoreOp::Store,
                }),
                stencil_ops: None,
            }),
            ..Default::default()
        });
    };
    assert!(frame.fit_opaque(&device, &depth_texture, Some(color.texture())));
    post.refresh_opaque(&frame);
    clear(&mut encoder, 0.4, 0.25);
    frame.copy_world_opaque(OpaqueCopy {
        device: &device,
        encoder: &mut encoder,
        depth: &depth_texture,
        color: Some(&color),
    });
    clear(&mut encoder, 0.8, 0.5);
    let view = screen.create_view(&Default::default());
    post.run(
        &device,
        &mut encoder,
        (
            &color,
            &depth,
            &frame.surface_view,
            &frame.albedo_view,
            &frame.translucent_surface_view,
        ),
        &view,
        [4, 4],
        None,
        None,
    );
    let buffer = device.create_buffer(&wgpu::BufferDescriptor {
        label: None,
        size: u64::from(wgpu::COPY_BYTES_PER_ROW_ALIGNMENT * 4),
        usage: wgpu::BufferUsages::MAP_READ | wgpu::BufferUsages::COPY_DST,
        mapped_at_creation: false,
    });
    encoder.copy_texture_to_buffer(
        screen.as_image_copy(),
        wgpu::TexelCopyBufferInfo {
            buffer: &buffer,
            layout: wgpu::TexelCopyBufferLayout {
                offset: 0,
                bytes_per_row: Some(wgpu::COPY_BYTES_PER_ROW_ALIGNMENT),
                rows_per_image: Some(4),
            },
        },
        screen.size(),
    );
    queue.submit([encoder.finish()]);
    buffer
        .slice(..)
        .map_async(wgpu::MapMode::Read, |r| r.unwrap());
    device.poll(wgpu::PollType::wait_indefinitely()).unwrap();
    let pixels = buffer.slice(..).get_mapped_range().unwrap();
    let pixel = &pixels[..4];
    let near = |got: u8, want: u8| got.abs_diff(want) <= 1;
    // The world's red and green as they went in, the depth 0.5 as light, encoded (186).
    assert!(
        near(pixel[0], 204) && near(pixel[1], 102) && near(pixel[2], 186) && pixel[3] == 255,
        "{pixel:?}"
    );
    // Red comes from before translucency (0.4), green from its reversed depth (0.25)
    // encoded to 8-bit (136), and blue from the final depth (0.5 encoded to 186).
    let pixel = &pixels[4..8];
    assert!(
        near(pixel[0], 102) && near(pixel[1], 136) && near(pixel[2], 186) && pixel[3] == 255,
        "{pixel:?}"
    );
}

/// While TAA resolves the chain, its last pass draws the picture TAA reads, of the render
/// size, and the tonemap reads what the resolve left, of the output's. Without TAA the
/// tonemap reads that pass's picture, and the target TAA read from goes.
#[test]
fn the_picture_to_resolve_goes_when_taa_turns_off() {
    let _gpu = crate::gfx::test_gpu::lock();
    let Some((device, queue)) = device(true) else {
        return;
    };
    let manifest = "schema = 1\nid = \"t\"\nname = \"T\"\nversion = \"1\"\napi = \"0.2\"\n\
        [frame]\nantialiasing = \"engine\"\n[[post]]\nfile = \"a.wgsl\"\n\
        [tonemap]\nfile = \"t.wgsl\"\n";
    let a = "fn post(input: PostInput) -> vec4<f32> { return vec4<f32>(1.0, 0.0, 0.0, 1.0); }";
    let t = "fn tonemap(input: TonemapInput) -> vec3<f32> {\n    \
        return textureLoad(previous, vec2<i32>(input.pixel), 0).rgb;\n}\n";
    let files = [(MANIFEST, manifest), ("a.wgsl", a), ("t.wgsl", t)]
        .map(|(n, t)| (n.to_owned(), t.as_bytes().to_vec()))
        .into();
    let report = check(&Pack::from_files(files).unwrap()).unwrap();
    let (passes, others): (Vec<_>, Vec<_>) =
        (report.stages.into_iter()).partition(|s| s.kind != StageKind::Tonemap);
    let frame = sdr_frame(&device, &queue);
    let mut post = NativePost::new(
        &device,
        passes,
        &report.manifest,
        &[],
        INTERMEDIATE,
        &frame,
        others.first(),
    )
    .unwrap();
    let usage = wgpu::TextureUsages::RENDER_ATTACHMENT | wgpu::TextureUsages::TEXTURE_BINDING;
    let color =
        texture(&device, wgpu::TextureFormat::Rgba8Unorm, usage).create_view(&Default::default());
    let depth =
        texture(&device, wgpu::TextureFormat::Depth32Float, usage).create_view(&Default::default());
    let (size, output) = ([4, 4], [8, 8]);
    let screen = intermediate(&device, "screen", output);
    // Which of red, green and blue are over a half in the last pixel of `view`.
    let lit = |view: &wgpu::TextureView| {
        let buffer = device.create_buffer(&wgpu::BufferDescriptor {
            label: None,
            size: 8,
            usage: wgpu::BufferUsages::MAP_READ | wgpu::BufferUsages::COPY_DST,
            mapped_at_creation: false,
        });
        let mut from = view.texture().as_image_copy();
        from.origin.x = view.texture().width() - 1;
        from.origin.y = view.texture().height() - 1;
        let mut encoder = device.create_command_encoder(&Default::default());
        encoder.copy_texture_to_buffer(
            from,
            wgpu::TexelCopyBufferInfo {
                buffer: &buffer,
                layout: Default::default(),
            },
            wgpu::Extent3d::default(),
        );
        queue.submit([encoder.finish()]);
        buffer
            .slice(..)
            .map_async(wgpu::MapMode::Read, |r| r.unwrap());
        device.poll(wgpu::PollType::wait_indefinitely()).unwrap();
        let bytes = buffer.slice(..).get_mapped_range().unwrap();
        // 0x3800 is a half as a half-float.
        [0, 2, 4].map(|i| u16::from_le_bytes([bytes[i], bytes[i + 1]]) > 0x3800)
    };
    let (red, green) = ([true, false, false], [false, true, false]);
    for taa in [Some(output), None] {
        post.set_taa(taa);
        let mut encoder = device.create_command_encoder(&Default::default());
        let world = (
            &color,
            &depth,
            &frame.surface_view,
            &frame.albedo_view,
            &frame.translucent_surface_view,
        );
        post.run_chain(&device, &mut encoder, world, size, size, output, None, None);
        assert_eq!(post.display.pre.is_some(), taa.is_some());
        let source = post.taa_source();
        assert_eq!(source.is_some(), taa.is_some());
        if let Some((_, onto)) = &source {
            // Stands in for TAA's resolve, in a colour the pass never draws.
            encoder.begin_render_pass(&wgpu::RenderPassDescriptor {
                color_attachments: &[Some(wgpu::RenderPassColorAttachment {
                    view: onto,
                    resolve_target: None,
                    depth_slice: None,
                    ops: wgpu::Operations {
                        load: wgpu::LoadOp::Clear(wgpu::Color::GREEN),
                        store: wgpu::StoreOp::Store,
                    },
                })],
                ..Default::default()
            });
        }
        post.run_display(&device, &mut encoder, &screen, None, None);
        queue.submit([encoder.finish()]);
        if let Some((drawn, onto)) = &source {
            let of = |v: &wgpu::TextureView| [v.texture().width(), v.texture().height()];
            assert_eq!((of(drawn), of(onto)), (size, output));
            assert_eq!(lit(drawn), red, "the last pass draws what TAA reads");
        }
        let shown = if taa.is_some() { green } else { red };
        assert_eq!(lit(&screen), shown, "the tonemap's picture, TAA {taa:?}");
    }
}

/// OpenGL refuses `Rgba32Float` as a render attachment (GLES 3 semantics, absent
/// `EXT_color_buffer_float`) but always renders to the integer formats, so the surface
/// is an integer format, and `surface_at` gets the floats back from the stored bits.
#[test]
fn the_surface_is_an_integer_target_that_the_post_stage_reads_bit_exact() {
    let _gpu = crate::gfx::test_gpu::lock();
    assert_eq!(
        super::super::native_material::SURFACE_FORMAT.sample_type(None, None),
        Some(wgpu::TextureSampleType::Uint)
    );
    let Some((device, queue)) = device(true) else {
        return;
    };
    let manifest = "schema = 1\nid = \"t\"\nname = \"T\"\nversion = \"1\"\napi = \"0.2\"\n\
        [[post]]\nfile = \"a.wgsl\"\n";
    // The surface's fields on the colour: normal x, smoothness and data, all 0 when absent.
    let a = "fn post(input: PostInput) -> vec4<f32> {\n    \
        let s = surface_at(vec2<i32>(input.pixel));\n    \
        return vec4<f32>(s.normal.x, s.smoothness, s.data, 1.0);\n}\n";
    let files = [(MANIFEST, manifest), ("a.wgsl", a)]
        .map(|(n, t)| (n.to_owned(), t.as_bytes().to_vec()))
        .into();
    let report = check(&Pack::from_files(files).unwrap()).unwrap();
    let format = wgpu::TextureFormat::Rgba8Unorm;
    let frame = sdr_frame(&device, &queue);
    let mut post = NativePost::new(
        &device,
        report.stages,
        &report.manifest,
        &[],
        format,
        &frame,
        None,
    )
    .unwrap();
    let usage = wgpu::TextureUsages::RENDER_ATTACHMENT | wgpu::TextureUsages::TEXTURE_BINDING;
    let color = texture(&device, format, usage).create_view(&Default::default());
    let depth =
        texture(&device, wgpu::TextureFormat::Depth32Float, usage).create_view(&Default::default());
    let screen = texture(
        &device,
        format,
        wgpu::TextureUsages::RENDER_ATTACHMENT | wgpu::TextureUsages::COPY_SRC,
    );
    let view = screen.create_view(&Default::default());
    let buffer = device.create_buffer(&wgpu::BufferDescriptor {
        label: None,
        size: u64::from(wgpu::COPY_BYTES_PER_ROW_ALIGNMENT * 4),
        usage: wgpu::BufferUsages::MAP_READ | wgpu::BufferUsages::COPY_DST,
        mapped_at_creation: false,
    });
    // What the material stage stores, as the bits of floats: the normal +x (octahedral
    // (1, 0), two snorm16), smoothness 0.75, data 0.25 and the fragment's depth 0.5.
    let writer = device.create_shader_module(wgpu::ShaderModuleDescriptor {
        label: None,
        source: wgpu::ShaderSource::Wgsl(
            "@vertex fn vs(@builtin(vertex_index) i: u32) -> @builtin(position) vec4<f32> {
                return vec4<f32>(f32((i << 1u) & 2u) * 2.0 - 1.0, f32(i & 2u) * 2.0 - 1.0, 0.0, 1.0);
            }
            @fragment fn fs() -> @location(0) vec4<u32> {
                return bitcast<vec4<u32>>(vec4<f32>(
                    bitcast<f32>(pack2x16snorm(vec2<f32>(1.0, 0.0))), 0.75, 0.25, 0.5));
            }"
            .into(),
        ),
    });
    let writer = device.create_render_pipeline(&wgpu::RenderPipelineDescriptor {
        label: None,
        layout: None,
        vertex: wgpu::VertexState {
            module: &writer,
            entry_point: Some("vs"),
            compilation_options: Default::default(),
            buffers: &[],
        },
        primitive: Default::default(),
        depth_stencil: None,
        multisample: Default::default(),
        fragment: Some(wgpu::FragmentState {
            module: &writer,
            entry_point: Some("fs"),
            compilation_options: Default::default(),
            targets: &[Some(wgpu::ColorTargetState {
                format: super::super::native_material::SURFACE_FORMAT,
                blend: None,
                write_mask: wgpu::ColorWrites::ALL,
            })],
        }),
        multiview_mask: None,
        cache: None,
    });
    let mut read = |depth_of_world: f64| {
        let mut encoder = device.create_command_encoder(&Default::default());
        {
            let mut pass = encoder.begin_render_pass(&wgpu::RenderPassDescriptor {
                color_attachments: &[Some(wgpu::RenderPassColorAttachment {
                    view: &frame.surface_view,
                    resolve_target: None,
                    depth_slice: None,
                    ops: wgpu::Operations {
                        load: wgpu::LoadOp::Clear(wgpu::Color::TRANSPARENT),
                        store: wgpu::StoreOp::Store,
                    },
                })],
                ..Default::default()
            });
            pass.set_pipeline(&writer);
            pass.draw(0..3, 0..1);
        }
        encoder.begin_render_pass(&wgpu::RenderPassDescriptor {
            color_attachments: &[Some(wgpu::RenderPassColorAttachment {
                view: &color,
                resolve_target: None,
                depth_slice: None,
                ops: wgpu::Operations {
                    load: wgpu::LoadOp::Clear(wgpu::Color::BLACK),
                    store: wgpu::StoreOp::Store,
                },
            })],
            depth_stencil_attachment: Some(wgpu::RenderPassDepthStencilAttachment {
                view: &depth,
                depth_ops: Some(wgpu::Operations {
                    load: wgpu::LoadOp::Clear(depth_of_world as f32),
                    store: wgpu::StoreOp::Store,
                }),
                stencil_ops: None,
            }),
            ..Default::default()
        });
        post.run(
            &device,
            &mut encoder,
            (
                &color,
                &depth,
                &frame.surface_view,
                &frame.albedo_view,
                &frame.translucent_surface_view,
            ),
            &view,
            [4, 4],
            None,
            None,
        );
        encoder.copy_texture_to_buffer(
            screen.as_image_copy(),
            wgpu::TexelCopyBufferInfo {
                buffer: &buffer,
                layout: wgpu::TexelCopyBufferLayout {
                    offset: 0,
                    bytes_per_row: Some(wgpu::COPY_BYTES_PER_ROW_ALIGNMENT),
                    rows_per_image: Some(4),
                },
            },
            screen.size(),
        );
        queue.submit([encoder.finish()]);
        buffer
            .slice(..)
            .map_async(wgpu::MapMode::Read, |r| r.unwrap());
        device.poll(wgpu::PollType::wait_indefinitely()).unwrap();
        let pixel = buffer.slice(..).get_mapped_range().unwrap()[..4].to_vec();
        buffer.unmap();
        pixel
    };
    // Present where the world's depth is the stored one: +x, 0.75, 0.25, shown as light
    // (encoded: 255, 223.7, 135.8). None sits halfway between two 8-bit levels, where
    // drivers round either way.
    assert_eq!(read(0.5), [255, 224, 136, 255]);
    // Hidden by something nearer drawn since: the stored values no longer show.
    assert_eq!(read(0.25), [0, 0, 0, 255]);
}

/// The surface holds float bit patterns, some of which are NaNs (a normal's two snorm16
/// can form one). The material stage writes `bitcast<vec4<u32>>(vec4<f32>(..))`; this
/// runs that same expression (not the whole material fragment, which needs a full terrain
/// pipeline) on bits fed as integers and checks the texture holds them exactly: payloads,
/// signs and denormals included.
#[test]
fn the_surface_keeps_every_bit_of_the_floats_written_through_the_material_stage_bitcast() {
    let _gpu = crate::gfx::test_gpu::lock();
    let Some((device, queue)) = device(false) else {
        return;
    };
    let cases: [[u32; 4]; 4] = [
        [0x7fc0_1234, 0xffbf_ffff, 0x7fff_8001, 0x7f80_0001],
        [0x8000_0000, 0x0000_0001, 0x007f_ffff, 0x8000_0001],
        [0xffff_ffff, 0x7f80_0000, 0xff80_0000, 0x3f80_0000],
        [0x7fff_8001, 0x0000_0000, 0x1234_5678, 0xdead_beef],
    ];
    let mut bits = [[0u32; 4]; 16];
    bits[..4].copy_from_slice(&cases);
    let inputs = device.create_buffer(&wgpu::BufferDescriptor {
        label: None,
        size: 256,
        usage: wgpu::BufferUsages::UNIFORM | wgpu::BufferUsages::COPY_DST,
        mapped_at_creation: false,
    });
    queue.write_buffer(&inputs, 0, bytemuck::cast_slice(&bits));
    let module = device.create_shader_module(wgpu::ShaderModuleDescriptor {
        label: None,
        source: wgpu::ShaderSource::Wgsl(
            "@group(0) @binding(0) var<uniform> bits: array<vec4<u32>, 16>;
            @vertex fn vs(@builtin(vertex_index) i: u32) -> @builtin(position) vec4<f32> {
                return vec4<f32>(f32((i << 1u) & 2u) * 2.0 - 1.0, f32(i & 2u) * 2.0 - 1.0, 0.0, 1.0);
            }
            @fragment fn fs(@builtin(position) p: vec4<f32>) -> @location(0) vec4<u32> {
                let v = bitcast<vec4<f32>>(bits[u32(p.y) * 4u + u32(p.x)]);
                return bitcast<vec4<u32>>(v);
            }"
            .into(),
        ),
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
        depth_stencil: None,
        multisample: Default::default(),
        fragment: Some(wgpu::FragmentState {
            module: &module,
            entry_point: Some("fs"),
            compilation_options: Default::default(),
            targets: &[Some(wgpu::ColorTargetState {
                format: super::super::native_material::SURFACE_FORMAT,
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
            resource: inputs.as_entire_binding(),
        }],
    });
    let surface = texture(
        &device,
        super::super::native_material::SURFACE_FORMAT,
        wgpu::TextureUsages::RENDER_ATTACHMENT | wgpu::TextureUsages::COPY_SRC,
    );
    let row = u64::from(wgpu::COPY_BYTES_PER_ROW_ALIGNMENT);
    let buffer = device.create_buffer(&wgpu::BufferDescriptor {
        label: None,
        size: row * 4,
        usage: wgpu::BufferUsages::MAP_READ | wgpu::BufferUsages::COPY_DST,
        mapped_at_creation: false,
    });
    let mut encoder = device.create_command_encoder(&Default::default());
    {
        let view = surface.create_view(&Default::default());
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
        surface.as_image_copy(),
        wgpu::TexelCopyBufferInfo {
            buffer: &buffer,
            layout: wgpu::TexelCopyBufferLayout {
                offset: 0,
                bytes_per_row: Some(wgpu::COPY_BYTES_PER_ROW_ALIGNMENT),
                rows_per_image: Some(4),
            },
        },
        surface.size(),
    );
    queue.submit([encoder.finish()]);
    buffer
        .slice(..)
        .map_async(wgpu::MapMode::Read, |r| r.unwrap());
    device.poll(wgpu::PollType::wait_indefinitely()).unwrap();
    let data = buffer.slice(..).get_mapped_range().unwrap().to_vec();
    buffer.unmap();
    for (i, expected) in bits.iter().enumerate() {
        let (x, y) = (i % 4, i / 4);
        let at = y * row as usize + x * 16;
        let got: [u32; 4] = std::array::from_fn(|c| {
            u32::from_ne_bytes(data[at + c * 4..at + c * 4 + 4].try_into().unwrap())
        });
        assert_eq!(
            got.map(|v| format!("{v:08x}")),
            expected.map(|v| format!("{v:08x}")),
            "texel {x},{y}"
        );
    }
}

/// The world decoded, through a chain that passes it on or none, and
/// Horizon's tonemap or the pack's identity one, comes back encoded as it went in (within
/// an 8-bit step), at alpha 1.
#[test]
fn the_world_comes_back_through_decode_tonemap_and_encode() {
    let _gpu = crate::gfx::test_gpu::lock();
    assert!(tonemap_entries(false).contains("horizon_encode(min(horizon_sanitize(out)"));
    let Some((device, queue)) = device(true) else {
        return;
    };
    let post = "[[post]]\nfile = \"a.wgsl\"\n[[post]]\nfile = \"b.wgsl\"\n";
    let curve = "[tonemap]\nfile = \"t.wgsl\"\n";
    // A pack needs a stage: the first has only a sky, and no chain or tonemap.
    let sky = "[sky]\nfile = \"s.wgsl\"\n";
    for extra in [
        sky.into(),
        post.into(),
        curve.into(),
        format!("{post}{curve}"),
    ] {
        let manifest = format!(
            "schema = 1\nid = \"t\"\nname = \"T\"\nversion = \"1\"\napi = \"0.2\"\n{extra}"
        );
        let pass = "fn post(input: PostInput) -> vec4<f32> { return input.color; }\n";
        let identity = "fn tonemap(input: TonemapInput) -> vec3<f32> { return input.color; }\n";
        let mut files = vec![(MANIFEST, manifest.as_str())];
        if extra.contains("[[post]]") {
            files.extend([("a.wgsl", pass), ("b.wgsl", pass)]);
        }
        if extra.contains("[tonemap]") {
            files.push(("t.wgsl", identity));
        }
        if extra.contains("[sky]") {
            files.push((
                "s.wgsl",
                "fn sky(input: SkyInput) -> vec4<f32> { return input.color; }\n",
            ));
        }
        let files = files
            .into_iter()
            .map(|(n, t)| (n.to_owned(), t.as_bytes().to_vec()))
            .collect();
        let report = check(&Pack::from_files(files).unwrap()).unwrap();
        let (passes, others): (Vec<_>, Vec<_>) = report
            .stages
            .into_iter()
            .partition(|s| s.kind == StageKind::Post);
        let format = wgpu::TextureFormat::Rgba8Unorm;
        let frame =
            NativeFrame::new(&device, None, Vec::new(), Default::default(), None, false).unwrap();
        let inputs = FrameInputs {
            headroom: 1.0,
            ..Default::default()
        };
        queue.write_buffer(&frame.buffer, 0, bytemuck::bytes_of(&inputs));
        let tonemap = others.iter().find(|s| s.kind == StageKind::Tonemap);
        let mut post = NativePost::new(
            &device,
            passes,
            &report.manifest,
            &[],
            format,
            &frame,
            tonemap,
        )
        .unwrap();
        assert_eq!(post.labels().last() == Some(&"t.wgsl"), tonemap.is_some());
        let usage = wgpu::TextureUsages::RENDER_ATTACHMENT | wgpu::TextureUsages::TEXTURE_BINDING;
        let color = texture(&device, format, usage).create_view(&Default::default());
        let depth = texture(&device, wgpu::TextureFormat::Depth32Float, usage)
            .create_view(&Default::default());
        let screen = texture(
            &device,
            format,
            wgpu::TextureUsages::RENDER_ATTACHMENT | wgpu::TextureUsages::COPY_SRC,
        );
        let mut encoder = device.create_command_encoder(&Default::default());
        let clear = wgpu::Color {
            r: 0.8,
            g: 0.4,
            b: 0.2,
            a: 0.5,
        };
        drop(encoder.begin_render_pass(&wgpu::RenderPassDescriptor {
            color_attachments: &[Some(wgpu::RenderPassColorAttachment {
                view: &color,
                resolve_target: None,
                depth_slice: None,
                ops: wgpu::Operations {
                    load: wgpu::LoadOp::Clear(clear),
                    store: wgpu::StoreOp::Store,
                },
            })],
            ..Default::default()
        }));
        let view = screen.create_view(&Default::default());
        let world = (
            &color,
            &depth,
            &frame.surface_view,
            &frame.albedo_view,
            &frame.translucent_surface_view,
        );
        post.run(&device, &mut encoder, world, &view, [4, 4], None, None);
        let buffer = crate::gfx::copy_frame(&device, &mut encoder, &screen, [4, 4]);
        queue.submit([encoder.finish()]);
        buffer
            .slice(..)
            .map_async(wgpu::MapMode::Read, |r| r.unwrap());
        device.poll(wgpu::PollType::wait_indefinitely()).unwrap();
        let pixel = buffer.slice(..).get_mapped_range().unwrap()[..4].to_vec();
        let want = [204, 102, 51, 255];
        assert!(
            pixel
                .iter()
                .zip(want)
                .all(|(&got, want)| got.abs_diff(want) <= 1),
            "{extra}: {pixel:?}"
        );
    }
}

/// A pack without `[[post]]` whose `[tonemap]` returns its input, over an SDR frame: its
/// output is the world it reads, or the world the renderer resolved in its place.
fn identity_tonemap_pack(
    device: &wgpu::Device,
    queue: &wgpu::Queue,
    format: wgpu::TextureFormat,
) -> (NativePost, NativeFrame) {
    let identity = "fn tonemap(input: TonemapInput) -> vec3<f32> { return input.color; }\n";
    tonemap_pack(device, queue, format, identity)
}

/// The check's report of a pack without `[[post]]` whose `[tonemap]` is `tonemap` (none:
/// Horizon's).
fn tonemap_report(tonemap: Option<&str>) -> horizon_shader_api::Report {
    let stage = if tonemap.is_some() {
        "[tonemap]\nfile = \"t.wgsl\"\n"
    } else {
        ""
    };
    let manifest = format!(
        "schema = 1\nid = \"t\"\nname = \"T\"\nversion = \"1\"\napi = \"0.2\"\n\
         [sky]\nfile = \"s.wgsl\"\n{stage}"
    );
    let sky = "fn sky(input: SkyInput) -> vec4<f32> { return input.color; }\n";
    let files = [(MANIFEST, manifest.as_str()), ("s.wgsl", sky)]
        .into_iter()
        .chain(tonemap.map(|t| ("t.wgsl", t)))
        .map(|(n, t)| (n.to_owned(), t.as_bytes().to_vec()))
        .collect();
    check(&Pack::from_files(files).unwrap()).unwrap()
}

/// A pack without `[[post]]` whose `[tonemap]` is `tonemap`, over an SDR frame.
fn tonemap_pack(
    device: &wgpu::Device,
    queue: &wgpu::Queue,
    format: wgpu::TextureFormat,
    tonemap: &str,
) -> (NativePost, NativeFrame) {
    let report = tonemap_report(Some(tonemap));
    let tonemap = report.stages.iter().find(|s| s.kind == StageKind::Tonemap);
    let frame = sdr_frame(device, queue);
    let post = NativePost::new(
        device,
        Vec::new(),
        &report.manifest,
        &[],
        format,
        &frame,
        tonemap,
    )
    .unwrap();
    assert!(!post.chain());
    (post, frame)
}

/// A square world of `size` in RGBA8, black left of the diagonal moved right by `shift`
/// and white from it on: a staircase edge.
fn staircase(size: u32, shift: u32) -> Vec<u8> {
    (0..size * size)
        .flat_map(|i| {
            let v = if i % size >= i / size + shift { 255 } else { 0 };
            [v, v, v, 255]
        })
        .collect()
}

/// The rows of the square `screen` of `size`, once the commands in `encoder` ran.
fn read_screen(
    device: &wgpu::Device,
    queue: &wgpu::Queue,
    mut encoder: wgpu::CommandEncoder,
    screen: &wgpu::Texture,
    size: u32,
) -> Vec<u8> {
    let buffer = crate::gfx::copy_frame(device, &mut encoder, screen, [size, size]);
    queue.submit([encoder.finish()]);
    buffer
        .slice(..)
        .map_async(wgpu::MapMode::Read, |r| r.unwrap());
    device.poll(wgpu::PollType::wait_indefinitely()).unwrap();
    let row = crate::gfx::padded_row(size) as usize;
    let mapped = buffer.slice(..).get_mapped_range().unwrap();
    (0..size as usize)
        .flat_map(|y| mapped[y * row..y * row + size as usize * 4].to_vec())
        .collect()
}

#[test]
fn end_flash_is_read_by_a_native_pack_on_the_gpu() {
    let _gpu = crate::gfx::test_gpu::lock();
    let Some((device, queue)) = device(true) else {
        return;
    };
    let format = wgpu::TextureFormat::Rgba8Unorm;
    let tonemap = "
fn tonemap(input: TonemapInput) -> vec3<f32> {
let normal = select(vec3<f32>(-1.0, 0.0, 0.0), vec3<f32>(1.0, 0.0, 0.0), input.uv.x < 0.5);
let facing = max(0.0, dot(normal, frame.end_flash_direction));
return vec3<f32>(facing * frame.end_flash);
}";
    let (mut post, native) = tonemap_pack(&device, &queue, format, tonemap);
    let usage = wgpu::TextureUsages::RENDER_ATTACHMENT | wgpu::TextureUsages::TEXTURE_BINDING;
    let world = texture(&device, format, usage).create_view(&Default::default());
    let depth =
        texture(&device, wgpu::TextureFormat::Depth32Float, usage).create_view(&Default::default());
    let screen = texture(&device, format, usage | wgpu::TextureUsages::COPY_SRC);
    let view = screen.create_view(&Default::default());
    let hud = crate::hud::HudBatch::scratch([4, 4]);
    let mut frame = crate::gfx::pack_uniforms::initial_history_tests::frame(&hud);
    frame.pack.end_flash_direction = Vec3::X * 100.0;
    for intensity in [0.0, 1.0] {
        frame.pack.end_flash = intensity;
        let mut inputs =
            super::frame_inputs(&frame, [4, 4], Mat4::IDENTITY, 0.0, 0, None, (0.0, None));
        inputs.headroom = 1.0;
        queue.write_buffer(&native.buffer, 0, bytemuck::bytes_of(&inputs));
        let mut encoder = device.create_command_encoder(&Default::default());
        post.run(
            &device,
            &mut encoder,
            (
                &world,
                &depth,
                &native.surface_view,
                &native.albedo_view,
                &native.translucent_surface_view,
            ),
            &view,
            [4, 4],
            None,
            None,
        );
        let pixels = read_screen(&device, &queue, encoder, &screen, 4);
        let lit = if intensity > 0.0 { 255 } else { 0 };
        let (rows, remainder) = pixels.as_chunks::<16>();
        assert!(remainder.is_empty());
        assert_eq!(rows.len(), 4);
        for row in rows {
            assert_eq!(&row[..4], &[lit, lit, lit, 255]);
            assert_eq!(&row[12..], &[0, 0, 0, 255]);
        }
    }
}

/// A pack without `[[post]]` shows the player's FXAA when the renderer hands it the world
/// resolved (#16126): a staircase edge comes out blended, and without the resolve the
/// output is the world exactly.
#[test]
fn a_pack_without_a_chain_shows_the_world_through_fxaa_only_when_it_is_on() {
    let _gpu = crate::gfx::test_gpu::lock();
    let Some((device, queue)) = device(true) else {
        return;
    };
    let format = wgpu::TextureFormat::Rgba8Unorm;
    let (mut post, frame) = identity_tonemap_pack(&device, &queue, format);
    // An 8×8 world with a staircase edge.
    const SIZE: u32 = 8;
    let world_pixels = staircase(SIZE, 0);
    let sized = |format, usage| {
        device.create_texture(&wgpu::TextureDescriptor {
            label: None,
            size: wgpu::Extent3d {
                width: SIZE,
                height: SIZE,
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
    let usage = wgpu::TextureUsages::RENDER_ATTACHMENT | wgpu::TextureUsages::TEXTURE_BINDING;
    let world = sized(format, usage | wgpu::TextureUsages::COPY_DST);
    queue.write_texture(
        world.as_image_copy(),
        &world_pixels,
        wgpu::TexelCopyBufferLayout {
            offset: 0,
            bytes_per_row: Some(SIZE * 4),
            rows_per_image: None,
        },
        world.size(),
    );
    let world = world.create_view(&Default::default());
    let depth = sized(wgpu::TextureFormat::Depth32Float, usage).create_view(&Default::default());
    let screen = sized(format, usage | wgpu::TextureUsages::COPY_SRC);
    let screen_view = screen.create_view(&Default::default());
    // The renderer's resolve: `world_post` with FXAA on, onto its world-sized target.
    let mut world_post = crate::gfx::world_post::Post::new(&device, format);
    world_post.antialias = true;
    assert!(
        (world_post.prepare(&device, [SIZE, SIZE], true, false)).is_some(),
        "a pack's world has a target"
    );
    let resolved = world_post.resolved(&device).unwrap();
    let mut show = |fxaa: bool| {
        let mut encoder = device.create_command_encoder(&Default::default());
        if fxaa {
            let group = world_post.bind(&device, &world);
            world_post.finish_with(&mut encoder, &resolved, &group, None);
        }
        let size = [SIZE, SIZE];
        let inputs = (
            &world,
            &depth,
            &frame.surface_view,
            &frame.albedo_view,
            &frame.translucent_surface_view,
        );
        post.run_chain(&device, &mut encoder, inputs, size, size, size, None, None);
        let resolved = fxaa.then_some(&resolved);
        post.run_display(&device, &mut encoder, &screen_view, resolved, None);
        read_screen(&device, &queue, encoder, &screen, SIZE)
    };
    let off = show(false);
    assert_eq!(
        off, world_pixels,
        "without the resolve the output is the world"
    );
    let on = show(true);
    let blended = on.chunks(4).filter(|p| (16..=239).contains(&p[0])).count();
    assert!(blended > 0, "FXAA left the edge as it was: {on:?}");
}

/// A pack without `[[post]]` shows the player's TAA when the renderer hands it TAA's
/// history (#16126): the first frame after a reset is the world exactly, and the next,
/// drawn with another jitter that moved the edge a pixel, comes out blended with it.
#[test]
fn a_pack_without_a_chain_shows_the_world_through_taa() {
    use glam::DVec3;
    let _gpu = crate::gfx::test_gpu::lock();
    let Some((device, queue)) = device(true) else {
        eprintln!("TAA under a pack GPU skipped: no test device");
        return;
    };
    let format = wgpu::TextureFormat::Rgba8Unorm;
    let mut world_post = crate::gfx::world_post::Post::new(&device, format);
    if !world_post.supports_taa() {
        crate::gfx::test_gpu::skip_or_fail("TAA unsupported");
        return;
    }
    world_post.taa = true;
    world_post.hold_upscale(true);
    let (mut post, frame) = identity_tonemap_pack(&device, &queue, format);
    const SIZE: u32 = 8;
    let window = [SIZE, SIZE];
    let sized = |usage| {
        device.create_texture(&wgpu::TextureDescriptor {
            label: None,
            size: wgpu::Extent3d {
                width: SIZE,
                height: SIZE,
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
    let source = sized(wgpu::TextureUsages::TEXTURE_BINDING | wgpu::TextureUsages::COPY_DST);
    let source_view = source.create_view(&Default::default());
    let screen = sized(wgpu::TextureUsages::RENDER_ATTACHMENT | wgpu::TextureUsages::COPY_SRC);
    let screen_view = screen.create_view(&Default::default());
    let mut show = |pixels: &[u8]| {
        world_post.jitter(window, true, false, Mat4::IDENTITY, DVec3::ZERO, None);
        let (color, depth) = world_post.prepare(&device, window, true, false).unwrap();
        queue.write_texture(
            source.as_image_copy(),
            pixels,
            wgpu::TexelCopyBufferLayout {
                offset: 0,
                bytes_per_row: Some(SIZE * 4),
                rows_per_image: None,
            },
            source.size(),
        );
        // The world as drawn this frame, copied onto the target TAA reads.
        let mut encoder = device.create_command_encoder(&Default::default());
        let group = world_post.bind(&device, &source_view);
        world_post.finish_with(&mut encoder, &color, &group, None);
        let resolved = world_post.resolve_taa(&device, &queue, &mut encoder, None);
        let resolved = resolved.expect("TAA resolves the pack's world");
        let inputs = (
            &color,
            &depth,
            &frame.surface_view,
            &frame.albedo_view,
            &frame.translucent_surface_view,
        );
        post.run_chain(
            &device,
            &mut encoder,
            inputs,
            window,
            window,
            window,
            None,
            None,
        );
        post.run_display(&device, &mut encoder, &screen_view, Some(&resolved), None);
        read_screen(&device, &queue, encoder, &screen, SIZE)
    };
    let first = staircase(SIZE, 0);
    assert_eq!(show(&first), first, "the reset frame is the world");
    let next = show(&staircase(SIZE, 1));
    let blended = next
        .chunks(4)
        .filter(|p| (16..=239).contains(&p[0]))
        .count();
    assert!(blended > 0, "TAA kept nothing of the first frame: {next:?}");
}

/// TAA upscales the world only under a pack whose `[tonemap]` can't tell (#16126):
/// Horizon's and one reading `input.color` can't; one reading `previous`, itself or
/// through a function it calls, would find it larger than the world.
#[test]
fn taa_upscales_only_under_a_tonemap_that_never_reads_previous() {
    let lets = |tonemap: Option<&str>| {
        let report = tonemap_report(tonemap);
        let stage = report.stages.iter().find(|s| s.kind == StageKind::Tonemap);
        assert_eq!(stage.is_some(), tonemap.is_some());
        tonemap_lets_taa_upscale(stage)
    };
    assert!(lets(None));
    assert!(lets(Some(
        "fn tonemap(input: TonemapInput) -> vec3<f32> { return input.color * 0.5; }\n"
    )));
    assert!(!lets(Some(READS_PREVIOUS)));
    assert!(!lets(Some(
        "fn around(uv: vec2<f32>) -> vec3<f32> {\n\
         \x20   return textureSampleLevel(previous, linear_sampler, uv, 0.0).rgb;\n}\n\
         fn tonemap(input: TonemapInput) -> vec3<f32> { return around(input.uv); }\n"
    )));
}

/// A `[tonemap]` that reads `previous` itself, at the pixel's `uv`.
const READS_PREVIOUS: &str = "fn tonemap(input: TonemapInput) -> vec3<f32> {\n\
    \x20   return textureSampleLevel(previous, nearest_sampler, input.uv, 0.0).rgb;\n}\n";

/// A square texture of `size` in `format`, for `usage`.
fn square(
    device: &wgpu::Device,
    size: u32,
    format: wgpu::TextureFormat,
    usage: wgpu::TextureUsages,
) -> wgpu::Texture {
    device.create_texture(&wgpu::TextureDescriptor {
        label: None,
        size: wgpu::Extent3d {
            width: size,
            height: size,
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
}

/// One frame of a pack without `[[post]]` through the renderer's resolve slot, as
/// `Renderer::render` runs it: `world_post` jitters and prepares for an 8×8 window, the
/// square world `pixels` is drawn onto its target, TAA resolves it (`resolve_taa`) and
/// the pack's output reads that, decoded at `resolved_size`, onto the window. Returns the
/// window's rows and what TAA resolved.
fn through_taa(
    device: &wgpu::Device,
    queue: &wgpu::Queue,
    (post, frame): (&mut NativePost, &NativeFrame),
    world_post: &mut crate::gfx::world_post::Post,
    pixels: &[u8],
) -> (Vec<u8>, wgpu::TextureView) {
    use glam::DVec3;
    const WINDOW: u32 = 8;
    let format = wgpu::TextureFormat::Rgba8Unorm;
    let window = [WINDOW, WINDOW];
    world_post.jitter(window, true, false, Mat4::IDENTITY, DVec3::ZERO, None);
    let (color, depth) = world_post.prepare(device, window, true, false).unwrap();
    let size = world_post.size().unwrap();
    let usage = wgpu::TextureUsages::TEXTURE_BINDING | wgpu::TextureUsages::COPY_DST;
    let source = square(device, size[0], format, usage);
    queue.write_texture(
        source.as_image_copy(),
        pixels,
        wgpu::TexelCopyBufferLayout {
            offset: 0,
            bytes_per_row: Some(size[0] * 4),
            rows_per_image: None,
        },
        source.size(),
    );
    let usage = wgpu::TextureUsages::RENDER_ATTACHMENT | wgpu::TextureUsages::COPY_SRC;
    let screen = square(device, WINDOW, format, usage);
    let screen_view = screen.create_view(&Default::default());
    let mut encoder = device.create_command_encoder(&Default::default());
    let group = world_post.bind(device, &source.create_view(&Default::default()));
    world_post.finish_with(&mut encoder, &color, &group, None);
    let resolved = world_post.resolve_taa(device, queue, &mut encoder, None);
    let resolved = resolved.expect("TAA resolves the pack's world");
    let display = world_post.resolved_size().unwrap();
    let inputs = (
        &color,
        &depth,
        &frame.surface_view,
        &frame.albedo_view,
        &frame.translucent_surface_view,
    );
    post.run_chain(
        device,
        &mut encoder,
        inputs,
        size,
        display,
        window,
        None,
        None,
    );
    post.run_display(device, &mut encoder, &screen_view, Some(&resolved), None);
    (
        read_screen(device, queue, encoder, &screen, WINDOW),
        resolved,
    )
}

/// Under a pack whose `[tonemap]` never reads `previous`, TAA upscales as without a pack
/// (#16126): a 4×4 world at the Upscaling ratio 2 is resolved and sharpened at 8×8, the
/// window's size, before the decode. On the second frame, whose history blend leaves the
/// edge between its two sides (the reset frame copies the world's nearest pixels, which
/// CAS's clamp leaves as they are), a midtone edge (black and white leave CAS no room)
/// comes out differently at the Upscaling Sharpness 0 and 100%, while the flat corners
/// stay as they are.
#[test]
fn a_pack_without_a_chain_shows_taa_s_upscaled_and_sharpened_world() {
    let _gpu = crate::gfx::test_gpu::lock();
    let Some((device, queue)) = device(true) else {
        eprintln!("TAA upscaling under a pack GPU skipped: no test device");
        return;
    };
    let format = wgpu::TextureFormat::Rgba8Unorm;
    if !crate::gfx::world_post::Post::new(&device, format).supports_taa() {
        crate::gfx::test_gpu::skip_or_fail("TAA unsupported");
        return;
    }
    // A 4×4 staircase edge from 64 below the diagonal to 192 on and above it.
    let world: Vec<u8> = staircase(4, 0)
        .chunks(4)
        .flat_map(|p| {
            let v = if p[0] == 255 { 192 } else { 64 };
            [v, v, v, 255]
        })
        .collect();
    let (mut post, frame) = identity_tonemap_pack(&device, &queue, format);
    assert!(post.upscalable());
    // A fresh resolve each: the same jitters, the history's first frame and its second.
    let mut shown = |sharpness| {
        let mut world_post = crate::gfx::world_post::Post::new(&device, format);
        world_post.taa = true;
        world_post.upscale = 2.0;
        world_post.set_sharpness(&device, sharpness);
        through_taa(
            &device,
            &queue,
            (&mut post, &frame),
            &mut world_post,
            &world,
        );
        let pack = (&mut post, &frame);
        let (rows, resolved) = through_taa(&device, &queue, pack, &mut world_post, &world);
        assert_eq!(world_post.size(), Some([4, 4]));
        let texture = resolved.texture();
        assert_eq!([texture.width(), texture.height()], [8, 8]);
        assert_eq!(post.display.scene.as_ref().map(|s| s.0), Some([8, 8]));
        rows
    };
    let soft = shown(0.0);
    let sharp = shown(1.0);
    assert_ne!(
        soft, sharp,
        "the sharpening left the midtone edge as it was"
    );
    // Top right and bottom left, far from the edge, are flat in both.
    for (x, y, v) in [(7, 0, 192), (0, 7, 64)] {
        let at = |rows: &[u8]| rows[(y * 8 + x) * 4];
        assert!(at(&soft).abs_diff(v) <= 1, "{soft:?}");
        assert!(at(&sharp).abs_diff(v) <= 1, "{sharp:?}");
    }
}

/// Under a pack whose `[tonemap]` reads `previous`, TAA's upscaling is held
/// (`hold_upscale`): at the Upscaling ratio 2 its 4×4 world (an 8×8 window at scale 0.5)
/// keeps a 4×4 history, nothing sharpens it, and `previous` is the world's 4×4 picture.
#[test]
fn a_tonemap_that_reads_previous_keeps_taa_at_the_world_s_size() {
    let _gpu = crate::gfx::test_gpu::lock();
    let Some((device, queue)) = device(true) else {
        eprintln!("TAA upscale hold under a pack GPU skipped: no test device");
        return;
    };
    let format = wgpu::TextureFormat::Rgba8Unorm;
    let mut world_post = crate::gfx::world_post::Post::new(&device, format);
    if !world_post.supports_taa() {
        crate::gfx::test_gpu::skip_or_fail("TAA unsupported");
        return;
    }
    world_post.taa = true;
    world_post.scale = 0.5;
    world_post.upscale = 2.0;
    let (mut post, frame) = tonemap_pack(&device, &queue, format, READS_PREVIOUS);
    assert!(!post.upscalable());
    // What `replace_executor` holds for it (`engine_resolve` without `engine_upscale`).
    world_post.hold_upscale(true);
    let pack = (&mut post, &frame);
    let world = staircase(4, 0);
    let (_, resolved) = through_taa(&device, &queue, pack, &mut world_post, &world);
    assert_eq!(world_post.size(), Some([4, 4]));
    let texture = resolved.texture();
    let history = wgpu::TextureFormat::Rgba16Float;
    assert_eq!(
        ([texture.width(), texture.height()], texture.format()),
        ([4, 4], history),
        "TAA's history, unsharpened"
    );
    assert_eq!(post.display.scene.as_ref().map(|s| s.0), Some([4, 4]));
}

/// A pack's `Frame` describes the HDR display its picture goes to, and SDR
/// without one: `hdr` 0, `headroom` 1, `paper_white` and `peak` 80, `black_level` 0.
#[test]
fn the_frame_describes_the_display_it_goes_to() {
    let _gpu = crate::gfx::test_gpu::lock();
    let Some((device, _)) = device(false) else {
        return;
    };
    let hud = crate::hud::HudBatch::scratch([4, 4]);
    let frame = crate::gfx::pack_uniforms::initial_history_tests::frame(&hud);
    let mut native =
        NativeFrame::new(&device, None, Vec::new(), Default::default(), None, false).unwrap();
    let fields = |i: &FrameInputs| (i.hdr, i.headroom, i.paper_white, i.peak, i.black_level);
    assert_eq!(
        fields(&native.next_inputs(&frame, [4, 4], SDR)),
        (0, 1.0, 80.0, 80.0, 0.0)
    );
    let hdr = |headroom, paper_white, peak, black_level| DisplayValues {
        hdr: true,
        headroom,
        paper_white,
        peak,
        black_level,
    };
    assert_eq!(
        fields(&native.next_inputs(&frame, [4, 4], hdr(4.0, 250.0, 1000.0, 0.05))),
        (1, 4.0, 250.0, 1000.0, 0.05)
    );
    // Read every frame: a change of display shows on the next one.
    let next = native.next_inputs(&frame, [4, 4], hdr(2.0, 300.0, 600.0, 0.0));
    assert_eq!(fields(&next).1, 2.0);
    assert_eq!(fields(&native.next_inputs(&frame, [4, 4], SDR)).0, 0);
}

fn read_test_row(
    device: &wgpu::Device,
    queue: &wgpu::Queue,
    mut encoder: wgpu::CommandEncoder,
    texture: &wgpu::Texture,
    width: u32,
) -> wgpu::Buffer {
    let buffer = device.create_buffer(&wgpu::BufferDescriptor {
        label: None,
        size: 256,
        usage: wgpu::BufferUsages::COPY_DST | wgpu::BufferUsages::MAP_READ,
        mapped_at_creation: false,
    });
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
        wgpu::Extent3d {
            width,
            height: 1,
            depth_or_array_layers: 1,
        },
    );
    queue.submit([encoder.finish()]);
    buffer.map_async(wgpu::MapMode::Read, .., |r| r.unwrap());
    device.poll(wgpu::PollType::wait_indefinitely()).unwrap();
    buffer
}

/// On the layered HDR frame a pack's light is tone mapped once: by Horizon's curve,
/// the one HDR without a pack uses, when the pack has no `[tonemap]`, else by the pack's
/// alone, held to the headroom. In SDR Horizon's is a clip at white. An HDR output switched
/// to scRGB and back to HDR10 (`Hdr::retargeted`) maps it once all the same.
#[test]
fn a_pack_is_tone_mapped_once_by_its_own_curve_or_horizons() {
    let _gpu = crate::gfx::test_gpu::lock();
    let Some((device, queue)) = device(true) else {
        return;
    };
    // Light 8 times paper white, as the world's float frame stores it, in gamma.
    let light = 8.0f32;
    let (paper, peak) = (203.0, 1000.0);
    let headroom = peak / paper;
    // The picture shown for that light, in linear light: (a pack's [tonemap], HDR, the
    // output switched).
    let shown = |pack_curve: bool, hdr: bool, switched: bool| {
        let (stage, file, source) = if pack_curve {
            (
                "[tonemap]",
                "t.wgsl",
                "fn tonemap(input: TonemapInput) -> vec3<f32> { return input.color; }\n",
            )
        } else {
            (
                "[sky]",
                "s.wgsl",
                "fn sky(input: SkyInput) -> vec4<f32> { return input.color; }\n",
            )
        };
        let manifest = format!(
            "schema = 1\nid = \"t\"\nname = \"T\"\nversion = \"1\"\napi = \"0.2\"\n\
             {stage}\nfile = \"{file}\"\n"
        );
        let files = [(MANIFEST, manifest.as_str()), (file, source)]
            .into_iter()
            .map(|(n, t)| (n.to_owned(), t.as_bytes().to_vec()))
            .collect();
        let report = check(&Pack::from_files(files).unwrap()).unwrap();
        let tonemap = report.stages.iter().find(|s| s.kind == StageKind::Tonemap);
        let format = wgpu::TextureFormat::Rgba16Float;
        let frame =
            NativeFrame::new(&device, None, Vec::new(), Default::default(), None, false).unwrap();
        let inputs = FrameInputs {
            hdr: u32::from(hdr),
            headroom: if hdr { headroom } else { 1.0 },
            ..Default::default()
        };
        queue.write_buffer(&frame.buffer, 0, bytemuck::bytes_of(&inputs));
        let mut post = NativePost::new(
            &device,
            Vec::new(),
            &report.manifest,
            &[],
            format,
            &frame,
            tonemap,
        )
        .unwrap();
        assert_eq!(post.tonemaps(), pack_curve);
        let mut display = super::super::hdr::Hdr::new(
            &device,
            &queue,
            format,
            super::super::hdr::Output::Pq,
            true,
        );
        (display.paper_white, display.peak) = (paper, peak);
        // As the renderer has it under a pack that draws: Horizon lights none of it.
        display.lighting = false;
        if switched {
            use super::super::hdr::Output::{Pq, ScRgb};
            display = display.retargeted(&device, &queue, ScRgb);
            display = display.retargeted(&device, &queue, Pq);
        }
        let mut screen = display.frame(&device, [4, 4]);
        let usage = wgpu::TextureUsages::RENDER_ATTACHMENT | wgpu::TextureUsages::TEXTURE_BINDING;
        let color = texture(&device, format, usage);
        let depth = texture(&device, wgpu::TextureFormat::Depth32Float, usage);
        let [color, depth] = [&color, &depth].map(|t| t.create_view(&Default::default()));
        let mut encoder = device.create_command_encoder(&Default::default());
        let g = f64::from(light.powf(1.0 / 2.2));
        drop(encoder.begin_render_pass(&wgpu::RenderPassDescriptor {
            color_attachments: &[Some(wgpu::RenderPassColorAttachment {
                view: &color,
                resolve_target: None,
                depth_slice: None,
                ops: wgpu::Operations {
                    load: wgpu::LoadOp::Clear(wgpu::Color {
                        r: g,
                        g,
                        b: g,
                        a: 1.0,
                    }),
                    store: wgpu::StoreOp::Store,
                },
            })],
            ..Default::default()
        }));
        let view = screen.create_view(&Default::default());
        let world = (
            &color,
            &depth,
            &frame.surface_view,
            &frame.albedo_view,
            &frame.translucent_surface_view,
        );
        post.run(&device, &mut encoder, world, &view, [4, 4], None, None);
        // The renderer's rule, then its curve, as it runs them after the pack's chain.
        if crate::gfx::horizon_tone_curve(hdr, true, post.tonemaps()) {
            display.begin(&queue, true);
            if let Some((tonemapped, _)) = display.tonemap(&mut encoder, None) {
                screen = tonemapped;
            }
        }
        let buffer = read_test_row(&device, &queue, encoder, &screen, 1);
        let bytes = buffer.get_mapped_range(..).unwrap();
        half::f16::from_le_bytes([bytes[0], bytes[1]])
            .to_f32()
            .powf(2.2)
    };
    let near = |got: f32, want: f32| (got - want).abs() <= 0.01 * want;
    // Horizon's curve once: BT.2390's EETF at 203 and 1000 nits puts light 8 at 4.82
    // (worked out apart from the shader, as in the HDR tone curve's own test). Clipped at
    // the headroom first, or mapped twice, it would land lower.
    for switched in [false, true] {
        let horizon = shown(false, true, switched);
        assert!(near(horizon, 4.82043), "{switched}: {horizon}");
        // The pack's identity curve alone: the light held to the headroom, not eased again.
        let pack = shown(true, true, switched);
        assert!(near(pack, headroom), "{switched}: {pack}");
    }
    // SDR: a clip at white, the pack's or Horizon's.
    for pack_curve in [false, true] {
        let sdr = shown(pack_curve, false, false);
        assert!(near(sdr, 1.0), "{pack_curve}: {sdr}");
    }
}

/// `Decoder::with_alpha(..., true)` (used for the water mirror) keeps sky texels at alpha 0
/// and terrain texels at alpha 1, while `Decoder::new` forces alpha 1; the colour decodes
/// the same either way, so a pack reading `reflection.rgb` sees what it saw before.
#[test]
fn mirror_decoder_keeps_transparent_sky_alpha() {
    let _gpu = crate::gfx::test_gpu::lock();
    let Some((device, queue)) = device(true) else {
        return;
    };
    let src = device.create_texture(&wgpu::TextureDescriptor {
        label: None,
        size: wgpu::Extent3d {
            width: 2,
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
    // Texel 0: sky (alpha 0); texel 1: terrain (alpha 255).
    queue.write_texture(
        src.as_image_copy(),
        &[100, 150, 200, 0, 128, 255, 64, 255],
        wgpu::TexelCopyBufferLayout {
            offset: 0,
            bytes_per_row: Some(8),
            rows_per_image: None,
        },
        wgpu::Extent3d {
            width: 2,
            height: 1,
            depth_or_array_layers: 1,
        },
    );
    let src_view = src.create_view(&Default::default());
    let read_alphas = |keep_alpha: bool| -> [f32; 8] {
        let dst = device.create_texture(&wgpu::TextureDescriptor {
            label: None,
            size: wgpu::Extent3d {
                width: 2,
                height: 1,
                depth_or_array_layers: 1,
            },
            mip_level_count: 1,
            sample_count: 1,
            dimension: wgpu::TextureDimension::D2,
            format: INTERMEDIATE,
            usage: wgpu::TextureUsages::RENDER_ATTACHMENT | wgpu::TextureUsages::COPY_SRC,
            view_formats: &[],
            texture_binding_view_dimension: None,
        });
        let dst_view = dst.create_view(&Default::default());
        let mut encoder = device.create_command_encoder(&Default::default());
        Decoder::with_alpha(&device, false, keep_alpha).run(
            &device,
            &mut encoder,
            &src_view,
            &dst_view,
        );
        let buffer = read_test_row(&device, &queue, encoder, &dst, 2);
        let bytes = buffer.get_mapped_range(..).unwrap();
        std::array::from_fn(|i| half::f16::from_le_bytes([bytes[2 * i], bytes[2 * i + 1]]).to_f32())
    };
    let (kept, opaque) = (read_alphas(true), read_alphas(false));
    assert_eq!((kept[3], kept[7]), (0.0, 1.0));
    assert_eq!((opaque[3], opaque[7]), (1.0, 1.0));
    let rgb = |t: [f32; 8]| [t[0], t[1], t[2], t[4], t[5], t[6]];
    assert_eq!(rgb(kept), rgb(opaque));
    assert!(kept[0] > 0.0, "the sky's colour stays: {kept:?}");
}

/// The water mirror's sky over its clear (the fog colour at alpha 0) writes the colour it
/// wrote before, when the clear was opaque and the sky drawn without a blend, and leaves
/// alpha 0: a pack reading `reflection.rgb` sees the same sky.
#[test]
fn the_mirror_sky_keeps_its_colour_and_alpha_0() {
    let _gpu = crate::gfx::test_gpu::lock();
    let Some((device, queue)) = device(false) else {
        return;
    };
    let shader = device.create_shader_module(wgpu::ShaderModuleDescriptor {
        label: None,
        source: wgpu::ShaderSource::Wgsl(
            "@vertex fn vs(@builtin(vertex_index) i: u32) -> @builtin(position) vec4<f32> {
return vec4<f32>(vec2<f32>(f32((i << 1u) & 2u), f32(i & 2u)) * 2.0 - 1.0, 0.0, 1.0);
}
@fragment fn fs() -> @location(0) vec4<f32> { return vec4<f32>(0.8, 0.6, 0.4, 1.0); }
"
            .into(),
        ),
    });
    let format = wgpu::TextureFormat::Rgba8Unorm;
    let draw = |clear_alpha: f64, blend: Option<wgpu::BlendState>| {
        let pipeline = device.create_render_pipeline(&wgpu::RenderPipelineDescriptor {
            label: None,
            layout: None,
            vertex: wgpu::VertexState {
                module: &shader,
                entry_point: Some("vs"),
                compilation_options: Default::default(),
                buffers: &[],
            },
            primitive: Default::default(),
            depth_stencil: None,
            multisample: Default::default(),
            fragment: Some(wgpu::FragmentState {
                module: &shader,
                entry_point: Some("fs"),
                compilation_options: Default::default(),
                targets: &[Some(wgpu::ColorTargetState {
                    format,
                    blend,
                    write_mask: wgpu::ColorWrites::ALL,
                })],
            }),
            multiview_mask: None,
            cache: None,
        });
        let target = device.create_texture(&wgpu::TextureDescriptor {
            label: None,
            size: wgpu::Extent3d {
                width: 1,
                height: 1,
                depth_or_array_layers: 1,
            },
            mip_level_count: 1,
            sample_count: 1,
            dimension: wgpu::TextureDimension::D2,
            format,
            usage: wgpu::TextureUsages::RENDER_ATTACHMENT | wgpu::TextureUsages::COPY_SRC,
            view_formats: &[],
            texture_binding_view_dimension: None,
        });
        let view = target.create_view(&Default::default());
        let mut encoder = device.create_command_encoder(&Default::default());
        {
            let mut pass = encoder.begin_render_pass(&wgpu::RenderPassDescriptor {
                color_attachments: &[Some(wgpu::RenderPassColorAttachment {
                    view: &view,
                    resolve_target: None,
                    depth_slice: None,
                    ops: wgpu::Operations {
                        load: wgpu::LoadOp::Clear(wgpu::Color {
                            r: 0.2,
                            g: 0.4,
                            b: 0.6,
                            a: clear_alpha,
                        }),
                        store: wgpu::StoreOp::Store,
                    },
                })],
                ..Default::default()
            });
            pass.set_pipeline(&pipeline);
            pass.draw(0..3, 0..1);
        }
        let buffer = read_test_row(&device, &queue, encoder, &target, 1);
        let bytes = buffer.get_mapped_range(..).unwrap();
        [bytes[0], bytes[1], bytes[2], bytes[3]]
    };
    let before = draw(1.0, None);
    let now = draw(0.0, Some(MIRROR_SKY_BLEND));
    assert_eq!(before[..3], now[..3], "{before:?} {now:?}");
    assert_eq!((before[3], now[3]), (255, 0));
    assert_eq!(before[..3], [204, 153, 102], "the sky drawn, not the clear");
}
