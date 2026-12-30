use super::*;
use horizon_assets::{
    bake::bake_flat_face,
    model::{Direction, Material},
};

fn face() -> BakedFace {
    BakedFace::new(
        bake_flat_face(
            [0.0; 3],
            [16.0; 3],
            [0.0, 0.0, 16.0, 16.0],
            Direction::South,
            Material {
                sprite: "test:source".into(),
                force_translucent: false,
            },
            -1,
        )
        .unwrap(),
        7,
        true,
        false,
        None,
    )
}
fn sprite(name: &str) -> Option<u32> {
    match name {
        "test:source" => Some(7),
        "test:target" => Some(11),
        _ => None,
    }
}
fn draw(
    faces: &[BakedFace],
    pose: Mat4,
    options: NativeModelRenderOptions<'_>,
) -> (bool, Vec<Vertex>) {
    let mut output = Vec::new();
    let accepted = draw_model(faces, pose, 0xf0f0, options, sprite, |v| output.push(v));
    (accepted, output)
}
#[test]
fn late_unknown_material_or_sprite_rejects_the_whole_model() {
    let first = face();
    let mut second = face();
    second.quad.render_type = Some(RenderType::Unsupported);
    let mut faces = [first, second];
    let (accepted, output) = draw(&faces, Mat4::IDENTITY, Default::default());
    assert!(!accepted);
    assert!(output.is_empty());
    let (accepted, output) = draw(
        &faces,
        Mat4::IDENTITY,
        NativeModelRenderOptions {
            material: NativeModelMaterial::Cutout,
            ..Default::default()
        },
    );
    assert!(accepted);
    assert_eq!(output.len(), 8);
    std::sync::Arc::make_mut(&mut faces[1].quad.material).sprite = "test:missing".into();
    let (accepted, output) = draw(&faces, Mat4::IDENTITY, Default::default());
    assert!(!accepted);
    assert!(output.is_empty());
}
#[test]
fn exact_sprite_shift_and_explicit_json_shrink_precede_array_mapping() {
    let options = NativeModelRenderOptions {
        uv_shrink_ratio: 4.0 / 2048.0,
        uv_shift: Some(NativeModelUvShift {
            source_sprite: "test:source",
            target_sprite: "test:target",
            scale: [0.5; 2],
            offset: [0.25, 0.125],
        }),
        ..Default::default()
    };
    let (accepted, output) = draw(&[face()], Mat4::IDENTITY, options);
    assert!(accepted);
    assert_eq!(output[0].uv, [0.25048828, 0.12548828]);
    assert_eq!(output[2].uv, [0.7495117, 0.6245117]);
    assert!(output.iter().all(|v| v.layer >> 16 == 11));
    let (accepted, output) = draw(
        &[face()],
        Mat4::IDENTITY,
        NativeModelRenderOptions {
            uv_shift: Some(NativeModelUvShift {
                source_sprite: "test:target",
                target_sprite: "test:source",
                ..options.uv_shift.unwrap()
            }),
            ..options
        },
    );
    assert!(!accepted);
    assert!(output.is_empty());
}
#[test]
fn transformed_slope_normal_stays_float_and_fullbright_keeps_shading() {
    let mut face = face();
    face.quad.positions = [
        [0.0, 0.0, 0.0],
        [0.0, 1.0, 1.0],
        [1.0, 1.0, 1.0],
        [1.0, 0.0, 0.0],
    ];
    let pose = Mat4::from_rotation_y(0.372) * Mat4::from_scale(Vec3::new(-2.0, 3.0, 1.0));
    let (accepted, output) = draw(&[face], pose, Default::default());
    assert!(accepted);
    let normal = Vec3::new(
        output[0].glint_uv[0],
        output[0].glint_uv[1],
        f32::from_ne_bytes(output[0].normal.map(|v| v as u8)),
    );
    assert!((normal.length() - 1.0).abs() < 1e-6);
    assert!((normal.y - 0.31622776).abs() < 1e-6);
    assert!((normal.x + 0.3448316).abs() < 1e-5, "{normal:?}");
    assert_eq!(output[0].light, 0xf0f0);
    assert_eq!(output[0].color, u32::MAX);
    // Float payload, not a second signed-byte normal quantization.
    assert_ne!(normal.y, (normal.y * 127.0) as i8 as f32 / 127.0);
}
#[test]
fn invalid_shift_and_singular_pose_emit_nothing() {
    let options = NativeModelRenderOptions {
        uv_shrink_ratio: f32::NAN,
        ..Default::default()
    };
    let (ok, output) = draw(&[face()], Mat4::IDENTITY, options);
    assert!(!ok);
    assert!(output.is_empty());
    let (ok, output) = draw(
        &[face()],
        Mat4::from_scale(Vec3::new(1.0, 0.0, 1.0)),
        Default::default(),
    );
    assert!(!ok);
    assert!(output.is_empty());
}

#[test]
fn a_deduplicated_array_layer_is_not_the_same_named_source_sprite() {
    let mut alias = face();
    std::sync::Arc::make_mut(&mut alias.quad.material).sprite = "test:alias".into();
    let mut output = Vec::new();
    assert!(draw_model(
        &[face(), alias],
        Mat4::IDENTITY,
        0xf0f0,
        NativeModelRenderOptions {
            uv_shift: Some(NativeModelUvShift {
                source_sprite: "test:source",
                target_sprite: "test:target",
                scale: [0.5; 2],
                offset: [0.25; 2]
            }),
            ..Default::default()
        },
        |name| if name == "test:alias" {
            Some(7)
        } else {
            sprite(name)
        },
        |v| output.push(v)
    ));
    assert_eq!(output[0].layer >> 16, 11);
    assert_eq!(output[4].layer >> 16, 7);
    assert_eq!(output[4].uv, [0.0, 0.0]);
    assert_eq!(output[6].uv, [1.0, 1.0]);
}

#[test]
fn binary_alpha_uses_cutout_unless_solid_is_explicit() {
    let mut cutout = face();
    cutout.opaque = false;
    let mut solid = face();
    solid.opaque = false;
    solid.quad.render_type = Some(RenderType::Solid);
    let (_, vertices) = draw(&[cutout, solid], Mat4::IDENTITY, Default::default());
    assert_eq!(
        vertices[0].layer & 0xffff,
        gfx::TERRAIN_MODEL_CUTOUT_OVERLAY
    );
    assert_eq!(vertices[4].layer & 0xffff, gfx::TERRAIN_MODEL_SOLID_OVERLAY);
}

#[test]
fn color_multiplies_after_baked_color_and_tint_and_alpha_routes_translucent() {
    let mut tinted = face();
    // Baked ARGB: A=200 (0xC8), R=240 (0xF0), G=180 (0xB4), B=120 (0x78)
    tinted.quad.color = Some(0xC8F0_B478u32 as i32);
    tinted.quad.tint_index = 0;

    let mut untinted = face();
    untinted.quad.color = Some(0xFF80_4020u32 as i32);
    untinted.quad.tint_index = -1;

    // Tint RGB: R=128 (0x80), G=255 (0xFF), B=170 (0xAA)
    // Color ARGB: A=128 (0x80), R=170 (0xAA), G=128 (0x80), B=255 (0xFF)
    let options = NativeModelRenderOptions {
        tint: 0x80_FFAA,
        color: 0x80AA_80FF,
        ..Default::default()
    };
    let (accepted, output) = draw(&[tinted, untinted], Mat4::IDENTITY, options);
    assert!(accepted);
    assert_eq!(output.len(), 8);

    // Tinted face (ABGR packed):
    // R: (240 * 128 / 255) = 120; 120 * 170 / 255 = 80 (0x50)
    // G: (180 * 255 / 255) = 180; 180 * 128 / 255 = 90 (0x5A)
    // B: (120 * 170 / 255) = 80;   80 * 255 / 255 = 80 (0x50)
    // A: (200 * 128 / 255) = 100 (0x64)
    assert_eq!(output[0].color, 0x6450_5A50);
    assert_eq!(
        output[0].layer & 0xffff,
        gfx::TERRAIN_MODEL_TRANSLUCENT_OVERLAY
    );

    // Untinted face skips tint, still multiplies color (ABGR packed):
    // R: 128 * 170 / 255 = 85 (0x55)
    // G:  64 * 128 / 255 = 32 (0x20)
    // B:  32 * 255 / 255 = 32 (0x20)
    // A: 255 * 128 / 255 = 128 (0x80)
    assert_eq!(output[4].color, 0x8020_2055);
    assert_eq!(
        output[4].layer & 0xffff,
        gfx::TERRAIN_MODEL_TRANSLUCENT_OVERLAY
    );
}

#[test]
fn hidden_faces_skips_matching_cull_sides_and_keeps_uncullable_faces() {
    let mut down = face();
    down.quad.cull = Some(Direction::Down);
    let mut up = face();
    up.quad.cull = Some(Direction::Up);
    let mut uncullable = face();
    uncullable.quad.cull = None;
    let mut east = face();
    east.quad.cull = Some(Direction::East);

    // Hide Down (bit 0) and East (bit 5).
    let mask = (1u8 << (Direction::Down as u8)) | (1u8 << (Direction::East as u8));
    let (accepted, output) = draw(
        &[down, up, uncullable, east],
        Mat4::IDENTITY,
        NativeModelRenderOptions {
            hidden_faces: mask,
            ..Default::default()
        },
    );
    assert!(accepted);
    // Only `up` and `uncullable` remain (2 faces = 8 vertices).
    assert_eq!(output.len(), 8);
}

#[test]
fn translucent_quads_and_force_translucent_route_to_translucent_material() {
    let mut explicit = face();
    explicit.quad.render_type = Some(RenderType::Translucent);

    let mut forced = face();
    forced.quad.render_type = Some(RenderType::Solid);
    std::sync::Arc::make_mut(&mut forced.quad.material).force_translucent = true;

    let mut sprite_translucent = face();
    sprite_translucent.quad.render_type = None;
    sprite_translucent.translucent = true;

    let solid = face();

    let (accepted, output) = draw(
        &[explicit, forced, sprite_translucent, solid],
        Mat4::IDENTITY,
        Default::default(),
    );
    assert!(accepted);
    assert_eq!(output.len(), 16);
    assert_eq!(
        output[0].layer & 0xffff,
        gfx::TERRAIN_MODEL_TRANSLUCENT_OVERLAY
    );
    assert_eq!(
        output[4].layer & 0xffff,
        gfx::TERRAIN_MODEL_TRANSLUCENT_OVERLAY
    );
    assert_eq!(
        output[8].layer & 0xffff,
        gfx::TERRAIN_MODEL_TRANSLUCENT_OVERLAY
    );
    assert_eq!(output[12].layer & 0xffff, gfx::TERRAIN_MODEL_SOLID_OVERLAY);
}
