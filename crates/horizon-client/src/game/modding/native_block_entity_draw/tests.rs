use super::super::{host::draw::GameBlockEntityDrawContext, minecarts::PreparedModelFace};
use super::*;
use horizon_client::containers::{ModBlockEntity, ModBlockEntityFields};
use mod_api::BlockEntityDrawContext;

fn draw() -> BlockEntityDraw {
    BlockEntityDraw {
        partial: 0.0,
        entity_transform: None,
        game_time: 0,
        animation: 0.0,
        light: 0xF0F0,
        block: [0; 3],
        poses: vec![Mat4::from_translation(Vec3::new(10.0, 0.0, 0.0))],
        lights: diffuse_lights(false),
        vertices: Vec::new(),
        kept: false,
        spins: Vec::new(),
        prepared: false,
        records: Vec::new(),
        glint: false,
        shade: true,
        shader_lit: false,
        unlit: false,
        model_frame: None,
        hand: false,
        hand_shade: None,
    }
}

fn sprite() -> Rect {
    Rect {
        u0: 0.5,
        v0: 0.25,
        u1: 0.75,
        v1: 0.5,
        w: 16,
        h: 16,
    }
}

/// A quad standing still has its light baked into its colour, as before; one drawn under
/// `spin` keeps its plain tint and its outward normal (`w = 127`, the shader lights it), and
/// once turned its normal points where the face does: up turned a quarter about +x faces +z.
#[test]
fn a_turning_quad_is_lit_where_it_turns_to() {
    let mut draw = draw();
    let top = [
        [0.0, 1.0, 0.0],
        [0.0, 1.0, 1.0],
        [1.0, 1.0, 1.0],
        [1.0, 1.0, 0.0],
    ];
    let tint = 0x80_40_20;
    draw.quad(top, [[0.0; 2]; 4], sprite(), tint);
    draw.spin([1.0, 0.0, 0.0], [0.5; 3], 90.0, 0.0);
    draw.quad(top, [[0.0; 2]; 4], sprite(), tint);
    let (still, turning) = draw.vertices.split_at(4);
    let lit = shaded(tint, diffuse(Vec3::Y, draw.lights));
    assert!(still.iter().all(|v| v.normal == [0; 4] && v.color == lit));
    assert!(
        turning
            .iter()
            .all(|v| v.normal == [0, 127, 0, 127] && v.color == shaded(tint, 1.0))
    );
    let mut out = Vec::new();
    place_turning(&draw.vertices, &draw.spins, 1.0, Vec3::ZERO, &mut out);
    assert!(out[..4].iter().all(|v| v.normal == [0; 4]));
    assert!(out[4..].iter().all(|v| v.normal == [0, 0, 127, 127]));
}

/// `model_frame` multiplies the current pose by an entity layer's step and says so; a draw
/// with no step (a block entity, a render hook, an entity renderer) keeps its pose and says
/// false.
#[test]
fn model_frame_applies_a_layers_step_and_nothing_elsewhere() {
    let mut plain = draw();
    let before = plain.pose();
    assert!(!plain.model_frame(), "no step: not an entity layer's draw");
    assert_eq!(plain.pose(), before);
    let step = Mat4::from_scale(Vec3::new(-1.0, -1.0, 1.0))
        * Mat4::from_translation(Vec3::new(0.0, -1.501, 0.0));
    let mut layer = draw().with_model_frame(Some(step));
    layer.translate([0.0, 1.0, 0.0]);
    let moved = layer.pose();
    assert!(layer.model_frame());
    assert_eq!(
        layer.pose(),
        moved * step,
        "after the pose the layer has, as mulPose"
    );
}

/// `set_glint` marks what is drawn while it is on with the armour glint at the vertices' own
/// atlas UVs, leaves what came before and after plain, and keeps a glinting model off the
/// prepared (GPU instance) path, whose copies carry no glint.
#[test]
fn a_glinting_quad_shows_the_armour_glint_and_stays_on_the_cpu() {
    let glint = horizon_client::mobs::render::ARMOR_GLINT;
    let mut draw = draw();
    let corners = [
        [0.0, 1.0, 0.0],
        [0.0, 0.0, 0.0],
        [1.0, 0.0, 0.0],
        [1.0, 1.0, 0.0],
    ];
    let uv = [[0.0, 0.0], [0.0, 1.0], [1.0, 1.0], [1.0, 0.0]];
    draw.quad(corners, uv, sprite(), 0xFFFFFF);
    draw.glint = true;
    draw.quad(corners, uv, sprite(), 0xFFFFFF);
    draw.glint_from(4);
    draw.glint = false;
    draw.quad(corners, uv, sprite(), 0xFFFFFF);
    draw.glint_from(8);
    let (before, rest) = draw.vertices.split_at(4);
    let (glinting, after) = rest.split_at(4);
    assert!(
        before
            .iter()
            .chain(after)
            .all(|v| v.layer & 0xFFFF != glint)
    );
    assert!(
        glinting
            .iter()
            .all(|v| v.layer & 0xFFFF == glint && v.glint_uv == v.uv)
    );
    assert!(
        glinting.iter().any(|v| v.uv != before[0].uv),
        "the UVs differ by corner"
    );

    draw.prepared = true;
    assert!(
        draw.defer_model(0, 1, u32::MAX),
        "a plain model is prepared"
    );
    draw.glint = true;
    assert!(
        !draw.defer_model(0, 1, u32::MAX),
        "a glinting one is drawn on the CPU"
    );
}

/// `unlit` draws a quad as vanilla's `eyes` render type does: in a dark spot (light 0) and
/// facing sideways, it is its tint at full light (15 block, 15 sky) with no normal for the
/// shader to shade by, where the same quad lit is shaded below its tint and keeps the dark
/// light; turned off again, the next quad is lit as before.
#[test]
fn an_unlit_quad_is_its_tint_at_full_light_whichever_way_it_faces() {
    let mut draw = draw();
    draw.light = 0;
    // Facing +x: neither of the level's two lights reaches it at full strength.
    let east = [
        [1.0, 1.0, 1.0],
        [1.0, 0.0, 1.0],
        [1.0, 0.0, 0.0],
        [1.0, 1.0, 0.0],
    ];
    let tint = 0x40_80_C0;
    // The tint as an opaque ABGR vertex colour at brightness 1.
    let full = 0xFF_C0_80_40;
    draw.quad(east, [[0.0; 2]; 4], sprite(), tint);
    draw.unlit = true;
    draw.quad(east, [[0.0; 2]; 4], sprite(), tint);
    draw.unlit = false;
    draw.quad(east, [[0.0; 2]; 4], sprite(), tint);
    let (lit, rest) = draw.vertices.split_at(4);
    let (unlit, after) = rest.split_at(4);
    for v in lit.iter().chain(after) {
        assert_ne!(v.color, full, "a lit side face is shaded below its tint");
        assert_eq!(v.light, 0);
    }
    for v in unlit {
        assert_eq!(v.color, full);
        assert_eq!(v.light, 0xF0F0, "15 block light, 15 sky light");
        assert_eq!(v.normal, [0; 4], "nothing for the shader to shade by");
    }
}

/// What `block`, `model` and special-renderer geometry draw carries a normal the shader
/// shades by (`w = 127`) over an unshaded colour; drawn unlit, that normal is dropped and
/// the light is full, while a face's back-culling mark (`w = 1`) stays and what was drawn
/// before is untouched. An unlit model is drawn on the CPU, as the prepared copies are lit.
#[test]
fn unlit_drops_shader_shading_from_models_and_keeps_them_on_the_cpu() {
    let mut draw = draw();
    let vertex = |normal: [i8; 4]| Vertex {
        pos: [0.0; 3],
        uv: [0.0; 2],
        layer: 0,
        color: u32::MAX,
        light: 0x0030_0050,
        normal,
        glint_uv: [0.0, 0.0],
    };
    draw.vertices.push(vertex([0, 127, 0, 127]));
    draw.unlit = true;
    draw.vertices.push(vertex([0, 127, 0, 127]));
    draw.vertices.push(vertex([127, 0, 0, -127]));
    draw.vertices.push(vertex([0, 0, 0, 1]));
    draw.vertices.push(vertex([127, 0, 0, -126]));
    draw.unlit_from(1);
    let before = draw.vertices[0];
    assert!(
        before.normal == [0, 127, 0, 127] && before.light == 0x0030_0050,
        "drawn before"
    );
    let unlit = |v: &Vertex, normal: [i8; 4]| {
        v.normal == normal && v.light == 0xF0F0 && v.color == u32::MAX
    };
    assert!(unlit(&draw.vertices[1], [0; 4]));
    assert!(unlit(&draw.vertices[2], [0; 4]));
    assert!(
        unlit(&draw.vertices[3], [0, 0, 0, 1]),
        "the cull mark stays"
    );
    assert!(
        unlit(&draw.vertices[4], [0, 0, 0, 1]),
        "a shaded culled face keeps its culling, unshaded"
    );

    draw.prepared = true;
    assert!(
        !draw.defer_model(0, 1, u32::MAX),
        "an unlit model is drawn on the CPU"
    );
    draw.unlit = false;
    assert!(draw.defer_model(0, 1, u32::MAX), "a lit one is prepared");
}

#[test]
fn non_finite_quad_submission_leaves_geometry_unchanged() {
    let mut surface = draw();
    let corners = [
        [0.0, 0.0, 0.0],
        [0.0, 1.0, 0.0],
        [1.0, 1.0, 0.0],
        [1.0, 0.0, 0.0],
    ];
    let uv = [[0.0; 2]; 4];
    surface.quad(corners, uv, sprite(), 0xFFFFFF);
    assert_eq!(surface.vertices.len(), 4);
    for bad in [f32::NAN, f32::INFINITY, f32::NEG_INFINITY] {
        let mut bad_corners = corners;
        bad_corners[1][2] = bad;
        surface.quad(bad_corners, uv, sprite(), 0xFFFFFF);
        let mut bad_uv = uv;
        bad_uv[2][1] = bad;
        surface.quad(corners, bad_uv, sprite(), 0xFFFFFF);
    }
    assert_eq!(surface.into_vertices().len(), 4);
}

#[test]
fn prepared_faces_transform_and_preserve_tint_and_emission() {
    use super::super::minecarts::emit_model_faces;
    let mut quad = bake_flat_face(
        [0.0; 3],
        [16.0; 3],
        [0.0, 0.0, 16.0, 16.0],
        Direction::Up,
        Material {
            sprite: String::new(),
            force_translucent: false,
        },
        0,
    )
    .unwrap();
    quad.positions = [
        [0.0, 0.0, 0.0],
        [1.0, 0.0, 0.0],
        [1.0, 1.0, 0.0],
        [0.0, 1.0, 0.0],
    ];
    quad.uv = [[0.0, 0.0], [1.0, 0.0], [1.0, 1.0], [0.0, 1.0]];
    quad.light_emission = 12;
    let tinted = PreparedModelFace::new(&quad, sprite());
    quad.tint_index = -1;
    quad.color = Some(0xFF80_4020u32 as i32);
    let plain = PreparedModelFace::new(&quad, sprite());
    let pose = Mat4::from_scale_rotation_translation(
        Vec3::new(2.0, 3.0, 4.0),
        Quat::from_rotation_z(std::f32::consts::FRAC_PI_2),
        Vec3::new(10.0, 20.0, 30.0),
    );
    let mut out = Vec::new();
    emit_model_faces(
        [(tinted, 0x2030), (plain, 0x2030)],
        pose,
        true,
        |index| (index >= 0).then_some(0x123456),
        &mut out,
    );
    let positions = [
        [10.0, 20.0, 30.0],
        [10.0, 22.0, 30.0],
        [7.0, 22.0, 30.0],
        [7.0, 20.0, 30.0],
    ];
    let uvs = [[0.5, 0.25], [0.75, 0.25], [0.75, 0.5], [0.5, 0.5]];
    for (i, v) in out.iter().enumerate() {
        for axis in 0..3 {
            assert!((v.pos[axis] - positions[i % 4][axis]).abs() < 0.00001);
        }
        assert_eq!(v.uv, uvs[i % 4]);
        assert_eq!(
            v.normal,
            [-127, 0, 0, horizon_client::mesher::SHADED_CULL_W]
        );
        assert_eq!(v.light, 0xC030);
        assert_eq!(v.color, if i < 4 { 0xFF563412 } else { 0xFF20_4080 });
    }
    assert_eq!(out.len(), 8);
}

fn marker(pos: f32) -> Vertex {
    Vertex {
        pos: [pos, 0.0, 0.0],
        uv: [0.0, 0.0],
        layer: 0,
        color: 0,
        light: 0,
        normal: [0; 4],
        glint_uv: [0.0, 0.0],
    }
}

#[test]
fn prepared_route_stays_cpu_for_either_shader_pack() {
    assert!(super::prepared_route(false, false, Some(4), 4));
    assert!(!super::prepared_route(true, false, Some(4), 4), "iris pack");
    assert!(
        !super::prepared_route(false, true, Some(4), 4),
        "horizon pack"
    );
    assert!(!super::prepared_route(false, false, None, 4));
    assert!(!super::prepared_route(false, false, Some(3), 4));
}

#[test]
fn prepared_models_stay_ordered_and_cpu_inside_the_block_span() {
    use super::super::minecarts::emit_model_faces;
    let mut quad = bake_flat_face(
        [0.0; 3],
        [16.0; 3],
        [0.0, 0.0, 16.0, 16.0],
        Direction::South,
        Material {
            sprite: String::new(),
            force_translucent: false,
        },
        0,
    )
    .unwrap();
    quad.positions = [
        [0.0, 0.0, 0.0],
        [1.0, 0.0, 0.0],
        [1.0, 1.0, 0.0],
        [0.0, 1.0, 0.0],
    ];
    quad.uv = [[0.0, 0.0], [1.0, 0.0], [1.0, 1.0], [0.0, 1.0]];
    let face = PreparedModelFace::new(&quad, sprite());
    let slots = vec![Some(vec![face])];
    let mut gpu = draw();
    gpu.prepared = true;
    gpu.light = 0xF030;
    gpu.vertices.extend((0..4).map(|i| marker(i as f32)));
    let span = gpu.vertices.len();
    assert!(gpu.defer_model(0, 3, 0xFF80_C040));
    gpu.vertices.extend((0..4).map(|i| marker(10.0 + i as f32)));
    let origin = DVec3::new(8_000_000.5, 70.0, -4_000_000.25);
    let camera = DVec3::new(8_000_000.0, 70.2, -4_000_000.0);
    let mut instances = Vec::new();
    gpu.push_instances(origin, camera, &mut instances);
    assert_eq!(instances.len(), 1);
    assert_eq!(instances[0].cpu_vertices, span as u32);
    assert_eq!(gpu.vertices.len(), 8, "a prepared copy is not in the span");
    assert!((0..4).all(|i| gpu.vertices[i].pos[0] < 4.0));
    assert!((4..8).all(|i| gpu.vertices[i].pos[0] >= 10.0));

    let mut cpu = draw();
    cpu.prepared = false;
    assert!(
        !cpu.defer_model(0, 3, 0xFF80_C040),
        "packs, gui and mobs stay on the cpu"
    );
    cpu.prepared = true;
    cpu.vertices.extend((0..4).map(|i| marker(i as f32)));
    assert!(cpu.defer_model(0, 3, 0xFF80_C040));
    let pose = cpu.records[0].pose;
    cpu.spin([0.0, 1.0, 0.0], [0.5; 3], 12.0, 0.0);
    cpu.bake_recorded(&slots);
    let mut expected = Vec::new();
    emit_model_faces(
        [(face, cpu.light)],
        pose,
        true,
        |index| (index >= 0).then_some(0xFF80_C040),
        &mut expected,
    );
    assert_eq!(cpu.vertices.len(), 4 + expected.len());
    assert_eq!(cpu.spins[0].0, 4 + expected.len());
    for (got, want) in cpu.vertices[4..].iter().zip(&expected) {
        assert_eq!(got.pos, want.pos);
        assert_eq!(got.uv, want.uv);
        assert_eq!(got.color, want.color);
        assert_eq!(got.light, want.light);
        assert_eq!(got.normal, want.normal);
    }
}

#[test]
#[ignore = "daily"]
fn prepared_model_entity_pixels() {
    use mod_api::__private::game::Fields;
    let _fixture =
        horizon_client::models::standalone_fixture(vec!["minecraft:block/grass_block".into()]);
    super::super::native_entity_refs::tests::with_client_game(|game| {
        let model = game
            .render_assets()
            .model(&Identifier::parse("minecraft:block/grass_block").unwrap())
            .unwrap();
        let prepared = game.standalone_geometry.slots[model.fields().slot as usize]
            .as_ref()
            .unwrap();
        let face_index = prepared
            .iter()
            .position(|face| face.facing == Direction::South && face.tint_index >= 0)
            .unwrap();
        let mut surface = draw();
        surface.poses = vec![Mat4::from_rotation_z(0.25)];
        surface.light = 0x7030;
        game.native_draw_model(&mut surface, model, 0xFF80_C040)
            .unwrap();
        let vertices = &surface.vertices[face_index * 4..face_index * 4 + 4];
        assert!(vertices.iter().all(|v| v.light == 0x7030));
        let atlas = &game.gui.atlas;
        let mut pixels = vec![255; (atlas.width * atlas.height * 4) as usize];
        // Prepared indices exclude baked faces without an atlas sprite.
        let source = game.pack.render.resolve_model(model).unwrap();
        let sprite = source
            .faces
            .iter()
            .filter_map(|face| {
                game.pack
                    .layer_names
                    .get(&face.layer)
                    .and_then(|name| atlas.sprites.get(name))
                    .copied()
            })
            .nth(face_index)
            .unwrap();
        let x0 = (sprite.u0 * atlas.width as f32).round() as u32;
        let x1 = (sprite.u1 * atlas.width as f32).round() as u32;
        let y0 = (sprite.v0 * atlas.height as f32).round() as u32;
        let y1 = (sprite.v1 * atlas.height as f32).round() as u32;
        for y in y0..y1 {
            for x in x0..(x0 + x1) / 2 {
                pixels[((y * atlas.width + x) * 4 + 3) as usize] = 0;
            }
        }
        let view = Mat4::from_scale_rotation_translation(
            Vec3::new(1.4, 1.4, 0.2),
            Quat::IDENTITY,
            Vec3::new(-0.55, -0.85, 0.5),
        );
        let rendered = horizon_client::gfx::entity_pixel_test::render(
            vertices,
            [atlas.width, atlas.height],
            &pixels,
            view,
            false,
        )
        .expect("software Vulkan entity pixels");
        let coverage = rendered
            .as_chunks::<4>()
            .0
            .iter()
            .filter(|p| p[0] != 0 || p[1] != 0 || p[2] != 0)
            .count();
        let pixel = |x: usize, y: usize| &rendered[(y * 64 + x) * 4..(y * 64 + x + 1) * 4];
        assert_eq!(pixel(32, 32), [48, 107, 47, 255]);
        assert_eq!(pixel(0, 0), [0, 0, 0, 255]);
        assert!((950..1050).contains(&coverage), "coverage was {coverage}");
    });
}

#[test]
#[ignore = "daily"]
fn a_full_instance_buffer_bakes_the_tail_after_the_cut() {
    use horizon_client::gfx::cap_prepared_instance_slots;
    struct Reset;
    impl Drop for Reset {
        fn drop(&mut self) {
            cap_prepared_instance_slots(u64::MAX);
        }
    }
    let _reset = Reset;
    let mut quad = bake_flat_face(
        [0.0; 3],
        [0.0; 3],
        [0.0; 4],
        Direction::South,
        Material {
            sprite: String::new(),
            force_translucent: false,
        },
        0,
    )
    .unwrap();
    quad.positions = [[0.0; 3]; 4];
    let face = PreparedModelFace::new(&quad, sprite());
    // kind 0 is an ordinary quad at x; kind 1 is a prepared copy (x, tint, light).
    let scene = [
        (0, 1.0, 0, 0),                 // A
        (1, 10.0, 0xFF01_0203, 0x1110), // B
        (1, 20.0, 0xFF04_0506, 0x2220), // C, same cut as B
        (0, 2.0, 0, 0),                 // D
        (1, 30.0, 0xFF07_0809, 0x3330), // E
        (0, 3.0, 0, 0),                 // F
    ];
    let split = [
        (0, 1.0, 0, 0),
        (1, 10.0, 0xFF01_0203, 0x1110),
        (1, 20.0, 0xFF04_0506, 0x2220),
        (1, 40.0, 0xFF0A_0B0C, 0x4440),
        (0, 2.0, 0, 0),
    ];
    super::super::native_entity_refs::tests::with_client_game(|game| {
        game.standalone_geometry.slots = vec![Some(vec![face])];
        let play = |cap, steps: &[_]| {
            cap_prepared_instance_slots(cap);
            let mut draw = draw();
            draw.prepared = true;
            for (kind, x, tint, light) in steps {
                if *kind == 0 {
                    draw.vertices.extend(std::iter::repeat_n(marker(*x), 4));
                } else {
                    draw.light = *light;
                    draw.poses = vec![Mat4::from_translation(Vec3::new(*x, 0.0, 0.0))];
                    assert!(draw.defer_model(0, 1, *tint));
                }
            }
            game.prepared_model_draws.borrow_mut().clear();
            game.finish_prepared_draw(&mut draw, DVec3::ZERO, DVec3::ZERO);
            assert!(draw.records.is_empty());
            draw
        };
        let xs = |d: &BlockEntityDraw| {
            d.vertices
                .iter()
                .step_by(4)
                .map(|v| v.pos[0])
                .collect::<Vec<_>>()
        };
        let paint = |d: &BlockEntityDraw, i: usize, color: u32, light: u32| {
            assert_eq!((d.vertices[i].color, d.vertices[i].light), (color, light));
        };
        let cuts = |game: &Game| {
            game.prepared_model_draws
                .borrow()
                .iter()
                .map(|c| c.cpu_vertices)
                .collect::<Vec<_>>()
        };
        let same = |got: Vec<f32>, want: &[f32]| assert_eq!(got.as_slice(), want);
        let staged = |game: &Game, want: &[u32]| assert_eq!(cuts(game).as_slice(), want);
        let draw = play(1, &scene);
        same(xs(&draw), &[1.0, 20.0, 2.0, 30.0, 3.0]);
        paint(&draw, 4, 0xFF06_0504, 0x2220);
        paint(&draw, 12, 0xFF09_0807, 0x3330);
        staged(game, &[4]);
        assert_eq!(
            game.prepared_model_draws.borrow()[0]
                .instance
                .matrix()
                .w_axis
                .x,
            10.0
        );
        same(xs(&play(0, &scene)), &[1.0, 10.0, 20.0, 2.0, 30.0, 3.0]);
        assert!(cuts(game).is_empty());
        same(xs(&play(3, &scene)), &[1.0, 2.0, 3.0]);
        staged(game, &[4, 4, 8]);
        let over = play(2, &scene);
        same(xs(&over), &[1.0, 2.0, 30.0, 3.0]);
        paint(&over, 8, 0xFF09_0807, 0x3330);
        staged(game, &[4, 4]);
        let tail = play(1, &split);
        same(xs(&tail), &[1.0, 20.0, 40.0, 2.0]);
        paint(&tail, 4, 0xFF06_0504, 0x2220);
        paint(&tail, 8, 0xFF0C_0B0A, 0x4440);
        staged(game, &[4]);
    });
}

#[test]
#[ignore = "daily"]
fn prepared_instance_matches_cpu_pixels() {
    use horizon_client::gfx::fail_next_prepared_upload;
    use mod_api::__private::game::Fields;
    let _fixture =
        horizon_client::models::standalone_fixture(vec!["minecraft:block/grass_block".into()]);
    super::super::native_entity_refs::tests::with_client_game(|game| {
        let model = game
            .render_assets()
            .model(&Identifier::parse("minecraft:block/grass_block").unwrap())
            .unwrap();
        let slot = model.fields().slot;
        let local = Mat4::from_scale_rotation_translation(
            Vec3::new(1.2, 0.5, 1.7),
            Quat::from_rotation_z(0.25),
            Vec3::ZERO,
        );
        let origin = DVec3::new(8_000_000.5, 70.0, -4_000_000.25);
        let camera = DVec3::new(8_000_000.0, 70.2, -4_000_000.0);
        let pose = horizon_client::gfx::camera_matrix(local, origin, camera);
        let mut surface = draw();
        surface.poses = vec![pose];
        surface.light = 0xF030;
        game.native_draw_model(&mut surface, model, 0xFF80_C040)
            .unwrap();
        let instance = super::prepared_instance(local, origin, camera, 0xFF80_C040, 0xF030);
        assert_eq!(instance.matrix(), pose);
        let (vertices, ranges) = game.standalone_geometry.prepared_upload();
        let atlas = &game.gui.atlas;
        let mut pixels = atlas.pixels().to_vec();
        let face_index = game.standalone_geometry.slots[slot as usize]
            .as_ref()
            .unwrap()
            .iter()
            .position(|face| face.facing == Direction::South && face.tint_index >= 0)
            .unwrap();
        let sprite = game
            .pack
            .render
            .resolve_model(model)
            .unwrap()
            .faces
            .iter()
            .filter_map(|face| {
                game.pack
                    .layer_names
                    .get(&face.layer)
                    .and_then(|name| atlas.sprites.get(name))
                    .copied()
            })
            .nth(face_index)
            .unwrap();
        let x0 = (sprite.u0 * atlas.width as f32).round() as u32;
        let x1 = (sprite.u1 * atlas.width as f32).round() as u32;
        let y0 = (sprite.v0 * atlas.height as f32).round() as u32;
        let y1 = (sprite.v1 * atlas.height as f32).round() as u32;
        for y in y0..y1 {
            for x in x0..(x0 + x1) / 2 {
                pixels[((y * atlas.width + x) * 4 + 3) as usize] = 0;
            }
        }
        let view = Mat4::from_scale_rotation_translation(
            Vec3::new(1.4, 1.4, 0.2),
            Quat::IDENTITY,
            Vec3::new(-0.55, -0.85, 0.5),
        );
        let cpu = horizon_client::gfx::entity_pixel_test::render(
            &surface.vertices,
            [atlas.width, atlas.height],
            &pixels,
            view,
            true,
        )
        .expect("software Vulkan entity pixels");
        let uploaded = game.standalone_geometry.generation();
        let instance_pixels = |ranges, requested| {
            horizon_client::gfx::entity_pixel_test::render_instance(
                horizon_client::gfx::entity_pixel_test::PreparedInstanceDraw {
                    vertices: &vertices,
                    ranges,
                    uploaded,
                    requested,
                    slot,
                    instances: std::slice::from_ref(&instance),
                    per_copy: false,
                    hdr: true,
                    atlas_size: [atlas.width, atlas.height],
                    atlas: &pixels,
                    view_proj: view,
                },
            )
        };
        let gpu = instance_pixels(ranges, uploaded).expect("software Vulkan prepared instance");
        let mut worst = 0u8;
        for (cpu, gpu) in cpu.iter().zip(gpu.iter()) {
            worst = worst.max(cpu.abs_diff(*gpu));
        }
        assert!(worst <= 2, "cpu and instance pixels differed by {worst}");
        // The HDR mark uses bias 0 on both routes, so it does not land on the
        // colour pass's biased depth. Coverage is the colour, not a mid alpha.
        assert!(
            cpu.as_chunks::<4>()
                .0
                .iter()
                .any(|pixel| pixel[0] != 0 || pixel[1] != 0 || pixel[2] != 0)
        );
        fail_next_prepared_upload();
        assert!(
            instance_pixels(game.standalone_geometry.prepared_upload().1, uploaded).is_err(),
            "a forced upload failure must not draw"
        );
        assert!(
            instance_pixels(
                game.standalone_geometry.prepared_upload().1,
                uploaded.wrapping_add(1),
            )
            .is_err(),
            "a stale generation must not draw"
        );
    });
}

#[test]
#[ignore = "daily"]
fn resolved_model_draws_and_resource_replacement_invalidates_it() {
    let _fixture =
        horizon_client::models::standalone_fixture(vec!["minecraft:block/grass_block".into()]);
    super::super::native_entity_refs::tests::with_client_game(|game| {
        let id = Identifier::parse("minecraft:block/grass_block").unwrap();
        let model = game.render_assets().model(&id).unwrap();
        for phase in [
            mod_api::__private::ModPhase::Setup,
            mod_api::__private::ModPhase::Reloading,
        ] {
            let _scope = mod_api::__private::PhaseOwner::scope(phase);
            assert_eq!(game.render_assets().model(&id), Ok(model));
        }
        assert_eq!(
            game.render_assets()
                .model(&Identifier::parse("mymod:block/absent").unwrap()),
            Err(ModelError::UnknownModel)
        );
        let mut surface = draw();
        surface.poses.push(Mat4::from_scale_rotation_translation(
            Vec3::new(2.0, 0.5, 1.5),
            Quat::from_rotation_y(0.7) * Quat::from_rotation_x(0.3),
            Vec3::new(8.0, -4.0, 3.0),
        ));
        surface.light = 0x7030;
        // Compare the consumer with the existing shared emitter, under the same pose,
        // tint, atlas and light: handle resolution must not change any vertex bytes.
        let mut expected = Vec::new();
        game.baked_model_vertices(
            [game
                .pack
                .render
                .model_catalog
                .standalone("minecraft:block/grass_block")
                .unwrap()],
            surface.pose(),
            |_| surface.light,
            true,
            |index| (index >= 0).then_some(0xFF12_3456),
            &mut expected,
        );
        assert!(!expected.is_empty());
        let mut drawn = GameBlockEntityDrawContext {
            game,
            surface: &mut surface,
        };
        assert_eq!(drawn.model(model, 0xFF12_3456), Ok(()));
        let bytes = |vertices: &[Vertex]| bytemuck::cast_slice::<_, u8>(vertices).to_vec();
        assert_eq!(bytes(&surface.vertices), bytes(&expected));
        assert!(surface.vertices.iter().all(|v| v.light == 0x7030));
        let mut flat = draw();
        game.native_draw_set_shade(&mut flat, false);
        game.native_draw_model(&mut flat, model, 0xFF12_3456)
            .unwrap();
        assert!(expected.iter().any(|v| v.normal[3].unsigned_abs() >= 64));
        assert_eq!(flat.vertices.len(), expected.len());
        assert!(
            flat.vertices
                .iter()
                .all(|v| v.normal[3].unsigned_abs() < 64)
        );
        // An explicitly emissive tinted face and its untinted twin exercise both
        // branches independently of the vanilla grass model's current contents.
        let source = game.pack.render.resolve_model(model).unwrap();
        let face = &source.faces[0];
        let sprite = game
            .pack
            .layer_names
            .get(&face.layer)
            .and_then(|name| game.gui.atlas.sprites.get(name))
            .copied()
            .unwrap();
        let mut tinted = face.quad.clone();
        tinted.tint_index = 0;
        tinted.light_emission = 12;
        let mut plain = tinted.clone();
        plain.tint_index = -1;
        let mut emitted = Vec::new();
        super::super::minecarts::emit_model_faces(
            [
                (PreparedModelFace::new(&tinted, sprite), 0x2030),
                (PreparedModelFace::new(&plain, sprite), 0x2030),
            ],
            Mat4::IDENTITY,
            true,
            |index| (index >= 0).then_some(0x123456),
            &mut emitted,
        );
        assert_eq!(emitted.len(), 8);
        assert!(emitted.iter().all(|v| v.light == 0xC030));
        assert!(emitted[..4].iter().all(|v| v.color == 0xFF563412));
        assert!(emitted[4..].iter().all(|v| v.color == u32::MAX));

        // Same content and emitter on each side; this times CPU work only.
        let mut scratch = Vec::with_capacity(expected.len());
        let rounds = 20_000;
        let start = std::time::Instant::now();
        for _ in 0..rounds {
            scratch.clear();
            game.baked_model_vertices(
                [source],
                surface.pose(),
                |_| surface.light,
                true,
                |index| (index >= 0).then_some(0x123456),
                &mut scratch,
            );
            std::hint::black_box(&scratch);
        }
        let before_time = start.elapsed();
        let start = std::time::Instant::now();
        for _ in 0..rounds {
            surface.vertices.clear();
            game.native_draw_model(&mut surface, model, 0xFF12_3456)
                .unwrap();
            std::hint::black_box(&surface.vertices);
        }
        eprintln!(
            "CPU model {rounds} draws: lookup {before_time:?}, prepared {:?}",
            start.elapsed()
        );
        let before = bytes(&surface.vertices);
        let invalid = mod_api::__private::built::model_ref(game.pack.render.generation, u32::MAX);
        assert_eq!(
            game.native_draw_model(&mut surface, invalid, 0xFFFF_FFFF),
            Err(ModelError::UnknownModel)
        );
        assert_eq!(bytes(&surface.vertices), before);

        // A failed resource build never publishes a replacement, so the handle remains valid.
        let missing = game.options.resources.join("absent-model-test-root");
        let listeners = game.register_client_reload_listeners();
        assert!(
            super::super::packs::stage_pack(
                &missing,
                &[],
                &[],
                &game.mods,
                listeners,
                &[],
                &[],
                &game.pack.assets,
                &game.res,
                &game.pack.context,
                false,
                false,
                &super::super::Progress::new(),
            )
            .is_err()
        );
        assert_eq!(
            game.native_draw_model(&mut surface, model, 0xFF12_3456),
            Ok(())
        );
        let before = bytes(&surface.vertices);
        // Identical texture bytes still produce a new model generation.
        let old_generation = game.pack.render.generation;
        let listeners = game.register_client_reload_listeners();
        let staged = super::super::packs::stage_pack(
            &game.options.resources,
            &[],
            &[],
            &game.mods,
            listeners,
            &[],
            &[],
            &game.pack.assets,
            &game.res,
            &game.pack.context,
            false,
            false,
            &super::super::Progress::new(),
        )
        .unwrap();
        game.apply_staged_pack(staged).unwrap();
        assert_ne!(game.pack.render.generation, old_generation);
        assert_eq!(
            game.native_draw_model(&mut surface, model, 0xFF12_3456),
            Err(ModelError::StaleModel)
        );
        assert_eq!(bytes(&surface.vertices), before);
        let fresh = game.render_assets().model(&id).unwrap();
        assert_ne!(fresh, model);
        assert_eq!(
            game.native_draw_model(&mut surface, fresh, 0xFF12_3456),
            Ok(())
        );
    });
}

include!("tests_rendering.rs");
include!("tests_spin_and_kept.rs");
