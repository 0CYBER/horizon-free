use super::*;

/// Write a PNG `width x height` whose `frames` stacked rows are solid
/// colours, then its mcmeta beside it.
fn write_strip(path: &Path, width: u32, height: u32, frames: &[[u8; 4]], mcmeta: Option<&str>) {
    let file = std::io::BufWriter::new(fs::File::create(path).unwrap());
    let encoder = rgba_encoder(file, width, height);
    let mut writer = encoder.write_header().unwrap();
    let mut pixels = Vec::with_capacity((width * height * 4) as usize);
    for frame in frames {
        let rows = height / frames.len() as u32;
        pixels.extend((0..width * rows).flat_map(|_| *frame));
    }
    writer.write_image_data(&pixels).unwrap();
    writer.finish().unwrap();
    if let Some(mcmeta) = mcmeta {
        let meta = path.with_extension("png.mcmeta");
        fs::write(meta, mcmeta).unwrap();
    }
}
/// A resource root holding one animated block texture: a strip of two
/// 16x16 frames, red then blue, whose mcmeta starts on the blue one.
/// Each call gets its own folder: tests run side by side, and one adds
/// a strip of its own that another would otherwise find.
fn animated_root() -> PathBuf {
    static NEXT: std::sync::atomic::AtomicU32 = std::sync::atomic::AtomicU32::new(0);
    let n = NEXT.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
    let root = std::env::temp_dir().join(format!("horizon-atlas-anim-{}-{n}", std::process::id()));
    let _ = fs::remove_dir_all(&root);
    let block = root.join("assets/minecraft/textures/block");
    fs::create_dir_all(&block).unwrap();
    write_strip(
        &block.join("test_anim.png"),
        16,
        32,
        &[[255, 0, 0, 255], [0, 0, 255, 255]],
        Some(r#"{"animation": {"frames": [1, 0]}}"#),
    );
    root
}
fn texel_at(atlas: &HudAtlas, rect: Rect, x: u32, y: u32) -> [u8; 4] {
    let px = (rect.u0 * atlas.width as f32).round() as u32 + x;
    let py = (rect.v0 * atlas.height as f32).round() as u32 + y;
    let at = ((py * atlas.width + px) * 4) as usize;
    atlas.pixels[at..at + 4].try_into().unwrap()
}
#[test]
fn a_jar_builds_the_gui_atlas_fonts_cit_trims_and_shaders_without_unpacking() {
    use std::io::Write;
    let root = std::env::temp_dir().join(format!("horizon-gui-archive-{}", std::process::id()));
    fs::create_dir_all(&root).unwrap();
    let jar = root.join("gui.jar");
    let mut writer = zip::ZipWriter::new(fs::File::create(&jar).unwrap());
    let mut add = |name: &str, bytes: &[u8]| {
        writer
            .start_file(
                name,
                zip::write::SimpleFileOptions::default()
                    .compression_method(zip::CompressionMethod::Deflated),
            )
            .unwrap();
        writer.write_all(bytes).unwrap();
    };
    for (name, bytes) in [
        ("horizon-mod-content.json", br#"["demo"]"#.as_slice()),
        ("assets/minecraft/font/default.json", br#"{"providers":[{"type":"space","advances":{"A":7}}]}"#),
        ("assets/minecraft/atlases/items.json", br#"{"sources":[{"type":"single","resource":"demo:item/custom","sprite":"demo:renamed"}]}"#),
        ("assets/minecraft/optifine/cit/tool.properties", b"items=stick\ntexture=./custom\n"),
        ("data/demo/trim_pattern/nested/test.json", br#"{"asset_id":"demo:custom"}"#),
        ("data/demo/trim_material/blue.json", br#"{"palette_id":"demo:trim/blue"}"#),
        ("assets/demo/textures/trims/entity/humanoid/custom.png.mcmeta", br#"{"palette":{"base_palette":"demo:trim/base"}}"#),
        ("assets/minecraft/shaders/core/text.vsh", b"#version 330\n#moj_import <demo:gui.glsl>\nin vec3 Position;\nin vec4 Color;\nin vec2 UV0;\nout vec4 color;\nvoid main(){color=Color;gl_Position=vec4(Position*GUI_SCALE,1.0);}\n"),
        ("assets/minecraft/shaders/core/text.fsh", b"#version 330\nin vec4 color;\nout vec4 fragColor;\nvoid main(){fragColor=color;}\n"),
        ("assets/demo/shaders/include/gui.glsl", b"const float GUI_SCALE=1.0;\n"),
    ] {
        add(name, bytes);
    }
    for (name, w, h, color) in [
        (
            "assets/demo/textures/item/custom.png",
            4,
            4,
            [10, 20, 30, 255],
        ),
        (
            "assets/demo/textures/gui/widget.png",
            4,
            4,
            [20, 30, 40, 255],
        ),
        (
            "assets/demo/textures/entity/machine/cog.png",
            4,
            4,
            [30, 40, 50, 255],
        ),
        (
            "assets/minecraft/optifine/cit/custom.png",
            4,
            4,
            [40, 50, 60, 255],
        ),
        (
            "assets/demo/textures/trims/entity/humanoid/custom.png",
            128,
            64,
            [1, 2, 3, 255],
        ),
        (
            "assets/demo/textures/palettes/trim/base.png",
            1,
            1,
            [1, 2, 3, 255],
        ),
        (
            "assets/demo/textures/palettes/trim/blue.png",
            1,
            1,
            [9, 8, 7, 255],
        ),
    ] {
        let mut bytes = Vec::new();
        {
            let encoder = rgba_encoder(&mut bytes, w, h);
            encoder
                .write_header()
                .unwrap()
                .write_image_data(&color.repeat((w * h) as usize))
                .unwrap();
        }
        add(name, &bytes);
    }
    writer.finish().unwrap();
    let source = ResourceSource::archive(&jar).unwrap();
    let atlas = HudAtlas::build_over(&source, &ResourceSource::default()).unwrap();
    for (name, color) in [
        ("demo:renamed", [10, 20, 30, 255]),
        ("demo:gui/widget", [20, 30, 40, 255]),
        ("demo:entity/machine/cog", [30, 40, 50, 255]),
        (
            "horizon_cit:minecraft/optifine/cit/custom",
            [40, 50, 60, 255],
        ),
    ] {
        assert_eq!(texel_at(&atlas, atlas.sprites[name], 0, 0), color, "{name}");
    }
    assert_eq!(atlas.font.glyph('A').advance, 7.0);
    assert_eq!(
        (
            atlas.sprites["horizon/trim0"].w,
            atlas.sprites["horizon/trim0"].h
        ),
        (128, 64)
    );
    assert!(
        atlas.text_shaders.gui.is_some(),
        "the archive shader and its include translate"
    );
    let registry = crate::trims::TrimRegistry::load(&source);
    let trim = crate::trims::TrimTexture::resolve(
        &registry,
        &[],
        "demo:blue",
        "demo:nested/test",
        "humanoid",
    )
    .unwrap();
    let (w, h, pixels) = trim.generate(&source).unwrap();
    assert_eq!((w, h), (128, 64));
    assert!(
        pixels
            .as_chunks::<4>()
            .0
            .iter()
            .all(|pixel| *pixel == [9, 8, 7, 255])
    );
    assert!(!root.join("assets").exists());
    assert!(!root.join("data").exists());
    assert_eq!(fs::read_dir(&root).unwrap().count(), 1);
    drop((atlas, source));
    fs::remove_dir_all(root).unwrap();
}
#[test]
fn content_mod_entity_textures_pack_under_their_namespace() {
    let root = std::env::temp_dir().join(format!("horizon-atlas-equip-{}", std::process::id()));
    let _ = fs::remove_dir_all(&root);
    let equipment = root.join("assets/gems/textures/entity/equipment/humanoid");
    fs::create_dir_all(&equipment).unwrap();
    write_strip(
        &equipment.join("ruby.png"),
        64,
        32,
        &[[200, 0, 0, 255]],
        None,
    );
    let other = root.join("assets/gems/textures/item");
    fs::create_dir_all(&other).unwrap();
    write_strip(&other.join("ruby.png"), 16, 16, &[[0, 200, 0, 255]], None);
    fs::write(
        root.join(horizon_items::content_namespaces::MARKER),
        br#"["gems"]"#,
    )
    .unwrap();
    // A block entity's texture, for a native mod's renderer.
    let machine = root.join("assets/gems/textures/entity/machine");
    fs::create_dir_all(&machine).unwrap();
    write_strip(&machine.join("cog.png"), 32, 32, &[[0, 0, 200, 255]], None);
    let atlas = HudAtlas::build(&horizon_assets::resource_source::ResourceSource::directory(
        root.to_path_buf(),
    ))
    .unwrap();
    let rect = atlas.sprites["gems:entity/equipment/humanoid/ruby"];
    assert_eq!(texel_at(&atlas, rect, 0, 0), [200, 0, 0, 255]);
    let rect = atlas.sprites["gems:entity/machine/cog"];
    assert_eq!(rect.texels((atlas.width, atlas.height)), (32, 32));
    assert_eq!(texel_at(&atlas, rect, 0, 0), [0, 0, 200, 255]);
    // Only entity textures: the mods' others reach the atlas through atlas definitions.
    assert!(!atlas.sprites.contains_key("gems:item/ruby"));
    fs::remove_dir_all(&root).unwrap();
}
/// Large particle and GUI sprites keep their full dimensions and pixels.
#[test]
fn large_particle_and_gui_sprites_pack_at_full_size() {
    let root =
        std::env::temp_dir().join(format!("horizon-atlas-big-particle-{}", std::process::id()));
    let _ = fs::remove_dir_all(&root);
    let rays = root.join("assets/mypack/textures/particle/light_rays");
    fs::create_dir_all(&rays).unwrap();
    write_strip(
        &rays.join("02.png"),
        1024,
        1024,
        &[[250, 240, 200, 255]],
        None,
    );
    let gui = root.join("assets/minecraft/textures/gui");
    fs::create_dir_all(&gui).unwrap();
    write_strip(&gui.join("huge.png"), 2048, 64, &[[1, 2, 3, 255]], None);
    let atlas = HudAtlas::build(&ResourceSource::directory(root.clone())).unwrap();
    let rect = atlas.sprites["mypack:particle/light_rays/02"];
    assert_eq!(rect.texels((atlas.width, atlas.height)), (1024, 1024));
    assert_eq!(texel_at(&atlas, rect, 512, 512), [250, 240, 200, 255]);
    let rect = atlas.sprites["gui/huge"];
    assert_eq!((rect.w, rect.h), (2048, 64));
    assert_eq!(rect.texels((atlas.width, atlas.height)), (2048, 64));
    assert_eq!(texel_at(&atlas, rect, 2047, 63), [1, 2, 3, 255]);
    fs::remove_dir_all(&root).unwrap();
}
/// Core entity shaders find a texture's sampler by its place in the atlas, so a repeat
/// with a `clamp` of its own can't stand at the plain one's.
#[test]
fn a_repeat_shares_its_place_unless_it_is_sampled_another_way() {
    let temp = tempfile::tempdir().unwrap();
    let defaults = temp.path().join("defaults");
    let pack = temp.path().join("pack");
    let gui = pack.join("assets/minecraft/textures/gui");
    fs::create_dir_all(&gui).unwrap();
    for name in ["plain", "repeat", "clamped"] {
        let file = gui.join(format!("{name}.png"));
        write_strip(&file, 16, 16, &[[1, 2, 3, 255]], None);
    }
    let meta = r#"{"texture":{"clamp":true}}"#;
    fs::write(gui.join("clamped.png.mcmeta"), meta).unwrap();
    write_png(&defaults, "gui/panel", 16, 16);
    let atlas = HudAtlas::build_over(
        &ResourceSource::directory(pack),
        &ResourceSource::directory(defaults),
    )
    .unwrap();
    let place = |name: &str| {
        let rect = atlas.sprites[name];
        assert_eq!(texel_at(&atlas, rect, 15, 15), [1, 2, 3, 255], "{name}");
        [rect.u0, rect.v0]
    };
    assert_eq!(place("gui/plain"), place("gui/repeat"));
    assert_ne!(place("gui/plain"), place("gui/clamped"));
}
#[test]
fn unfit_gui_sprites_fall_back_without_losing_other_large_sprites() {
    let temp = tempfile::tempdir().unwrap();
    let defaults = temp.path().join("defaults");
    let pack = temp.path().join("pack");
    let gui = pack.join("assets/minecraft/textures/gui");
    fs::create_dir_all(&gui).unwrap();
    write_png(&defaults, "gui/panel", 16, 16);
    write_strip(
        &gui.join("panel.png"),
        MAX_ATLAS_SIZE,
        1,
        &[[9, 8, 7, 255]],
        None,
    );
    write_strip(
        &gui.join("blurred.png"),
        MAX_ATLAS_SIZE - 2,
        1,
        &[[9, 8, 7, 255]],
        None,
    );
    fs::write(
        gui.join("blurred.png.mcmeta"),
        r#"{"texture":{"blur":true}}"#,
    )
    .unwrap();
    write_strip(&gui.join("wide.png"), 2048, 64, &[[1, 2, 3, 255]], None);
    let atlases = pack.join("assets/minecraft/atlases");
    fs::create_dir_all(&atlases).unwrap();
    fs::write(
        atlases.join("items.json"),
        r#"{"sources":[{"type":"single","resource":"gui/panel","sprite":"item/panel_alias"}]}"#,
    )
    .unwrap();

    let atlas = HudAtlas::build_over(
        &ResourceSource::directory(pack),
        &ResourceSource::directory(defaults),
    )
    .unwrap();
    let panel = atlas.sprites["gui/panel"];
    assert_eq!(panel.texels((atlas.width, atlas.height)), (16, 16));
    assert_eq!(texel_at(&atlas, panel, 15, 15), [255; 4]);
    assert!(!atlas.sprites.contains_key("gui/blurred"));
    assert!(!atlas.sprites.contains_key("item/panel_alias"));
    let wide = atlas.sprites["gui/wide"];
    assert_eq!(wide.texels((atlas.width, atlas.height)), (2048, 64));
    assert_eq!(texel_at(&atlas, wide, 2047, 63), [1, 2, 3, 255]);
}

#[test]
fn gui_sprite_fit_accounts_for_shelves_glyphs_and_blur() {
    let width = MAX_ATLAS_SIZE - 1;
    let height = MAX_ATLAS_SIZE - GLYPH_ROWS - 1;
    assert!(gui_sprite_fits_atlas(width, height, false));
    assert!(!gui_sprite_fits_atlas(width + 1, 1, false));
    assert!(!gui_sprite_fits_atlas(1, height + 1, false));
    assert!(gui_sprite_fits_atlas(width - 2, height - 2, true));
    assert!(!gui_sprite_fits_atlas(width - 1, 1, true));
    assert!(!gui_sprite_fits_atlas(1, height - 1, true));
}

/// OptiFine random entity variants outside `textures/` pack under the names
/// `RandomTextures` gives them; one beside its texture packs once, under its own.
#[test]
fn random_entity_variants_pack_under_their_scan_names() {
    let root = std::env::temp_dir().join(format!("horizon-atlas-random-{}", std::process::id()));
    let _ = fs::remove_dir_all(&root);
    let random = root.join("assets/minecraft/optifine/random/entity/pig");
    fs::create_dir_all(&random).unwrap();
    write_strip(&random.join("pig2.png"), 64, 64, &[[0, 200, 0, 255]], None);
    let beside = root.join("assets/minecraft/textures/entity/cat");
    fs::create_dir_all(&beside).unwrap();
    fs::write(beside.join("cat.properties"), "textures.1=2").unwrap();
    write_strip(&beside.join("cat.png"), 64, 32, &[[1, 1, 1, 255]], None);
    write_strip(&beside.join("cat2.png"), 64, 32, &[[0, 0, 200, 255]], None);
    let atlas = HudAtlas::build(&horizon_assets::resource_source::ResourceSource::directory(
        root.to_path_buf(),
    ))
    .unwrap();
    let rect = atlas.sprites["minecraft:optifine/random/entity/pig/pig2"];
    assert_eq!(texel_at(&atlas, rect, 0, 0), [0, 200, 0, 255]);
    let rect = atlas.sprites["entity/cat/cat2"];
    assert_eq!(texel_at(&atlas, rect, 0, 0), [0, 0, 200, 255]);
    assert!(atlas.random_textures.get("entity/pig/pig").is_some());
    fs::remove_dir_all(&root).unwrap();
}
/// A custom entity model's texture beside its model, outside `textures/`, packs under the
/// name `atlas_name` gives it, so the model draws with it.
#[test]
fn cem_texture_beside_its_model_packs_under_its_atlas_name() {
    let root = std::env::temp_dir().join(format!("horizon-atlas-cem-{}", std::process::id()));
    let _ = fs::remove_dir_all(&root);
    let cem = root.join("assets/minecraft/optifine/cem");
    fs::create_dir_all(&cem).unwrap();
    write_strip(&cem.join("zombie2.png"), 64, 32, &[[0, 200, 0, 255]], None);
    let atlas = HudAtlas::build(&ResourceSource::directory(root.clone())).unwrap();
    let rect = atlas.sprites["minecraft:optifine/cem/zombie2"];
    assert_eq!(texel_at(&atlas, rect, 0, 0), [0, 200, 0, 255]);
    fs::remove_dir_all(&root).unwrap();
}
/// A CEM texture's emissive overlay and blink frames pack beside it under their names, and
/// the atlas registers the overlay and the blink, as it does a random variant's. A texture
/// in a CEM folder whose name ends in `_e` with no base beside it packs as a texture.
#[test]
fn cem_companions_pack_and_register() {
    let root = std::env::temp_dir().join(format!(
        "horizon-atlas-cem-companions-{}",
        std::process::id()
    ));
    let _ = fs::remove_dir_all(&root);
    let cem = root.join("assets/minecraft/optifine/cem");
    let emf = root.join("assets/minecraft/emf/cem");
    fs::create_dir_all(&cem).unwrap();
    fs::create_dir_all(&emf).unwrap();
    write_strip(&cem.join("zombie2.png"), 64, 32, &[[0, 200, 0, 255]], None);
    write_strip(
        &cem.join("zombie2_e.png"),
        64,
        32,
        &[[200, 0, 0, 255]],
        None,
    );
    write_strip(
        &cem.join("zombie2_blink.png"),
        64,
        32,
        &[[0, 0, 200, 255]],
        None,
    );
    write_strip(
        &cem.join("zombie2_blink2.png"),
        64,
        32,
        &[[0, 200, 200, 255]],
        None,
    );
    write_strip(
        &cem.join("zombie2_blink_e.png"),
        64,
        32,
        &[[9, 9, 9, 255]],
        None,
    );
    fs::write(
        cem.join("zombie2_blink.properties"),
        "blinkLength=4\nblinkFrequency=100",
    )
    .unwrap();
    write_strip(
        &emf.join("enderman.png"),
        64,
        32,
        &[[200, 0, 200, 255]],
        None,
    );
    write_strip(
        &emf.join("enderman_e.png"),
        64,
        32,
        &[[200, 200, 0, 255]],
        None,
    );
    write_strip(
        &cem.join("alone_e.png"),
        64,
        32,
        &[[0, 200, 200, 255]],
        None,
    );
    let atlas = HudAtlas::build(&ResourceSource::directory(root.clone())).unwrap();
    for (name, texel) in [
        ("minecraft:optifine/cem/zombie2", [0, 200, 0, 255]),
        ("minecraft:optifine/cem/zombie2_e", [200, 0, 0, 255]),
        ("minecraft:optifine/cem/zombie2_blink", [0, 0, 200, 255]),
        ("minecraft:optifine/cem/zombie2_blink2", [0, 200, 200, 255]),
        ("minecraft:optifine/cem/zombie2_blink_e", [9, 9, 9, 255]),
        ("minecraft:emf/cem/enderman", [200, 0, 200, 255]),
        ("minecraft:emf/cem/enderman_e", [200, 200, 0, 255]),
        ("minecraft:optifine/cem/alone_e", [0, 200, 200, 255]),
    ] {
        let rect = atlas.sprites[name];
        assert_eq!(texel_at(&atlas, rect, 0, 0), texel, "{name}");
    }
    assert_eq!(
        atlas.emissive.overlay("minecraft:optifine/cem/zombie2"),
        Some("minecraft:optifine/cem/zombie2_e")
    );
    assert_eq!(
        atlas
            .emissive
            .overlay("minecraft:optifine/cem/zombie2_blink"),
        Some("minecraft:optifine/cem/zombie2_blink_e")
    );
    assert_eq!(
        atlas.emissive.overlay("minecraft:emf/cem/enderman"),
        Some("minecraft:emf/cem/enderman_e")
    );
    assert_eq!(atlas.emissive.overlay("minecraft:optifine/cem/alone"), None);
    let blink = atlas.blinks.get("minecraft:optifine/cem/zombie2").unwrap();
    assert_eq!((blink.length, blink.frequency), (4, 100));
    assert_eq!(
        blink.frame(1, 0),
        Some("minecraft:optifine/cem/zombie2_blink")
    );
    assert!(atlas.blinks.get("minecraft:optifine/cem/alone").is_none());
    fs::remove_dir_all(&root).unwrap();
}
/// A random variant's emissive overlay packs beside the variant, under its name.
#[test]
fn variant_overlays_pack_under_their_names() {
    let root = std::env::temp_dir().join(format!("horizon-atlas-overlay-{}", std::process::id()));
    let _ = fs::remove_dir_all(&root);
    let random = root.join("assets/minecraft/optifine/random/entity/zombie");
    fs::create_dir_all(&random).unwrap();
    write_strip(
        &random.join("zombie3.png"),
        64,
        64,
        &[[0, 200, 0, 255]],
        None,
    );
    write_strip(
        &random.join("zombie3_e.png"),
        64,
        64,
        &[[200, 0, 0, 255]],
        None,
    );
    // A variant's blink frame, with its own overlay.
    write_strip(
        &random.join("zombie3_blink.png"),
        64,
        64,
        &[[0, 0, 200, 255]],
        None,
    );
    write_strip(
        &random.join("zombie3_blink_e.png"),
        64,
        64,
        &[[9, 9, 9, 255]],
        None,
    );
    let atlas = HudAtlas::build(&horizon_assets::resource_source::ResourceSource::directory(
        root.to_path_buf(),
    ))
    .unwrap();
    let rect = atlas.sprites["minecraft:optifine/random/entity/zombie/zombie3_blink_e"];
    assert_eq!(texel_at(&atlas, rect, 0, 0), [9, 9, 9, 255]);
    let rect = atlas.sprites["minecraft:optifine/random/entity/zombie/zombie3_e"];
    assert_eq!(texel_at(&atlas, rect, 0, 0), [200, 0, 0, 255]);
    assert_eq!(
        atlas
            .emissive
            .overlay("minecraft:optifine/random/entity/zombie/zombie3"),
        Some("minecraft:optifine/random/entity/zombie/zombie3_e")
    );
    fs::remove_dir_all(&root).unwrap();
}
/// Variants past the budget, in name order, stay out of the atlas.
#[test]
fn random_variants_stop_at_their_budget() {
    let dir = std::env::temp_dir().join(format!("horizon-atlas-budget-{}", std::process::id()));
    let _ = fs::remove_dir_all(&dir);
    fs::create_dir_all(&dir).unwrap();
    let source = ResourceSource::directory(dir.clone());
    let files: Vec<String> = ["a2.png", "a3.png", "a4.png"]
        .iter()
        .map(|n| (*n).to_owned())
        .collect();
    for f in &files {
        write_strip(&dir.join(f), 16, 16, &[[1, 2, 3, 255]], None);
    }
    let refs: Vec<&String> = files.iter().collect();
    // 256 texels each: 600 holds two.
    let kept = within_budget(&source, None, &HashMap::new(), &refs, 600);
    assert_eq!(kept, files[..2].iter().cloned().collect());
    assert_eq!(
        within_budget(&source, None, &HashMap::new(), &refs, 768).len(),
        3
    );
    // a2's overlay sorts before a3 by name, but every variant comes first.
    let overlay = "a2_e.png".to_owned();
    write_strip(&dir.join(&overlay), 16, 16, &[[1, 2, 3, 255]], None);
    let overlays: HashSet<String> = [overlay.clone()].into();
    let all = [&files[0], &overlay, &files[1]];
    let kept = budgeted(
        &source,
        None,
        &HashMap::new(),
        all.into_iter(),
        &overlays,
        &HashSet::new(),
        600,
    );
    assert_eq!(kept, [files[0].clone(), files[1].clone()].into());
    fs::remove_dir_all(&dir).unwrap();
}
/// An image the atlas refuses for its size, or one that would pass the budget, is left out
/// without using the budget up: the smaller ones after it still fit. A strip is charged its
/// first frame, as it is packed.
#[test]
fn refused_and_oversized_textures_leave_the_budget_to_the_rest() {
    let dir =
        std::env::temp_dir().join(format!("horizon-atlas-budget-skip-{}", std::process::id()));
    let _ = fs::remove_dir_all(&dir);
    fs::create_dir_all(&dir).unwrap();
    let source = ResourceSource::directory(dir.clone());
    let px = [[1, 2, 3, 255]];
    // Wider than the atlas takes: 2048x16 = 32768 texels, which no budget below holds.
    write_strip(&dir.join("a_wide.png"), 2048, 16, &px, None);
    // Fits the atlas, but alone passes a 600-texel budget.
    write_strip(&dir.join("b_big.png"), 32, 32, &px, None);
    write_strip(&dir.join("c_small.png"), 16, 16, &px, None);
    write_strip(&dir.join("c_small_e.png"), 16, 16, &px, None);
    let files: Vec<String> = ["a_wide.png", "b_big.png", "c_small.png", "c_small_e.png"]
        .iter()
        .map(|n| (*n).to_owned())
        .collect();
    let refs: Vec<&String> = files.iter().collect();
    assert_eq!(
        within_budget(&source, None, &HashMap::new(), &refs, 600),
        [files[2].clone(), files[3].clone()].into()
    );
    // With room for it, the big one is kept; the wide one never is.
    assert_eq!(
        within_budget(&source, None, &HashMap::new(), &refs, 1 << 20),
        files[1..].iter().cloned().collect()
    );
    // A 16x64 strip of four frames is packed as one 16x16 frame: 256 texels, not 1024.
    let strip = "d_strip.png".to_owned();
    write_strip(
        &dir.join(&strip),
        16,
        64,
        &[
            [1, 0, 0, 255],
            [2, 0, 0, 255],
            [3, 0, 0, 255],
            [4, 0, 0, 255],
        ],
        Some(r#"{"animation":{"frametime":2}}"#),
    );
    assert_eq!(
        within_budget(&source, None, &HashMap::new(), &[&strip], 300),
        [strip.clone()].into()
    );
    fs::remove_dir_all(&dir).unwrap();
}
/// A texture whose shadowed default fits the atlas passes the size gate at the
/// default's size, as `decode_one` admits it, but is charged at the size it is
/// packed at; without the default it is refused and charges nothing.
#[test]
fn a_shadowed_default_size_admits_a_texture_larger_than_the_atlas_gate() {
    let dir = std::env::temp_dir().join(format!(
        "horizon-atlas-budget-shadow-{}",
        std::process::id()
    ));
    let shadow_dir = std::env::temp_dir().join(format!(
        "horizon-atlas-shadow-default-{}",
        std::process::id()
    ));
    for d in [&dir, &shadow_dir] {
        let _ = fs::remove_dir_all(d);
        fs::create_dir_all(d).unwrap();
    }
    let source = ResourceSource::directory(dir.clone());
    let shadow = ResourceSource::directory(shadow_dir.clone());
    let px = [[1, 2, 3, 255]];
    // Taller than the atlas gate (512) at its packed size: 1024x1024.
    write_strip(&dir.join("big.png"), 1024, 1024, &px, None);
    write_strip(&dir.join("small.png"), 16, 16, &px, None);
    // The same-named default `decode_one` gates on: 64x64.
    let default = shadow_dir.join("assets/minecraft/textures/entity/big.png");
    fs::create_dir_all(default.parent().unwrap()).unwrap();
    write_strip(&default, 64, 64, &px, None);
    let named: HashMap<String, String> = [
        ("big.png".to_owned(), "entity/big".to_owned()),
        ("small.png".to_owned(), "entity/small".to_owned()),
    ]
    .into();
    let files: Vec<String> = ["big.png", "small.png"]
        .iter()
        .map(|n| (*n).to_owned())
        .collect();
    let refs: Vec<&String> = files.iter().collect();
    // Charged at its packed 1024x1024 (1,048,576 texels): a smaller budget leaves
    // it out without charging, so the small one still fits.
    assert_eq!(
        within_budget(&source, Some(&shadow), &named, &refs, 600),
        [files[1].clone()].into()
    );
    assert_eq!(
        within_budget(&source, Some(&shadow), &named, &refs, (1 << 20) + 600),
        files.iter().cloned().collect::<HashSet<String>>()
    );
    // With no shadowed default, the gate is the packed size and it is refused.
    assert_eq!(
        within_budget(&source, None, &named, &refs, (1 << 20) + 600),
        [files[1].clone()].into()
    );
    fs::remove_dir_all(&dir).unwrap();
    fs::remove_dir_all(&shadow_dir).unwrap();
}
/// A budget that holds one image keeps the random variant that already drew and drops the
/// custom entity model's texture, though its path sorts first.
#[test]
fn a_models_texture_leaves_the_budget_after_a_random_variant() {
    let dir = std::env::temp_dir().join(format!("horizon-atlas-cem-budget-{}", std::process::id()));
    let _ = fs::remove_dir_all(&dir);
    fs::create_dir_all(&dir).unwrap();
    let source = ResourceSource::directory(dir.clone());
    let cem = "assets/minecraft/optifine/cem/zombie2.png".to_owned();
    let variant = "assets/minecraft/optifine/random/entity/zombie/zombie2.png".to_owned();
    for path in [&cem, &variant] {
        let file = dir.join(path);
        fs::create_dir_all(file.parent().unwrap()).unwrap();
        write_strip(&file, 16, 16, &[[1, 2, 3, 255]], None);
    }
    // 256 texels each: 256 holds the variant alone.
    let models: HashSet<String> = [cem.clone()].into();
    let kept = budgeted(
        &source,
        None,
        &HashMap::new(),
        [&cem, &variant].into_iter(),
        &HashSet::new(),
        &models,
        256,
    );
    assert_eq!(kept, [variant].into());
    fs::remove_dir_all(&dir).unwrap();
}
/// A CEM texture's companions budget with the overlays, after every model texture: a
/// budget that holds the model's texture and a standalone `_e` texture holds neither
/// companion, and no companion pushes a model texture out.
#[test]
fn a_cem_glow_budgets_as_an_overlay_not_a_model_texture() {
    let dir = std::env::temp_dir().join(format!(
        "horizon-atlas-cem-companion-budget-{}",
        std::process::id()
    ));
    let _ = fs::remove_dir_all(&dir);
    fs::create_dir_all(&dir).unwrap();
    let source = ResourceSource::directory(dir.clone());
    let base = "assets/minecraft/optifine/cem/zombie2.png";
    let glow = "assets/minecraft/optifine/cem/zombie2_e.png";
    let blink = "assets/minecraft/optifine/cem/zombie2_blink.png";
    let alone = "assets/minecraft/optifine/cem/alone_e.png";
    for path in [base, glow, blink, alone] {
        let file = dir.join(path);
        fs::create_dir_all(file.parent().unwrap()).unwrap();
        write_strip(&file, 16, 16, &[[1, 2, 3, 255]], None);
    }
    let cem_files: Vec<(String, String)> = [base, glow, blink, alone]
        .iter()
        .map(|path| (path.to_string(), String::new()))
        .collect();
    // The companions the scans paired, as the atlas finds them beside the base.
    let companions: HashSet<String> = [glow.to_owned(), blink.to_owned()].into();
    let models = cem_base_textures(&cem_files, &companions);
    assert_eq!(
        models,
        [base.to_owned(), alone.to_owned()].into(),
        "a standalone `_e` texture with no base stays a model texture"
    );
    // 256 texels each: 512 holds both model textures and no companion.
    let named = cem_files.into_iter().collect::<HashMap<_, _>>();
    let kept = budgeted(
        &source,
        None,
        &named,
        named.keys(),
        &companions,
        &models,
        512,
    );
    assert_eq!(kept, [base.to_owned(), alone.to_owned()].into());
    fs::remove_dir_all(&dir).unwrap();
}
/// A texture the budget dropped takes its companions out of the kept set and off the
/// walked files, named and walked alike, and theirs with them.
#[test]
fn a_dropped_bases_companions_leave_with_it() {
    // A named CEM base the budget skipped, with its named companions somehow kept.
    let base = "assets/minecraft/optifine/cem/zombie2.png".to_owned();
    let glow = "assets/minecraft/optifine/cem/zombie2_e.png".to_owned();
    let blink = "assets/minecraft/optifine/cem/zombie2_blink.png".to_owned();
    let blink_glow = "assets/minecraft/optifine/cem/zombie2_blink_e.png".to_owned();
    let named: HashMap<String, String> = [base.clone(), glow.clone(), blink.clone()]
        .into_iter()
        .map(|p| (p.clone(), p))
        .collect();
    let companions: HashSet<String> = [glow.clone(), blink.clone()].into();
    let mut kept: HashSet<String> = [glow.clone(), blink.clone()].into();
    let orphans = orphaned_companions(&named, &companions, &kept, "_e");
    // The glow's own companions leave with it too, whichever of the base's
    // companions the walk reaches first.
    let glow_blink = "assets/minecraft/optifine/cem/zombie2_e_blink.png".to_owned();
    let glow_blink_glow = "assets/minecraft/optifine/cem/zombie2_e_blink_e.png".to_owned();
    for companion in [&glow, &blink, &blink_glow, &glow_blink, &glow_blink_glow] {
        assert!(orphans.contains(companion), "{companion}");
    }
    kept.retain(|p| !orphans.contains(p));
    assert!(kept.is_empty());
    // A named model texture whose name only looks like a dropped texture's companion
    // (`a_e_blink2.png` with no `a_e_blink.png`, so no blink paired it) keeps its place.
    let dropped_glow = "assets/minecraft/optifine/cem/a_e.png".to_owned();
    let lookalike = "assets/minecraft/optifine/cem/a_e_blink2.png".to_owned();
    let named: HashMap<String, String> = [dropped_glow.clone(), lookalike.clone()]
        .into_iter()
        .map(|p| (p.clone(), p))
        .collect();
    let companions: HashSet<String> = [dropped_glow.clone()].into();
    let kept: HashSet<String> = [lookalike.clone()].into();
    let orphans = orphaned_companions(&named, &companions, &kept, "_e");
    assert!(!orphans.contains(&lookalike));
    // A dropped variant beside its texture: its walked companions are orphans too.
    let walked_base = "assets/minecraft/textures/entity/pig/pig2.png".to_owned();
    let named: HashMap<String, String> = [(walked_base.clone(), String::new())].into();
    let kept: HashSet<String> = HashSet::new();
    let orphans = orphaned_companions(&named, &HashSet::new(), &kept, "_e");
    for companion in [
        "assets/minecraft/textures/entity/pig/pig2_e.png",
        "assets/minecraft/textures/entity/pig/pig2_blink.png",
        "assets/minecraft/textures/entity/pig/pig2_blink2.png",
        "assets/minecraft/textures/entity/pig/pig2_blink_e.png",
        "assets/minecraft/textures/entity/pig/pig2_blink2_e.png",
    ] {
        assert!(orphans.contains(companion), "{companion}");
    }
}
#[test]
fn content_mod_effect_icons_pack_under_their_namespace() {
    let root = std::env::temp_dir().join(format!("horizon-atlas-effect-{}", std::process::id()));
    let _ = fs::remove_dir_all(&root);
    let icons = root.join("assets/gems/textures/mob_effect");
    fs::create_dir_all(&icons).unwrap();
    write_strip(&icons.join("glow.png"), 18, 18, &[[0, 0, 200, 255]], None);
    fs::write(
        root.join(horizon_items::content_namespaces::MARKER),
        br#"["gems"]"#,
    )
    .unwrap();
    let atlas = HudAtlas::build(&horizon_assets::resource_source::ResourceSource::directory(
        root.to_path_buf(),
    ))
    .unwrap();
    let rect = atlas.sprites[horizon_client_core::potions::sprite("gems:glow").as_str()];
    assert_eq!(texel_at(&atlas, rect, 0, 0), [0, 0, 200, 255]);
    // The HUD and the inventory draw it from the effect's id, as vanilla's.
    let effect = crate::effects::EffectInstance::new("gems:glow", 600, 0);
    let icon = crate::hud_overlays::EffectIcon::from(&effect);
    let draws = crate::hud_overlays::effects(320, false, &[icon]);
    let mut batch = HudBatch::scratch([320, 240]);
    crate::hud_layout::paint(&mut batch, &atlas, &draws);
    assert!(batch.vertices.iter().any(|v| v.uv == [rect.u0, rect.v0]));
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
    crate::inventory_effects::paint(&mut batch, &atlas, &panels, [0, 0]);
    assert!(batch.vertices.iter().any(|v| v.uv == [rect.u0, rect.v0]));
    // An effect without an icon draws the missing sprite.
    let missing = atlas.sprites[MISSING_SPRITE];
    assert_eq!(texel_at(&atlas, missing, 0, 0), [0, 0, 0, 255]);
    assert_eq!(texel_at(&atlas, missing, 8, 0), [248, 0, 248, 255]);
    let effect = crate::effects::EffectInstance::new("gems:none", 600, 0);
    let draws = crate::hud_overlays::effects(320, false, &[(&effect).into()]);
    batch.vertices.clear();
    crate::hud_layout::paint(&mut batch, &atlas, &draws);
    assert!(
        batch
            .vertices
            .iter()
            .any(|v| v.uv == [missing.u0, missing.v0])
    );
    fs::remove_dir_all(&root).unwrap();
}
#[test]
fn animated_block_sprites_register_and_pack_their_first_mcmeta_frame() {
    let root = animated_root();
    let atlas = HudAtlas::build(&horizon_assets::resource_source::ResourceSource::directory(
        root.to_path_buf(),
    ))
    .unwrap();
    let (rect, animation) = atlas
        .sprite_animations
        .iter()
        .find(|(_, animation)| animation.frame_count() == 2)
        .expect("the animated block sprite");
    // The mcmeta's list starts on the strip's second (blue) frame.
    assert_eq!(animation.frame(0), 1);
    assert_eq!(rect.texels((atlas.width, atlas.height)), (16, 16));
    assert_eq!(texel_at(&atlas, *rect, 0, 0), [0, 0, 255, 255]);
    assert_eq!(texel_at(&atlas, *rect, 15, 15), [0, 0, 255, 255]);
}
#[test]
fn packed_pixels_come_back_the_same() {
    // Compression needs pixel bytes, not a resource reload's map/skin slots,
    // font rasterization and full-size atlas. Cover both literal bytes and
    // backreferences: transparent runs, solid rows, repeated patterned rows
    // and varied RGBA rows, with a buffer just beyond the 64 KiB window.
    let mut atlas = HudAtlas::fonts(&ResourceSource::default()).unwrap();
    atlas.width = 128;
    atlas.height = 160;
    atlas.pixels = (0..atlas.width * atlas.height)
        .flat_map(|i| {
            let x = (i % atlas.width) as u8;
            match i / atlas.width {
                0..32 => [0; 4],
                32..64 => [40, 80, 120, 255],
                64..96 => [x, x.wrapping_mul(3), 255 - x, 128],
                _ => [i as u8, (i / 128) as u8, 255 - i as u8, i as u8],
            }
        })
        .collect();
    let built = atlas.pixels.clone();
    atlas.pack_pixels();
    assert!(atlas.pixels.is_empty());
    assert!(atlas.packed.as_ref().unwrap().wait().len() < built.len());
    assert!(atlas.pixels() == built.as_slice());
    // Packing again keeps the same image.
    atlas.pack_pixels();
    assert!(atlas.pixels() == built.as_slice());
}
#[test]
fn a_strip_frames_size_comes_from_its_mcmeta() {
    let root = animated_root();
    let block = root.join("assets/minecraft/textures/block");
    // A row of two frames with the animation's own frame size.
    write_strip(
        &block.join("test_row.png"),
        32,
        16,
        &[[0, 255, 0, 255], [255, 255, 0, 255]],
        Some(r#"{"animation": {"width": 16, "height": 16}}"#),
    );
    let atlas = HudAtlas::build(&horizon_assets::resource_source::ResourceSource::directory(
        root.to_path_buf(),
    ))
    .unwrap();
    let rect = atlas.sprites["block/test_row"];
    // The first frame is the left 16x16, not the whole row.
    assert_eq!(rect.texels((atlas.width, atlas.height)), (16, 16));
    assert_eq!(texel_at(&atlas, rect, 0, 0), [0, 255, 0, 255]);
}
#[test]
fn a_pack_directory_outside_the_walked_folders_still_packs() {
    let root = std::env::temp_dir().join(format!("horizon-atlas-custom-{}", std::process::id()));
    let _ = fs::remove_dir_all(&root);
    let atlases = root.join("assets/minecraft/atlases");
    let custom = root.join("assets/minecraft/textures/custom");
    fs::create_dir_all(&atlases).unwrap();
    fs::create_dir_all(&custom).unwrap();
    fs::write(
        atlases.join("blocks.json"),
        r#"{"sources":[{"type":"directory","source":"custom","prefix":"custom/"}]}"#,
    )
    .unwrap();
    write_strip(
        &custom.join("test.png"),
        16,
        16,
        &[[40, 180, 80, 255]],
        None,
    );
    let atlas = HudAtlas::build(&horizon_assets::resource_source::ResourceSource::directory(
        root.to_path_buf(),
    ))
    .unwrap();
    let rect = atlas.sprites["custom/test"];
    assert_eq!(rect.texels((atlas.width, atlas.height)), (16, 16));
    assert_eq!(texel_at(&atlas, rect, 0, 0), [40, 180, 80, 255]);
    let _ = fs::remove_dir_all(&root);
}

/// A still item texture is the whole image, as `SpriteResourceLoader` loads one without an
/// animation section: a mod's 64x32 texture keeps the right half its model's UVs reach (a
/// cut to the top-left square left an item's parts drawing transparent texels).
#[test]
fn a_still_wide_item_texture_packs_whole() {
    let root = std::env::temp_dir().join(format!("horizon-atlas-wide-item-{}", std::process::id()));
    let atlases = root.join("assets/minecraft/atlases");
    let item = root.join("assets/gear/textures/item");
    fs::create_dir_all(&atlases).unwrap();
    fs::create_dir_all(&item).unwrap();
    fs::write(
        atlases.join("items.json"),
        r#"{"sources": [{"type": "directory", "source": "item", "prefix": "item/"}]}"#,
    )
    .unwrap();
    // Top rows green, bottom rows red, no mcmeta.
    write_strip(
        &item.join("wide.png"),
        64,
        32,
        &[[0, 255, 0, 255], [255, 0, 0, 255]],
        None,
    );
    let atlas = HudAtlas::build(&horizon_assets::resource_source::ResourceSource::directory(
        root.to_path_buf(),
    ))
    .unwrap();
    let _ = fs::remove_dir_all(&root);
    let rect = atlas.sprites["gear:item/wide"];
    assert_eq!(rect.texels((atlas.width, atlas.height)), (64, 32));
    assert_eq!(texel_at(&atlas, rect, 63, 0), [0, 255, 0, 255]);
    assert_eq!(texel_at(&atlas, rect, 63, 31), [255, 0, 0, 255]);
}

#[test]
fn another_namespaces_animated_item_texture_packs_its_first_frame_and_animates() {
    let root = std::env::temp_dir().join(format!("horizon-atlas-ns-anim-{}", std::process::id()));
    let atlases = root.join("assets/minecraft/atlases");
    let item = root.join("assets/lobby/textures/item/npc");
    fs::create_dir_all(&atlases).unwrap();
    fs::create_dir_all(&item).unwrap();
    fs::write(
        atlases.join("items.json"),
        r#"{"sources": [{"type": "directory", "source": "item", "prefix": "item/"}]}"#,
    )
    .unwrap();
    // A server pack's NPC skin: two 16x16 frames, green then red.
    write_strip(
        &item.join("skin.png"),
        16,
        32,
        &[[0, 255, 0, 255], [255, 0, 0, 255]],
        Some(r#"{"animation": {"frametime": 3}}"#),
    );
    let atlas = HudAtlas::build(&horizon_assets::resource_source::ResourceSource::directory(
        root.to_path_buf(),
    ))
    .unwrap();
    let rect = atlas.sprites["lobby:item/npc/skin"];
    // One frame, not the whole strip, which a model's UVs would span.
    assert_eq!(rect.texels((atlas.width, atlas.height)), (16, 16));
    assert_eq!(texel_at(&atlas, rect, 0, 15), [0, 255, 0, 255]);
    let (_, animation) = atlas
        .sprite_animations
        .iter()
        .find(|(r, _)| r.u0 == rect.u0 && r.v0 == rect.v0)
        .expect("the namespaced sprite animates");
    assert_eq!(animation.frame_count(), 2);
}
#[test]
fn an_animated_texture_outside_item_folders_packs_its_first_frame_and_animates() {
    let root = std::env::temp_dir().join(format!("horizon-atlas-dir-anim-{}", std::process::id()));
    let atlases = root.join("assets/minecraft/atlases");
    let custom = root.join("assets/minecraft/textures/custom");
    fs::create_dir_all(&atlases).unwrap();
    fs::create_dir_all(&custom).unwrap();
    fs::write(
        atlases.join("items.json"),
        r#"{"sources": [{"type": "directory", "source": "custom", "prefix": "custom/"}]}"#,
    )
    .unwrap();
    // A server pack's item under its own folder: two 16x16 frames, blue then yellow, and
    // a still 16x32 texture beside it.
    write_strip(
        &custom.join("gem.png"),
        16,
        32,
        &[[0, 0, 255, 255], [255, 255, 0, 255]],
        Some(r#"{"animation": {"frametime": 20}}"#),
    );
    write_strip(&custom.join("banner.png"), 16, 32, &[[9, 9, 9, 255]], None);
    let atlas = HudAtlas::build(&horizon_assets::resource_source::ResourceSource::directory(
        root.to_path_buf(),
    ))
    .unwrap();
    let _ = fs::remove_dir_all(&root);
    let rect = atlas.sprites["custom/gem"];
    // One frame, not the whole strip squeezed into a slot.
    assert_eq!(rect.texels((atlas.width, atlas.height)), (16, 16));
    assert_eq!(texel_at(&atlas, rect, 0, 15), [0, 0, 255, 255]);
    let (_, animation) = atlas
        .sprite_animations
        .iter()
        .find(|(r, _)| r.u0 == rect.u0 && r.v0 == rect.v0)
        .expect("the sprite animates");
    assert_eq!(animation.frame_count(), 2);
    // A still texture there stays whole, as vanilla stitches it.
    let banner = atlas.sprites["custom/banner"];
    assert_eq!(banner.texels((atlas.width, atlas.height)), (16, 32));
}
#[test]
fn an_inline_atlas_sprite_resolves_in_its_named_atlas() {
    let root = std::env::temp_dir().join(format!("horizon-atlas-inline-{}", std::process::id()));
    let gui = root.join("assets/minecraft/textures/gui/sprites/boss_bar");
    fs::create_dir_all(&gui).unwrap();
    write_strip(
        &gui.join("pink_background.png"),
        16,
        16,
        &[[1, 2, 3, 255]],
        None,
    );
    let atlas = HudAtlas::build(&ResourceSource::directory(root.clone())).unwrap();
    let _ = fs::remove_dir_all(&root);
    let packed = atlas.sprites["gui/sprites/boss_bar/pink_background"];
    let missing = atlas.sprites[MISSING_SPRITE];
    let found = atlas
        .inline_sprite("minecraft:gui", "minecraft:boss_bar/pink_background")
        .unwrap();
    assert_eq!((found.u0, found.v0), (packed.u0, packed.v0));
    let none = atlas
        .inline_sprite("minecraft:gui", "minecraft:boss_bar/nope")
        .unwrap();
    assert_eq!((none.u0, none.v0), (missing.u0, missing.v0));
}
#[test]
fn a_root_single_sprite_strip_taller_than_the_atlas_packs_one_frame() {
    let root = animated_root();
    let atlases = root.join("assets/minecraft/atlases");
    fs::create_dir_all(&atlases).unwrap();
    fs::write(
        atlases.join("items.json"),
        r#"{"sources":[{"type":"single","resource":"nexo:abc123"},
            {"type":"single","resource":"nexo:still"}]}"#,
    )
    .unwrap();
    // Plugin-generated names need no item/ prefix. Keep the production
    // strip's height, but use narrow frames to keep this fixture cheap.
    let textures = root.join("assets/nexo/textures");
    fs::create_dir_all(&textures).unwrap();
    write_strip(
        &textures.join("abc123.png"),
        16,
        32768,
        &[[255, 0, 0, 255], [0, 0, 255, 255]],
        Some(r#"{"animation":{"frames":[1024,0],"frametime":3}}"#),
    );
    write_strip(&textures.join("still.png"), 16, 32, &[[7, 8, 9, 255]], None);
    let atlas = HudAtlas::build(&horizon_assets::resource_source::ResourceSource::directory(
        root.clone(),
    ))
    .unwrap();
    let _ = fs::remove_dir_all(&root);
    let rect = atlas.sprites["nexo:abc123"];
    assert_eq!(rect.texels((atlas.width, atlas.height)), (16, 16));
    assert_eq!(texel_at(&atlas, rect, 0, 15), [0, 0, 255, 255]);
    let (_, animation) = atlas
        .sprite_animations
        .iter()
        .find(|(r, _)| r.u0 == rect.u0 && r.v0 == rect.v0)
        .expect("the root-level single sprite animates");
    assert_eq!(animation.frame(0), 1024);
    assert_eq!(animation.frame(3), 0);
    assert_eq!(animation.frame_count(), 2048);
    assert_eq!(
        atlas.sprites["nexo:still"].texels((atlas.width, atlas.height)),
        (16, 32)
    );
}
#[test]
fn an_animated_gui_sprite_packs_its_first_frame_and_animates() {
    let root = std::env::temp_dir().join(format!("horizon-atlas-gui-anim-{}", std::process::id()));
    let sprites = root.join("assets/minecraft/textures/gui/sprites/icon");
    fs::create_dir_all(&sprites).unwrap();
    // A GUI sprite like icon/music_notes: 4 frames stacked vertically (16x64),
    // with animation metadata, and a still 16x32 texture beside it.
    write_strip(
        &sprites.join("music_notes.png"),
        16,
        64,
        &[
            [10, 20, 30, 255],
            [40, 50, 60, 255],
            [70, 80, 90, 255],
            [100, 110, 120, 255],
        ],
        Some(r#"{"animation": {"frametime": 2}}"#),
    );
    write_strip(
        &sprites.join("static_badge.png"),
        16,
        32,
        &[[9, 9, 9, 255]],
        None,
    );
    let atlas = HudAtlas::build(&crate::resource_source::ResourceSource::directory(
        root.clone(),
    ))
    .unwrap();
    let _ = fs::remove_dir_all(&root);
    let rect = atlas.sprites["gui/sprites/icon/music_notes"];
    // One frame, not the whole 16x64 strip squeezed into a slot.
    assert_eq!(rect.texels((atlas.width, atlas.height)), (16, 16));
    assert_eq!(texel_at(&atlas, rect, 0, 15), [10, 20, 30, 255]);
    let (_, animation) = atlas
        .sprite_animations
        .iter()
        .find(|(r, _)| r.u0 == rect.u0 && r.v0 == rect.v0)
        .expect("the gui sprite animates");
    assert_eq!(animation.frame_count(), 4);
    // A still texture there stays whole.
    let static_badge = atlas.sprites["gui/sprites/icon/static_badge"];
    assert_eq!(static_badge.texels((atlas.width, atlas.height)), (16, 32));
}
#[test]
fn arbitrary_namespace_entity_textures_are_packed_without_content_marker() {
    let root = std::env::temp_dir().join(format!(
        "horizon-atlas-entity-namespace-{}",
        std::process::id()
    ));
    let file = root.join("assets/example/textures/entity/villager/profession/nested/engineer.png");
    fs::create_dir_all(file.parent().unwrap()).unwrap();
    write_strip(&file, 16, 16, &[[12, 34, 56, 255]], None);
    let atlas = HudAtlas::build(&ResourceSource::directory(root.clone())).unwrap();
    let rect = atlas.sprites["example:entity/villager/profession/nested/engineer"];
    assert_eq!(texel_at(&atlas, rect, 0, 0), [12, 34, 56, 255]);
    fs::remove_dir_all(root).unwrap();
}

/// A resource root with one plain item texture and these CIT files (relative path, contents).
fn cit_root(name: &str, files: &[(&str, &str)]) -> PathBuf {
    let root =
        std::env::temp_dir().join(format!("horizon-atlas-cit-{name}-{}", std::process::id()));
    let _ = fs::remove_dir_all(&root);
    let item = root.join("assets/minecraft/textures/item");
    fs::create_dir_all(&item).unwrap();
    write_strip(&item.join("stick.png"), 16, 16, &[[90, 60, 30, 255]], None);
    let cit = root.join("assets/minecraft/optifine/cit");
    fs::create_dir_all(&cit).unwrap();
    for (rel, text) in files {
        fs::write(cit.join(rel), text).unwrap();
    }
    root
}
#[test]
fn a_cit_item_rules_texture_is_packed_under_its_id() {
    let root = cit_root("plain", &[("a.properties", "items=stick\ntexture=a")]);
    let cit = root.join("assets/minecraft/optifine/cit");
    write_strip(&cit.join("a.png"), 2, 2, &[[10, 200, 30, 255]], None);
    let atlas = HudAtlas::build(&horizon_assets::resource_source::ResourceSource::directory(
        root.to_path_buf(),
    ))
    .unwrap();
    let _ = fs::remove_dir_all(&root);
    let rect = atlas.sprites["horizon_cit:minecraft/optifine/cit/a"];
    assert_eq!(rect.texels((atlas.width, atlas.height)), (2, 2));
    assert_eq!(texel_at(&atlas, rect, 1, 1), [10, 200, 30, 255]);
}
#[test]
fn a_cit_models_relative_texture_is_packed() {
    let root = cit_root(
        "model",
        &[
            ("a.properties", "items=stick\nmodel=sword"),
            (
                "sword.json",
                r#"{"parent":"item/generated","textures":{"layer0":"./blade"}}"#,
            ),
        ],
    );
    let cit = root.join("assets/minecraft/optifine/cit");
    write_strip(&cit.join("blade.png"), 2, 2, &[[40, 50, 60, 255]], None);
    let atlas = HudAtlas::build(&horizon_assets::resource_source::ResourceSource::directory(
        root.to_path_buf(),
    ))
    .unwrap();
    let _ = fs::remove_dir_all(&root);
    let rect = atlas.sprites["horizon_cit:minecraft/optifine/cit/blade"];
    assert_eq!(texel_at(&atlas, rect, 1, 1), [40, 50, 60, 255]);
}
#[test]
fn a_still_cit_texture_is_packed_whole() {
    // Not cut to a square as an unmarked strip would be: armour layers are 2:1.
    let root = cit_root("still", &[("a.properties", "items=stick\ntexture=a")]);
    let cit = root.join("assets/minecraft/optifine/cit");
    write_strip(&cit.join("a.png"), 4, 2, &[[7, 8, 9, 255]], None);
    let atlas = HudAtlas::build(&horizon_assets::resource_source::ResourceSource::directory(
        root.to_path_buf(),
    ))
    .unwrap();
    let _ = fs::remove_dir_all(&root);
    let rect = atlas.sprites["horizon_cit:minecraft/optifine/cit/a"];
    assert_eq!(rect.texels((atlas.width, atlas.height)), (4, 2));
}
#[test]
fn an_animated_cit_texture_packs_one_frame_and_animates() {
    let root = cit_root("anim", &[("a.properties", "items=stick\ntexture=a")]);
    let cit = root.join("assets/minecraft/optifine/cit");
    write_strip(
        &cit.join("a.png"),
        16,
        48,
        &[[255, 0, 0, 255], [0, 255, 0, 255], [0, 0, 255, 255]],
        Some(r#"{"animation": {"frametime": 2}}"#),
    );
    let atlas = HudAtlas::build(&horizon_assets::resource_source::ResourceSource::directory(
        root.to_path_buf(),
    ))
    .unwrap();
    let _ = fs::remove_dir_all(&root);
    let rect = atlas.sprites["horizon_cit:minecraft/optifine/cit/a"];
    assert_eq!(rect.texels((atlas.width, atlas.height)), (16, 16));
    assert_eq!(texel_at(&atlas, rect, 0, 0), [255, 0, 0, 255]);
    let animations: Vec<_> = atlas
        .sprite_animations
        .iter()
        .filter(|(r, _)| r.u0 == rect.u0 && r.v0 == rect.v0)
        .collect();
    assert_eq!(animations.len(), 1);
    assert_eq!(animations[0].1.frame_count(), 3);
}
#[test]
fn an_armor_rules_texture_is_packed_too() {
    let root = cit_root(
        "armor",
        &[(
            "a.properties",
            "type=armor\nitems=iron_chestplate\ntexture.iron_layer_1=a",
        )],
    );
    let cit = root.join("assets/minecraft/optifine/cit");
    write_strip(&cit.join("a.png"), 64, 32, &[[1, 2, 3, 255]], None);
    let rules = crate::cit::load_rules(&ResourceSource::directory(root.clone()));
    assert_eq!(rules.len(), 1);
    let atlas = HudAtlas::build(&horizon_assets::resource_source::ResourceSource::directory(
        root.to_path_buf(),
    ))
    .unwrap();
    let _ = fs::remove_dir_all(&root);
    // Worn armour draws from the same atlas, under the name the layer looks up.
    let rect = atlas.sprites["horizon_cit:minecraft/optifine/cit/a"];
    assert_eq!(rect.texels((atlas.width, atlas.height)), (64, 32));
    let layer = crate::cit_armor::layer_sprite(&rules[0], "minecraft:iron", false, false);
    assert!(atlas.sprites.contains_key(&layer.unwrap()));
}
#[test]
fn named_cit_textures_pack_once_and_bad_ones_are_skipped() {
    let root = cit_root(
        "mixed",
        &[
            // Vanilla's own texture: already packed, under its usual name.
            (
                "v.properties",
                "items=stick
texture=item/stick",
            ),
            (
                "sub.properties",
                "items=bow
texture.bow_pulling_0=b",
            ),
            (
                "broken.properties",
                "items=apple
texture=broken",
            ),
            (
                "wide.properties",
                "items=egg
texture=wide",
            ),
        ],
    );
    let cit = root.join("assets/minecraft/optifine/cit");
    write_strip(&cit.join("b.png"), 2, 2, &[[5, 6, 7, 255]], None);
    fs::write(cit.join("broken.png"), b"not a png").unwrap();
    // A valid still image past both the 1024-wide and 512-high limits;
    // one pixel beyond each boundary is enough to exercise refusal.
    write_strip(&cit.join("wide.png"), 1025, 513, &[[1, 1, 1, 255]], None);
    // Vanilla's stick is already packed when the CIT pass runs.
    let stick = ("item/stick".to_owned(), 16, 16, vec![0; 16 * 16 * 4]);
    let added = cit_sprites(&ResourceSource::directory(root.clone()), &[stick]);
    let names: Vec<_> = added.iter().map(|(image, _, _)| image.0.as_str()).collect();
    assert_eq!(names, ["horizon_cit:minecraft/optifine/cit/b"]);
    // And the atlas still builds around the broken and the too-wide texture.
    let atlas = HudAtlas::build(&horizon_assets::resource_source::ResourceSource::directory(
        root.to_path_buf(),
    ))
    .unwrap();
    let _ = fs::remove_dir_all(&root);
    assert!(
        atlas
            .sprites
            .contains_key("horizon_cit:minecraft/optifine/cit/b")
    );
    assert!(atlas.sprites.contains_key("item/stick"));
}
#[test]
fn one_oversized_texture_leaves_the_others_in() {
    // `a` sorts first and claims more than any atlas; `b` is small and must still pack.
    let root = cit_root(
        "oversized",
        &[
            ("a.properties", "items=stick\ntexture=a"),
            ("b.properties", "items=apple\ntexture=b"),
        ],
    );
    let cit = root.join("assets/minecraft/optifine/cit");
    // Only the header is read for `a`: a PNG signature and an IHDR of 20000x20000.
    let mut header = b"\x89PNG\r\n\x1a\n\0\0\0\x0dIHDR".to_vec();
    header.extend(20000u32.to_be_bytes());
    header.extend(20000u32.to_be_bytes());
    fs::write(cit.join("a.png"), header).unwrap();
    write_strip(&cit.join("b.png"), 2, 2, &[[4, 5, 6, 255]], None);
    let added = cit_sprites(&ResourceSource::directory(root.clone()), &[]);
    let _ = fs::remove_dir_all(&root);
    let names: Vec<_> = added.iter().map(|(i, _, _)| i.0.as_str()).collect();
    assert_eq!(names, ["horizon_cit:minecraft/optifine/cit/b"]);
}
#[test]
fn a_wide_grid_animation_packs_its_frame() {
    // 1104 wide is past the limit for a still texture, not for a row of 16x16 frames.
    let root = cit_root("grid", &[("a.properties", "items=stick\ntexture=a")]);
    let cit = root.join("assets/minecraft/optifine/cit");
    write_strip(&cit.join("a.png"), 1104, 16, &[[9, 9, 9, 255]], None);
    let mcmeta = r#"{"animation":{"width":16,"height":16}}"#;
    fs::write(cit.join("a.png.mcmeta"), mcmeta).unwrap();
    let added = cit_sprites(&ResourceSource::directory(root.clone()), &[]);
    let _ = fs::remove_dir_all(&root);
    let sizes: Vec<_> = added.iter().map(|(i, _, _)| (i.1, i.2)).collect();
    assert_eq!(sizes, [(16, 16)]);
}
#[test]
fn too_many_custom_item_textures_leave_them_out() {
    // A 1024 atlas holds the stick and the glyph rows, not an image 1100 wide.
    let image = |name: &str, side: u32| {
        let pixels = vec![0; (side * side * 4) as usize];
        (name.to_owned(), side, side, pixels)
    };
    let mut images = vec![image("item/stick", 16), image("horizon_cit:big", 1100)];
    let mut animated = vec!["horizon_cit:big".to_owned()];
    let extras = HashSet::from(["horizon_cit:big".to_owned()]);
    assert!(HudAtlas::layout(&images, &HashSet::new(), 1024).is_err());
    HudAtlas::layout_shrinking_largest(
        &mut images,
        &mut animated,
        &mut HashMap::new(),
        &extras,
        |_| HashSet::new(),
        &HashSet::new(),
        1024,
    )
    .unwrap();
    let names: Vec<_> = images.iter().map(|i| i.0.as_str()).collect();
    assert_eq!(names, ["item/stick"]);
    assert!(animated.is_empty());
    // Without extras to leave out, it fails as before.
    let mut alone = vec![image("item/big", 1100)];
    let none = HashSet::new();
    assert!(
        HudAtlas::layout_shrinking_largest(
            &mut alone,
            &mut animated,
            &mut HashMap::new(),
            &none,
            |_| HashSet::new(),
            &HashSet::new(),
            1024
        )
        .is_err()
    );
}
#[test]
fn a_root_without_cit_rules_packs_the_same_sprites() {
    let root = cit_root("none", &[("a.properties", "items=stick\ntexture=a")]);
    let cit = root.join("assets/minecraft/optifine/cit");
    write_strip(&cit.join("a.png"), 2, 2, &[[10, 200, 30, 255]], None);
    let with: HashSet<String> = HudAtlas::build(
        &horizon_assets::resource_source::ResourceSource::directory(root.to_path_buf()),
    )
    .unwrap()
    .sprites
    .into_keys()
    .collect();
    fs::remove_dir_all(root.join("assets/minecraft/optifine")).unwrap();
    let without: HashSet<String> = HudAtlas::build(
        &horizon_assets::resource_source::ResourceSource::directory(root.to_path_buf()),
    )
    .unwrap()
    .sprites
    .into_keys()
    .collect();
    let _ = fs::remove_dir_all(&root);
    assert!(without.is_subset(&with));
    let added: Vec<_> = with.difference(&without).collect();
    assert_eq!(added, ["horizon_cit:minecraft/optifine/cit/a"]);
    assert!(without.contains("item/stick"));
}
/// `count` images of `w x h`; layout reads only their sizes.
fn sized(count: usize, w: u32, h: u32) -> Vec<PackedImage> {
    (0..count)
        .map(|i| (format!("i{i}"), w, h, Vec::new()))
        .collect()
}
/// The controller art is packed twice the size it is drawn, so GUI scale 2 samples it
/// texel for texel. At scale 1 it is halved again, and nearest sampling drops a pack
/// art's thin strokes (a green A reads as an F), so the atlas keeps a copy already
/// filtered to that size.
#[test]
fn controller_art_gets_a_copy_filtered_for_gui_scale_one() {
    let temp = std::env::temp_dir().join(format!("horizon-scale-one-art-{}", std::process::id()));
    let (defaults, pack) = (temp.join("defaults"), temp.join("pack"));
    fs::create_dir_all(&defaults).unwrap();
    let art = pack.join("assets/horizon/textures/gui/controller/xb_a.png");
    fs::create_dir_all(art.parent().unwrap()).unwrap();
    let encoder = rgba_encoder(fs::File::create(&art).unwrap(), 32, 32);
    // Four 16x16 quarters in their own colours: each filtered texel keeps its quarter's.
    let quarters = [
        [255, 0, 0, 255],
        [0, 255, 0, 255],
        [0, 0, 255, 255],
        [255, 255, 0, 255],
    ];
    let pixels: Vec<u8> = (0..32 * 32)
        .flat_map(|i| quarters[((i / 32) / 16) * 2 + (i % 32) / 16])
        .collect();
    encoder
        .write_header()
        .unwrap()
        .write_image_data(&pixels)
        .unwrap();
    let atlas = HudAtlas::build_over(
        &horizon_assets::resource_source::ResourceSource::directory(pack.clone()),
        &horizon_assets::resource_source::ResourceSource::directory(defaults.clone()),
    )
    .unwrap();
    let _ = fs::remove_dir_all(&temp);
    let name = "horizon:gui/controller/xb_a";
    let size = (atlas.width, atlas.height);
    assert_eq!(atlas.sprites[name].texels(size), (32, 32));
    let small = atlas.at_scale_one[name];
    assert_eq!(small.texels(size), (16, 16));
    let (tw, th) = small.texels(size);
    let (x, y) = (
        (small.u0 * atlas.width as f32).round() as u32,
        (small.v0 * atlas.height as f32).round() as u32,
    );
    let texel = |tx: u32, ty: u32| {
        let i = (((y + ty) * atlas.width + x + tx) * 4) as usize;
        [
            atlas.pixels[i],
            atlas.pixels[i + 1],
            atlas.pixels[i + 2],
            atlas.pixels[i + 3],
        ]
    };
    assert_eq!(texel(0, 0), quarters[0]);
    assert_eq!(texel(tw - 1, 0), quarters[1]);
    assert_eq!(texel(0, th - 1), quarters[2]);
    assert_eq!(texel(tw - 1, th - 1), quarters[3]);
}
fn assert_inside(images: &[PackedImage], width: u32, placements: &[(u32, u32)], free: u32) {
    assert_eq!(placements.len(), images.len(), "one placement per image");
    for ((_, w, h, _), (x, y)) in images.iter().zip(placements) {
        assert!(
            x + w <= width && y + h < free,
            "{x},{y} {w}x{h} outside {width}x{free}"
        );
    }
}
pub(super) fn write_png(root: &Path, name: &str, w: u32, h: u32) {
    white_texture(
        &root.join(format!("assets/minecraft/textures/{name}.png")),
        w,
        h,
    );
}

fn white_texture(path: &Path, w: u32, h: u32) {
    fs::create_dir_all(path.parent().unwrap()).unwrap();
    let encoder = rgba_encoder(fs::File::create(path).unwrap(), w, h);
    let pixels = vec![255; (w * h * 4) as usize];
    encoder
        .write_header()
        .unwrap()
        .write_image_data(&pixels)
        .unwrap();
}
#[test]
fn a_pack_texture_keeps_the_default_textures_gui_size() {
    let temp = std::env::temp_dir().join(format!("horizon-gui-size-{}", std::process::id()));
    let (defaults, pack) = (temp.join("defaults"), temp.join("pack"));
    write_png(&defaults, "gui/container/inventory", 256, 256);
    write_png(&defaults, "gui/sprites/widget/button", 200, 20);
    write_png(&defaults, "block/stone", 16, 16);
    write_png(&defaults, "item/compass", 16, 512);
    // Faithful 64x's inventory (past the 512 rows a texture may have),
    // 32x's button and stone, an animated strip, and a texture of its own.
    write_png(&pack, "gui/container/inventory", 1024, 1024);
    write_png(&pack, "gui/sprites/widget/button", 400, 40);
    write_png(&pack, "block/stone", 32, 32);
    write_png(&pack, "item/compass", 32, 1024);
    write_png(&pack, "gui/sprites/pack_only", 30, 10);
    // The strip animates in each: a still texture is the whole image, its folder aside.
    for root in [&defaults, &pack] {
        let meta = root.join("assets/minecraft/textures/item/compass.png.mcmeta");
        fs::write(meta, r#"{"animation": {}}"#).unwrap();
    }
    let atlas = HudAtlas::build_over(
        &horizon_assets::resource_source::ResourceSource::directory(pack.to_path_buf()),
        &horizon_assets::resource_source::ResourceSource::directory(defaults.to_path_buf()),
    )
    .unwrap();
    let _ = fs::remove_dir_all(&temp);
    let size = (atlas.width, atlas.height);
    for (name, gui, texels) in [
        ("gui/container/inventory", (256, 256), (1024, 1024)),
        ("gui/sprites/widget/button", (200, 20), (400, 40)),
        ("block/stone", (16, 16), (32, 32)),
        ("item/compass", (16, 16), (32, 32)),
        ("gui/sprites/pack_only", (30, 10), (30, 10)),
    ] {
        let r = atlas.sprites[name];
        assert_eq!(((r.w, r.h), r.texels(size)), (gui, texels), "{name}");
    }
}
/// A texture the pack cannot decode keeps the default it shadows, rather
/// than leaving the sprite out of the atlas (#15523). The overlay is the one
/// production resolves: `packs::resources` lays a pack's file over the game's
/// own resources, a reload adds the generated sprites on top, and the atlas
/// is built over that overlay as its own defaults (`UiResources::load`,
/// `stage_pack`). The pack's broken file keeps a whole header at another
/// size: the default's own GUI size is kept, not the header's.
#[test]
fn an_undecodable_pack_texture_keeps_the_default_sprite() {
    let temp = std::env::temp_dir().join(format!("horizon-broken-skin-{}", std::process::id()));
    let (defaults, packs_dir) = (temp.join("defaults"), temp.join("packs"));
    let pack = packs_dir.join("broken-skin");
    write_png(&defaults, "entity/player/wide/steve", 64, 32);
    let steve = "assets/minecraft/textures/entity/player/wide/steve.png";
    let broken = pack.join(steve);
    fs::create_dir_all(broken.parent().unwrap()).unwrap();
    write_png(&pack, "entity/player/wide/steve", 128, 128);
    // A whole IHDR, no image: `png_size` reads it, the decoder refuses it.
    let bytes = fs::read(&broken).unwrap();
    fs::write(&broken, &bytes[..100]).unwrap();
    fs::write(
        pack.join("pack.mcmeta"),
        br#"{"pack":{"description":"d","pack_format":97}}"#,
    )
    .unwrap();
    let resolved = crate::packs::resources(
        ResourceSource::directory(defaults.clone()),
        &crate::packs::folder(&packs_dir, crate::packs::RESOURCE_FORMAT),
    )
    .unwrap();
    let overlay =
        horizon_assets::resource_source::ResourceRoot::new(temp.clone(), temp.clone(), resolved)
            .with_runtime_textures(
                [(
                    "assets/horizon/textures/generated.png".to_owned(),
                    crate::resource_source::Resource::bytes(vec![0]),
                )]
                .into(),
                Vec::new(),
            )
            .source()
            .clone();
    let atlas = HudAtlas::build_over(&overlay, &overlay).unwrap();
    let _ = fs::remove_dir_all(&temp);
    let size = (atlas.width, atlas.height);
    let r = atlas.sprites["entity/player/wide/steve"];
    assert_eq!(r.texels(size), (64, 32), "the default skin is used");
    assert_eq!(
        (r.w, r.h),
        (64, 32),
        "and it keeps the default's GUI size, not the broken header's"
    );
}

/// A bitmap font's `file` may be any texture, not only one under
/// `textures/font`; the atlas packs it so the font can read its glyphs
/// from there instead of copying them into the run-time region.
#[test]
fn a_bitmap_font_sheet_outside_font_is_packed() {
    let root = std::env::temp_dir().join(format!("horizon-font-pack-{}", std::process::id()));
    let _ = fs::remove_dir_all(&root);
    write_png(&root, "hud/sheet", 16, 8);
    let def = root.join("assets/minecraft/font/default.json");
    fs::create_dir_all(def.parent().unwrap()).unwrap();
    fs::write(
        &def,
        r#"{"providers":[{"type":"bitmap","file":"minecraft:hud/sheet.png","ascent":7,"chars":["ab"]}]}"#,
    )
    .unwrap();
    let atlas = HudAtlas::build(&ResourceSource::directory(root.clone())).unwrap();
    let _ = fs::remove_dir_all(&root);
    let rect = atlas
        .sprites
        .get("hud/sheet")
        .expect("the font sheet is packed");
    assert_eq!(rect.texels((atlas.width, atlas.height)), (16, 8));
}

/// A content mod's GUI textures join the atlas under its namespace;
/// its other textures and vanilla's names stay as they were.
#[test]
fn a_content_mods_gui_textures_are_sprites_under_its_namespace() {
    let root = std::env::temp_dir().join(format!("horizon-mod-gui-{}", std::process::id()));
    write_png(&root, "gui/container/furnace", 256, 256);
    white_texture(
        &root.join("assets/mymod/textures/gui/container/machine.png"),
        176,
        166,
    );
    white_texture(
        &root.join("assets/mymod/textures/block/machine.png"),
        16,
        16,
    );
    let atlas = HudAtlas::build(&horizon_assets::resource_source::ResourceSource::directory(
        root.to_path_buf(),
    ))
    .unwrap();
    let _ = fs::remove_dir_all(&root);
    assert_eq!(atlas.sprites["mymod:gui/container/machine"].w, 176);
    assert!(atlas.sprites.contains_key("gui/container/furnace"));
    assert!(!atlas.sprites.contains_key("mymod:block/machine"));
}

#[test]
fn a_packaged_wide_gui_texture_survives_an_atlas_rebuild() {
    use std::io::Write;

    let tmp = tempfile::tempdir().unwrap();
    let archive = tmp.path().join("example.hmod");
    let mut zip = zip::ZipWriter::new(fs::File::create(&archive).unwrap());
    let png = encoded_rgba(1230, 216, &[19, 71, 131, 255].repeat(1230 * 216));
    zip.start_file(
        "assets/example/textures/gui/title/panorama.png",
        zip::write::SimpleFileOptions::default(),
    )
    .unwrap();
    zip.write_all(&png).unwrap();
    zip.finish().unwrap();

    for _ in 0..2 {
        let pack = crate::packs::Pack::mod_layer(
            "example".into(),
            crate::packs::Source::Zip(archive.clone()),
        );
        let source = crate::packs::resources(ResourceSource::default(), &[pack]).unwrap();
        let atlas = HudAtlas::build(&source).unwrap();
        let rect = atlas.sprites["example:gui/title/panorama"];
        assert_eq!((rect.w, rect.h), (1230, 216));
        assert_eq!(texel_at(&atlas, rect, 1229, 215), [19, 71, 131, 255]);
        let mut batch = HudBatch::scratch([320, 240]);
        batch.sprite_scaled(
            &atlas,
            "example:gui/title/panorama",
            0.0,
            0.0,
            320.0,
            240.0,
            u32::MAX,
        );
        assert_eq!(batch.vertices.len(), 6);
    }
    let without_mod = HudAtlas::build(&ResourceSource::default()).unwrap();
    assert!(
        !without_mod
            .sprites
            .contains_key("example:gui/title/panorama")
    );
}
#[test]
fn the_default_textures_keep_a_4096_wide_atlas() {
    let images = sized(400, 64, 64);
    let (width, placements, free) =
        HudAtlas::layout(&images, &HashSet::new(), MAX_ATLAS_SIZE).unwrap();
    assert_eq!(width, 4096);
    assert_inside(&images, width, &placements, free);
}
#[test]
fn a_high_resolution_pack_widens_the_atlas_to_fit_the_gpu() {
    // 34 rows of three 1024x512 GUI textures: 17442 rows at 4096 wide,
    // past the 16384 GPUs allow (Faithful 64x needed 32768).
    let images = sized(100, 1024, 512);
    let (width, placements, free) =
        HudAtlas::layout(&images, &HashSet::new(), MAX_ATLAS_SIZE).unwrap();
    assert_eq!(width, 8192);
    assert!(free + GLYPH_ROWS <= MAX_ATLAS_SIZE);
    assert_inside(&images, width, &placements, free);
}
/// Every image's own pixels at its place after all of them are copied in, as `pack` does:
/// a repeat shares its place with an identical image, so nothing is overwritten with
/// other texels.
fn assert_each_image_reads_back(
    images: &[PackedImage],
    width: u32,
    placements: &[(u32, u32)],
    free: u32,
) {
    let height = free + GLYPH_ROWS;
    let mut canvas = vec![0u8; width as usize * height as usize * 4];
    for ((_, w, h, data), (px, py)) in images.iter().zip(placements) {
        if data.is_empty() {
            continue;
        }
        for row in 0..*h {
            let src = &data[(row * w * 4) as usize..((row + 1) * w * 4) as usize];
            let dst = (((py + row) * width + px) * 4) as usize;
            canvas[dst..dst + (w * 4) as usize].copy_from_slice(src);
        }
    }
    for ((name, w, h, data), (px, py)) in images.iter().zip(placements) {
        for row in 0..*h {
            let dst = (((py + row) * width + px) * 4) as usize;
            assert_eq!(
                &canvas[dst..dst + (w * 4) as usize],
                &data[(row * w * 4) as usize..((row + 1) * w * 4) as usize],
                "{name} row {row}"
            );
        }
    }
}
/// Pixels `fill` in a square of `side`.
fn flat(name: &str, side: u32, fill: u8) -> PackedImage {
    (
        name.to_owned(),
        side,
        side,
        vec![fill; (side * side * 4) as usize],
    )
}
#[test]
fn identical_images_share_one_place_but_pinned_and_empty_ones_do_not() {
    let images = vec![
        flat("a", 16, 7),
        flat("copy_of_a", 16, 7),
        flat("other", 16, 8),
        flat("same_size_other_pixels", 16, 9),
        flat("animated_copy_of_a", 16, 7),
        flat("bigger_but_same_fill", 32, 7),
        ("slot0".into(), 16, 16, Vec::new()),
        ("slot1".into(), 16, 16, Vec::new()),
    ];
    let pinned: HashSet<String> = ["animated_copy_of_a".to_owned()].into();
    let (width, placements, free) = HudAtlas::layout(&images, &pinned, MAX_ATLAS_SIZE).unwrap();
    assert_each_image_reads_back(
        &images
            .iter()
            .filter(|i| !i.3.is_empty())
            .cloned()
            .collect::<Vec<_>>(),
        width,
        &placements
            .iter()
            .zip(&images)
            .filter(|(_, i)| !i.3.is_empty())
            .map(|(p, _)| *p)
            .collect::<Vec<_>>(),
        free,
    );
    assert_eq!(
        placements[0], placements[1],
        "a repeat takes its first copy's place"
    );
    assert_ne!(placements[0], placements[2]);
    assert_ne!(placements[2], placements[3]);
    for pinned_or_distinct in [4, 5, 6, 7] {
        assert!(
            (0..pinned_or_distinct).all(|i| placements[i] != placements[pinned_or_distinct]),
            "image {pinned_or_distinct} keeps a place of its own"
        );
    }
    // Without the repeat the atlas is no larger than with it, and the places that are
    // distinct still keep their room apart.
    let distinct: Vec<PackedImage> = [0, 2, 3, 4, 5, 6, 7]
        .iter()
        .map(|&i| images[i].clone())
        .collect();
    let distinct_places: Vec<(u32, u32)> = [0, 2, 3, 4, 5, 6, 7]
        .iter()
        .map(|&i| placements[i])
        .collect();
    assert_apart(&distinct, width, &distinct_places, free);
    let (_, alone, alone_free) = HudAtlas::layout(&distinct, &pinned, MAX_ATLAS_SIZE).unwrap();
    assert_eq!(alone, distinct_places);
    assert_eq!(alone_free, free);
}
/// No two placed images touch (each keeps a texel of room right of and below it) and every
/// one is inside the atlas and above the glyph rows.
fn assert_apart(images: &[PackedImage], width: u32, placements: &[(u32, u32)], free: u32) {
    assert_inside(images, width, placements, free);
    let rects: Vec<(u32, u32, u32, u32)> = images
        .iter()
        .zip(placements)
        .map(|((_, w, h, _), (x, y))| (*x, *y, x + w + 1, y + h + 1))
        .collect();
    // A sweep over the rows would do; a grid of buckets keeps the test quick for thousands.
    let mut buckets: HashMap<(u32, u32), Vec<usize>> = HashMap::new();
    for (i, (x0, y0, x1, y1)) in rects.iter().enumerate() {
        for bx in x0 / 256..=(x1 - 1) / 256 {
            for by in y0 / 256..=(y1 - 1) / 256 {
                buckets.entry((bx, by)).or_default().push(i);
            }
        }
    }
    for members in buckets.values() {
        for (n, &a) in members.iter().enumerate() {
            for &b in &members[n + 1..] {
                let (p, q) = (rects[a], rects[b]);
                assert!(
                    p.2 <= q.0 || q.2 <= p.0 || p.3 <= q.1 || q.3 <= p.1,
                    "images {a} {p:?} and {b} {q:?} overlap"
                );
            }
        }
    }
}
#[test]
fn the_skyline_places_a_mixed_pack_without_overlap() {
    // A deterministic mix of sizes, tallest first as `pack` sorts them.
    let mut images: Vec<PackedImage> = (0..3000u32)
        .map(|i| {
            let (w, h) = [
                (16, 16),
                (32, 32),
                (64, 16),
                (16, 48),
                (128, 128),
                (17, 17),
                (5, 90),
            ][(i * 7 % 13 % 7) as usize];
            (format!("i{i}"), w, h, Vec::new())
        })
        .collect();
    images.push(("strip".into(), 64, 2400, Vec::new()));
    images.sort_by(|a, b| b.2.cmp(&a.2).then(b.1.cmp(&a.1)));
    for width in [4096, 8192] {
        let (placements, free) = HudAtlas::skyline(&images, width);
        assert_apart(&images, width, &placements, free);
    }
}
#[test]
fn the_skyline_fills_the_room_beside_a_tall_animation_strip() {
    // One 64x6400 strip (a hat's 100-frame clock) first, then 40000 item sprites: a shelf
    // as tall as the strip holds one row of them and the rest take shelves below it
    // (9000 rows); the skyline puts them beside the strip, inside its 6400 rows.
    let mut images = sized(1, 64, 6400);
    images.extend(sized(40000, 16, 16));
    let (_, shelved) = HudAtlas::shelves(&images, 4096, true);
    let (placements, free) = HudAtlas::skyline(&images, 4096);
    assert!(shelved > 9000, "the shelves' waste is the point: {shelved}");
    assert!(free <= 6401, "the skyline fits beside the strip: {free}");
    assert_apart(&images, 4096, &placements, free);
    // `layout` takes it: the atlas is as small as the skyline makes it.
    let (width, placements, free) =
        HudAtlas::layout(&images, &HashSet::new(), MAX_ATLAS_SIZE).unwrap();
    assert_eq!((width, free), (4096, 6401));
    assert_apart(&images, width, &placements, free);
}
#[test]
fn the_skyline_leaves_the_last_texel_of_each_row_and_column_free() {
    // Two images exactly the width apart cannot sit in one row: one texel of room each.
    let images = sized(2, 2048, 8);
    let (placements, _) = HudAtlas::skyline(&images, 4096);
    assert_eq!(placements, vec![(0, 0), (0, 9)]);
    let (placements, _) = HudAtlas::skyline(&images, 4100);
    assert_eq!(placements, vec![(0, 0), (2049, 0)]);
}
#[test]
fn mixed_sizes_fill_the_ends_of_the_shelves() {
    // 15 images 9000 wide leave 7383 of a 16384 shelf unused each; the
    // 4000-wide ones (same height) come after them, and on shelves of their
    // own (4 to a shelf) the atlas is 19 shelves tall: past 16384 rows.
    // Each in a gap, it is 15.
    let mut images = sized(15, 9000, 1000);
    images.extend(sized(15, 4000, 1000));
    let (width, placements, free) = HudAtlas::layout(&images, &HashSet::new(), 16384).unwrap();
    assert_eq!(width, 16384);
    assert!(free + GLYPH_ROWS <= 16384);
    assert_inside(&images, width, &placements, free);
}
#[test]
fn model_resolution_fallback_protects_font_sources_and_gui_aliases() {
    let root = animated_root();
    write_png(&root, "item/font_sheet", 32, 32);
    write_png(&root, "gui/panel", 32, 32);
    write_png(&root, "hash", 32, 32);
    let font = root.join("assets/minecraft/font/default.json");
    fs::create_dir_all(font.parent().unwrap()).unwrap();
    fs::write(
        font,
        r#"{"providers":[{"type":"bitmap","file":"minecraft:item/font_sheet.png","ascent":7,"chars":["a"]}]}"#,
    ).unwrap();
    let atlases = root.join("assets/minecraft/atlases");
    fs::create_dir_all(&atlases).unwrap();
    fs::write(
        atlases.join("items.json"),
        r#"{"sources":[
            {"type":"single","resource":"item/font_sheet","sprite":"font_alias"},
            {"type":"single","resource":"gui/panel","sprite":"gui_alias"},
            {"type":"single","resource":"hash"}
        ]}"#,
    )
    .unwrap();
    let images = vec![
        ("item/font_sheet".to_owned(), 32, 32, Vec::new()),
        ("item/blurred".to_owned(), 32, 32, Vec::new()),
        ("block/stone".to_owned(), 32, 32, Vec::new()),
    ];
    let models = reducible_model_sprites(
        &ResourceSource::directory(root.clone()),
        &images,
        &HashSet::from(["item/blurred".to_owned()]),
    );
    let _ = fs::remove_dir_all(root);
    assert_eq!(
        models,
        HashSet::from(["hash".to_owned(), "block/stone".to_owned()])
    );
}
#[test]
fn overflowing_model_textures_shrink_without_changing_gui_sizes_or_slots() {
    let mut images = vec![
        (
            "nexo:hash".into(),
            1024,
            1024,
            [10, 20, 30, 255].repeat(1024 * 1024),
        ),
        (
            "gui/panel".into(),
            32,
            32,
            [40, 50, 60, 255].repeat(32 * 32),
        ),
        ("horizon/map".into(), 128, 128, Vec::new()),
    ];
    let models = HashSet::from(["nexo:hash".to_owned(), "horizon/map".to_owned()]);
    let mut sizes = HashMap::new();
    assert!(HudAtlas::layout(&images, &HashSet::new(), 1024).is_err());
    let (width, placements, free) = HudAtlas::layout_shrinking_largest(
        &mut images,
        &mut Vec::new(),
        &mut sizes,
        &HashSet::new(),
        |_| models.clone(),
        &HashSet::new(),
        1024,
    )
    .unwrap();
    assert_inside(&images, width, &placements, free);
    assert!(free + GLYPH_ROWS <= 1024);
    let model = images.iter().find(|i| i.0 == "nexo:hash").unwrap();
    assert_eq!((model.1, model.2), (256, 256));
    assert_eq!(model.3, [10, 20, 30, 255].repeat(256 * 256));
    assert_eq!(sizes["nexo:hash"], (1024, 1024));
    let gui = images.iter().find(|i| i.0 == "gui/panel").unwrap();
    assert_eq!((gui.1, gui.2), (32, 32));
    assert_eq!(gui.3, [40, 50, 60, 255].repeat(32 * 32));
    let slot = images.iter().find(|i| i.0 == "horizon/map").unwrap();
    assert_eq!((slot.1, slot.2), (128, 128));
    assert!(slot.3.is_empty());
}
/// Past the models, a mod's other textures lose resolution, the largest
/// first and keeping their logical size and shape; vanilla's, the kept
/// ones (font sheets) and run-time slots don't.
#[test]
fn overflowing_mod_textures_are_capped_largest_first() {
    let mut images = vec![
        (
            "big:gui/book".into(),
            1024,
            512,
            [1, 2, 3, 255].repeat(1024 * 512),
        ),
        (
            "gui/panel".into(),
            512,
            256,
            [7, 8, 9, 255].repeat(512 * 256),
        ),
        (
            "big:font/glyphs".into(),
            256,
            256,
            [5, 5, 5, 255].repeat(256 * 256),
        ),
        (
            "big:entity/boss".into(),
            128,
            128,
            [4, 5, 6, 255].repeat(128 * 128),
        ),
        ("big:gui/slot".into(), 128, 128, Vec::new()),
    ];
    let keep = HashSet::from(["big:font/glyphs".to_owned()]);
    let mods = HashSet::from(["big".to_owned()]);
    let mut sizes = HashMap::new();
    assert!(HudAtlas::layout(&images, &HashSet::new(), 1024).is_err());
    let (width, placements, free) = HudAtlas::layout_capping_mod_textures(
        &mut images,
        &mut sizes,
        &keep,
        &mods,
        &HashSet::new(),
        1024,
    )
    .unwrap();
    assert_inside(&images, width, &placements, free);
    let find = |name: &str| images.iter().find(|i| i.0 == name).unwrap().clone();
    let book = find("big:gui/book");
    assert_eq!((book.1, book.2), (256, 128));
    assert_eq!(book.3, [1, 2, 3, 255].repeat(256 * 128));
    assert_eq!(sizes["big:gui/book"], (1024, 512));
    // Smaller than the cap that was enough: left as it was.
    let boss = find("big:entity/boss");
    assert_eq!((boss.1, boss.2), (128, 128));
    assert!(!sizes.contains_key("big:entity/boss"));
    for (name, w, h) in [
        ("gui/panel", 512, 256),
        ("big:font/glyphs", 256, 256),
        ("big:gui/slot", 128, 128),
    ] {
        let image = find(name);
        assert_eq!((image.1, image.2), (w, h), "{name}");
    }
}
/// The last cap tried is 16 texels, also when halving would pass below it;
/// a namespace no mod owns is never capped.
#[test]
fn mod_textures_are_capped_down_to_16_texels() {
    let mut images = vec![
        (
            "gui/wide".into(),
            1000,
            490,
            [1, 1, 1, 255].repeat(1000 * 490),
        ),
        ("m:gui/dot".into(), 31, 31, [2, 2, 2, 255].repeat(31 * 31)),
    ];
    assert!(HudAtlas::layout(&images, &HashSet::new(), 1024).is_err());
    let mut sizes = HashMap::new();
    // `m` is no mod's (a resource pack's own namespace): its texture stays whole.
    let none = HashSet::new();
    assert!(
        HudAtlas::layout_capping_mod_textures(
            &mut images,
            &mut sizes,
            &none,
            &none,
            &HashSet::new(),
            1024
        )
        .is_err()
    );
    assert!(sizes.is_empty());
    let mods = HashSet::from(["m".to_owned()]);
    HudAtlas::layout_capping_mod_textures(
        &mut images,
        &mut sizes,
        &none,
        &mods,
        &HashSet::new(),
        1024,
    )
    .unwrap();
    let dot = images.iter().find(|i| i.0 == "m:gui/dot").unwrap();
    assert_eq!((dot.1, dot.2), (16, 16));
    assert_eq!(sizes["m:gui/dot"], (31, 31));
}
#[test]
fn fitting_models_keep_their_pixels_and_existing_logical_sizes() {
    let mut images = vec![("item/gem".into(), 32, 32, [1, 2, 3, 255].repeat(32 * 32))];
    let original = images.clone();
    let mut sizes = HashMap::from([("item/gem".to_owned(), (16, 16))]);
    let models = HashSet::from(["item/gem".to_owned()]);
    HudAtlas::layout_shrinking_largest(
        &mut images,
        &mut Vec::new(),
        &mut sizes,
        &HashSet::new(),
        |_| models.clone(),
        &HashSet::new(),
        1024,
    )
    .unwrap();
    assert_eq!(images, original);
    assert_eq!(sizes["item/gem"], (16, 16));
    // Protected oversized images remain an error; no unbounded retry or
    // silent removal of GUI/font resources when shrinking cannot help.
    images.push(("font/sheet".into(), 1024, 1024, Vec::new()));
    assert!(
        HudAtlas::layout_shrinking_largest(
            &mut images,
            &mut Vec::new(),
            &mut sizes,
            &HashSet::new(),
            |_| models.clone(),
            &HashSet::new(),
            1024,
        )
        .is_err()
    );
    assert_eq!((images[0].1, images[0].2), (1024, 1024));
    assert_eq!(sizes["item/gem"], (16, 16));
}
#[test]
fn textures_that_cannot_fit_are_an_error_not_a_gpu_panic() {
    let error =
        HudAtlas::layout(&sized(300, 1024, 1024), &HashSet::new(), MAX_ATLAS_SIZE).unwrap_err();
    assert!(error.to_string().contains("do not fit a 16384x16384 atlas"));
    // One image wider than the largest atlas.
    assert!(HudAtlas::layout(&sized(1, 2048, 16), &HashSet::new(), 2048).is_err());
}

#[test]
fn a_wrapped_border_repeats_the_opposite_edges() {
    // 2x2 texels a b / c d, one byte each in red.
    let image = (
        "x".to_owned(),
        2,
        2,
        [1u8, 2, 3, 4]
            .iter()
            .flat_map(|&v| [v, 0, 0, 255])
            .collect(),
    );
    let (_, w, h, data) = wrap_border(&image);
    assert_eq!((w, h), (4, 4));
    let red: Vec<u8> = data.chunks(4).map(|t| t[0]).collect();
    #[rustfmt::skip]
    assert_eq!(red, [
        4, 3, 4, 3,
        2, 1, 2, 1,
        4, 3, 4, 3,
        2, 1, 2, 1,
    ]);
}
