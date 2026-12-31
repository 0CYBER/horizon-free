fn rows(m: Mat4) -> [f32; 12] {
    let c = m.to_cols_array();
    [
        c[0], c[4], c[8], c[12], c[1], c[5], c[9], c[13], c[2], c[6], c[10], c[14],
    ]
}

#[test]
#[ignore = "daily"]
fn model_tint_alpha_agrees_on_keep_deferred_and_batch() {
    use super::super::host::draw::GameWorldDrawContext;
    use horizon_client::gfx::entity_pixel_test::{self, PreparedInstanceDraw};
    use mod_api::{LightCoords, ModelInstance, Overlay, WorldDrawContext};
    struct Restore;
    impl Drop for Restore {
        fn drop(&mut self) {
            horizon_client::gfx::cap_prepared_instance_slots(u64::MAX);
            horizon_client::gfx::set_test_prepared_generation(None);
        }
    }
    let _fixture =
        horizon_client::models::standalone_fixture(vec!["minecraft:block/grass_block".into()]);
    super::super::native_entity_refs::tests::with_client_game(|game| {
        let _restore = Restore;
        let id = Identifier::parse("minecraft:block/grass_block").unwrap();
        let model = game.render_assets().model(&id).unwrap();
        let generation = mod_api::__private::game::Fields::fields(&model).generation;
        horizon_client::gfx::set_test_prepared_generation(Some(generation));
        horizon_client::gfx::cap_prepared_instance_slots(8);
        let local = Mat4::from_scale_rotation_translation(
            Vec3::new(0.85, 1.15, 0.7),
            Quat::from_rotation_y(0.6),
            Vec3::new(0.12, -0.05, 0.08),
        );
        let origin = DVec3::new(8_000_000.5, 70.0, -4_000_000.25);
        let camera = DVec3::new(8_000_000.0, 70.2, -4_000_000.0);
        let tint = 0x40FF_3040;
        let mut spun = draw();
        spun.prepared = true;
        spun.light = 0xF0F0;
        spun.poses = vec![local];
        spun.spin([0.0, 1.0, 0.0], [0.5; 3], 0.0, 0.0);
        {
            let mut ctx = GameBlockEntityDrawContext {
                game,
                surface: &mut spun,
            };
            ctx.model(model, tint).unwrap();
        }
        let mut kept = draw();
        kept.prepared = true;
        kept.light = 0xF0F0;
        kept.poses = vec![local];
        {
            let mut ctx = GameBlockEntityDrawContext {
                game,
                surface: &mut kept,
            };
            ctx.model(model, tint).unwrap();
            ctx.keep();
        }
        game.finish_prepared_draw(&mut kept, origin, camera);
        assert_eq!(spun.vertices.len(), kept.vertices.len());
        for (spun, kept) in spun.vertices.iter().zip(kept.vertices.iter()) {
            assert_eq!(spun.color, kept.color, "spin and keep tint alpha differ");
        }
        let slot = mod_api::__private::game::Fields::fields(&model).slot;
        let faces = game.standalone_geometry.faces(slot).unwrap();
        let (quads, _) = kept.vertices.as_chunks::<4>();
        assert!(
            quads
                .iter()
                .zip(faces)
                .any(|(quad, face)| face.tint_index < 0 && quad[0].color >> 24 == 255),
            "an untinted face stays opaque"
        );
        assert!(
            quads
                .iter()
                .zip(faces)
                .any(|(quad, face)| face.tint_index >= 0 && quad[0].color >> 24 == 0x40),
            "a tinted face takes the tint alpha"
        );
        let shift = (origin - camera).as_vec3();
        for vertex in &mut kept.vertices {
            vertex.pos = (Vec3::from(vertex.pos) + shift).to_array();
        }
        let mut deferred = draw();
        deferred.prepared = true;
        deferred.light = 0xF0F0;
        deferred.poses = vec![local];
        {
            let mut ctx = GameBlockEntityDrawContext {
                game,
                surface: &mut deferred,
            };
            ctx.model(model, tint).unwrap();
        }
        game.prepared_model_draws.borrow_mut().clear();
        game.finish_prepared_draw(&mut deferred, origin, camera);
        let deferred_instance = game.prepared_model_draws.borrow()[0].instance;
        game.prepared_model_draws.borrow_mut().clear();
        let mut batch = crate::world_geometry::WorldGeometry::default();
        batch.reset(camera.to_array(), Mat4::IDENTITY, [0.0, 0.0]);
        let copy = ModelInstance::new(
            origin.to_array(),
            rows(local),
            tint,
            LightCoords::FULL_BRIGHT,
            Overlay::NONE,
        );
        {
            let mut ctx = GameWorldDrawContext {
                game,
                surface: &mut batch,
            };
            ctx.draw_model_instances(model, &[copy]).unwrap();
        }
        let mut entities = Vec::new();
        game.commit_model_instances(&mut batch, camera, &mut entities);
        let batch_instance = game.prepared_model_draws.borrow()[0].instance;
        let alpha = 0x40 as f32 / 255.0;
        assert!((deferred_instance.tint[3] - alpha).abs() < 1e-6);
        assert!((batch_instance.tint[3] - alpha).abs() < 1e-6);
        let atlas = &game.gui.atlas;
        let pixels = atlas.pixels();
        let uploaded = game.standalone_geometry.generation();
        let (vertices, ranges) = game.standalone_geometry.prepared_upload();
        let view = Mat4::from_scale_rotation_translation(
            Vec3::new(1.4, 1.4, 0.2),
            Quat::IDENTITY,
            Vec3::new(-0.55, -0.85, 0.5),
        );
        let cpu = entity_pixel_test::render(
            &kept.vertices,
            [atlas.width, atlas.height],
            &pixels,
            view,
            true,
        )
        .expect("keep pixels");
        let gpu = |instance: &horizon_client::gfx::PreparedModelInstance| {
            entity_pixel_test::render_instance(PreparedInstanceDraw {
                vertices: &vertices,
                ranges: ranges.clone(),
                uploaded,
                requested: uploaded,
                slot,
                instances: std::slice::from_ref(instance),
                per_copy: false,
                hdr: true,
                atlas_size: [atlas.width, atlas.height],
                atlas: &pixels,
                view_proj: view,
            })
            .expect("instance pixels")
        };
        let deferred_pixels = gpu(&deferred_instance);
        let batch_pixels = gpu(&batch_instance);
        let worst = |a: &[u8], b: &[u8]| {
            a.iter()
                .zip(b)
                .fold(0u8, |worst, (p, q)| worst.max(p.abs_diff(*q)))
        };
        assert_eq!(worst(&cpu, &deferred_pixels), 0, "keep and deferred differ");
        assert_eq!(worst(&cpu, &batch_pixels), 0, "keep and batch differ");
    });
}

/// Under a `shaders/` pack, a batch copy and the per-copy `model()` route draw the same
/// vertices in a block-entity run, so our probe pack (one flat colour per program) paints
/// both with `gbuffers_block`. Without a pack the batch marks no run and bakes the same.
#[test]
#[ignore = "daily"]
fn a_pack_shades_batch_and_per_copy_models_with_one_program() {
    use super::super::host::draw::GameWorldDrawContext;
    use horizon_client::gfx::entity_pixel_test::{self, PACK_COLOURS};
    use mod_api::WorldDrawContext;
    use mod_api::{LightCoords, ModelInstance, Overlay};
    let _fixture =
        horizon_client::models::standalone_fixture(vec!["minecraft:block/grass_block".into()]);
    super::super::native_entity_refs::tests::with_client_game(|game| {
        let id = Identifier::parse("minecraft:block/grass_block").unwrap();
        let model = game.render_assets().model(&id).unwrap();
        let local = Mat4::from_scale_rotation_translation(
            Vec3::new(0.85, 1.15, 0.7),
            Quat::from_rotation_y(0.6),
            Vec3::new(0.12, -0.05, 0.08),
        );
        let corner = DVec3::new(8_000_000.0, 70.0, -4_000_001.0);
        let camera = DVec3::new(8_000_000.3, 70.4, -4_000_003.0);
        let tint = 0xFF80_C040;
        let light = LightCoords::new(3, 15).unwrap();
        let take_spans = |game: &Game<'_>| std::mem::take(&mut *game.entity_spans.borrow_mut());
        let batch = |game: &mut Game<'_>| {
            let mut draw = crate::world_geometry::WorldGeometry::default();
            draw.reset(camera.to_array(), Mat4::IDENTITY, [0.0, 0.0]);
            let copy =
                ModelInstance::new(corner.to_array(), rows(local), tint, light, Overlay::NONE);
            GameWorldDrawContext {
                game,
                surface: &mut draw,
            }
            .draw_model_instances(model, &[copy])
            .unwrap();
            let mut entities = Vec::new();
            game.commit_model_instances(&mut draw, camera, &mut entities);
            (entities, take_spans(game))
        };
        take_spans(game);
        let (plain, plain_spans) = batch(game);
        assert!(
            !plain.is_empty() && plain_spans.is_empty(),
            "no pack, no run"
        );

        game.pack_ids = Some(Default::default());
        // What `mod_block_entity_geometry` does around a mod's `model()` call.
        let mut per_copy = draw();
        per_copy.poses = vec![local];
        per_copy.light = 0x30F0;
        game.mark_block_entity(0, 1);
        GameBlockEntityDrawContext {
            game,
            surface: &mut per_copy,
        }
        .model(model, tint)
        .unwrap();
        game.finish_prepared_draw(&mut per_copy, corner, camera);
        let shift = (corner - camera).as_vec3();
        for vertex in &mut per_copy.vertices {
            vertex.pos = (Vec3::from(vertex.pos) + shift).to_array();
        }
        let per_copy_spans = take_spans(game);
        let (copies, copy_spans) = batch(game);
        // Independent run-boundary expectations for equal and alternating overlays.
        for (overlays, expected) in [
            (vec![], vec![]),
            (vec![Overlay::NONE; 3], vec![0]),
            (
                vec![Overlay::NONE, Overlay::new(0, true).unwrap(), Overlay::NONE],
                vec![0, 1, 2],
            ),
        ] {
            let mut surface = crate::world_geometry::WorldGeometry::default();
            surface.reset(camera.to_array(), Mat4::IDENTITY, [0.0, 0.0]);
            let instances: Vec<_> = overlays
                .into_iter()
                .map(|overlay| {
                    ModelInstance::new(corner.to_array(), rows(local), tint, light, overlay)
                })
                .collect();
            GameWorldDrawContext {
                game,
                surface: &mut surface,
            }
            .draw_model_instances(model, &instances)
            .unwrap();
            let mut vertices = Vec::new();
            game.commit_model_instances(&mut surface, camera, &mut vertices);
            let spans = take_spans(game);
            assert_eq!(
                spans.iter().map(|s| s.start as usize).collect::<Vec<_>>(),
                expected
                    .into_iter()
                    .map(|i| i * copies.len())
                    .collect::<Vec<_>>()
            );
            assert!(
                spans.iter().all(
                    |s| s.id == 0 && s.stage == horizon_shaders::render_stage("BLOCK_ENTITIES")
                )
            );
        }
        game.pack_ids = None;
        let bytes = |v: &[Vertex]| bytemuck::cast_slice::<Vertex, u8>(v).to_vec();
        assert_eq!(bytes(&copies), bytes(&per_copy.vertices), "route vertices");
        assert_eq!(bytes(&copies), bytes(&plain), "the pack changed the bake");
        let pixels = |vertices: &[Vertex], spans: &[_]| {
            entity_pixel_test::render_pack(vertices, spans).expect("software Vulkan pack")
        };
        let reference = pixels(&per_copy.vertices, &per_copy_spans);
        let painted: Vec<_> = reference.iter().filter(|p| p[..3] != [0; 3]).collect();
        assert!(
            painted.len() > 20,
            "the probe pack drew {} pixels",
            painted.len()
        );
        assert!(
            painted.iter().all(|p| **p == PACK_COLOURS[1]),
            "gbuffers_block"
        );
        let batch = pixels(&copies, &copy_spans);
        let differing = batch.iter().zip(&reference).filter(|(a, b)| a != b).count();
        assert_eq!(differing, 0, "batch pixels differ from per-copy ones");
    });
}

/// Each mod block is asked once, whatever its number of states; vanilla blocks never are;
/// an answer that isn't finite and above 0 keeps the default; the gather reaches the
/// furthest.
#[test]
fn view_distances_are_asked_once_per_mod_block() {
    let states = [
        (1, "minecraft:stone"),
        (2, "mymod:beam"),
        (3, "mymod:beam"),
        (4, "mymod:screw"),
        (5, "mymod:gear"),
    ];
    let mut asked = Vec::new();
    let distances = ViewDistances::of_states(states.into_iter(), |block| {
        asked.push(block.to_owned());
        match block {
            "mymod:beam" => 256.0,
            "mymod:screw" => f64::NAN,
            _ => VIEW_DISTANCE,
        }
    });
    assert_eq!(asked, ["mymod:beam", "mymod:screw", "mymod:gear"]);
    assert_eq!(distances.of(2), 256.0);
    assert_eq!(distances.of(3), 256.0);
    assert_eq!(distances.of(4), VIEW_DISTANCE);
    assert_eq!(distances.of(5), VIEW_DISTANCE);
    assert_eq!(distances.of(1), VIEW_DISTANCE);
    assert_eq!(distances.furthest, 256.0);
    let none = ViewDistances::of_states(std::iter::empty(), |_| unreachable!());
    assert_eq!(none.furthest, VIEW_DISTANCE);
}

/// `BlockEntityDrawContext::text` lays the font's glyphs out under the pose, a quad per
/// glyph from left to right, in the frame's light and the opaque colour it was given, with
/// the text's styles: bold widens it and doubles its glyphs, and an outline (black too)
/// rings each glyph with eight copies behind the text.
#[test]
#[ignore = "daily"]
fn text_lays_glyphs_out_under_the_pose_in_the_frames_light() {
    super::super::native_entity_refs::tests::with_game(|game| {
        // The server fixture only measures fonts; this test needs drawable glyphs.
        game.gui.atlas = horizon_client::hud::HudAtlas::build(
            &horizon_assets::resource_source::ResourceSource::directory(
                game.options.resources.to_path_buf(),
            ),
        )
        .unwrap();
        let plain = mod_api::Text::literal("AÁ");
        let mut style = mod_api::text::TextStyle::default();
        style.bold = Some(true);
        let bold = mod_api::Text::literal("A").with_style(style);
        let mut surface = draw();
        let mut drawn = GameBlockEntityDrawContext {
            game,
            surface: &mut surface,
        };
        assert_eq!(drawn.text_width(&mod_api::Text::literal("A")), Ok(6.0));
        assert_eq!(drawn.text_width(&plain), Ok(12.0));
        // Font.width: bold adds a pixel a glyph.
        assert_eq!(drawn.text_width(&bold), Ok(7.0));
        assert_eq!(
            drawn.text(&plain, [0.0, 0.0], 0xFF0000, false, None),
            Ok(12.0)
        );
        assert_eq!(surface.vertices.len(), 8, "a quad per glyph");
        // Vanilla's bitmap providers: A is 8x8 with ascent 7; Á is 9x12 with ascent 10.
        // GlyphBitmap places the top at 7 - ascent; BakedSheetGlyph adds the pen's position.
        let mut at: Vec<[f32; 3]> = surface.vertices.iter().map(|v| v.pos).collect();
        at.sort_by(|a, b| a.partial_cmp(b).unwrap());
        assert_eq!(
            at,
            [
                [10.0, 0.0, 0.0],
                [10.0, 8.0, 0.0],
                [16.0, -3.0, 0.0],
                [16.0, 9.0, 0.0],
                [18.0, 0.0, 0.0],
                [18.0, 8.0, 0.0],
                [25.0, -3.0, 0.0],
                [25.0, 9.0, 0.0],
            ]
        );
        // Red, as a vertex colour stores it (ABGR), opaque.
        assert!(surface.vertices.iter().all(|v| v.color == 0xFF00_00FF));
        assert!(surface.vertices.iter().all(|v| v.light == 0xF0F0));

        // Bold: each glyph again a pixel to the right (Font's bold offset).
        surface.vertices.clear();
        let mut drawn = GameBlockEntityDrawContext {
            game,
            surface: &mut surface,
        };
        assert_eq!(drawn.text(&bold, [0.0, 0.0], 0xFFFFFF, true, None), Ok(7.0));
        assert_eq!(surface.vertices.len(), 8, "the glyph twice");
        assert!(surface.vertices.iter().all(|v| v.light == 240 | 240 << 8));

        // A black outline: eight rings behind, then the text a hair in front of them.
        surface.vertices.clear();
        let mut drawn = GameBlockEntityDrawContext {
            game,
            surface: &mut surface,
        };
        drawn
            .text(
                &mod_api::Text::literal("A"),
                [0.0, 0.0],
                0xFFFFFF,
                true,
                Some(0),
            )
            .unwrap();
        assert_eq!(surface.vertices.len(), 9 * 4);
        let (rings, front) = surface.vertices.split_at(8 * 4);
        assert!(
            rings
                .iter()
                .all(|v| v.color == 0xFF00_0000 && v.pos[2] == 0.0)
        );
        assert!(
            front
                .iter()
                .all(|v| v.color == u32::MAX && v.pos[2] == TEXT_OVER_OUTLINE)
        );
    });
}

#[test]
#[ignore = "daily"]
fn fractional_text_advance_rounds_up_for_drawing_and_measurement() {
    use horizon_assets::resource_source::{Resource, ResourceSource};
    super::super::native_entity_refs::tests::with_game(|game| {
        let source = ResourceSource::indexed(std::collections::BTreeMap::from([(
            "assets/minecraft/font/default.json".into(),
            Resource::bytes(br#"{"providers":[{"type":"space","advances":{"X":2.25}}]}"#.to_vec()),
        )]));
        game.gui.atlas.font = horizon_client::font::Font::metrics(&source);
        let mut surface = draw();
        let mut drawn = GameBlockEntityDrawContext {
            game,
            surface: &mut surface,
        };
        let text = mod_api::Text::literal("XX");
        assert_eq!(drawn.text_width(&text), Ok(5.0));
        assert_eq!(drawn.text(&text, [0.0; 2], 0xFFFFFF, false, None), Ok(5.0));
        assert_eq!(
            drawn.text(&text, [0.0; 2], 0xFFFFFF, true, Some(0)),
            Ok(5.0)
        );
    });
}

#[test]
#[ignore = "daily"]
fn animation_clock_survives_pause_freeze_resume_and_time_updates() {
    use horizon_protocol::packets::play;
    use std::time::Duration;
    super::super::native_entity_refs::tests::with_client_game(|game| {
        game.clock = horizon_client::clock::FixedStep::client();
        game.texture_ticks = 0;
        game.clock.advance(Duration::from_millis(75), 50.0);
        game.tick_frame_visuals(true);
        assert_eq!(game.animation_time(), 1.5);
        game.clock.end_frame(true);
        game.clock.advance(Duration::from_millis(50), 50.0);
        assert_eq!(game.animation_time(), 1.5);
        game.clock.end_frame(false);
        game.clock.set_frozen(true);
        // Freeze requests become the frame's running decision at the
        // tick boundary, before end_frame snapshots it for interpolation.
        assert!(!game.clock.world_runs());
        game.clock.end_frame(false);
        assert_eq!(game.animation_time(), 2.0);
        game.clock.advance(Duration::from_millis(25), 50.0);
        let running = game.clock.world_runs();
        game.tick_frame_visuals(running);
        assert_eq!(game.texture_ticks, 1);
        assert_eq!(game.animation_time(), 2.0);
        assert_eq!(game.clock.camera_fraction(), 0.0);
        game.handle_packet(play::Clientbound::SetTime(play::SetTime {
            game_time: 0,
            clocks: vec![],
        }))
        .unwrap();
        assert_eq!(game.animation_time(), 2.0);
        game.clock.set_frozen(false);
        assert!(game.clock.world_runs());
        game.clock.end_frame(false);
        game.clock.advance(Duration::from_millis(75), 50.0);
        let running = game.clock.world_runs();
        game.tick_frame_visuals(running);
        assert_eq!(game.animation_time(), 2.5);
    });
}

#[test]
#[ignore = "daily"]
fn atlas_reset_discards_queued_text_uploads() {
    super::super::native_entity_refs::tests::with_game(|game| {
        game.text_patches
            .borrow_mut()
            .push(horizon_client::font::Patch {
                x: 0,
                y: 0,
                width: 1,
                height: 1,
                rgba: vec![255; 4],
            });
        game.forget_atlas_slots();
        assert!(game.text_patches.borrow().is_empty());
    });
}

/// A face a mod builds with `CubeFace::new` and `with_uv` draws in its sprite through
/// `BlockEntityDrawContext::cube`, its UVs cut from the sprite; an unknown sprite's face
/// is left out and the call says so.
#[test]
#[ignore = "daily"]
fn a_mod_built_cube_face_draws_in_its_sprite() {
    super::super::native_entity_refs::tests::with_game(|game| {
        // A server-side game holds only the font, so the sprite is given its place.
        game.gui
            .atlas
            .sprites
            .insert("mymod:block/casing".into(), sprite());
        let casing = sprite();
        let mut surface = draw();
        let mut drawn = GameBlockEntityDrawContext {
            game,
            surface: &mut surface,
        };
        let mut faces = [None; 6];
        // Up, the casing's top-left quarter.
        faces[1] = Some(mod_api::CubeFace::new("mymod:block/casing").with_uv([0.0, 0.0, 8.0, 8.0]));
        assert!(drawn.cube([0.0; 3], [16.0; 3], faces, 0xFFFFFF));
        assert_eq!(surface.vertices.len(), 4, "one face");
        let (mid_u, mid_v) = ((casing.u0 + casing.u1) / 2.0, (casing.v0 + casing.v1) / 2.0);
        for v in &surface.vertices {
            assert_eq!(v.pos[1], 1.0, "a 16-texel box's top, in blocks");
            assert!((casing.u0..=mid_u).contains(&v.uv[0]), "{:?}", v.uv);
            assert!((casing.v0..=mid_v).contains(&v.uv[1]), "{:?}", v.uv);
        }

        let mut surface = draw();
        let mut drawn = GameBlockEntityDrawContext {
            game,
            surface: &mut surface,
        };
        faces[0] = Some(mod_api::CubeFace::new("mymod:block/missing"));
        assert!(!drawn.cube([0.0; 3], [16.0; 3], faces, 0xFFFFFF));
        assert_eq!(surface.vertices.len(), 4, "the casing face alone");
    });
}

#[test]
fn the_pose_stack_turns_about_its_pivot_and_pops_back() {
    let mut d = draw();
    d.push();
    d.rotate_about([0.0, 1.0, 0.0], 90.0, [0.5, 0.5, 0.5]);
    // (1, 0, 0.5) turns a quarter about the block's centre to (0.5, 0, 0).
    let p = d.pose().transform_point3(Vec3::new(1.0, 0.0, 0.5));
    assert!(p.abs_diff_eq(Vec3::new(10.5, 0.0, 0.0), 1e-5), "{p}");
    d.pop();
    d.pop();
    // Popping past the block's own pose keeps it.
    let p = d.pose().transform_point3(Vec3::ZERO);
    assert_eq!(p, Vec3::new(10.0, 0.0, 0.0));
    d.translate([0.0, 2.0, 0.0]);
    d.scale([2.0, 2.0, 2.0]);
    let p = d.pose().transform_point3(Vec3::ONE);
    assert_eq!(p, Vec3::new(12.0, 4.0, 2.0));
}

/// An arm a block east of the frame's origin, turned a quarter about z,
/// with a hand a block below its pivot: `translateAndRotate` turns each
/// part about its own pivot, then moves it, and a child goes with its
/// parent. Expected corners are worked out by hand from JOML's
/// `rotationZYX` (a right-handed quarter turn takes +x to +y).
#[test]
fn a_model_part_draws_turned_about_its_pivot_and_carries_its_children() {
    use horizon_core::geometry::Direction as Face;
    use mod_api::{CubeListBuilder, LayerDefinition, MeshDefinition, PartPose};
    let mut mesh = MeshDefinition::new();
    let root = mesh.root();
    let cube = |face| CubeListBuilder::create().add_box_faces([0.0; 3], [16.0; 3], &[face]);
    let arm = mesh.add_or_replace_child(
        root,
        "arm",
        cube(Face::South),
        PartPose::offset_and_rotation(16.0, 0.0, 0.0, 0.0, 0.0, std::f32::consts::FRAC_PI_2),
    );
    mesh.add_or_replace_child(
        arm,
        "hand",
        cube(Face::North),
        PartPose::offset(0.0, 16.0, 0.0),
    );
    let mut model = LayerDefinition::create(mesh, 64, 64).bake_root();
    let drawn = |model: &ModelPart| {
        let mut d = draw();
        draw_model_part(&mut d, model, sprite(), 0xFF_FFFF);
        d.into_vertices()
    };
    let near = |v: &Vertex, at: [f32; 3]| {
        assert!(
            Vec3::from(v.pos).abs_diff_eq(Vec3::from(at), 1e-5),
            "{:?} not {at:?}",
            v.pos
        );
    };

    let all = drawn(&model);
    assert_eq!(all.len(), 8);
    // The arm's south face, (0, 0, 1) (1, 0, 1) (1, 1, 1) (0, 1, 1) in
    // its frame, turned and moved a block east, then the frame's 10.
    for (v, at) in all.iter().zip([
        [11.0, 0.0, 1.0],
        [11.0, 1.0, 1.0],
        [10.0, 1.0, 1.0],
        [10.0, 0.0, 1.0],
    ]) {
        near(v, at);
    }
    // Its net's last strip, 48 to 64 across and 16 to 32 down, in the sprite.
    assert_eq!(all[0].uv, [0.75, 0.3125]);
    // The hand's north face starts at its (1, 0, 0), the arm's (1, 1, 0).
    near(&all[4], [10.0, 1.0, 0.0]);
    near(&all[5], [10.0, 0.0, 0.0]);

    let arm = model.get_child_mut("arm").unwrap();
    arm.skip_draw = true;
    let hand_only = drawn(&model);
    assert_eq!(hand_only.len(), 4);
    near(&hand_only[0], [10.0, 1.0, 0.0]);
    model.get_child_mut("arm").unwrap().visible = false;
    assert!(drawn(&model).is_empty());
}

/// A mod registers a layer (`register_layer_definitions`) at start: the game bakes it by its
/// id and draws it, before and after a resource reload, beside vanilla's layers. The cube's
/// south face, (0, 0, 1) to (1, 1, 1) in its part's frame, sits a block east of the part's
/// origin and then the frame's 10.
#[test]
#[ignore = "daily"]
fn a_registered_layer_bakes_and_draws_before_and_after_a_reload() {
    use horizon_core::geometry::Direction as Face;
    use mod_api::{CubeListBuilder, LayerDefinition, MeshDefinition, PartPose};
    struct Golem;
    #[mod_api::__subscriptions]
    impl mod_api::Hooks for Golem {
        fn register_layer_definitions(
            &self,
            _: &mod_api::RegistrationContext,
            event: &mut mod_api::RegisterLayerDefinitionsEvent<'_>,
        ) {
            let mut mesh = MeshDefinition::new();
            let root = mesh.root();
            mesh.add_or_replace_child(
                root,
                "body",
                CubeListBuilder::create().add_box_faces([0.0; 3], [16.0; 3], &[Face::South]),
                PartPose::offset(16.0, 0.0, 0.0),
            );
            event.layers.push((
                "golem_mod:golem#main".into(),
                LayerDefinition::create(mesh, 64, 64),
            ));
        }
    }
    let drawn = |game: &Game<'_>| {
        let part = game
            .bake_layer("golem_mod:golem#main")
            .expect("the mod's layer bakes");
        let mut d = draw();
        let mut ctx = GameBlockEntityDrawContext::new(game, &mut d);
        assert!(ctx.model_part(&part, "entity/zombie/zombie", 0xFF_FFFF));
        d.into_vertices().iter().map(|v| v.pos).collect::<Vec<_>>()
    };
    let face = [
        [11.0, 0.0, 1.0],
        [12.0, 0.0, 1.0],
        [12.0, 1.0, 1.0],
        [11.0, 1.0, 1.0],
    ];
    let mods: mod_api::Mods = vec![mod_api::ModEntry::new("golem_mod", Box::new(Golem))].into();
    mod_platform::testing::with_mods(mods, || {
        crate::game::native_entity_refs::tests::with_client_game(|game| {
            crate::game::mods::register_layer_definitions(
                crate::game::execution_role::ExecutionRole::Client,
                std::path::Path::new("."),
            );
            assert_eq!(drawn(game), face);
            assert!(game.bake_layer("golem_mod:other#main").is_none());
            assert!(game.bake_layer("minecraft:zombie#main").is_some());
            game.spawn_pack_reload(crate::game::packs::ReloadKind::Selection)
                .unwrap();
            let started = std::time::Instant::now();
            while game.pack_reload.is_some() {
                assert!(
                    started.elapsed().as_secs() < 300,
                    "the reload never finished"
                );
                std::thread::sleep(std::time::Duration::from_millis(20));
                game.drive_pack_reload();
            }
            assert_eq!(drawn(game), face, "the same layer after the reload");
        });
    });
}

#[test]
fn a_quad_lands_in_its_sprite_lit_and_shaded() {
    let mut d = draw();
    // An upward face: full brightness under vanilla's level lights is
    // below 1 (two lights), so the colour is shaded but opaque.
    d.quad(
        [
            [0.0, 1.0, 0.0],
            [0.0, 1.0, 1.0],
            [1.0, 1.0, 1.0],
            [1.0, 1.0, 0.0],
        ],
        [[0.0, 0.0], [0.0, 1.0], [1.0, 1.0], [1.0, 0.0]],
        sprite(),
        0xFFFFFF,
    );
    assert_eq!(d.vertices.len(), 4);
    let v = d.vertices[2];
    assert_eq!(v.pos, [11.0, 1.0, 1.0]);
    assert_eq!(v.uv, [0.75, 0.5]);
    assert_eq!(v.light, 0xF0F0);
    let up = diffuse(Vec3::Y, diffuse_lights(false));
    assert_eq!(v.color, shaded(0xFFFFFF, up));
    assert_eq!(v.color >> 24, 0xFF);
}

/// Each face of a block, with what vanilla's entity lighting leaves of a colour on it:
/// `minecraft_mix_light` (`min(1, 0.4 + 0.6 * (max(0, l0.n) + max(0, l1.n)))`) under
/// `Lighting`'s level lights `l0 = (0.2, 1, -0.7)` and `l1 = (-0.2, 1, 0.7)`, normalised:
/// down 0.4, up 1 (clamped), north and south 0.4 + 0.6 * 0.7 / sqrt(1.53), east and west
/// 0.4 + 0.6 * 0.2 / sqrt(1.53). Worked by hand, not by the code under test.
const VANILLA_SHADE: [(Direction, [f32; 3], f32); 6] = [
    (Direction::Down, [0.0, -1.0, 0.0], 0.4),
    (Direction::Up, [0.0, 1.0, 0.0], 1.0),
    (Direction::North, [0.0, 0.0, -1.0], 0.739_567),
    (Direction::South, [0.0, 0.0, 1.0], 0.739_567),
    (Direction::West, [-1.0, 0.0, 0.0], 0.497_014),
    (Direction::East, [1.0, 0.0, 0.0], 0.497_014),
];

/// A whole block's face towards `direction`, as `FaceBakery` bakes a model element's.
fn block_face(direction: Direction) -> horizon_assets::bake::ModelQuad {
    let (from, to) = ([0.0; 3], [16.0; 3]);
    let material = Material {
        sprite: String::new(),
        force_translucent: false,
    };
    bake_flat_face(
        from,
        to,
        default_uv(from, to, direction),
        direction,
        material,
        -1,
    )
    .unwrap()
}

/// `draw` with its block's six faces drawn, one quad each, in `VANILLA_SHADE`'s order: as
/// `quad` draws them (`model` set), or as `model` and `block` draw a model's faces.
fn six_faces(draw: &mut BlockEntityDraw, model: bool) {
    for (direction, _, _) in VANILLA_SHADE {
        let quad = block_face(direction);
        let start = draw.vertices.len();
        if model {
            let face = PreparedModelFace::new(&quad, sprite());
            super::super::minecarts::emit_model_faces(
                [(face, draw.light)],
                draw.pose(),
                true,
                |_| None,
                &mut draw.vertices,
            );
            draw.shade_from(start);
        } else {
            draw.quad(quad.positions, quad.uv, sprite(), 0xFFFFFF);
        }
    }
}

/// `set_shade(false)` (`RenderTypes.text`): a quad keeps its tint whichever way it faces, and
/// a model's faces lose the normal the entity shader shades by, while shaded ones keep
/// vanilla's entity shading; an unshaded model is never handed to the prepared (GPU
/// instance) path, which shades its copies by their normals.
#[test]
fn an_unshaded_face_is_lit_by_its_light_alone_whichever_way_it_faces() {
    let mut shaded_draw = draw();
    six_faces(&mut shaded_draw, false);
    for (i, (direction, _, shade)) in VANILLA_SHADE.into_iter().enumerate() {
        let v = shaded_draw.vertices[i * 4];
        let want = 255.0 * shade;
        for channel in v.color.to_le_bytes()[..3].iter() {
            assert!(
                (f32::from(*channel) - want).abs() <= 1.0,
                "{direction:?}: {:#x} for {want}",
                v.color
            );
        }
    }
    let mut model = draw();
    six_faces(&mut model, true);
    assert!(
        model
            .vertices
            .iter()
            .all(|v| horizon_client::mesher::culls_back(v.normal)),
        "block model faces cull their back faces"
    );

    let mut unshaded = draw();
    unshaded.shade = false;
    six_faces(&mut unshaded, false);
    six_faces(&mut unshaded, true);
    assert_eq!(unshaded.vertices.len(), 48);
    for (i, v) in unshaded.vertices.iter().enumerate() {
        assert_eq!(v.color, u32::MAX);
        assert_eq!(
            v.normal[3],
            if i < 24 { 0 } else { 1 },
            "no direction shading; model faces stay culled with the baked colour"
        );
        assert_eq!(v.light, 0xF0F0);
    }
    // The model faces keep their outward normal for a shader pack's own lighting.
    assert_eq!(unshaded.vertices[24].normal[..3], [0, -127, 0]);

    unshaded.prepared = true;
    assert!(!unshaded.defer_model(0, 1, u32::MAX));
    unshaded.shade = true;
    assert!(unshaded.defer_model(0, 1, u32::MAX));
}

/// The pixels vanilla draws a full-bright white face in, shaded (an entity render type) and
/// not (`RenderTypes.text`), facing each way, through the real entity shader: the texel
/// times the light map's colour (the test frame's is 128, 192, 255), times `VANILLA_SHADE`
/// when shaded. Both routes: `quad`'s baked colour and a model's shader-lit normal.
#[test]
#[ignore = "daily"]
fn unshaded_faces_draw_the_texel_and_shaded_ones_vanillas_entity_shading() {
    const LIGHT_MAP: [f32; 3] = [128.0, 192.0, 255.0];
    let white = [255u8; 16 * 16 * 4];
    let full = Rect {
        u0: 0.0,
        v0: 0.0,
        u1: 1.0,
        v1: 1.0,
        w: 16,
        h: 16,
    };
    for model in [false, true] {
        for shade in [true, false] {
            let mut d = draw();
            d.poses = vec![Mat4::IDENTITY];
            d.shade = shade;
            for (direction, normal, vanilla) in VANILLA_SHADE {
                let quad = block_face(direction);
                d.vertices.clear();
                if model {
                    let face = PreparedModelFace::new(&quad, full);
                    super::super::minecarts::emit_model_faces(
                        [(face, d.light)],
                        Mat4::IDENTITY,
                        true,
                        |_| None,
                        &mut d.vertices,
                    );
                    d.shade_from(0);
                } else {
                    d.quad(quad.positions, quad.uv, full, 0xFFFFFF);
                }
                // Look straight at the face: its outward normal turned towards the viewer.
                let normal = Vec3::from_array(normal);
                let centre = Vec3::splat(0.5) + normal * 0.5;
                let view = Mat4::from_translation(Vec3::new(0.0, 0.0, 0.5))
                    * Mat4::from_scale(Vec3::new(1.5, 1.5, 0.1))
                    * Mat4::from_quat(Quat::from_rotation_arc(normal, Vec3::Z))
                    * Mat4::from_translation(-centre);
                let pixels = horizon_client::gfx::entity_pixel_test::render(
                    &d.vertices,
                    [16, 16],
                    &white,
                    view,
                    false,
                )
                .expect("software Vulkan entity pixels");
                let at = (32 * 64 + 32) * 4;
                let factor = if shade { vanilla } else { 1.0 };
                for (got, light) in pixels[at..at + 3].iter().zip(LIGHT_MAP) {
                    let want = light * factor;
                    assert!(
                        (f32::from(*got) - want).abs() <= 1.0,
                        "model {model}, shade {shade}, {direction:?}: {got} for {want}"
                    );
                }
            }
        }
    }
}
