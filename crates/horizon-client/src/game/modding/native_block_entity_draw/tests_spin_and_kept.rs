/// A frustum that sees nothing.
struct Blind;
impl Cull for Blind {
    fn intersects(&self, _: Vec3, _: Vec3) -> bool {
        false
    }
    fn contains(&self, _: Vec3, _: Vec3) -> bool {
        false
    }
}

#[test]
fn infinite_bounds_and_frames_without_a_frustum_are_never_culled() {
    let origin = Vec3::new(1.0e6, 0.0, 0.0);
    let infinite = [f32::NEG_INFINITY, 0.0, 0.0, f32::INFINITY, 1.0, 1.0];
    assert!(!in_frustum(Some(&Blind), origin, DEFAULT_BOUNDS));
    assert!(in_frustum(Some(&Blind), origin, infinite));
    assert!(in_frustum(None::<&Blind>, origin, DEFAULT_BOUNDS));
}

#[test]
fn a_tint_keeps_its_channels_in_vertex_order() {
    // The vertex colour is RGBA8 read little-endian: red in the low byte.
    assert_eq!(shaded(0x10_20_30, 1.0), 0xFF_30_20_10);
}

fn machine() -> ModRevision {
    ModBlockEntity::new("mymod:machine".into(), Default::default()).revision()
}

fn vertex(x: f32) -> Vertex {
    Vertex {
        pos: [x, 0.0, 0.0],
        ..bytemuck::Zeroable::zeroed()
    }
}

const KEY: KeptKey = KeptKey {
    dim: Dim::Overworld,
    state: 7,
    light: 0xF0F0,
    glyphs: 0,
};

/// A part drawn after `spin` turns about its pivot by the animation clock
/// (90 degrees a tick about +y takes +x to -z, by the right
/// hand), its normal with it; what is drawn after `still` and before the
/// spin stays; all of it is moved by the origin.
#[test]
fn a_spinning_part_turns_with_the_animation_clock_and_the_rest_stays() {
    let mut draw = draw();
    let at = |x: f32, y: f32, z: f32, normal: [i8; 4]| Vertex {
        pos: [x, y, z],
        normal,
        ..bytemuck::Zeroable::zeroed()
    };
    draw.vertices.push(at(1.0, 0.5, 0.5, [0; 4]));
    draw.spin([0.0, 1.0, 0.0], [0.5, 0.5, 0.5], 90.0, 0.0);
    draw.vertices.push(at(1.0, 0.5, 0.5, [127, 0, 0, 127]));
    draw.still();
    draw.vertices.push(at(0.0, 0.0, 0.0, [0; 4]));
    let origin = Vec3::new(10.0, 0.0, 0.0);
    let close = |a: [f32; 3], b: [f32; 3]| a.iter().zip(b).all(|(a, b)| (a - b).abs() < 1e-4);
    // A tick and a half: 135 degrees.
    let mut out = Vec::new();
    place_turning(&draw.vertices, &draw.spins, 1.5, origin, &mut out);
    assert!(close(out[0].pos, [11.0, 0.5, 0.5]), "{:?}", out[0].pos);
    let h = 0.5 * std::f32::consts::FRAC_1_SQRT_2;
    assert!(
        close(out[1].pos, [10.5 - h, 0.5, 0.5 - h]),
        "{:?}",
        out[1].pos
    );
    assert!(close(out[2].pos, [10.0, 0.0, 0.0]), "{:?}", out[2].pos);
    // One tick: a quarter turn, +x to -z, the normal along.
    out.clear();
    place_turning(&draw.vertices, &draw.spins, 1.0, origin, &mut out);
    assert!(close(out[1].pos, [10.5, 0.5, 0.0]), "{:?}", out[1].pos);
    assert_eq!(out[1].normal, [0, 0, -127, 127]);
    // Four ticks: all the way round, and a long session's late clock is no
    // less exact.
    out.clear();
    place_turning(
        &draw.vertices,
        &draw.spins,
        4_000_000_000.0,
        origin,
        &mut out,
    );
    assert!(close(out[1].pos, [11.0, 0.5, 0.5]), "{:?}", out[1].pos);
}

/// An unshaded model face (`set_shade(false)`: `w` 0, its normal kept for a shader pack)
/// turns its normal with a spinning part, and stays unshaded.
#[test]
fn an_unshaded_spinning_face_turns_its_normal_and_stays_unshaded() {
    let mut draw = draw();
    draw.spin([0.0, 1.0, 0.0], [0.5, 0.5, 0.5], 90.0, 0.0);
    draw.vertices.push(Vertex {
        pos: [1.0, 0.5, 0.5],
        normal: [127, 0, 0, 0],
        ..bytemuck::Zeroable::zeroed()
    });
    let mut out = Vec::new();
    // One tick: a quarter turn about +y takes +x to -z.
    place_turning(&draw.vertices, &draw.spins, 1.0, Vec3::ZERO, &mut out);
    assert_eq!(out[0].normal, [0, 0, -127, 0]);
}

/// A `terrain_model` vertex keeps its normal as floats, and a fluid its sprite in the same
/// field: a spinning part turns the one and leaves the other.
#[test]
fn a_spinning_terrain_model_turns_its_float_normal() {
    let mut draw = draw();
    draw.spin([0.0, 1.0, 0.0], [0.5; 3], 90.0, 0.0);
    let vertex = |layer, glint_uv| Vertex {
        pos: [1.0, 0.5, 0.5],
        layer,
        glint_uv,
        ..bytemuck::Zeroable::zeroed()
    };
    draw.vertices.push(vertex(
        gfx::TERRAIN_MODEL_SOLID_OVERLAY | 7 << 16,
        [0.6, 0.8],
    ));
    draw.vertices.push(vertex(gfx::FLUID_OVERLAY, [41.0, 0.0]));
    let mut out = Vec::new();
    // One tick: a quarter turn about +y takes +x to -z.
    place_turning(&draw.vertices, &draw.spins, 1.0, Vec3::ZERO, &mut out);
    let turned = terrain_model_normal(&out[0]).unwrap();
    assert!(
        turned.abs_diff_eq(Vec3::new(0.0, 0.8, -0.6), 1e-6),
        "{turned}"
    );
    assert_eq!(out[1].glint_uv, [41.0, 0.0]);
    assert_eq!(terrain_model_normal(&out[1]), None);
}

/// An unshaded spinning `quad` (likewise `cube`/`model_part`, which draw through it or
/// keep a model's normal) keeps its outward normal turned for a shader pack, with `w` 0
/// so the entity shader still does not shade it: east turned a quarter about +y faces -z.
#[test]
fn an_unshaded_spinning_quad_keeps_a_turning_normal_for_a_shader_pack() {
    let mut draw = draw();
    draw.shade = false;
    draw.spin([0.0, 1.0, 0.0], [0.5; 3], 90.0, 0.0);
    let east = [
        [1.0, 0.0, 0.0],
        [1.0, 1.0, 0.0],
        [1.0, 1.0, 1.0],
        [1.0, 0.0, 1.0],
    ];
    draw.quad(east, [[0.0; 2]; 4], sprite(), 0xFFFFFF);
    assert!(
        draw.vertices
            .iter()
            .all(|v| v.normal == [127, 0, 0, 0] && v.color == u32::MAX),
        "{:?}",
        draw.vertices.iter().map(|v| v.normal).collect::<Vec<_>>()
    );
    let mut out = Vec::new();
    place_turning(&draw.vertices, &draw.spins, 1.0, Vec3::ZERO, &mut out);
    assert!(out.iter().all(|v| v.normal == [0, 0, -127, 0]));
}

#[test]
fn kept_geometry_is_drawn_again_until_what_it_was_drawn_with_changes() {
    let mut kept = KeptGeometry::default();
    let pos = [1, 2, 3];
    let mut entity = ModBlockEntity::new(
        "mymod:machine".into(),
        ModBlockEntityFields {
            data: vec![0],
            ..Default::default()
        },
    );
    let drawn = entity.revision();
    kept.keep(
        pos,
        KEY,
        drawn,
        DEFAULT_BOUNDS,
        &[vertex(0.5)],
        Vec::new(),
        0,
    );
    let entry = kept.get(pos, KEY, entity.revision(), 1).expect("kept");
    assert_eq!(entry.vertices.len(), 1);
    assert_eq!(entry.vertices[0].pos, [0.5, 0.0, 0.0]);
    assert_eq!(entry.bounds, DEFAULT_BOUNDS);
    // New data from the server, another state, light or dimension, or
    // another position: none of them is the kept geometry.
    entity.data[0] = 1;
    assert!(kept.get(pos, KEY, entity.revision(), 1).is_none());
    for changed in [
        KeptKey { state: 8, ..KEY },
        KeptKey {
            light: 0x00F0,
            ..KEY
        },
        KeptKey {
            dim: Dim::Nether,
            ..KEY
        },
        KeptKey { glyphs: 1, ..KEY },
    ] {
        assert!(kept.get(pos, changed, drawn, 1).is_none());
    }
    assert!(kept.get([1, 2, 4], KEY, drawn, 1).is_none());
    // Another block entity in its place, as the old one was: not it.
    let replaced = ModBlockEntity::new(
        "mymod:machine".into(),
        ModBlockEntityFields {
            data: vec![0],
            ..Default::default()
        },
    );
    assert!(kept.get(pos, KEY, replaced.revision(), 1).is_none());
    // Drawn again and kept with the new data, it replaces the old.
    kept.keep(
        pos,
        KEY,
        entity.revision(),
        DEFAULT_BOUNDS,
        &[vertex(0.25)],
        Vec::new(),
        2,
    );
    assert!(kept.get(pos, KEY, drawn, 2).is_none());
    let entry = kept
        .get(pos, KEY, entity.revision(), 2)
        .expect("kept again");
    assert_eq!(entry.vertices[0].pos, [0.25, 0.0, 0.0]);
    // Drawn without keeping: forgotten.
    kept.forget(pos);
    assert!(kept.get(pos, KEY, entity.revision(), 3).is_none());
}

#[test]
fn kept_geometry_out_of_view_for_its_ticks_is_swept() {
    let mut kept = KeptGeometry::default();
    let (seen, gone) = ([0, 0, 0], [5, 0, 0]);
    let m = machine();
    kept.keep(seen, KEY, m, DEFAULT_BOUNDS, &[vertex(0.0)], Vec::new(), 0);
    kept.keep(gone, KEY, m, DEFAULT_BOUNDS, &[vertex(0.0)], Vec::new(), 0);
    kept.get(gone, KEY, m, 50);
    // A sweep at 100 keeps both: each was drawn in the last 100 ticks.
    kept.sweep(100);
    assert!(kept.entries.contains_key(&gone));
    assert!(kept.entries.contains_key(&seen));
    kept.get(seen, KEY, m, 150);
    // At 199 no sweep is due yet; at 200 the one last drawn at 50 goes.
    kept.sweep(199);
    assert!(kept.entries.contains_key(&gone));
    kept.sweep(200);
    assert!(!kept.entries.contains_key(&gone));
    assert!(kept.get(seen, KEY, m, 200).is_some());
}

/// A block entity drawn inside another frame comes out under that
/// frame's pose, its normals turned (by the inverse transpose, so a
/// nonuniform scale keeps them across their faces) and unit again,
/// whole finite quads only; its quads keep their normals for the shader
/// and it inherits the outer frame's glint; a second such draw inside
/// it is refused until the first ends, and a refused entry does not
/// free the first guard.
#[test]
fn a_block_entity_drawn_inside_a_frame_is_posed_and_never_nests() {
    let mut outer = draw();
    outer.translate([0.0, 1.0, 0.0]);
    outer.scale([0.5, 0.5, 0.5]);
    outer.rotate_about([0.0, 1.0, 0.0], 90.0, [0.0; 3]);
    outer.glint = true;
    let mut inner = outer.nested();
    assert_eq!(inner.pose(), Mat4::IDENTITY);
    assert!(inner.glint, "the nested frame starts with the outer glint");
    assert!(inner.shader_lit, "its quads keep their normals");
    let tint = 0x80_40_20;
    inner.quad(
        [
            [0.0, 1.0, 0.0],
            [0.0, 1.0, 1.0],
            [1.0, 1.0, 1.0],
            [1.0, 1.0, 0.0],
        ],
        [[0.0; 2]; 4],
        sprite(),
        tint,
    );
    assert!(
        inner
            .vertices
            .iter()
            .all(|v| v.normal == [0, 127, 0, 127] && v.color == shaded(tint, 1.0)),
        "a nested quad is lit by the shader where the outer pose turns it"
    );
    inner.glint_from(0);
    assert!(
        inner
            .vertices
            .iter()
            .all(|v| v.layer & 0xFFFF == horizon_client::mobs::render::ARMOR_GLINT)
    );
    let corner = Vertex {
        pos: [1.0, 0.0, 0.0],
        normal: [127, 0, 0, 127],
        ..bytemuck::Zeroable::zeroed()
    };
    let quad = [corner; 4];
    let mut five = quad.to_vec();
    five.push(corner);
    outer.append_posed(&five);
    assert_eq!(outer.vertices.len(), 4, "a part of a quad is left out");
    let close = |a: [f32; 3], b: [f32; 3]| a.iter().zip(b).all(|(a, b)| (a - b).abs() < 1e-4);
    // +x turned a quarter about +y is -z, then halved, lifted a block and
    // moved to the frame's origin (10 blocks along +x)
    assert!(
        close(outer.vertices[0].pos, [10.0, 1.0, -0.5]),
        "{:?}",
        outer.vertices[0].pos
    );
    assert_eq!(outer.vertices[0].normal, [0, 0, -127, 127]);
    // A quad that is not finite under the pose is left out whole.
    let bad = Vertex {
        pos: [f32::NAN, 0.0, 0.0],
        ..bytemuck::Zeroable::zeroed()
    };
    assert_eq!(outer.append_posed(&[bad; 4]), 0);
    assert_eq!(outer.vertices.len(), 4);
    let flat = Vertex {
        normal: [127, 0, 0, 0],
        ..corner
    };
    assert_eq!(outer.append_posed(&[flat; 4]), 4);
    assert_eq!(outer.vertices[4].normal, [0, 0, -127, 0]);
    // Under a nonuniform scale a normal takes the inverse transpose:
    // (1, 1, 0) scaled by (2, 1, 1) heads (2, 1, 0) directly and
    // (1, 2, 0) across its face.
    let mut stretched = draw();
    stretched.scale([2.0, 1.0, 1.0]);
    let diagonal = Vertex {
        normal: [90, 90, 0, 127],
        ..bytemuck::Zeroable::zeroed()
    };
    assert_eq!(stretched.append_posed(&[diagonal; 4]), 4);
    assert_eq!(stretched.vertices[0].normal, [57, 114, 0, 127]);
    let first = NestedBlockEntity::enter().expect("nothing is drawn inside yet");
    assert!(NestedBlockEntity::enter().is_none());
    assert!(
        NestedBlockEntity::enter().is_none(),
        "a refused entry does not free the first guard"
    );
    drop(first);
    assert!(NestedBlockEntity::enter().is_some());
}

#[test]
fn a_faded_item_moves_to_the_translucent_item_sheet_with_its_colours_multiplied() {
    use horizon_client::gfx::{
        FADED_GLINT_ITEM_OVERLAY, OIT_ENTITY, TRANSLUCENT_GLINT_ITEM_OVERLAY,
        TRANSLUCENT_ITEM_OVERLAY,
    };
    let tier = 3u32 << 16;
    let special_overlay = horizon_client::gfx::WATER_MASK_OVERLAY;
    let mk = |layer: u32, color: u32| Vertex {
        pos: [0.0; 3],
        uv: [0.0; 2],
        color,
        light: 0x00F0_00F0,
        normal: [0; 4],
        layer,
        glint_uv: [0.0; 2],
    };
    // Vertex colors are ABGR: A=0xFF, B=0x40, G=0x80, R=0xC0 -> 0xFF_40_80_C0.
    let base_color = 0xFF_40_80_C0;
    let translucent_base = 0x80_40_80_C0;

    // Opaque tint (A = 0xFF): multiplies RGB in ABGR order without changing layers or OIT.
    let mut opaque = vec![
        mk(tier | OIT_ENTITY, base_color),
        mk(7 | tier | OIT_ENTITY, base_color),
        mk(TRANSLUCENT_ITEM_OVERLAY | tier, translucent_base),
    ];
    // ARGB: A=0xFF, R=0x80, G=0xFF, B=0x40.
    tint_item_vertices(&mut opaque, 0xFF_80_FF_40);
    // Expected ABGR: A=0xFF, B=0x40*0x40/255=0x10, G=0x80*0xFF/255=0x80, R=0xC0*0x80/255=0x60.
    assert_eq!(opaque[0].color, 0xFF_10_80_60);
    assert_eq!(opaque[0].layer, tier | OIT_ENTITY);
    assert_eq!(opaque[1].color, 0xFF_10_80_60);
    assert_eq!(opaque[1].layer, 7 | tier | OIT_ENTITY);
    assert_eq!(opaque[2].color, 0x80_10_80_60);
    assert_eq!(opaque[2].layer, TRANSLUCENT_ITEM_OVERLAY | tier);

    // Translucent tint (A = 0x80 < 255): plain (0) moves to the translucent item overlay
    // and foil (7, and an already-translucent glint quad) to the faded glint overlay, all
    // preserving HDR tier bits and clearing OIT_ENTITY; already-translucent plain and
    // special overlays keep their layer unchanged while multiplying colour + alpha.
    let mut faded = vec![
        mk(tier | OIT_ENTITY, base_color),
        mk(7 | tier | OIT_ENTITY, base_color),
        mk(TRANSLUCENT_ITEM_OVERLAY | tier, translucent_base),
        mk(TRANSLUCENT_GLINT_ITEM_OVERLAY | tier, translucent_base),
        mk(special_overlay | tier, base_color),
    ];
    tint_item_vertices(&mut faded, 0x80_80_FF_40);
    assert_eq!(faded[0].color, 0x80_10_80_60);
    assert_eq!(faded[0].layer, TRANSLUCENT_ITEM_OVERLAY | tier);
    assert_eq!(faded[1].color, 0x80_10_80_60);
    assert_eq!(faded[1].layer, FADED_GLINT_ITEM_OVERLAY | tier);
    // 0x80 * 0x80 / 255 = 16384 / 255 = 64 = 0x40.
    assert_eq!(faded[2].color, 0x40_10_80_60);
    assert_eq!(faded[2].layer, TRANSLUCENT_ITEM_OVERLAY | tier);
    assert_eq!(faded[3].color, 0x40_10_80_60);
    assert_eq!(faded[3].layer, FADED_GLINT_ITEM_OVERLAY | tier);
    assert_eq!(faded[4].color, 0x80_10_80_60);
    assert_eq!(faded[4].layer, special_overlay | tier);
}

#[test]
fn special_light_inverts_vertex_light_for_every_packed_byte() {
    for packed in 0..=u8::MAX {
        let light = horizon_client::block_entity_render::vertex_light(packed);
        assert_eq!(super::super::minecarts::special_light(light), packed);
    }
}

#[test]
fn has_special_model_covers_special_blocks_and_excludes_plain_blocks() {
    use super::super::text_displays::has_special_model;
    for special in [
        "chest",
        "trapped_chest",
        "ender_chest",
        "copper_chest",
        "oxidized_copper_chest",
        "shulker_box",
        "red_shulker_box",
        "white_banner",
        "white_wall_banner",
        "skeleton_skull",
        "zombie_head",
        "bell",
        "conduit",
        "decorated_pot",
        "enchanting_table",
        "copper_golem_statue",
        "end_portal",
        "end_gateway",
    ] {
        assert!(has_special_model(special), "{special} should be special");
    }
    for plain in ["stone", "oak_planks", "piston_head", "air", "furnace"] {
        assert!(!has_special_model(plain), "{plain} should not be special");
    }
}

/// `item` drawn unlit is the item's own colours at full light: no face shaded by the level's
/// lights (a lit block item's side faces are), whatever light the draw has.
#[test]
#[ignore = "daily"]
fn an_unlit_item_is_unshaded_at_full_light() {
    super::super::native_entity_refs::tests::with_game(|game| {
        game.gui.atlas = horizon_client::hud::HudAtlas::build(
            &horizon_assets::resource_source::ResourceSource::directory(
                game.options.resources.to_path_buf(),
            ),
        )
        .unwrap();
        let stack = ItemStack::new("minecraft:white_concrete", 1);
        let drawn = |unlit: bool| {
            let mut surface = draw();
            surface.light = 0;
            game.native_draw_unlit(&mut surface, unlit);
            assert!(game.native_draw_item(&mut surface, &stack, DisplayContext::Ground, None, 0));
            surface.vertices
        };
        let lit = drawn(false);
        assert!(!lit.is_empty());
        assert!(lit.iter().all(|v| v.light == 0));
        assert!(
            lit.iter().any(|v| v.color != u32::MAX),
            "a lit cube's side faces are shaded"
        );
        let unlit = drawn(true);
        assert_eq!(unlit.len(), lit.len());
        for v in &unlit {
            assert_eq!(v.color, u32::MAX, "white, opaque, unshaded");
            assert_eq!(v.light, 0xF0F0);
        }
    });
}

#[test]
#[ignore = "daily"]
fn draw_block_draws_special_renderer_blocks_with_default_data() {
    super::super::native_entity_refs::tests::with_client_game(|game| {
        game.gui.atlas = horizon_client::hud::HudAtlas::build(
            &horizon_assets::resource_source::ResourceSource::directory(
                game.options.resources.to_path_buf(),
            ),
        )
        .unwrap();
        let key = |name: &str| {
            use crate::game::api_values::TryIntoApi;
            let id = game.pack.assets.registry.default_state(name).unwrap();
            id.try_into_api().unwrap().block()
        };
        let plain_count = |name: &str, props: &[(&str, &str)]| {
            let registry = &game.pack.assets.registry;
            let mut state = registry
                .default_state(name)
                .and_then(|id| registry.state(id))
                .cloned()
                .unwrap();
            for (k, v) in props {
                *state.properties.get_mut(*k).unwrap() = (*v).to_owned();
            }
            let id = registry.id(&state).unwrap();
            let mut out = Vec::new();
            game.block_model_vertices(id, 42, Mat4::IDENTITY, 0xF0F0, true, &mut out);
            out.len()
        };

        // Chest (single and double half), banner, and head draw special-renderer geometry
        // with no block entity in the world.
        for (name, props) in [
            ("minecraft:chest", &[][..]),
            ("minecraft:chest", &[("type", "left")][..]),
            ("minecraft:white_banner", &[][..]),
            ("minecraft:zombie_head", &[][..]),
        ] {
            let mut surface = draw();
            let mut ctx = GameBlockEntityDrawContext {
                game,
                surface: &mut surface,
            };
            assert!(ctx.block(key(name), props), "{name} {props:?}");
            assert!(
                surface.vertices.len() > plain_count(name, props),
                "{name} {props:?} should append special-renderer vertices"
            );
        }

        // Enchanting table draws BOTH its plain blockstate faces and its special-renderer book.
        let table_plain = plain_count("minecraft:enchanting_table", &[]);
        assert!(table_plain > 0);
        let mut table_surface = draw();
        {
            let mut ctx = GameBlockEntityDrawContext {
                game,
                surface: &mut table_surface,
            };
            assert!(ctx.block(key("minecraft:enchanting_table"), &[]));
        }
        assert!(
            table_surface.vertices.len() > table_plain,
            "enchanting table should emit plain faces plus special book geometry"
        );

        // Plain block emits only its baked faces.
        let stone_plain = plain_count("minecraft:stone", &[]);
        let mut stone_surface = draw();
        {
            let mut ctx = GameBlockEntityDrawContext {
                game,
                surface: &mut stone_surface,
            };
            assert!(ctx.block(key("minecraft:stone"), &[]));
        }
        assert_eq!(stone_surface.vertices.len(), stone_plain);

        // Exercise the special geometry through the host, including changes made while unlit.
        let mut chest = draw();
        chest.light = 0;
        let mut ctx = GameBlockEntityDrawContext {
            game,
            surface: &mut chest,
        };
        let chest_key = key("minecraft:chest");
        assert!(ctx.block(chest_key, &[]));
        ctx.unlit(true);
        ctx.set_shade(false);
        assert!(ctx.block(chest_key, &[]));
        ctx.unlit(false);
        assert!(ctx.block(chest_key, &[]));
        let (lit, rest) = chest.vertices.split_at(chest.vertices.len() / 3);
        let (bright, flat) = rest.split_at(lit.len());
        assert!(lit.iter().any(|v| v.normal[3].unsigned_abs() >= 64));
        assert!(
            bright
                .iter()
                .all(|v| v.light == horizon_client::mobs::render::FULL_BRIGHT
                    && v.normal[3].unsigned_abs() < 64)
        );
        assert!(
            flat.iter()
                .all(|v| v.light == 0 && v.normal[3].unsigned_abs() < 64)
        );

        // Glint applies to the special-renderer geometry as well.
        let mut glinted = draw();
        {
            let mut ctx = GameBlockEntityDrawContext {
                game,
                surface: &mut glinted,
            };
            ctx.set_glint(true);
            assert!(ctx.block(key("minecraft:chest"), &[]));
        }
        assert!(!glinted.vertices.is_empty());
        assert!(
            glinted
                .vertices
                .iter()
                .all(|v| v.layer & 0xFFFF == horizon_client::mobs::render::ARMOR_GLINT),
            "glint must cover special-renderer vertices"
        );

        // Unknown property keeps the false contract and emits nothing.
        let mut bad = draw();
        {
            let mut ctx = GameBlockEntityDrawContext {
                game,
                surface: &mut bad,
            };
            assert!(!ctx.block(key("minecraft:chest"), &[("not_a_prop", "true")]));
        }
        assert!(bad.vertices.is_empty());
    });
}

/// A mod block entity whose block no part draws for is skipped before its bounds and
/// submit calls (and not collected at all), while the block a part draws for collects
/// and draws as before, kept geometry included. On a chest template the mod draws a chest
/// with its own block entity type or container, and the vanilla renderer one with only
/// the template.
#[test]
#[ignore = "daily"]
fn unhandled_mod_block_entities_are_skipped_and_handled_ones_still_draw() {
    use crate::game::execution_role::ExecutionRole;
    use horizon_client::chunk::Chunk;
    use mod_api::{
        BlockEntityPart, BlockEntityRenderBoundingBoxEvent, BlockEntitySubmitEvent, BlockPart,
        BlocksEvent, ClientHost, Hooks, Registrar, RegistrationContext,
    };
    use std::sync::{Arc, Mutex};

    const BLOCK: &str = "draw_skip_machine:casing";
    const LOOT_CHEST: &str = "draw_skip_machine:loot_chest";
    const SLOT_CHEST: &str = "draw_skip_machine:slot_chest";
    const PLAIN_CHEST: &str = "draw_skip_machine:plain_chest";
    const KIND: &str = "draw_skip_machine:rotor";
    static SUBMITS: Mutex<Vec<[i32; 3]>> = Mutex::new(Vec::new());
    static BOUNDS: Mutex<Vec<[i32; 3]>> = Mutex::new(Vec::new());

    struct Rotor;
    #[mod_api::horizon_part]
    impl BlockPart for Rotor {}
    #[mod_api::horizon_part]
    impl BlockEntityPart for Rotor {
        fn block_entity_submit(&self, _: &dyn ClientHost, event: &mut BlockEntitySubmitEvent<'_>) {
            SUBMITS.lock().unwrap().push(event.pos);
            let draw = &mut *event.draw;
            assert!(draw.quad(
                "block/stone",
                [
                    [0.0, 0.75, 0.0],
                    [0.0, 0.25, 0.0],
                    [0.125, 0.25, 0.0],
                    [0.125, 0.75, 0.0],
                ],
                [0.0, 0.0, 16.0, 16.0],
                0xFF_0000,
            ));
            draw.keep();
        }
        fn block_entity_render_bounding_box(
            &self,
            _: &dyn ClientHost,
            event: &mut BlockEntityRenderBoundingBoxEvent<'_>,
        ) {
            BOUNDS.lock().unwrap().push(event.pos);
        }
    }
    struct Machine;
    #[mod_api::__subscriptions]
    impl Hooks for Machine {
        fn register(&self, r: &mut dyn Registrar, _: &RegistrationContext) {
            let kind = r
                .block_entity_type("rotor")
                .blocks(&[BLOCK, LOOT_CHEST])
                .build();
            r.block_entity_part(&kind, Rotor).unwrap();
            // A container and a part by block, with no type declared.
            let slots = r.block_key(SLOT_CHEST);
            let container = mod_api::ModContainer {
                slots: 9,
                ..Default::default()
            };
            r.block_container(&slots, container);
            r.block_entity_part_on_block(slots, Rotor);
        }
        fn blocks(&self, _: &RegistrationContext, event: &mut BlocksEvent<'_>) {
            event
                .blocks
                .push(mod_api::Block::new(BLOCK, "minecraft:stone"));
            for chest in [LOOT_CHEST, SLOT_CHEST, PLAIN_CHEST] {
                event
                    .blocks
                    .push(mod_api::Block::new(chest, "minecraft:chest"));
            }
        }
    }

    if super::super::native_entity_refs::tests::run_fresh_cases(
        "game::native_block_entity_draw::tests::unhandled_mod_block_entities_are_skipped_and_handled_ones_still_draw",
        "HORIZON_BE_DRAW_SKIP_CHILD",
        &["game"],
    ) {
        return;
    }
    let mods: mod_api::Mods = vec![mod_api::ModEntry::new(
        "draw_skip_machine",
        Box::new(Machine),
    )]
    .into();
    mod_platform::__private::install(mods.clone());
    crate::game::api_values::install_parts(&mods).unwrap();
    let base = std::path::PathBuf::from(std::env::var_os("HORIZON_TEST_RESOURCES").unwrap());
    let root = crate::game::mods::content_root(&base, &Default::default())
        .unwrap()
        .prepared()
        .to_path_buf();
    super::super::native_entity_refs::tests::with_game_role(root, ExecutionRole::Client, |game| {
        let state = game.pack.assets.registry.default_state(BLOCK).unwrap();
        let stone = game
            .pack
            .assets
            .registry
            .default_state("minecraft:stone")
            .unwrap();
        game.world
            .chunks
            .insert((0, 0), Arc::new(Chunk::empty(0, 0)));
        game.world.set(0, 64, 0, state).unwrap();
        game.world.set(2, 64, 0, stone).unwrap();
        for pos in [[0, 64, 0], [2, 64, 0]] {
            game.world.block_entities.insert(
                (pos[0], pos[1], pos[2]),
                BlockEntity::Mod(Box::new(ModBlockEntity::new(
                    KIND.into(),
                    Default::default(),
                ))),
            );
        }
        let camera = DVec3::new(0.5, 64.5, 0.5);
        // Both blocks' templates have no block entity, so both would be collected
        // for drawing; only the handled one's block has a draw part.
        assert_eq!(
            game.untemplated_mod_block_entities(camera),
            vec![([0, 64, 0], state.0)]
        );
        let blocks = [([0, 64, 0], state.0), ([2, 64, 0], stone.0)];
        let mut out = Vec::new();
        game.mod_block_entity_geometry(blocks.iter(), camera, 0.0, &mut out);
        assert_eq!(out.len(), 4, "the handled block's quad");
        assert_eq!(*SUBMITS.lock().unwrap(), [[0, 64, 0]]);
        assert_eq!(*BOUNDS.lock().unwrap(), [[0, 64, 0]]);
        // Kept: the next pass draws the kept quad with no new submit or bounds call.
        let mut out = Vec::new();
        game.mod_block_entity_geometry(blocks.iter(), camera, 0.0, &mut out);
        assert_eq!(out.len(), 4);
        assert_eq!(SUBMITS.lock().unwrap().len(), 1);
        assert_eq!(BOUNDS.lock().unwrap().len(), 1);

        // The chests, chosen as `entity_geometry` chooses among the visible blocks.
        let own = || ModBlockEntity::new(KIND.into(), Default::default());
        let chests = [
            (LOOT_CHEST, 4, BlockEntity::Mod(Box::new(own()))),
            (SLOT_CHEST, 6, BlockEntity::Mod(Box::new(own()))),
            (PLAIN_CHEST, 8, BlockEntity::for_block(PLAIN_CHEST).unwrap()),
        ]
        .map(|(block, x, entity)| {
            let state = game.pack.assets.registry.default_state(block).unwrap();
            game.world.set(x, 64, 0, state).unwrap();
            game.world.block_entities.insert((x, 64, 0), entity);
            ([x, 64, 0], state.0)
        });
        SUBMITS.lock().unwrap().clear();
        let left = chests
            .iter()
            .filter(|(_, state)| game.leaves_block_entity_to_mods(*state));
        game.mod_block_entity_geometry(left, camera, 0.0, &mut Vec::new());
        assert_eq!(*SUBMITS.lock().unwrap(), [[4, 64, 0], [6, 64, 0]]);
        let vanilla = chests.map(|(_, state)| game.res.block_entity_render().renders(state));
        assert_eq!(vanilla, [false, false, true]);
    });
}

#[test]
fn prepared_model_gpu_vertex_encodes_baked_face_color() {
    let mut quad = bake_flat_face(
        [0.0; 3],
        [16.0; 3],
        [0.0, 0.0, 16.0, 16.0],
        Direction::South,
        Material {
            sprite: String::new(),
            force_translucent: false,
        },
        -1,
    )
    .unwrap();
    let white = PreparedModelFace::new(&quad, sprite()).gpu_vertex(0);
    assert_eq!(white.flags[2], 0);
    assert_eq!(white.flags[2] ^ u32::MAX, u32::MAX);

    quad.color = Some(0xFF80_4020u32 as i32);
    let tinted = PreparedModelFace::new(&quad, sprite()).gpu_vertex(0);
    assert_eq!(
        tinted.flags[2] ^ u32::MAX,
        horizon_client::hud_layout::abgr(0xFF80_4020)
    );

    quad.color = Some(0);
    let zero = PreparedModelFace::new(&quad, sprite()).gpu_vertex(0);
    assert_eq!(zero.flags[2] ^ u32::MAX, 0);
}
