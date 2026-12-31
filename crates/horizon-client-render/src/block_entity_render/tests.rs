use super::*;
use crate::assets::Assets;
use crate::block_entity_cem::tests::chest;
use horizon_core::nbt::Tag;

#[test]
#[ignore = "daily"]
fn entity_block_particles_and_breaking_use_exported_models() -> Result<()> {
    use crate::{models::catalog::StateModels, sprites::Sprites};
    use horizon_world::{DATA_VERSION, chunk::BlockState};
    let root = std::path::PathBuf::from(
        std::env::var_os("HORIZON_TEST_RESOURCES").expect("HORIZON_TEST_RESOURCES"),
    );
    let names = [
        "white_banner",
        "white_wall_banner",
        "chest",
        "trapped_chest",
        "ender_chest",
        "copper_chest",
    ];
    let mut facts: std::collections::BTreeMap<String, Value> =
        serde_json::from_slice(&std::fs::read(root.join("model-states.json"))?)?;
    let states = names.map(|name| {
        let name = format!("minecraft:{name}");
        let mut first = facts[&name]["states"][0].clone();
        if first.get("type").is_some() {
            first["type"] = serde_json::json!("single");
        }
        facts.get_mut(&name).unwrap()["states"] = serde_json::json!([first.clone()]);
        BlockState {
            name,
            properties: serde_json::from_value(first).unwrap(),
        }
        .to_nbt()
    });
    let registry = BlockRegistry::from_nbt(&Tag::compound([
        ("DataVersion", Tag::Int(DATA_VERSION)),
        ("states", Tag::List(states.into())),
        (
            "defaults",
            Tag::compound(names.iter().enumerate().map(|(id, name)| {
                (
                    horizon_core::nbt::JavaString::from(format!("minecraft:{name}").as_str()),
                    Tag::Int(id as i32),
                )
            })),
        ),
    ]))?;
    let mut sprites = Sprites::default();
    let catalog = StateModels::from_facts(
        &horizon_assets::resource_source::ResourceSource::directory(root.to_path_buf()),
        &registry,
        &names,
        &mut sprites,
        &facts,
    )?;
    for (id, name) in names.iter().enumerate() {
        let models = catalog.collect(
            BlockStateId(id as u32),
            horizon_core::position::BlockPos::default(),
        )?;
        assert!(models.iter().all(|(_, model)| model.faces.is_empty()));
        let particle = match *name {
            "ender_chest" => "minecraft:block/obsidian",
            "copper_chest" => "minecraft:block/copper_block",
            _ => "minecraft:block/oak_planks",
        };
        assert_eq!(models[0].1.particle, Some(sprites.layers[particle]));
    }
    let all: Value = serde_json::from_slice(&std::fs::read(root.join("entity-models.json"))?)?;
    let renderer = BlockEntityRenderer::new(
        MODELS
            .iter()
            .filter_map(|(key, layer)| all.get(*layer).map(|v| (*key, ModelPart::parse(v))))
            .collect(),
        &registry,
    );
    let world = World::new(BlockStateId(0), 1);
    let base_sprites = [
        "entity/banner/banner_base",
        "entity/chest/normal",
        "entity/chest/trapped",
        "entity/chest/ender",
        "entity/chest/copper",
    ]
    .into_iter()
    .map(|name| {
        (
            name.to_owned(),
            Rect {
                u0: 0.25,
                v0: 0.125,
                u1: 0.375,
                v1: 0.25,
                w: 16,
                h: 16,
            },
        )
    })
    .collect();
    let cache_open = std::cell::Cell::new(0.0);
    let cache_lid = |_| cache_open.get();
    let scene_defaults = SceneDefaults::default();
    let mut scene = Scene {
        camera: DVec3::ZERO,
        partial: 0.5,
        lid: &cache_lid,
        ..scene_defaults.scene(&world, &base_sprites)
    };
    // Compare the cached world path with the original model renderer,
    // including atlas replacement, current light and animated fallback.
    for nether in [false, true] {
        scene.nether = nether;
        for part in [ChestPart::Single, ChestPart::Left, ChestPart::Right] {
            for y_rot in [0.0, 90.0, 180.0, 270.0] {
                let kind = Kind::Chest {
                    block: "chest".into(),
                    content: None,
                    texture: "entity/chest/normal",
                    part,
                    y_rot,
                    double_with: None,
                };
                for (open, packed) in [(0.0, 0xF0), (0.0, 0x7F), (0.5, 0x7F)] {
                    cache_open.set(open);
                    let base = Mat4::from_translation(Vec3::new(3.25, -8.5, 12.75));
                    let mut cached = Vec::new();
                    let mut original = Vec::new();
                    let shapes = renderer.shapes();
                    for (use_cache, out) in [(true, &mut cached), (false, &mut original)] {
                        renderer.render_one(
                            &shapes,
                            &scene,
                            [0; 3],
                            &kind,
                            base,
                            packed,
                            diffuse_lights(nether),
                            false,
                            use_cache,
                            out,
                        );
                    }
                    assert!(!cached.is_empty());
                    assert_eq!(cached.len(), original.len());
                    for (a, b) in cached.iter().zip(&original) {
                        assert!(
                            (Vec3::from_array(a.pos) - Vec3::from_array(b.pos)).length() < 3e-6
                        );
                        assert_eq!(a.uv, b.uv);
                        assert_eq!(a.color, b.color);
                        assert_eq!(a.light, b.light);
                        assert_eq!(a.normal, b.normal);
                        assert_eq!(a.layer, b.layer);
                    }
                }
            }
        }
    }
    scene.nether = false;
    scene.lid = &|_| 0.0;
    for state in 0..names.len() as u32 {
        let mut base = Vec::new();
        renderer.render_block(&scene, [0; 3], state, Mat4::IDENTITY, 0xff, &mut base);
        let mut cracks = Vec::new();
        renderer.render_breaking(&scene, [0; 3], state, Default::default(), &mut cracks);
        assert!(!cracks.is_empty());
        assert_eq!(
            base.iter().map(|v| v.pos).collect::<Vec<_>>(),
            cracks.iter().map(|v| v.pos).collect::<Vec<_>>()
        );
        assert!(
            cracks.iter().all(|v| v.layer == 11
                && v.color == u32::MAX
                && v.uv.iter().all(|u| u.is_finite()))
        );
        scene.game_time = 20;
        if state >= 2 {
            scene.lid = &|_| 1.0;
        }
        let mut animated = Vec::new();
        renderer.render_breaking(&scene, [0; 3], state, Default::default(), &mut animated);
        assert!(cracks.iter().zip(&animated).any(|(a, b)| a.pos != b.pos));
        scene.game_time = 0;
        scene.lid = &|_| 0.0;
    }
    Ok(())
}

/// A content chest looks like its template, and a vanilla one keeps the bare name its
/// models and Christmas textures are picked by (#32085).
#[test]
fn a_content_chest_looks_like_its_template_and_joins_its_own_kind() {
    use serde_json::json;
    let names = ["minecraft:trapped_chest", "m:crate", "m:box"];
    let states: Vec<_> = names
        .iter()
        .flat_map(|name| {
            ["left", "right"].map(|half| {
                let properties = json!({"facing": "north", "type": half});
                json!([name, false, false, "x", {"id": name, "properties": properties}])
            })
        })
        .collect();
    let facts = json!({
        "defaults": {"minecraft:trapped_chest": 0, "m:crate": 2, "m:box": 4},
        "templates": {"m:crate": names[0], "m:box": names[0]},
        "states": states,
    });
    let registry = BlockRegistry::from_facts_json(facts.to_string().as_bytes()).unwrap();
    let renderer = BlockEntityRenderer::new(HashMap::new(), &registry);
    for left in [0, 2, 4] {
        let kind = renderer.kind(left);
        let Kind::Chest { block, texture, .. } = kind else {
            panic!("state {left} is no chest");
        };
        assert_eq!(block, "trapped_chest", "state {left}");
        assert_eq!(*texture, "entity/chest/trapped_left", "state {left}");
        // Only the right half of the same block joins it.
        for right in [1, 3, 5] {
            let (_, other) = renderer.chest_openness([0; 3], kind, &|_| right, &|_| 0.0);
            assert_eq!(other.is_some(), right == left + 1, "{left} and {right}");
        }
    }
}
#[test]
fn classifies_vanilla_block_names() {
    let props = |pairs: &'static [(&'static str, &'static str)]| {
        move |k: &str| {
            pairs
                .iter()
                .find(|(a, _)| *a == k)
                .map(|(_, v)| (*v).to_owned())
        }
    };
    let k = classify(
        "minecraft:light_gray_shulker_box",
        &props(&[("facing", "up")]),
    );
    assert!(
        matches!(k, Kind::Shulker { ref texture, .. } if texture == "entity/shulker/shulker_light_gray")
    );
    let k = classify("minecraft:gray_wall_banner", &props(&[("facing", "west")]));
    assert!(matches!(k, Kind::Banner { color: 0x474F52, wall: true, angle } if angle == 90.0));
    let k = classify(
        "minecraft:wither_skeleton_wall_skull",
        &props(&[("facing", "north")]),
    );
    assert!(matches!(
        k,
        Kind::Skull {
            kind: SkullType::WitherSkeleton,
            wall: Some("north"),
            ..
        }
    ));
    let k = classify("minecraft:piglin_head", &props(&[("rotation", "4")]));
    assert!(matches!(
        k,
        Kind::Skull {
            kind: SkullType::Piglin,
            wall: None,
            segment: 4,
            ..
        }
    ));
    let k = classify(
        "minecraft:chest",
        &props(&[("facing", "north"), ("type", "left")]),
    );
    // A north-facing left half connects to the east (clockwise).
    assert!(matches!(
        k,
        Kind::Chest {
            part: ChestPart::Left,
            double_with: Some([1, 0, 0]),
            texture: "entity/chest/normal_left",
            ..
        }
    ));
    let k = classify(
        "minecraft:waxed_oxidized_copper_chest",
        &props(&[("facing", "south"), ("type", "single")]),
    );
    assert!(matches!(
        k,
        Kind::Chest {
            texture: "entity/chest/copper_oxidized",
            ..
        }
    ));
    assert!(matches!(
        classify("minecraft:lectern", &props(&[("has_book", "false")])),
        Kind::None
    ));
    assert!(matches!(
        classify("minecraft:furnace", &props(&[])),
        Kind::None
    ));
}
#[test]
fn mix_light_matches_shader() {
    let lights = diffuse_lights(false);
    // Straight up: both lights contribute.
    let up = diffuse(Vec3::Y, lights);
    let expected = ((lights.0.y + lights.1.y) * 0.6 + 0.4).min(1.0);
    assert!((up - expected).abs() < 1e-6);
    // Straight down: ambient only.
    assert!((diffuse(-Vec3::Y, lights) - 0.4).abs() < 1e-6);
}
/// A face's colour carries its tint alone and its normal carries the
/// shading: the entity shader applies `minecraft_mix_light` from it, as a
/// shader pack's lighting does, so a baked shade would be applied twice.
#[test]
fn a_face_keeps_its_tint_and_normal_for_the_shader_to_shade() {
    let quad = |y: f32, z0: f32, z1: f32| {
        [
            [0.0, y, z0, 0.0, 0.0],
            [0.0, y, z1, 0.0, 1.0],
            [16.0, y, z1, 1.0, 1.0],
            [16.0, y, z0, 1.0, 0.0],
        ]
    };
    // Opposite windings: the first faces up, the second down.
    let part = ModelPart {
        pose: [0.0, 0.0, 0.0, 0.0, 0.0, 0.0, 1.0, 1.0, 1.0],
        polygons: vec![quad(0.0, 0.0, 16.0), quad(16.0, 16.0, 0.0)],
        children: vec![],
    };
    let mut out = Vec::new();
    draw_part(
        &part,
        "root",
        Mat4::IDENTITY,
        &|_, _| {},
        Paint {
            sprite: Rect {
                u0: 0.0,
                v0: 0.0,
                u1: 1.0,
                v1: 1.0,
                w: 16,
                h: 16,
            },
            tint: 0x123456,
            light: 0,
            lights: diffuse_lights(false),
            glow: None,
        },
        &mut out,
    );
    assert_eq!(out.len(), 8);
    // The same tint on both faces: no directional shade baked in (`pack_color`
    // stores the tint in the vertex colour's BGR byte order).
    let tint = pack_color(0x12_3456, 255, 1.0);
    assert!(out.iter().all(|v| v.color == tint));
    let (up, down) = (&out[0], &out[4]);
    assert_eq!(up.normal, [0, 127, 0, 127]);
    assert_eq!(down.normal, [0, -127, 0, 127]);
    // The shader still gets the difference the old baked colours held.
    let lights = diffuse_lights(false);
    let up_normal = Vec3::new(0.0, f32::from(up.normal[1]) / 127.0, 0.0);
    let down_normal = Vec3::new(0.0, f32::from(down.normal[1]) / 127.0, 0.0);
    assert!(diffuse(up_normal, lights) > diffuse(down_normal, lights));
}
/// Lights the entity shader does not know (an item preview's
/// `Lighting.Entry`) stay baked into the colour, and `normal.w` 0 tells
/// the shader to keep it: `game/item_draw` passes those for block-entity
/// items in inventories and hands.
#[test]
fn lights_other_than_the_levels_stay_baked() {
    let part = ModelPart {
        pose: [0.0, 0.0, 0.0, 0.0, 0.0, 0.0, 1.0, 1.0, 1.0],
        polygons: vec![[
            [0.0, 0.0, 0.0, 0.0, 0.0],
            [0.0, 0.0, 16.0, 0.0, 1.0],
            [16.0, 0.0, 16.0, 1.0, 1.0],
            [16.0, 0.0, 0.0, 1.0, 0.0],
        ]],
        children: vec![],
    };
    let lights = (Vec3::X, Vec3::Z);
    let mut out = Vec::new();
    draw_part(
        &part,
        "root",
        Mat4::IDENTITY,
        &|_, _| {},
        Paint {
            sprite: Rect {
                u0: 0.0,
                v0: 0.0,
                u1: 1.0,
                v1: 1.0,
                w: 16,
                h: 16,
            },
            tint: 0x12_3456,
            light: 0,
            lights,
            glow: None,
        },
        &mut out,
    );
    let baked = pack_color(0x12_3456, 255, diffuse(Vec3::Y, lights));
    assert!(out.iter().all(|v| v.color == baked));
    assert!(out.iter().all(|v| v.normal == [0; 4]));
    assert_ne!(baked, pack_color(0x12_3456, 255, 1.0));
}
#[test]
fn part_poses_compose_like_model_part() {
    let part = ModelPart {
        pose: [16.0, 0.0, 0.0, 0.0, 0.0, 0.0, 1.0, 1.0, 1.0],
        polygons: vec![[
            [0.0, 0.0, 0.0, 0.0, 0.0],
            [16.0, 0.0, 0.0, 1.0, 0.0],
            [16.0, 0.0, 16.0, 1.0, 1.0],
            [0.0, 0.0, 16.0, 0.0, 1.0],
        ]],
        children: vec![],
    };
    let mut out = Vec::new();
    let rect = Rect {
        u0: 0.0,
        v0: 0.0,
        u1: 0.5,
        v1: 0.5,
        w: 1,
        h: 1,
    };
    draw_part(
        &part,
        "root",
        Mat4::IDENTITY,
        &|_, _| {},
        Paint {
            sprite: rect,
            tint: 0xFFFFFF,
            light: 0,
            lights: diffuse_lights(false),
            glow: None,
        },
        &mut out,
    );
    assert_eq!(out.len(), 4);
    assert_eq!(out[1].pos, [2.0, 0.0, 0.0]);
    assert_eq!(out[2].uv, [0.5, 0.5]);
}

/// An OptiFine emissive overlay draws each polygon again with its own sprite at full
/// brightness, shaded alike.
#[test]
fn a_glow_draws_the_part_again_at_full_brightness() {
    let part = ModelPart {
        pose: [0.0, 0.0, 0.0, 0.0, 0.0, 0.0, 1.0, 1.0, 1.0],
        polygons: vec![[
            [0.0, 0.0, 0.0, 0.0, 0.0],
            [16.0, 0.0, 0.0, 1.0, 0.0],
            [16.0, 0.0, 16.0, 1.0, 1.0],
            [0.0, 0.0, 16.0, 0.0, 1.0],
        ]],
        children: vec![],
    };
    let rect = |u0, v0| Rect {
        u0,
        v0,
        u1: u0 + 0.5,
        v1: v0 + 0.5,
        w: 1,
        h: 1,
    };
    let mut out = Vec::new();
    let light = vertex_light(0x52);
    draw_part(
        &part,
        "root",
        Mat4::IDENTITY,
        &|_, _| {},
        Paint {
            sprite: rect(0.0, 0.0),
            tint: 0xFFFFFF,
            light,
            lights: diffuse_lights(false),
            glow: Some(rect(0.5, 0.5)),
        },
        &mut out,
    );
    assert_eq!(out.len(), 8);
    let (base, glow) = out.split_at(4);
    assert!(base.iter().all(|v| v.light == light));
    assert!(glow.iter().all(|v| v.light == 240 | (240 << 8)));
    assert_eq!(glow[2].uv, [1.0, 1.0]);
    assert_eq!(base[2].uv, [0.5, 0.5]);
    for (b, g) in base.iter().zip(glow) {
        assert_eq!((b.pos, b.color), (g.pos, g.color));
    }
}

#[test]
fn sign_text_uses_world_glyph_metrics_for_clipping_layout_and_quads() {
    use std::fs;
    // The native atlas crops the 8x8 animation frame. A font page reads
    // the entire 8x16 sheet scaled to height 8, making A half as wide.
    let dir = tempfile::tempdir().unwrap();
    let assets = dir.path().join("assets/minecraft");
    fs::create_dir_all(assets.join("textures/font")).unwrap();
    fs::create_dir_all(assets.join("font")).unwrap();
    fs::write(
        assets.join("font/default.json"),
        r#"{"providers":[{"type":"bitmap","file":"minecraft:font/a.png","height":8,"ascent":7,"chars":["A"]}]}"#,
    )
    .unwrap();
    let sheet = assets.join("textures/font/a.png");
    fs::write(sheet.with_extension("png.mcmeta"), r#"{"animation":{}}"#).unwrap();
    let mut encoder = png::Encoder::new(fs::File::create(sheet).unwrap(), 8, 16);
    encoder.set_color(png::ColorType::Rgba);
    encoder.set_depth(png::BitDepth::Eight);
    encoder
        .write_header()
        .unwrap()
        .write_image_data(&[255; 8 * 16 * 4])
        .unwrap();
    let source = crate::resource_source::ResourceSource::directory(dir.path().to_owned());
    let atlas = crate::hud::HudAtlas::build(&source).unwrap();
    let world = World::new(BlockStateId(0), 1);
    let sprites = HashMap::new();
    let scene_defaults = SceneDefaults::default();
    let glyph = |c| atlas.font.glyph(c);
    let mut scene = scene_defaults.sign_scene(&world, &sprites, &glyph);
    scene.font = Some(&atlas.font);
    let mut data = SignData {
        hanging: true,
        ..Default::default()
    };
    data.front.lines[0] = "A".repeat(13);
    data.front.lines[1] = "§l§nAA§rA".into();
    let layout = || sign_text_calls(&scene, &data, &data.front, Mat4::IDENTITY, 0, false);

    atlas.font.enable_pages(true, false);
    let native = layout();
    assert_eq!(native[0].text, "AAAAAA");
    assert_eq!(native[0].x, -27.0);
    let mut vertices = Vec::new();
    draw_text(&scene, &native[0], &mut vertices);
    let stock_uv = vertices[0].uv;
    assert_eq!(vertices[1].pos[0], -19.0);
    assert_eq!(vertices[4].pos[0], -18.0);

    atlas.font.enable_pages(false, true);
    let paged = layout();
    assert_eq!(paged[0].text, "AAAAAAAAAAAA");
    assert_eq!(paged[0].x, -30.0);
    vertices.clear();
    draw_text(&scene, &paged[0], &mut vertices);
    assert_eq!(vertices[0].uv, stock_uv);
    assert_eq!(vertices[1].pos[0], -26.0);
    assert_eq!(vertices[4].pos[0], -25.0);
    // Two bold advances of 6, then a plain 5, centred as one line.
    assert_eq!((paged[1].x, paged[2].x), (-8.0, 4.0));
    vertices.clear();
    draw_text(&scene, &paged[1], &mut vertices);
    assert_eq!(vertices[9].pos[0], -2.0); // first underline ends at the next pen
    assert_eq!(vertices[21].pos[0], paged[2].x);
}

#[test]
fn sign_text_carries_font_pages_in_both_depth_modes() {
    let (_dir, atlas) = crate::font::marker_font_atlas(true);
    let world = World::new(BlockStateId(0), 1);
    let sprites = HashMap::new();
    let scene_defaults = SceneDefaults::default();
    let glyph = |c| atlas.font.glyph(c);
    let mut scene = scene_defaults.sign_scene(&world, &sprites, &glyph);
    scene.font = Some(&atlas.font);
    let call = TextCall {
        matrix: Mat4::IDENTITY,
        x: 0.,
        y: 0.,
        text: "A".into(),
        style: Style {
            font: Some("fixture:one".into()),
            ..Default::default()
        },
        color: u32::MAX,
        outline: 0xff00_0000,
        light: 0xf0f0,
        tier: crate::mesher::LOW,
    };
    let mut vertices = Vec::new();
    draw_text(&scene, &call, &mut vertices);
    let (outline, fill) = vertices.split_at(8 * 4);
    assert!(
        outline
            .iter()
            .all(|v| v.layer & 0xffff == crate::gfx::WORLD_TEXT_OVERLAY)
    );
    assert_eq!(fill.len(), 4);
    assert!(
        fill.iter()
            .all(|v| v.layer & 0xffff == crate::gfx::WORLD_TEXT_POLYGON_OFFSET_OVERLAY)
    );
    assert!(
        vertices
            .iter()
            .all(|v| v.layer >> 16 == 1 && v.light & 0xffff == 0xf0f0 && v.light >> 16 != 0)
    );
    let texel = |v: &Vertex| v.glint_uv.map(|x| (x * 256.).floor() as u32);
    assert_eq!(texel(&fill[0]), [0, 19]);
    assert_eq!(texel(&fill[2]), [1, 18]);
}

/// TextFeatureRenderer.renderText: an outlined call's text is drawn over
/// its outline (Font.DisplayMode.POLYGON_OFFSET), never level with it,
/// and plain text stays on the sign's plane.
#[test]
fn outlined_sign_text_sits_in_front_of_its_outline() {
    let world = World::new(BlockStateId(0), 1);
    let sprites = HashMap::new();
    let glyph = |_: char| {
        let rect = Rect {
            u0: 0.0,
            v0: 0.0,
            u1: 0.0625,
            v1: 0.0625,
            w: 8,
            h: 8,
        };
        Glyph {
            rect: Some(rect),
            right: 8.0,
            bottom: 8.0,
            advance: 6.0,
            ..Glyph::default()
        }
    };
    let scene_defaults = SceneDefaults::default();
    let scene = scene_defaults.sign_scene(&world, &sprites, &glyph);
    let mut call = TextCall {
        matrix: Mat4::IDENTITY,
        x: 0.0,
        y: 0.0,
        text: "Hi".into(),
        style: Style::default(),
        color: 0xFFFF_FF00,
        outline: 0xFF33_3300,
        light: 240 | 240 << 8,
        tier: 0,
    };
    let mut out = Vec::new();
    draw_text(&scene, &call, &mut out);
    // Eight outline copies, then the text, four corners a glyph.
    assert_eq!(out.len(), 9 * 2 * 4);
    let (outline, text) = out.split_at(8 * 2 * 4);
    let front = outline.iter().map(|v| v.pos[2]).fold(f32::MIN, f32::max);
    assert!(
        text.iter().all(|v| v.pos[2] > front),
        "text z {:?} not in front of the outline at {front}",
        text.iter().map(|v| v.pos[2]).collect::<Vec<_>>()
    );
    call.outline = 0;
    out.clear();
    draw_text(&scene, &call, &mut out);
    assert_eq!(out.len(), 2 * 4);
    assert!(out.iter().all(|v| v.pos[2] == 0.0));
}

/// BakedSheetGlyph draws a glyph over its own box from the pen
/// (x + left .. x + right, y + up .. y + down), not a fixed 8x8 cell. With
/// Force Unicode Font a Latin letter is an 8x16 Unifont glyph at half
/// scale: 4 units wide and 8 tall, advancing 5 (#8699).
#[test]
fn sign_text_draws_each_glyph_over_its_own_box() {
    let world = World::new(BlockStateId(0), 1);
    let sprites = HashMap::new();
    let glyph = |_: char| Glyph {
        rect: Some(Rect {
            u0: 0.0,
            v0: 0.0,
            u1: 0.0625,
            v1: 0.125,
            w: 8,
            h: 16,
        }),
        left: 0.0,
        top: 0.0,
        right: 4.0,
        bottom: 8.0,
        advance: 5.0,
        offset: 0.5,
    };
    let scene_defaults = SceneDefaults::default();
    let scene = scene_defaults.sign_scene(&world, &sprites, &glyph);
    let call = TextCall {
        matrix: Mat4::IDENTITY,
        x: 10.0,
        y: 2.0,
        text: "ab".into(),
        style: Style::default(),
        color: 0xFF00_0000,
        outline: 0,
        light: 240 | 240 << 8,
        tier: 0,
    };
    let mut out = Vec::new();
    draw_text(&scene, &call, &mut out);
    let boxes: Vec<_> = out
        .chunks(4)
        .map(|q| {
            let xs = q.iter().map(|v| v.pos[0]);
            let ys = q.iter().map(|v| v.pos[1]);
            [
                xs.clone().fold(f32::MAX, f32::min),
                xs.fold(f32::MIN, f32::max),
                ys.clone().fold(f32::MAX, f32::min),
                ys.fold(f32::MIN, f32::max),
            ]
        })
        .collect();
    assert_eq!(boxes, [[10.0, 14.0, 2.0, 10.0], [15.0, 19.0, 2.0, 10.0]]);
}

#[test]
fn styled_sign_quads_follow_vanilla_glyph_and_effect_bounds() {
    let white = Rect {
        u0: 0.0,
        v0: 0.0,
        u1: 0.1,
        v1: 0.1,
        w: 1,
        h: 1,
    };
    let glyph = |c| Glyph {
        rect: (c != ' ').then_some(white),
        left: 0.0,
        right: 4.0,
        top: 0.0,
        bottom: 8.0,
        advance: 5.0,
        offset: 0.5,
    };
    let mut call = TextCall {
        matrix: Mat4::IDENTITY,
        x: 0.0,
        y: 0.0,
        text: "A ".into(),
        color: 0xff123456,
        outline: 0,
        light: 240,
        tier: crate::mesher::LOW,
        style: Style {
            bold: Some(true),
            italic: Some(true),
            underlined: Some(true),
            strikethrough: Some(true),
            ..Default::default()
        },
    };
    let mut out = Vec::new();
    push_text(&glyph, Some(white), &call.run(), &mut out);
    // BakedSheetGlyph: bold expands by 0.1, italic shears by 1 - y/4,
    // the second bold glyph is 0.5 along and 0.001 in front (Unihex).
    assert_eq!(out.len(), 24);
    for (got, expected) in out[0].pos.iter().zip([-1.1, 8.1, 0.0]) {
        assert!((got - expected).abs() < 1e-6);
    }
    assert!((out[4].pos[0] - out[0].pos[0] - 0.5).abs() < 1e-6);
    assert_eq!(out[4].pos[2], 0.001);
    assert_eq!(out[8].pos, [-1.0, 4.5, 0.01]);
    assert_eq!(out[12].pos, [-1.0, 9.0, 0.01]);
    assert_eq!(out[21].pos, [11.0, 9.0, 0.01]); // underline crosses the space
    assert!(out.iter().all(|v| v.color == 0xff563412 && v.light == 240));
    call.outline = 0xff010203;
    out.clear();
    push_text(&glyph, Some(white), &call.run(), &mut out);
    // Eight outlines contain glyphs only; effects appear once, in front.
    assert_eq!(out.len(), 8 * 8 + 24);
    assert!((out[0].pos[0] - -1.6).abs() < 1e-6);
    assert!(out[64..].iter().all(|v| v.pos[2] >= TEXT_OVER_OUTLINE));
    // The glow tier reaches bold copies, outlines and decoration quads.
    assert!(out.iter().all(|v| v.layer >> 16 == 1));
    call.tier = 0;
    out.clear();
    push_text(&glyph, Some(white), &call.run(), &mut out);
    assert!(out.iter().all(|v| v.layer >> 16 == 0));
}

#[test]
fn styled_sign_clipping_counts_bold_width_and_preserves_resets() {
    let line = Text::legacy("§lAB§r東Z");
    let advance = |_: char, s: &Style| 5.0 + if s.is_bold() { 0.5 } else { 0.0 };
    let shown = first_line(line, 16.0, advance);
    assert_eq!(shown.plain(), "AB東");
    assert_eq!(
        shown.chars().map(|(_, s)| s.is_bold()).collect::<Vec<_>>(),
        [true, true, false]
    );
}

/// The front text calls of a sign whose every glyph advances 6.
fn front_calls(data: &SignData, near: bool) -> Vec<(String, f32, f32, u32, u32)> {
    let world = World::new(BlockStateId(0), 1);
    let sprites = HashMap::new();
    let glyph = |_: char| Glyph {
        advance: 6.0,
        ..Glyph::default()
    };
    let scene_defaults = SceneDefaults::default();
    let scene = scene_defaults.sign_scene(&world, &sprites, &glyph);
    sign_text_calls(&scene, data, &data.front, Mat4::IDENTITY, 0, near)
        .into_iter()
        .map(|c| (c.text, c.x, c.y, c.color, c.outline))
        .collect()
}
fn sign_with(lines: [Tag; 4]) -> SignData {
    let mut data = SignData::default();
    data.decode(&Tag::compound([(
        "front_text",
        Tag::compound([("messages", Tag::List(lines.to_vec()))]),
    )]));
    data
}
fn colored(text: &str, color: &str) -> Tag {
    Tag::compound([
        ("text", Tag::String(text.into())),
        ("color", Tag::String(color.into())),
    ])
}

/// `Font.StringRenderOutput`: a glyph takes its style's colour and the
/// sign's dark text colour only when the style has none (#9783). A line
/// of two colours is two calls, the second where the first ends, the
/// whole line centred.
#[test]
fn sign_text_takes_each_lines_own_colors() {
    let mut two = colored("ab", "red");
    let Tag::Compound(parts) = &mut two else {
        unreachable!()
    };
    parts.insert("extra".into(), Tag::List(vec![colored("cd", "blue")]));
    let data = sign_with([
        Tag::String("plain".into()),
        colored("Online", "green"),
        two,
        Tag::String("".into()),
    ]);
    // Black dye: the dark text colour is black. Sign lines are 10 apart
    // from 20 above the middle.
    assert_eq!(
        front_calls(&data, false),
        [
            ("plain".to_owned(), -15.0, -20.0, 0xFF00_0000, 0),
            ("Online".to_owned(), -18.0, -10.0, 0xFF55_FF55, 0),
            ("ab".to_owned(), -12.0, 0.0, 0xFFFF_5555, 0),
            ("cd".to_owned(), 0.0, 0.0, 0xFF55_55FF, 0),
            (String::new(), 0.0, 10.0, 0xFF00_0000, 0),
        ]
    );
}

/// A glowing sign's own colour still wins over its dye, and the outline
/// stays the dye's dark colour. `§` codes in a line colour it too, and
/// `§r` goes back to the sign's colour.
#[test]
fn glowing_sign_text_keeps_its_outline_under_a_lines_own_colors() {
    let mut data = sign_with([
        Tag::String("plain".into()),
        colored("Online", "green"),
        Tag::String("§cRed§rX".into()),
        Tag::String("".into()),
    ]);
    data.front.color = 14;
    data.front.glowing = true;
    let (red, outline) = (0xFFFF_0000, 0xFF66_0000);
    assert_eq!(
        front_calls(&data, true),
        [
            ("plain".to_owned(), -15.0, -20.0, red, outline),
            ("Online".to_owned(), -18.0, -10.0, 0xFF55_FF55, outline),
            ("Red".to_owned(), -12.0, 0.0, 0xFFFF_5555, outline),
            ("X".to_owned(), 6.0, 0.0, red, outline),
            (String::new(), 0.0, 10.0, red, outline),
        ]
    );
}

/// The text that fits the sign is drawn, in the colour it had.
#[test]
fn a_long_colored_line_is_cut_where_it_stops_fitting() {
    // 90 wide: fifteen glyphs of 6.
    let data = sign_with([
        colored("abcdefghijklmnopqrst", "gold"),
        Tag::String("".into()),
        Tag::String("".into()),
        Tag::String("".into()),
    ]);
    assert_eq!(
        front_calls(&data, false)[0],
        ("abcdefghijklmno".to_owned(), -45.0, -20.0, 0xFFFF_AA00, 0)
    );
}

#[test]
fn cached_sign_text_matches_and_follows_changes() {
    let renderer = BlockEntityRenderer {
        vanilla: Default::default(),
        shapes: Default::default(),
        kinds: vec![
            Kind::Sign {
                hanging: false,
                wall: false,
                angle: 180.0,
            },
            Kind::Sign {
                hanging: true,
                wall: true,
                angle: 90.0,
            },
        ]
        .into(),
        pot_patterns: Default::default(),
        visibility: None,
        sign_texts: Mutex::default(),
        static_geometry: Mutex::default(),
        still: Mutex::default(),
        distant: Mutex::default(),
    };
    let world = World::new(BlockStateId(0), 1);
    let sprites = HashMap::new();
    let text = |line: &str, glowing| SignText {
        lines: [line.into(), "two".into(), String::new(), "four".into()],
        color: 3,
        glowing,
        ..Default::default()
    };
    let first_text = SignData {
        front: text("one", false),
        ..Default::default()
    };
    let changed = SignData {
        front: text("changed", false),
        ..Default::default()
    };
    let glowing = SignData {
        back: text("glow", true),
        ..changed.clone()
    };
    let wide = std::cell::Cell::new(6.0);
    let glyph_reads = std::cell::Cell::new(0);
    let glyph = |c: char| {
        glyph_reads.set(glyph_reads.get() + 1);
        let u = f32::from(c as u8 % 16) / 16.0;
        let rect = Rect {
            u0: u,
            v0: 0.0,
            u1: u + 0.0625,
            v1: 0.0625,
            w: 8,
            h: 8,
        };
        Glyph {
            rect: (c != ' ').then_some(rect),
            right: 8.0,
            bottom: 8.0,
            advance: wide.get(),
            ..Glyph::default()
        }
    };
    let (first_sign, changed_sign, glowing_sign) = (
        |_| Some(&first_text),
        |_| Some(&changed),
        |_| Some(&glowing),
    );
    let scene_defaults = SceneDefaults::default();
    let mut scene = Scene {
        camera: DVec3::new(3.25, 70.5, -4.75),
        partial: 0.0,
        sign: &first_sign,
        glyph: &glyph,
        ..scene_defaults.scene(&world, &sprites)
    };
    let check = |scene: &Scene, pos: [i32; 3], state: u32| {
        let mut cached = Vec::new();
        renderer.render(scene, [(pos, state)].iter(), &mut cached);
        let corner = DVec3::new(f64::from(pos[0]), f64::from(pos[1]), f64::from(pos[2]));
        let mut original = Vec::new();
        let shapes = renderer.shapes();
        renderer.render_one(
            &shapes,
            scene,
            pos,
            renderer.kind(state),
            Mat4::from_translation((corner - scene.camera).as_vec3()),
            world.light(pos[0], pos[1], pos[2]),
            diffuse_lights(false),
            false,
            true,
            &mut original,
        );
        assert!(!cached.is_empty());
        assert_eq!(cached.len(), original.len());
        for (a, b) in cached.iter().zip(&original) {
            assert!((Vec3::from_array(a.pos) - Vec3::from_array(b.pos)).length() < 1e-5);
            assert_eq!((a.uv, a.color, a.light), (b.uv, b.color, b.light));
        }
        cached.len()
    };
    let (pos, other) = ([1, 70, 2], [-3, 64, 9]);
    let first = check(&scene, pos, 0);
    // The camera moves: the same text, moved.
    scene.camera.x += 0.5;
    check(&scene, pos, 0);
    // New text, glowing text near and far, another state, other glyphs.
    scene.sign = &changed_sign;
    assert_ne!(check(&scene, pos, 0), first);
    scene.sign = &glowing_sign;
    check(&scene, pos, 0);
    scene.camera.z -= 20.0;
    check(&scene, pos, 0);
    check(&scene, pos, 1);
    check(&scene, other, 1);
    wide.set(5.0);
    scene.glyphs = (1, 0);
    check(&scene, pos, 1);
    // With the same game time and data, plain text reuses its vertices,
    // but obfuscated text must ask the font for fresh glyphs each frame.
    let mut vertices = Vec::new();
    let reads = glyph_reads.get();
    renderer.render(&scene, [(pos, 1)].iter(), &mut vertices);
    assert_eq!(glyph_reads.get(), reads);
    let animated = SignData {
        front: text("§kSecret", false),
        ..Default::default()
    };
    let animated_sign = |_| Some(&animated);
    scene.sign = &animated_sign;
    renderer.render(&scene, [(pos, 0)].iter(), &mut vertices);
    let reads = glyph_reads.get();
    renderer.render(&scene, [(pos, 0)].iter(), &mut vertices);
    assert!(glyph_reads.get() > reads);
    // A saved style can animate a later line without any legacy codes.
    let styled = sign_with([
        Tag::String("plain".into()),
        Tag::compound([
            ("text", Tag::String("hidden".into())),
            ("obfuscated", Tag::Byte(1)),
        ]),
        Tag::String("".into()),
        Tag::String("".into()),
    ]);
    let styled_sign = |_| Some(&styled);
    scene.sign = &styled_sign;
    check(&scene, pos, 0);
    let reads = glyph_reads.get();
    renderer.render(&scene, [(pos, 0)].iter(), &mut vertices);
    assert!(glyph_reads.get() > reads);
    scene.sign = &first_sign;
    // Signs out of view for a while are dropped.
    scene.game_time = 2 * SIGN_TEXT_KEEP;
    check(&scene, pos, 0);
    assert_eq!(renderer.sign_texts.lock().unwrap().signs.len(), 1);
}
#[test]
fn first_line_wraps_on_bytes_without_splitting_a_char() {
    let advance = |c: char, _: &Style| if c == ' ' { 4.0 } else { 6.0 };
    assert_eq!(
        first_line(Text::literal("ab cd ef"), 13.0, advance).plain(),
        "ab"
    );
    assert_eq!(
        first_line(Text::literal("abcdef"), 13.0, advance).plain(),
        "ab"
    );
    assert_eq!(
        first_line(Text::literal("\u{6771}"), 3.0, advance).plain(),
        "\u{6771}"
    );
    assert_eq!(
        first_line(Text::literal("ab\ncd"), 100.0, advance).plain(),
        "ab"
    );
}
/// `rendertype_end_portal` culls back faces, and `AbstractEndPortalRenderer`
/// submits the unit cube's two Y faces. Both are wound outward, so of each
/// face only the side looking at the camera draws: the portal shows one
/// surface from above and one from below, never both at once.
/// `RenderPipelines.BEACON_BEAM_OPAQUE` / `_TRANSLUCENT` keep the default
/// back-face culling, so a camera inside a beam sees no wall of it.
#[test]
fn beacon_beam_faces_cull_their_backs() {
    let rect = Rect {
        u0: 0.0,
        v0: 0.0,
        u1: 1.0,
        v1: 1.0,
        w: 16,
        h: 16,
    };
    let mut out = Vec::new();
    beacon_beam(Vec3::ZERO, &[(0xFFFFFF, 4)], 0.0, 1.0, rect, &mut out);
    assert_eq!(out.len(), 32, "solid and glow, four quads each");
    assert!(out.iter().all(|v| v.normal == CULL_BACK));
}
#[test]
fn the_end_portal_cube_is_one_sided() {
    let mut out = Vec::new();
    portal_cube(
        Mat4::IDENTITY,
        &[Direction::Down, Direction::Up],
        END_PORTAL_LAYER,
        &mut out,
    );
    // `TheEndPortalBlockEntity.shouldRenderFace` keeps the Y faces only.
    assert_eq!(out.len(), 8, "the cube submits both Y faces");
    assert!(
        out.iter().all(|v| v.normal == CULL_BACK),
        "rendertype_end_portal culls back faces"
    );
    // Each face is wound outward, so the shader's `!front` discard keeps the
    // camera-facing side of it and drops the other.
    let facing = |quad: &[Vertex]| {
        let p = |i: usize| Vec3::from(quad[i].pos);
        (p(1) - p(0)).cross(p(2) - p(0))
    };
    assert!(facing(&out[..4]).y < 0.0, "the Down face looks down");
    assert!(facing(&out[4..]).y > 0.0, "the Up face looks up");
}

/// `DecoratedPotRenderer` submits every part with `RenderTypes.entitySolid`,
/// whose pipeline culls back faces. The pot's `top` and `bottom` are flat
/// boxes, so without that cull both sides of each plane are drawn and they
/// z-fight: the pot renders wrong.
#[test]
fn the_decorated_pot_culls_its_back_faces() {
    let root = std::path::PathBuf::from(env!("CARGO_MANIFEST_DIR"))
        .join("../../.local/horizon-client")
        .join(horizon_core::VANILLA_VERSION);
    if !root.join("entity-models.json").exists() {
        return;
    }
    let assets = Assets::load(&root).unwrap();
    let registry = &assets.registry;
    let defaults = horizon_world::item_defaults::read(&root).unwrap();
    let renderer = BlockEntityRenderer::load(
        &horizon_assets::resource_source::ResourceRoot::directory(root.to_path_buf()),
        registry,
        &defaults,
    )
    .unwrap();
    let state = registry.default_state("minecraft:decorated_pot").unwrap();
    let sprites: HashMap<String, Rect> = [
        "entity/decorated_pot/decorated_pot_base",
        "entity/decorated_pot/decorated_pot_side",
    ]
    .into_iter()
    .map(|name| {
        (
            name.to_owned(),
            Rect {
                u0: 0.25,
                v0: 0.125,
                u1: 0.375,
                v1: 0.25,
                w: 16,
                h: 16,
            },
        )
    })
    .collect();
    let world = World::new(BlockStateId(0), 1);
    let scene_defaults = SceneDefaults::default();
    let scene = Scene {
        camera: DVec3::ZERO,
        partial: 0.5,
        ..scene_defaults.scene(&world, &sprites)
    };
    let mut verts = Vec::new();
    renderer.render_block(&scene, [0; 3], state.0, Mat4::IDENTITY, 0xff, &mut verts);
    // Vanilla submits 28 quads for a plain pot, and the cull keeps them all.
    assert_eq!(
        verts.len() / 4,
        28,
        "the pot submits all of vanilla's quads"
    );
    // A part the shader shades keeps its normal (#15322): `w` alone says cull.
    assert!(
        verts
            .iter()
            .all(|v| v.normal[3] == crate::mesher::SHADED_CULL_W && v.normal[..3] != [0; 3]),
        "entitySolid culls the pot's back faces and shades it by its normals"
    );
}

#[test]
fn a_chest_jem_reshapes_the_closed_chest_and_paints_its_texture() {
    use crate::block_entity_cem::tests::{BOX, pack};
    let vanilla = Arc::new(BlockEntityShapes::new(
        HashMap::from([("chest", chest())]),
        HashMap::new(),
    ));
    let renderer = BlockEntityRenderer {
        shapes: RwLock::new(vanilla.clone()),
        vanilla,
        kinds: Default::default(),
        pot_patterns: Default::default(),
        visibility: None,
        sign_texts: Mutex::default(),
        static_geometry: Mutex::default(),
        still: Mutex::default(),
        distant: Mutex::default(),
    };
    // No block entity's `.jem` (a mob's only): vanilla's shapes, not a copy.
    let empty = pack("render-none", &[("optifine/cem/zombie.jem", "{}".into())]);
    assert!(Arc::ptr_eq(
        &renderer.shapes_for(&horizon_assets::resource_source::ResourceSource::directory(
            empty.to_path_buf()
        )),
        &renderer.vanilla
    ));
    let root = pack(
        "render-chest",
        &[(
            "optifine/cem/chest.jem",
            format!(
                r#"{{"texture": "textures/entity/chest/fancy.png",
                    "models": [{{"part": "lid", {BOX}}}]}}"#
            ),
        )],
    );
    renderer.set_shapes(renderer.shapes_for(
        &horizon_assets::resource_source::ResourceSource::directory(root.to_path_buf()),
    ));
    let _ = std::fs::remove_dir_all(&root);
    let _ = std::fs::remove_dir_all(&empty);
    let rect = |u0: f32| Rect {
        u0,
        v0: 0.0,
        u1: u0 + 0.2,
        v1: 0.2,
        w: 16,
        h: 16,
    };
    let sprites: HashMap<String, Rect> = [
        ("entity/chest/normal", rect(0.0)),
        ("entity/chest/ender", rect(0.2)),
        ("entity/chest/fancy", rect(0.4)),
        ("entity/chest/copper", rect(0.6)),
    ]
    .map(|(name, r)| (name.to_owned(), r))
    .into();
    let world = World::new(BlockStateId(0), 1);
    let scene_defaults = SceneDefaults::default();
    let scene = Scene {
        camera: DVec3::ZERO,
        partial: 0.0,
        ..scene_defaults.scene(&world, &sprites)
    };
    // A closed single chest of `block` drawn by `renderer`: positions and UVs.
    let draw = |renderer: &BlockEntityRenderer, block: &str, texture: &'static str| {
        let kind = Kind::Chest {
            block: block.into(),
            content: None,
            texture,
            part: ChestPart::Single,
            y_rot: 0.0,
            double_with: None,
        };
        let mut out = Vec::new();
        let shapes = renderer.shapes();
        renderer.render_one(
            &shapes,
            &scene,
            [0; 3],
            &kind,
            Mat4::IDENTITY,
            0xF0,
            diffuse_lights(false),
            false,
            true,
            &mut out,
        );
        out.iter().map(|v| (v.pos, v.uv)).collect::<Vec<_>>()
    };
    // The chest's three faces become the bottom's, the lock's and the custom lid's six, in
    // the `.jem`'s texture. Ender and copper chests have no file of their own: vanilla's
    // three faces in their own textures. (Trapped chests: `block_entity_cem`'s tests; their
    // texture turns festive in late December.)
    for (block, texture, u0, faces) in [
        ("chest", "entity/chest/normal", 0.4, 8),
        ("ender_chest", "entity/chest/ender", 0.2, 3),
        ("copper_chest", "entity/chest/copper", 0.6, 3),
    ] {
        let out = draw(&renderer, block, texture);
        assert_eq!(out.len(), faces * 4, "{block}");
        assert!(
            out.iter().all(|(_, uv)| (u0..=u0 + 0.2).contains(&uv[0])),
            "{block}"
        );
    }
    // A copper chest draws exactly what it draws without any pack.
    let plain = BlockEntityRenderer {
        shapes: RwLock::new(renderer.vanilla.clone()),
        vanilla: renderer.vanilla.clone(),
        kinds: Default::default(),
        pot_patterns: Default::default(),
        visibility: None,
        sign_texts: Mutex::default(),
        static_geometry: Mutex::default(),
        still: Mutex::default(),
        distant: Mutex::default(),
    };
    assert_eq!(
        draw(&renderer, "copper_chest", "entity/chest/copper"),
        draw(&plain, "copper_chest", "entity/chest/copper")
    );
    // The atlas has no such texture: vanilla's.
    let shapes = renderer.shapes();
    assert_eq!(
        shapes.texture("chest", "entity/chest/normal", &HashMap::new()),
        "entity/chest/normal"
    );
}

/// A chest drawn with its CEM texture draws that texture's emissive overlay over it at
/// full brightness, as the atlas pairs the overlay beside the CEM texture.
#[test]
fn a_chest_cem_texture_glows_with_its_overlay() {
    use crate::block_entity_cem::tests::{BOX, pack};
    let root = pack(
        "render-chest-glow",
        &[
            (
                "optifine/cem/chest.jem",
                format!(
                    r#"{{"texture": "optifine/cem/chest.png",
                        "models": [{{"part": "lid", {BOX}}}]}}"#
                ),
            ),
            ("optifine/cem/chest.png", "png".into()),
            ("optifine/cem/chest_e.png", "png".into()),
        ],
    );
    let source = ResourceSource::directory(root.to_path_buf());
    // Pair the CEM folder's textures as the entity atlas does.
    let mut emissive = horizon_optifine::emissive::Emissive::scan(
        &source,
        &horizon_optifine::random_textures::RandomTextures::scan(&source),
    );
    let cem = horizon_optifine::cem::files::texture_files(&source);
    emissive.pair_beside(
        &source,
        cem.iter()
            .map(|(file, name)| (file.as_str(), name.as_str())),
    );
    assert_eq!(
        emissive.overlay("minecraft:optifine/cem/chest"),
        Some("minecraft:optifine/cem/chest_e")
    );
    let vanilla = Arc::new(BlockEntityShapes::new(
        HashMap::from([("chest", chest())]),
        HashMap::new(),
    ));
    let renderer = BlockEntityRenderer {
        shapes: RwLock::new(vanilla.clone()),
        vanilla,
        kinds: Default::default(),
        pot_patterns: RwLock::new(HashMap::new()),
        visibility: None,
        sign_texts: Mutex::default(),
        static_geometry: Mutex::default(),
        still: Mutex::default(),
        distant: Mutex::default(),
    };
    renderer.set_shapes(renderer.shapes_for(&source));
    let _ = std::fs::remove_dir_all(&root);
    let rect = |u0: f32| Rect {
        u0,
        v0: 0.0,
        u1: u0 + 0.2,
        v1: 0.2,
        w: 16,
        h: 16,
    };
    let sprites: HashMap<String, Rect> = [
        ("minecraft:optifine/cem/chest", rect(0.0)),
        ("minecraft:optifine/cem/chest_e", rect(0.4)),
    ]
    .map(|(name, r)| (name.to_owned(), r))
    .into();
    let world = World::new(BlockStateId(0), 1);
    let scene_defaults = SceneDefaults::default();
    let scene = Scene {
        camera: DVec3::ZERO,
        partial: 0.0,
        emissive: &emissive,
        ..scene_defaults.scene(&world, &sprites)
    };
    let kind = Kind::Chest {
        block: "chest".into(),
        content: None,
        texture: "entity/chest/normal",
        part: ChestPart::Single,
        y_rot: 0.0,
        double_with: None,
    };
    let mut out = Vec::new();
    let shapes = renderer.shapes();
    // A `.jem` texture with fractional alpha needs the blended path, so no cache.
    let clear = HashSet::from(["minecraft:optifine/cem/chest".to_owned()]);
    for (translucent_sprites, cached) in [(&HashSet::new(), true), (&clear, false)] {
        let scene = Scene {
            translucent_sprites,
            ..scene_defaults.scene(&world, &sprites)
        };
        let key = renderer.static_key(
            &shapes,
            &scene,
            [0; 3],
            0,
            &kind,
            &mut 0xF0,
            Some((0.0, None)),
            &mut None,
        );
        assert_eq!(key.is_some(), cached);
    }
    renderer.render_one(
        &shapes,
        &scene,
        [0; 3],
        &kind,
        Mat4::IDENTITY,
        0xF0,
        diffuse_lights(false),
        false,
        false,
        &mut out,
    );
    assert!(!out.is_empty());
    // Every polygon draws again in its overlay, at full brightness and in the overlay's
    // corner of the atlas, beside its own drawing in the CEM texture's corner.
    let glow: Vec<_> = out.iter().filter(|v| v.light == FULL_BRIGHT).collect();
    assert_eq!(glow.len() * 2, out.len());
    assert!(glow.iter().all(|v| (0.4..=0.6).contains(&v.uv[0])));
    assert!(
        out.iter()
            .filter(|v| v.light != FULL_BRIGHT)
            .all(|v| v.uv[0] <= 0.2)
    );
}

#[test]
fn render_state_draws_standalone_special_blocks_without_block_entities() {
    let flag_part = ModelPart::parse(&serde_json::json!({
        "texture": [64, 64],
        "root": {
            "origin": [0.0, 0.0, 0.0],
            "rotation": [0.0, 0.0, 0.0],
            "scale": [1.0, 1.0, 1.0],
            "boxes": [],
            "children": {
                "flag": {
                    "origin": [0.0, 0.0, 0.0],
                    "rotation": [0.0, 0.0, 0.0],
                    "scale": [1.0, 1.0, 1.0],
                    "boxes": [{
                        "origin": [-10.0, 0.0, -2.0],
                        "size": [20.0, 40.0, 1.0],
                        "uv": [0, 0]
                    }],
                    "children": {}
                }
            }
        }
    }));
    let vanilla = Arc::new(BlockEntityShapes::new(
        HashMap::from([
            ("double_chest_left", chest()),
            ("standing_banner", chest()),
            ("standing_banner_flag", flag_part),
        ]),
        HashMap::new(),
    ));
    let renderer = BlockEntityRenderer {
        shapes: RwLock::new(vanilla.clone()),
        vanilla,
        kinds: vec![
            Kind::None,
            Kind::Chest {
                block: "chest".into(),
                content: None,
                texture: "entity/chest/normal_left",
                part: ChestPart::Left,
                y_rot: 0.0,
                double_with: Some([1, 0, 0]),
            },
            Kind::Banner {
                color: 0xFFFF_FFFF,
                wall: false,
                angle: 0.0,
            },
            Kind::EndGateway { state: 3 },
        ]
        .into(),
        pot_patterns: Default::default(),
        visibility: None,
        sign_texts: Mutex::default(),
        static_geometry: Mutex::default(),
        still: Mutex::default(),
        distant: Mutex::default(),
    };
    let rect = Rect {
        u0: 0.0,
        v0: 0.0,
        u1: 0.5,
        v1: 0.5,
        w: 16,
        h: 16,
    };
    let sprites: HashMap<String, Rect> = [
        ("entity/chest/normal_left", rect),
        ("entity/chest/christmas_left", rect),
        ("entity/banner/banner_base", rect),
    ]
    .map(|(name, r)| (name.to_owned(), r))
    .into();
    let world = World::new(BlockStateId(0), 1);
    let scene_defaults = SceneDefaults::default();
    let mut scene = Scene {
        camera: DVec3::ZERO,
        partial: 0.5,
        ..scene_defaults.scene(&world, &sprites)
    };

    // Double chest half draws standalone without overflowing STANDALONE_POS or reading neighbors.
    let mut chest_verts = Vec::new();
    renderer.render_state(&scene, 1, Mat4::IDENTITY, 0xFF, &mut chest_verts);
    assert!(
        !chest_verts.is_empty(),
        "double chest left half must draw standalone geometry"
    );

    // Standalone banner stays still (phase 0) regardless of game_time.
    let mut banner_t0 = Vec::new();
    renderer.render_state(&scene, 2, Mat4::IDENTITY, 0xFF, &mut banner_t0);
    assert!(
        !banner_t0.is_empty(),
        "banner must draw standalone geometry"
    );
    scene.game_time = 37;
    let mut banner_t37 = Vec::new();
    renderer.render_state(&scene, 2, Mat4::IDENTITY, 0xFF, &mut banner_t37);
    assert_eq!(
        banner_t0.iter().map(|v| v.pos).collect::<Vec<_>>(),
        banner_t37.iter().map(|v| v.pos).collect::<Vec<_>>(),
        "standalone banner phase must stay 0 across ticks"
    );

    // Standalone end gateway emits all six faces (24 vertices) with no beam.
    let mut gateway_verts = Vec::new();
    renderer.render_state(&scene, 3, Mat4::IDENTITY, 0xFF, &mut gateway_verts);
    assert_eq!(gateway_verts.len(), 24);
}
