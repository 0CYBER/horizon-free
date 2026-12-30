use super::*;

/// A synthetic default font: two 8x8 glyphs, 3 and 5 pixels wide.
fn two_glyph_font(name: &str) -> std::path::PathBuf {
    let root = std::env::temp_dir().join(format!("horizon-fonts-{name}-{}", std::process::id()));
    let font = root.join("assets/minecraft/font");
    let textures = root.join("assets/minecraft/textures/font");
    fs::create_dir_all(&font).unwrap();
    fs::create_dir_all(&textures).unwrap();
    fs::write(
        font.join("default.json"),
        r#"{"providers":[{"type":"bitmap","file":"minecraft:font/test.png","ascent":7,"chars":["ab"]}]}"#,
    )
    .unwrap();
    let mut pixels = vec![0u8; 16 * 8 * 4];
    for y in 0..8 {
        for x in (0..3).chain(8..13) {
            pixels[(y * 16 + x) * 4 + 3] = 255;
        }
    }
    let encoder = rgba_encoder(fs::File::create(textures.join("test.png")).unwrap(), 16, 8);
    encoder
        .write_header()
        .unwrap()
        .write_image_data(&pixels)
        .unwrap();
    root
}
/// A pack layer that adds a font provider over the game's own resources:
/// its `font/default.json` names `minecraft:font/test.png`, which only the
/// game's root holds (`HudAtlas::build_over`'s `defaults`).
fn pack_font_over_defaults(name: &str) -> (PathBuf, PathBuf) {
    let base = std::env::temp_dir().join(format!(
        "horizon-font-fallback-{name}-{}",
        std::process::id()
    ));
    let pack = base.join("pack");
    let vanilla = base.join("vanilla");
    fs::create_dir_all(pack.join("assets/minecraft/font")).unwrap();
    fs::create_dir_all(vanilla.join("assets/minecraft/textures/font")).unwrap();
    fs::write(
        pack.join("assets/minecraft/font/default.json"),
        r#"{"providers":[{"type":"bitmap","file":"minecraft:font/test.png","ascent":7,"chars":["ab"]}]}"#,
    )
    .unwrap();
    let mut pixels = vec![0u8; 16 * 8 * 4];
    for y in 0..8 {
        for x in (0..3).chain(8..13) {
            pixels[(y * 16 + x) * 4 + 3] = 255;
        }
    }
    let encoder = rgba_encoder(
        fs::File::create(vanilla.join("assets/minecraft/textures/font/test.png")).unwrap(),
        16,
        8,
    );
    encoder
        .write_header()
        .unwrap()
        .write_image_data(&pixels)
        .unwrap();
    (pack, vanilla)
}
#[test]
fn a_pack_overlay_reads_font_sheets_from_the_game_below_it() {
    let (pack, vanilla) = pack_font_over_defaults("sheets");
    let atlas = HudAtlas::build_over(
        &ResourceSource::directory(pack.clone()),
        &ResourceSource::directory(vanilla.clone()),
    )
    .unwrap();
    let glyph = atlas.font.glyph('a');
    let _ = fs::remove_dir_all(pack.parent().unwrap());
    assert!(glyph.rect.is_some(), "text draws, not the missing glyph");
    assert!(glyph.advance > 0.0);
}
#[test]
fn the_fonts_only_atlas_measures_text_like_the_full_one() {
    let root = two_glyph_font("atlas");
    let full = HudAtlas::build(&horizon_assets::resource_source::ResourceSource::directory(
        root.to_path_buf(),
    ))
    .unwrap();
    let fonts = HudAtlas::fonts(&horizon_assets::resource_source::ResourceSource::directory(
        root.to_path_buf(),
    ))
    .unwrap();
    assert!(fonts.pixels.is_empty());
    let width = full.font.width("abba");
    assert!(width > 0.0);
    assert_eq!(fonts.font.width("abba"), width);
    let _ = fs::remove_dir_all(&root);
}
#[test]
fn outlined_world_text_keeps_font_metrics_and_overrides_outline_color() {
    let root = two_glyph_font("world-outline");
    let atlas = HudAtlas::build(&horizon_assets::resource_source::ResourceSource::directory(
        root.to_path_buf(),
    ))
    .unwrap();
    let _ = fs::remove_dir_all(&root);
    let mut batch = HudBatch::scratch([1, 1]);
    let text = crate::text::Text::colored("ab", 0xff0000);
    let outline = rgba(1, 2, 3, 128);
    let (advance, front) =
        batch.text_styled_outline_world(&atlas, &text, 10.0, 20.0, u32::MAX, outline);
    assert_eq!((advance, front, batch.vertices.len()), (10.0, 96, 108));
    assert!(batch.vertices[..front].iter().all(|v| v.color == outline));
    assert!(
        batch.vertices[front..]
            .iter()
            .all(|v| v.color == rgba(255, 0, 0, 255))
    );
    // Eight independently offset silhouettes, retaining both glyphs and
    // the bitmap font's advance (a=4, b=6); front text has no shadow.
    for (i, [dx, dy]) in [
        [-1.0, -1.0],
        [-1.0, 0.0],
        [-1.0, 1.0],
        [0.0, -1.0],
        [0.0, 1.0],
        [1.0, -1.0],
        [1.0, 0.0],
        [1.0, 1.0],
    ]
    .into_iter()
    .enumerate()
    {
        let at = batch.vertices[i * 12].pos;
        let main = batch.vertices[front].pos;
        assert_eq!(at, [main[0] + dx, main[1] + dy]);
        assert_eq!(batch.vertices[i * 12 + 6].pos[0] - at[0], 4.0);
    }
}
#[test]
fn obfuscated_glyphs_keep_the_width() {
    let root = two_glyph_font("obfuscated");
    let fonts = HudAtlas::fonts(&horizon_assets::resource_source::ResourceSource::directory(
        root.to_path_buf(),
    ))
    .unwrap();
    let (a, b) = (fonts.font.glyph('a').advance, fonts.font.glyph('b').advance);
    let _ = fs::remove_dir_all(&root);
    assert_ne!(a, b);
    for _ in 0..20 {
        assert_eq!(fonts.font.random_glyph(&Default::default(), a).advance, a);
        assert_eq!(fonts.font.random_glyph(&Default::default(), b).advance, b);
    }
    // No glyph that wide: FontSet's missing glyph.
    let missing = fonts.font.random_glyph(&Default::default(), 30.0);
    assert!(missing.rect.is_none() && missing.right == 5.0);
}

#[test]
fn component_shadow_color_overrides_text_call_shadow() {
    let root = two_glyph_font("component-shadow");
    let atlas = HudAtlas::build(&horizon_assets::resource_source::ResourceSource::directory(
        root.to_path_buf(),
    ))
    .unwrap();
    let mut batch = HudBatch::scratch([320, 240]);
    let text = crate::text::Text::styled(
        "a",
        crate::text::Style {
            shadow_color: Some(0x8040_2010),
            ..Default::default()
        },
    );
    batch.text_styled(&atlas, &text, 10.0, 10.0, u32::MAX, false);
    assert_eq!(batch.vertices.len(), 12);
    assert_eq!(batch.vertices[0].color, rgba(0x40, 0x20, 0x10, 0x80));
    batch.vertices.clear();
    batch.text_styled_world(&atlas, &text, 10.0, 10.0, u32::MAX, false);
    assert_eq!(batch.vertices.len(), 12);
    assert_eq!(batch.vertices[0].depth, 0.0);
    assert_eq!(batch.vertices[6].depth, 0.03);
    batch.vertices.clear();
    let no_shadow = crate::text::Text::styled(
        "a",
        crate::text::Style {
            shadow_color: Some(0),
            ..Default::default()
        },
    );
    batch.text_styled(&atlas, &no_shadow, 10.0, 10.0, u32::MAX, true);
    assert_eq!(batch.vertices.len(), 6);
    batch.vertices.clear();
    let gradient = crate::component::to_text(
        &serde_json::json!({
            "text": "",
            "extra": [
                {"text": "a", "color": "#ff0000"},
                {"text": "b", "color": "#0000ff"}
            ]
        }),
        &mut |_| crate::text::Text::empty(),
    );
    batch.text_styled(&atlas, &gradient, 10.0, 10.0, u32::MAX, false);
    assert_eq!(batch.vertices[0].color, rgba(255, 0, 0, 255));
    assert_eq!(batch.vertices[6].color, rgba(0, 0, 255, 255));
}

#[test]
fn player_object_draws_an_inline_head() {
    let root = two_glyph_font("inline-head");
    write_png(&root, "entity/player/slim/alex", 64, 64);
    write_png(&root, "entity/player/wide/steve", 64, 64);
    let mut atlas = HudAtlas::build(&horizon_assets::resource_source::ResourceSource::directory(
        root.to_path_buf(),
    ))
    .unwrap();
    let text = crate::component::to_text(
        &serde_json::json!({"object":"player","player":{"id":"00000000-0000-0000-0000-000000000000"}}),
        &mut |_| crate::text::Text::empty(),
    );
    let mut batch = HudBatch::scratch([320, 240]);
    assert_eq!(
        batch.text_styled(&atlas, &text, 10.0, 10.0, u32::MAX, false),
        8.0
    );
    assert_eq!(batch.vertices.len(), 12); // face and hat, six vertices each
    assert_eq!(batch.inline_profiles.len(), 1);
    atlas.set_object_skin("name:elyapluggin".into(), "entity/player/wide/steve".into());
    let named = crate::component::to_text(
        &serde_json::json!({"object":"player","player":{"name":"elyapluggin"}}),
        &mut |_| crate::text::Text::empty(),
    );
    batch.vertices.clear();
    batch.text_styled(&atlas, &named, 10.0, 10.0, u32::MAX, false);
    let skin = atlas.sprites["entity/player/wide/steve"];
    assert_eq!(batch.vertices[0].uv[0], skin.u0 + (skin.u1 - skin.u0) / 8.0);
    batch.vertices.clear();
    batch.text_styled(&atlas, &named, 10.0, 10.0, u32::MAX, true);
    assert_eq!(batch.vertices.len(), 24); // shadow and front, each with face and hat
    assert_eq!(batch.vertices[0].pos, [11.0, 10.0]);
    assert_eq!(batch.vertices[0].color, rgba(63, 63, 63, 255));
    assert_eq!(batch.vertices[12].pos, [10.0, 9.0]);
    assert_eq!(batch.vertices[12].color, u32::MAX);
    fs::remove_dir_all(root).unwrap();
}

#[test]
fn atlas_object_draws_an_item_sprite_inline() {
    let root = two_glyph_font("inline-item");
    write_png(&root, "item/porkchop", 16, 16);
    let atlas = HudAtlas::build(&horizon_assets::resource_source::ResourceSource::directory(
        root.to_path_buf(),
    ))
    .unwrap();
    let text = crate::component::to_text(
        &serde_json::json!({
            "text": "a",
            "extra": [{"object": "atlas", "sprite": "minecraft:item/porkchop"}]
        }),
        &mut |_| crate::text::Text::empty(),
    );
    let mut batch = HudBatch::scratch([320, 240]);
    let width = batch.text_styled(&atlas, &text, 10.0, 10.0, u32::MAX, false);
    assert_eq!(width, atlas.font.glyph('a').advance + 8.0);
    assert_eq!(batch.vertices.len(), 12); // glyph and one sprite
    let sprite = atlas.sprites["item/porkchop"];
    assert_eq!(batch.vertices[6].uv, [sprite.u0, sprite.v0]);
    fs::remove_dir_all(root).unwrap();
}

#[test]
fn name_tags_draw_bold_text_and_tall_glyphs_like_any_text() {
    // `ascii.png`'s 8x8 'a' (4 pixels wide) and `accented.png`'s 9x12
    // 'й' (height 12, ascent 10: the breve above the line), 7 wide.
    let root = std::env::temp_dir().join(format!("horizon-name-tag-{}", std::process::id()));
    let textures = root.join("assets/minecraft/textures/font");
    fs::create_dir_all(root.join("assets/minecraft/font")).unwrap();
    fs::create_dir_all(&textures).unwrap();
    fs::write(
        root.join("assets/minecraft/font/default.json"),
        r#"{"providers":[
            {"type":"bitmap","file":"minecraft:font/a.png","ascent":7,"chars":["a"]},
            {"type":"bitmap","file":"minecraft:font/tall.png","height":12,"ascent":10,"chars":["й"]}]}"#,
    )
    .unwrap();
    for (name, (w, h), used) in [("a", (8, 8), 4), ("tall", (9, 12), 7)] {
        let pixels: Vec<u8> = (0..w * h)
            .flat_map(|i| [255, 255, 255, if i % w < used { 255 } else { 0 }])
            .collect();
        let file = fs::File::create(textures.join(format!("{name}.png"))).unwrap();
        let encoder = rgba_encoder(file, w, h);
        let mut writer = encoder.write_header().unwrap();
        writer.write_image_data(&pixels).unwrap();
    }
    let atlas = HudAtlas::build(&horizon_assets::resource_source::ResourceSource::directory(
        root.to_path_buf(),
    ))
    .unwrap();
    let _ = fs::remove_dir_all(&root);
    let text = crate::text::Text::literal("aй").bold();
    let mut batch = HudBatch::scratch([1, 1]);
    let behind = batch.name_tag(&atlas, &text, 0.0, u32::MAX, 0x3F00_0000);
    // Each quad's box: x0, y0, x1, y1.
    let boxes: Vec<[f32; 4]> = batch
        .vertices
        .as_chunks::<6>()
        .0
        .iter()
        .map(|q| [q[0].pos[0], q[0].pos[1], q[2].pos[0], q[2].pos[1]])
        .collect();
    // Advances 5 and 8, plus 1 each for bold: Font.width 15, centred.
    let x = -7.5;
    // Each glyph twice (bold), the copy a pixel right; 'й' in its 9x12
    // box from 3 pixels above the line, each bold quad 0.1 larger.
    let near = |a: [f32; 4], b: [f32; 4]| a.iter().zip(b).all(|(a, b)| (a - b).abs() < 1e-4);
    let expected = [
        [x - 0.1, -0.1, x + 8.1, 8.1],
        [x + 0.9, -0.1, x + 9.1, 8.1],
        [x + 5.9, -3.1, x + 15.1, 9.1],
        [x + 6.9, -3.1, x + 16.1, 9.1],
    ];
    for (got, want) in boxes[1..].iter().zip(expected) {
        assert!(near(*got, want), "{got:?} != {want:?}");
    }
    assert_eq!(boxes.len(), 1 + expected.len());
    // The background first: a pixel round the advances, 10 pixels tall.
    assert_eq!(behind, 6);
    assert_eq!(boxes[0], [x - 1.0, -1.0, x + 15.0, 9.0]);
}

#[test]
fn effect_icons_are_painted_from_the_mob_effect_directory() {
    use crate::{effects::EffectInstance, hud_layout, hud_overlays, inventory_effects};
    // A synthetic resource tree exercises loading and painting together.
    // No Minecraft installation or GPU is needed for this regression test.
    let root = std::env::temp_dir().join(format!("horizon-effect-icons-{}", std::process::id()));
    for (name, size) in [
        ("mob_effect/levitation", 18),
        ("gui/sprites/hud/effect_background", 24),
        ("gui/sprites/container/inventory/effect_background", 32),
    ] {
        write_png(&root, name, size, size);
    }
    let atlas = HudAtlas::build(&horizon_assets::resource_source::ResourceSource::directory(
        root.to_path_buf(),
    ))
    .unwrap();
    let effect = EffectInstance::new("levitation", -1, 0);
    let icon = hud_overlays::EffectIcon::from(&effect);
    let draws = hud_overlays::effects(320, false, &[icon]);
    let mut batch = HudBatch::scratch([320, 240]);
    hud_layout::paint(&mut batch, &atlas, &draws);
    // Both the background and the 18x18 effect icon must reach the batch.
    assert_eq!(batch.vertices.len(), 12);
    let rect = atlas.sprites["mob_effect/levitation"];
    assert_eq!(batch.vertices[6].pos, [298.0, 30.0]);
    assert_eq!(batch.vertices[6].uv, [rect.u0, rect.v0]);
    assert_eq!(batch.vertices[8].uv, [rect.u1, rect.v1]);

    let panels = {
        let space = crate::inventory_effects::EffectsSpace {
            screen_width: 320,
            origin: [72, 37],
            image_width: 176,
        };
        let vanilla = crate::inventory_effects::EffectsLayout::vanilla(space.available());
        crate::inventory_effects::panels(
            &space,
            &vanilla,
            std::slice::from_ref(&effect),
            20.0,
            &|_| None,
            &|_| 60,
        )
    };
    batch.vertices.clear();
    let tooltip = inventory_effects::paint(&mut batch, &atlas, &panels, [257, 44]);
    let lines = inventory_effects::tooltip(tooltip.unwrap());
    let plain: Vec<_> = lines.iter().map(|(t, c)| (t.plain(), *c)).collect();
    assert_eq!(
        plain,
        [
            ("levitation".to_owned(), u32::MAX),
            ("∞".to_owned(), u32::MAX)
        ]
    );
    assert_eq!(batch.vertices.len(), 24);
    assert_eq!(batch.vertices[18].pos, [257.0, 44.0]);
    assert_eq!(batch.vertices[18].uv, [rect.u0, rect.v0]);
    assert_eq!(batch.vertices[20].uv, [rect.u1, rect.v1]);

    // Wide panels retain the four-pixel border instead of stretching it.
    let panels = {
        let space = crate::inventory_effects::EffectsSpace {
            screen_width: 480,
            origin: [72, 37],
            image_width: 176,
        };
        let vanilla = crate::inventory_effects::EffectsLayout::vanilla(space.available());
        crate::inventory_effects::panels(
            &space,
            &vanilla,
            std::slice::from_ref(&effect),
            20.0,
            &|_| None,
            &|_| 60,
        )
    };
    batch.vertices.clear();
    assert!(inventory_effects::paint(&mut batch, &atlas, &panels, [0, 0]).is_none());
    assert!(batch.vertices.iter().any(|v| v.color == 0xff808080));
    assert_eq!(batch.vertices[0].pos, [250.0, 37.0]);
    assert_eq!(batch.vertices[1].pos, [254.0, 37.0]);
    let background = atlas.sprites["gui/sprites/container/inventory/effect_background"];
    assert!(
        (batch.vertices[1].uv[0] - background.u0 - (background.u1 - background.u0) / 8.0).abs()
            < 1e-6
    );
    fs::remove_dir_all(root).unwrap();
}

#[test]
fn gui_models_keep_separate_depth_runs_between_overlay_draws() {
    let mut batch = HudBatch::scratch([640, 480]);
    batch.scale = 2.0;
    let p = [
        [0.0, 0.0, 2.0],
        [0.0, 1.0, 2.0],
        [1.0, 1.0, 2.0],
        [1.0, 0.0, 2.0],
    ];
    let uv = [[0.0; 2]; 4];
    batch.quad([[0.0; 2]; 4], uv, u32::MAX);
    for _ in 0..2 {
        let start = batch.vertices.len();
        batch.quad_3d(p, uv, u32::MAX);
        batch.depth_since(start, [1.0, 2.0, 4.0, 6.0]);
    }
    batch.quad([[0.0; 2]; 4], uv, u32::MAX);
    assert_eq!(
        batch.runs(),
        vec![
            (0..6, Blend::Alpha),
            (6..12, Blend::Depth([2, 4, 6, 8])),
            (12..18, Blend::Depth([2, 4, 6, 8])),
            (18..24, Blend::Alpha),
        ]
    );
    assert!(
        batch
            .vertices
            .iter()
            .all(|v| v.depth.is_finite() && (0.0..=1.0).contains(&v.depth))
    );
}

#[test]
fn gui_scene_overlays_share_depth_without_reordering_runs() {
    use OverlayDepth::{Tested, ThroughWalls};

    let mut batch = HudBatch::scratch([640, 480]);
    batch.scale = 2.0;
    let uv = [[0.0; 2]; 4];
    let face = |z| [[1.0, 2.0, z], [2.0, 2.0, z], [2.0, 3.0, z], [1.0, 3.0, z]];
    let clip = [1.0, 2.0, 4.0, 6.0];
    let scissor = [2, 4, 6, 8];
    batch.quad([[0.0; 2]; 4], uv, u32::MAX);
    for z in [3.0, 3.0, -1.0, 7.0, 5.0] {
        batch.quad_3d(face(z), uv, u32::MAX);
    }
    batch.depth_overlays_since(
        6,
        12,
        clip,
        [(18, Tested), (24, Tested), (30, ThroughWalls), (36, Tested)],
    );
    // An adjacent overlay-only scene starts clean even with the same
    // scissor and the tested mode on both sides of the boundary.
    batch.quad_3d(face(-f32::MAX), uv, u32::MAX);
    batch.quad_3d(face(f32::MAX), uv, u32::MAX);
    batch.depth_overlays_since(36, 36, clip, [(42, Tested), (48, ThroughWalls)]);
    batch.quad([[0.0; 2]; 4], uv, u32::MAX);

    let scene = |pass, overlay| Blend::DepthScene {
        clip: scissor,
        pass,
        overlay,
    };
    let runs = batch.runs();
    assert_eq!(
        runs,
        [
            (0..6, Blend::Alpha),
            (6..12, scene(0, None)),
            (12..24, scene(0, Some(Tested))),
            (24..30, scene(0, Some(ThroughWalls))),
            (30..36, scene(0, Some(Tested))),
            (36..42, scene(1, Some(Tested))),
            (42..48, scene(1, Some(ThroughWalls))),
            (48..54, Blend::Alpha),
        ]
    );
    assert_eq!(hud_pass_runs(&runs), (None, 1));
    assert_eq!(hud_pass_runs(&runs[1..]), (Some(scissor), 4));
    assert_eq!(hud_pass_runs(&runs[5..]), (Some(scissor), 2));
    assert_eq!(hud_pass_runs(&runs[7..]), (None, 1));
    // The overlays don't widen the base scene's range: those behind it clamp to the
    // far plane, those in front to the near one.
    assert_eq!(batch.vertices[6].depth, 0.0);
    assert_eq!(batch.vertices[12].depth, batch.vertices[6].depth);
    assert_eq!(batch.vertices[18].depth, 1.0);
    assert_eq!(batch.vertices[24].depth, 0.0);
    assert_eq!(batch.vertices[30].depth, 0.0);
    assert_eq!(batch.vertices[36].depth, 0.5);
    assert_eq!(batch.vertices[42].depth, 0.0);
}

#[test]
fn gui_scene_overlays_keep_separate_passes_when_their_base_is_clipped() {
    let mut batch = HudBatch::scratch([320, 240]);
    let face = |x| {
        [
            [x, 0.0, 0.0],
            [x + 1.0, 0.0, 0.0],
            [x + 1.0, 1.0, 0.0],
            [x, 1.0, 0.0],
        ]
    };
    let clip = [0.0, 0.0, 10.0, 10.0];
    for _ in 0..2 {
        let start = batch.vertices.len();
        batch.quad_3d(face(5.0), [[0.0; 2]; 4], u32::MAX);
        batch.quad_3d(face(1.0), [[0.0; 2]; 4], u32::MAX);
        batch.depth_overlays_since(start, start + 6, clip, [(start + 12, OverlayDepth::Tested)]);
    }
    batch.clip_since(0, 0.0, 0.0, 4.0, 4.0);

    let runs = batch.runs();
    assert_eq!(runs.len(), 2);
    assert_eq!(batch.vertices.len(), 12);
    let scissor = Some([0, 0, 10, 10]);
    assert_eq!(hud_pass_runs(&runs), (scissor, 1));
    assert_eq!(hud_pass_runs(&runs[1..]), (scissor, 1));
}

#[test]
fn a_gui_models_glint_follows_it_in_its_depth_pass() {
    let mut batch = HudBatch::scratch([640, 480]);
    batch.scale = 2.0;
    let face = |z: f32| [[0.0, 0.0, z], [0.0, 1.0, z], [1.0, 1.0, z], [1.0, 0.0, z]];
    let uv = [[0.25, 0.5]; 4];
    let start = batch.vertices.len();
    batch.quad_3d(face(1.0), uv, u32::MAX);
    batch.quad_3d(face(3.0), uv, u32::MAX);
    let glint = batch.vertices.len();
    batch.quad_3d_glint(face(3.0), uv, [[7.0, 8.0]; 4], true);
    batch.quad_3d_glint(face(1.0), uv, [[1.0, 2.0]; 4], false);
    batch.depth_glint_since(start, glint, [1.0, 2.0, 4.0, 6.0]);
    assert_eq!(
        batch.runs(),
        vec![
            (0..12, Blend::Depth([2, 4, 6, 8])),
            (12..24, Blend::DepthGlint([2, 4, 6, 8])),
        ]
    );
    // The glint shares its face's depth, normalised with the model's.
    assert_eq!(batch.vertices[12].depth, batch.vertices[6].depth);
    assert_eq!(batch.vertices[18].depth, batch.vertices[0].depth);
    // The shader picks the armour glint by u >= 4, the item's by u >= 2,
    // and masks by the atlas UV under the marker.
    assert_eq!(batch.vertices[12].uv, [4.25, 0.5]);
    assert_eq!(batch.vertices[12].glint_uv, [7.0, 8.0]);
    assert_eq!(batch.vertices[18].uv, [2.25, 0.5]);
    // A model with no glint keeps a single depth run.
    let start = batch.vertices.len();
    batch.quad_3d(face(1.0), uv, u32::MAX);
    batch.depth_glint_since(start, batch.vertices.len(), [1.0, 2.0, 4.0, 6.0]);
    assert_eq!(
        batch.runs().last(),
        Some(&(24..30, Blend::Depth([2, 4, 6, 8])))
    );
}

#[test]
fn hud_shader_validates_both_fragment_entries() {
    let module = naga::front::wgsl::parse_str(include_str!("../../hud.wgsl")).unwrap();
    naga::valid::Validator::new(
        naga::valid::ValidationFlags::all(),
        naga::valid::Capabilities::all(),
    )
    .validate(&module)
    .unwrap();
}

#[test]
fn inverted_ranges_split_the_draws_in_order() {
    let mut batch = HudBatch::scratch([854, 480]);
    let quad = |b: &mut HudBatch| b.quad([[0.0; 2]; 4], [[0.0; 2]; 4], 0);
    quad(&mut batch);
    let start = batch.vertices.len();
    quad(&mut batch);
    batch.invert_since(start);
    let start = batch.vertices.len();
    quad(&mut batch);
    batch.invert_since(start);
    batch.invert_since(batch.vertices.len());
    let start = batch.vertices.len();
    quad(&mut batch);
    batch.blend_since(start, Blend::Additive);
    quad(&mut batch);
    assert_eq!(
        batch.blends,
        vec![(6..18, Blend::Invert), (18..24, Blend::Additive)]
    );
    assert_eq!(
        batch.runs(),
        vec![
            (0..6, Blend::Alpha),
            (6..18, Blend::Invert),
            (18..24, Blend::Additive),
            (24..30, Blend::Alpha)
        ]
    );
}

#[test]
fn blur_boundary_splits_blend_runs_without_losing_or_repeating_vertices() {
    let mut batch = HudBatch::scratch([854, 480]);
    for _ in 0..5 {
        batch.quad([[0.0; 2]; 4], [[0.0; 2]; 4], 0);
    }
    batch.blends = vec![
        (6..18, Blend::Invert),
        (18..24, Blend::Depth([0, 0, 10, 10])),
    ];
    for split in [0, 6, 12, 18, 24, 30] {
        let before = batch.runs_in(0..split);
        let after = batch.runs_in(split..30);
        let actual: Vec<_> = before
            .into_iter()
            .chain(after)
            .flat_map(|(range, blend)| range.map(move |v| (v, blend)))
            .collect();
        let expected: Vec<_> = batch
            .runs()
            .into_iter()
            .flat_map(|(range, blend)| range.map(move |v| (v, blend)))
            .collect();
        assert_eq!(actual, expected, "blur at {split}");
    }
}
#[test]
fn removing_geometry_moves_the_rest_down_with_its_blends() {
    let vertex = |n: usize| HudVertex {
        pos: [n as f32, 0.0],
        uv: [0.0; 2],
        color: u32::MAX,
        depth: 0.0,
        glint_uv: [0.0; 2],
        cit_tint: u32::MAX,
        text: 0,
    };
    let mut batch = HudBatch::scratch([320, 240]);
    for n in 0..12 {
        batch.vertices.push(vertex(n));
        match n {
            3 => batch.blend_since(1, Blend::Invert),
            6 => batch.blend_since(5, Blend::Additive),
            10 => batch.blend_since(8, Blend::Invert),
            _ => {}
        }
    }
    // Cuts the end of the first run, the whole second and the start of the third.
    batch.blur_at = 10;
    batch.remove(3..9);
    assert_eq!(batch.blur_at, 4);
    let left: Vec<f32> = batch.vertices.iter().map(|v| v.pos[0]).collect();
    assert_eq!(left, [0.0, 1.0, 2.0, 9.0, 10.0, 11.0]);
    assert_eq!(batch.blends, [(1..3, Blend::Invert), (3..5, Blend::Invert)]);
}
#[test]
fn container_origins_use_java_integer_division() {
    // Odd scaled dimensions, odd image sizes and an oversized panel.
    for (width, height) in [(640, 360), (641, 361), (456, 256), (534, 300), (100, 100)] {
        let batch = HudBatch {
            placement: None,
            pictures: Vec::new(),
            vertices: Vec::new(),
            scale: 3.0,
            width: width as f32,
            height: height as f32,
            patches: Vec::new(),
            blends: Vec::new(),
            next_scene_pass: 0,
            end_portal: EndPortalFill::default(),
            glint_alpha: 0.75,
            glint_colour: 0,
            game_time: 0.0,
            text_blocks: Vec::new(),
            item_pictures: Vec::new(),
            blur_at: 0,
            inline_profiles: Vec::new(),
            stock_hotbar_origin: None,
            dynamic_commands: Vec::new(),
            dynamic_store: None,
        };
        for (image_width, image_height) in [(195, 136), (176, 166), (176, 222)] {
            assert_eq!(
                batch.centered_origin(image_width as f32, image_height as f32),
                (
                    ((width - image_width) / 2) as f32,
                    ((height - image_height) / 2) as f32
                )
            );
        }
    }
}

#[test]
fn reset_matches_fresh_batch_and_retains_buffer_capacity() {
    let root = two_glyph_font("reset-reuse");
    let atlas = HudAtlas::build(&ResourceSource::directory(root.clone())).unwrap();
    let _ = fs::remove_dir_all(&root);

    let scale_a = GuiScale {
        requested: 2,
        unicode: false,
    };
    let scale_b = GuiScale {
        requested: 3,
        unicode: true,
    };
    // Downstream callers can still construct `HudBatch` by struct literal using only
    // its original public fields.
    let literal = HudBatch {
        placement: None,
        pictures: Vec::new(),
        vertices: Vec::new(),
        scale: 1.0,
        width: 320.0,
        height: 240.0,
        patches: Vec::new(),
        blends: Vec::new(),
        next_scene_pass: 0,
        end_portal: EndPortalFill::default(),
        glint_alpha: 0.75,
        glint_colour: 0,
        game_time: 0.0,
        text_blocks: Vec::new(),
        item_pictures: Vec::new(),
        blur_at: 0,
        inline_profiles: Vec::new(),
        stock_hotbar_origin: None,
        dynamic_commands: Vec::new(),
        dynamic_store: None,
    };
    assert_eq!(literal.width, 320.0);

    let mut reused = HudBatch::new([1280, 720], scale_a);
    let mut glyph_scratch = HudGlyphScratch::new();
    // Frame 1: populate every per-frame buffer and scalar field, including Blend::Depth,
    // Blend::DepthGlint, Blend::Invert, patches, inline_profiles, and glyph_scratch.
    reused.text_with_scratch(
        &atlas,
        "abbaabbaabba",
        4.0,
        6.0,
        u32::MAX,
        true,
        &mut glyph_scratch,
    );
    let depth_start = reused.vertices.len();
    let face = |z: f32| [[0.0, 0.0, z], [0.0, 4.0, z], [4.0, 4.0, z], [4.0, 0.0, z]];
    let uv = [[0.25, 0.5]; 4];
    reused.quad_3d(face(1.0), uv, u32::MAX);
    let glint_start = reused.vertices.len();
    reused.quad_3d_glint(face(2.0), uv, [[1.0, 2.0]; 4], false);
    reused.depth_glint_since(depth_start, glint_start, [0.0, 0.0, 8.0, 8.0]);
    let inv_start = reused.vertices.len();
    reused.fill(&atlas, 2.0, 3.0, 10.0, 5.0, rgba(10, 20, 30, 255));
    reused.invert_since(inv_start);
    reused.patches.push(crate::font::Patch {
        x: 0,
        y: 0,
        width: 1,
        height: 1,
        rgba: vec![255; 4],
    });
    reused
        .inline_profiles
        .push(Arc::new(serde_json::json!({"name": "Alex"})));
    reused.end_portal = EndPortalFill {
        sprites: [[0.1, 0.2, 0.3, 0.4], [0.5, 0.6, 0.7, 0.8]],
        game_time: 12.5,
    };
    reused.glint_alpha = 0.25;
    reused.glint_colour = rgba(12, 34, 56, 255);
    reused.game_time = 99.0;
    reused.blur_at = 18;

    let vert_cap = reused.vertices.capacity();
    let blend_cap = reused.blends.capacity();
    let patch_cap = reused.patches.capacity();
    let profile_cap = reused.inline_profiles.capacity();
    let glyph_cap = glyph_scratch.capacity();
    let glyph_ptr = glyph_scratch.0.as_ptr();
    assert!(vert_cap > 0 && blend_cap > 0 && patch_cap > 0 && profile_cap > 0 && glyph_cap > 0);
    assert!(glyph_scratch.is_empty());

    // Reset for frame 2 with a different window and GUI scale.
    reused.reset([1920, 1080], scale_b);
    let fresh = HudBatch::new([1920, 1080], scale_b);
    assert!(reused.vertices.is_empty());
    assert!(reused.blends.is_empty());
    assert!(reused.patches.is_empty());
    assert!(reused.pictures.is_empty());
    assert!(reused.inline_profiles.is_empty());
    assert_eq!(reused.scale, fresh.scale);
    assert_eq!(reused.width, fresh.width);
    assert_eq!(reused.height, fresh.height);
    assert_eq!(reused.end_portal, fresh.end_portal);
    assert_eq!(reused.glint_alpha, fresh.glint_alpha);
    assert_eq!(reused.glint_colour, fresh.glint_colour);
    assert_eq!(reused.game_time, fresh.game_time);
    assert_eq!(reused.blur_at, fresh.blur_at);
    assert!(reused.vertices.capacity() >= vert_cap);
    assert!(reused.blends.capacity() >= blend_cap);
    assert!(reused.patches.capacity() >= patch_cap);
    assert!(reused.inline_profiles.capacity() >= profile_cap);

    // Frame 2: draw identical geometry into both the reused (with external glyph scratch)
    // and fresh batches.
    let draw_frame = |b: &mut HudBatch, mut scratch: Option<&mut HudGlyphScratch>| {
        b.fill_gradient(
            &atlas,
            (1.0, 2.0, 20.0, 10.0),
            rgba(255, 0, 0, 255),
            rgba(0, 0, 255, 128),
        );
        if let Some(s) = &mut scratch {
            b.text_with_scratch(
                &atlas,
                "ab ba",
                8.0,
                12.0,
                rgba(250, 240, 230, 255),
                true,
                s,
            );
        } else {
            b.text(&atlas, "ab ba", 8.0, 12.0, rgba(250, 240, 230, 255), true);
        }
        let start = b.vertices.len();
        b.quad_3d(face(1.5), uv, u32::MAX);
        b.depth_since(start, [1.0, 1.0, 10.0, 10.0]);
        b.blur_at = b.vertices.len() as u32;
        let colored = crate::text::Text::colored("ba", 0x00ff00);
        if let Some(s) = scratch {
            b.text_styled_with_scratch(&atlas, &colored, 3.0, 5.0, u32::MAX, false, s);
        } else {
            b.text_styled(&atlas, &colored, 3.0, 5.0, u32::MAX, false);
        }
    };
    let mut expected = HudBatch::new([1920, 1080], scale_b);
    draw_frame(&mut reused, Some(&mut glyph_scratch));
    draw_frame(&mut expected, None);

    assert!(glyph_scratch.is_empty());
    assert_eq!(glyph_scratch.capacity(), glyph_cap);
    assert_eq!(glyph_scratch.0.as_ptr(), glyph_ptr);
    assert_eq!(
        bytemuck::cast_slice::<HudVertex, u8>(&reused.vertices),
        bytemuck::cast_slice::<HudVertex, u8>(&expected.vertices),
    );
    assert_eq!(reused.blends, expected.blends);
    assert_eq!(reused.blur_at, expected.blur_at);
    assert_eq!(reused.runs(), expected.runs());
}

#[test]
fn ascii_fast_path_matches_general_bidi_path_bit_for_bit() {
    let root = two_glyph_font("ascii-bidi-parity");
    let atlas = HudAtlas::build(&ResourceSource::directory(root.clone())).unwrap();
    let _ = fs::remove_dir_all(&root);

    let bold_italic = crate::text::Style {
        color: Some(0x33aa55),
        shadow_color: Some(0x8020_3040),
        bold: Some(true),
        italic: Some(true),
        underlined: Some(true),
        strikethrough: Some(true),
        ..Default::default()
    };
    let plain_style = crate::text::Style::color(0xffcc00);
    let multi_span = crate::text::Text::from_spans(vec![
        crate::text::Span::new("", plain_style.clone()),
        crate::text::Span::new("ab", plain_style.clone()),
        crate::text::Span::new("", bold_italic.clone()),
        crate::text::Span::new("ba", plain_style.clone()),
        crate::text::Span::new("ab (12)", bold_italic),
    ]);
    let cases = [
        crate::text::Text::empty(),
        crate::text::Text::literal("abba"),
        crate::text::Text::literal("ab (123) - [ba]"),
        crate::text::Text::styled(
            "aba",
            crate::text::Style {
                bold: Some(true),
                underlined: Some(true),
                ..Default::default()
            },
        ),
        multi_span,
    ];

    for text in &cases {
        assert!(is_plain_ltr_ascii(text));
        for world in [false, true] {
            for shadow in [false, true] {
                for outline in [None, Some((rgba(1, 2, 3, 200), [1.0, -1.0]))] {
                    let color = rgba(220, 210, 200, 240);
                    let mut fast_batch = HudBatch::scratch([320, 240]);
                    let mut fast_glyphs = Vec::new();
                    let fast_cursor = prepare_glyphs_ascii(
                        &atlas.font,
                        text,
                        10.0,
                        color,
                        world,
                        false,
                        &mut fast_glyphs,
                    );
                    fast_batch.emit_prepared_glyphs(
                        &atlas,
                        &fast_glyphs,
                        20.0,
                        shadow,
                        world,
                        outline,
                    );

                    let mut general_batch = HudBatch::scratch([320, 240]);
                    let mut general_glyphs = Vec::new();
                    let general_cursor = prepare_glyphs_general(
                        &atlas.font,
                        text,
                        10.0,
                        color,
                        world,
                        false,
                        &mut general_glyphs,
                        &mut general_batch.inline_profiles,
                    );
                    general_batch.emit_prepared_glyphs(
                        &atlas,
                        &general_glyphs,
                        20.0,
                        shadow,
                        world,
                        outline,
                    );

                    assert_eq!(fast_cursor.to_bits(), general_cursor.to_bits());
                    assert_eq!(
                        bytemuck::cast_slice::<HudVertex, u8>(&fast_batch.vertices),
                        bytemuck::cast_slice::<HudVertex, u8>(&general_batch.vertices),
                    );
                }
            }
        }
    }

    // Plain `&str` `HudBatch::text_with_scratch` fast path matches
    // `text_styled_with_scratch(&Text::literal(...))` and `text(...)` while reusing
    // `HudGlyphScratch` capacity across calls.
    let mut fast_str = HudBatch::scratch([320, 240]);
    let mut styled_lit = HudBatch::scratch([320, 240]);
    let mut plain_str = HudBatch::scratch([320, 240]);
    let mut fast_scratch = HudGlyphScratch::new();
    let mut styled_scratch = HudGlyphScratch::new();
    for s in ["", "a", "abba", "ab (123) [ba]"] {
        for shadow in [false, true] {
            let adv_fast = fast_str.text_with_scratch(
                &atlas,
                s,
                5.0,
                7.0,
                rgba(200, 180, 160, 255),
                shadow,
                &mut fast_scratch,
            );
            let adv_styled = styled_lit.text_styled_with_scratch(
                &atlas,
                &crate::text::Text::literal(s),
                5.0,
                7.0,
                rgba(200, 180, 160, 255),
                shadow,
                &mut styled_scratch,
            );
            let adv_plain = plain_str.text(&atlas, s, 5.0, 7.0, rgba(200, 180, 160, 255), shadow);
            assert_eq!(adv_fast.to_bits(), adv_styled.to_bits());
            assert_eq!(adv_fast.to_bits(), adv_plain.to_bits());
        }
    }
    assert_eq!(
        bytemuck::cast_slice::<HudVertex, u8>(&fast_str.vertices),
        bytemuck::cast_slice::<HudVertex, u8>(&styled_lit.vertices),
    );
    assert_eq!(
        bytemuck::cast_slice::<HudVertex, u8>(&fast_str.vertices),
        bytemuck::cast_slice::<HudVertex, u8>(&plain_str.vertices),
    );
    assert!(fast_scratch.is_empty());
    assert!(styled_scratch.is_empty());
    assert!(fast_scratch.capacity() >= "ab (123) [ba]".len());
    assert!(styled_scratch.capacity() >= "ab (123) [ba]".len());
}

#[test]
fn world_text_marks_atlas_sprite_glyphs_for_the_pack_text_shader() {
    let root = two_glyph_font("atlas-sprite-glyph");
    let atlas = HudAtlas::build(&ResourceSource::directory(root.clone())).unwrap();
    let _ = fs::remove_dir_all(&root);
    let sprite = crate::text::Text::styled(
        "\u{fffc}",
        crate::text::Style {
            inline_object: Some(crate::text::InlineObject::Atlas {
                atlas: "minecraft:gui".into(),
                sprite: "example:panel".into(),
                fallback: String::new(),
            }),
            ..Default::default()
        },
    );
    let mut world = HudBatch::scratch([320, 240]);
    world.text_styled_world(&atlas, &sprite, 0.0, 0.0, u32::MAX, false);
    assert!(!world.vertices.is_empty());
    for v in &world.vertices {
        // `core_text::draw_runs` reads the page back from the world vertex.
        assert_eq!(v.glint_uv, v.uv);
        let w = v.world_text_vertex([0.0; 3], 0, 0);
        let high = u16::from_le_bytes([w.normal[0] as u8, w.normal[1] as u8]);
        assert_eq!((w.light >> 16) | (u32::from(high) << 16), ATLAS_PAGE);
    }
    // GUI text keeps drawing the sprite as before.
    let mut gui = HudBatch::scratch([320, 240]);
    gui.text_styled(&atlas, &sprite, 0.0, 0.0, u32::MAX, false);
    assert!(!gui.vertices.is_empty());
    assert!(gui.vertices.iter().all(|v| v.text == 0));
}

#[test]
fn non_ascii_legacy_and_rtl_text_bypass_ascii_fast_path() {
    let root = two_glyph_font("rtl-legacy-bypass");
    let atlas = HudAtlas::build(&ResourceSource::directory(root.clone())).unwrap();
    let _ = fs::remove_dir_all(&root);

    let legacy_span = crate::text::Text::literal("§cab");
    let rtl_text = crate::text::Text::literal("مرحبا ab");
    let accented = crate::text::Text::literal("café");
    let profile = Arc::new(serde_json::json!({"name": "Steve"}));
    let object_text = crate::text::Text::styled(
        "\u{fffc}",
        crate::text::Style {
            inline_object: Some(crate::text::InlineObject::Player {
                profile: Arc::clone(&profile),
                hat: false,
                fallback: String::new(),
            }),
            ..Default::default()
        },
    );
    assert!(!is_plain_ltr_ascii(&legacy_span));
    assert!(!is_plain_ltr_ascii(&rtl_text));
    assert!(!is_plain_ltr_ascii(&accented));
    assert!(!is_plain_ltr_ascii(&object_text));

    // Legacy `§` through `HudBatch::text` still formats color and omits the `§c` code.
    let mut via_text = HudBatch::scratch([320, 240]);
    let mut via_legacy = HudBatch::scratch([320, 240]);
    let adv_a = via_text.text(&atlas, "§cab", 4.0, 8.0, u32::MAX, false);
    let adv_b = via_legacy.text_styled(
        &atlas,
        &crate::text::Text::legacy("§cab"),
        4.0,
        8.0,
        u32::MAX,
        false,
    );
    assert_eq!(adv_a.to_bits(), adv_b.to_bits());
    assert_eq!(
        bytemuck::cast_slice::<HudVertex, u8>(&via_text.vertices),
        bytemuck::cast_slice::<HudVertex, u8>(&via_legacy.vertices),
    );

    // RTL text takes the general bidi path and matches `text(&str)` identically.
    assert_ne!(crate::bidi::visual(&rtl_text).as_ref(), &rtl_text);
    let mut rtl_styled = HudBatch::scratch([320, 240]);
    let mut rtl_str = HudBatch::scratch([320, 240]);
    let adv_rtl = rtl_styled.text_styled(&atlas, &rtl_text, 4.0, 8.0, u32::MAX, true);
    let adv_str = rtl_str.text(&atlas, "مرحبا ab", 4.0, 8.0, u32::MAX, true);
    assert_eq!(adv_rtl.to_bits(), adv_str.to_bits());
    assert_eq!(
        bytemuck::cast_slice::<HudVertex, u8>(&rtl_styled.vertices),
        bytemuck::cast_slice::<HudVertex, u8>(&rtl_str.vertices),
    );

    // Inline player object still records its profile and clears `HudGlyphScratch` after draw
    // so no `InlineObject` `Arc`s are retained between calls while capacity stays warm.
    let mut obj_batch = HudBatch::scratch([320, 240]);
    let mut obj_scratch = HudGlyphScratch::new();
    obj_batch.text_styled_with_scratch(
        &atlas,
        &object_text,
        0.0,
        0.0,
        u32::MAX,
        false,
        &mut obj_scratch,
    );
    assert_eq!(obj_batch.inline_profiles.len(), 1);
    assert!(obj_scratch.is_empty());
    assert!(obj_scratch.capacity() >= 1);
    drop(object_text);
    obj_batch.inline_profiles.clear();
    assert_eq!(Arc::strong_count(&profile), 1);
    obj_scratch.clear();
    assert!(obj_scratch.is_empty());
    assert!(obj_scratch.capacity() >= 1);
}
