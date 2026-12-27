use super::*;
fn temp_root(label: &str) -> PathBuf {
    let nonce = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .unwrap()
        .as_nanos();
    std::env::temp_dir().join(format!("horizon-{label}-{}-{nonce}", std::process::id()))
}
fn png(root: &Path, name: &str, rgba: [u8; 4]) {
    let path = root.join(format!("assets/minecraft/textures/{name}.png"));
    fs::create_dir_all(path.parent().unwrap()).unwrap();
    let mut image = png::Encoder::new(fs::File::create(path).unwrap(), 1, 1);
    image.set_color(png::ColorType::Rgba);
    image.set_depth(png::BitDepth::Eight);
    image
        .write_header()
        .unwrap()
        .write_image_data(&rgba)
        .unwrap();
}
#[test]
fn pictures_are_lazy_shared_and_released_then_reloaded_from_the_pack() {
    let root = temp_root("pictures");
    let pack = root.join("pack");
    let defaults = root.join("defaults");
    let name = "gui/presets/isles";
    let mut cache = Cache::new(
        &crate::resource_source::ResourceSource::directory(pack.clone()),
        &crate::resource_source::ResourceSource::directory(defaults.clone()),
    );
    // Nothing has been read: creating a picture after the cache works.
    png(&defaults, name, [1, 2, 3, 255]);
    let first = cache.get(name).unwrap();
    assert_eq!(first.pixels, [1, 2, 3, 255]);
    assert!(Arc::ptr_eq(&first, &cache.get(name).unwrap()));
    let weak = Arc::downgrade(&first);
    drop(first);
    assert!(
        weak.upgrade().is_none(),
        "the atlas cache must not retain decoded pixels"
    );
    png(&pack, name, [4, 5, 6, 255]);
    fs::write(
        pack.join(format!("assets/minecraft/textures/{name}.png.mcmeta")),
        r#"{"texture":{"blur":true,"clamp":true}}"#,
    )
    .unwrap();
    let replacement = cache.get(name).unwrap();
    assert_eq!(replacement.pixels, [4, 5, 6, 255]);
    assert_eq!(
        replacement.flags,
        TextureFlags {
            blur: true,
            clamp: true
        }
    );
    fs::remove_dir_all(&root).unwrap();
}

#[test]
#[ignore = "daily"]
fn realms_pictures_do_not_enlarge_the_startup_atlas() {
    let root = temp_root("realms-atlas");
    let control = HudAtlas::build(&crate::resource_source::ResourceSource::directory(
        root.clone(),
    ))
    .unwrap();
    // The Realms slots' panorama faces and Isles icon stay lazy as the others do, and so
    // do arbitrary preset icons.
    for name in [
        "gui/title/background/panorama_0",
        "gui/title/background/panorama_1",
        "gui/title/background/panorama_2",
        "gui/title/background/panorama_3",
        "gui/title/background/panorama_4",
        "gui/title/background/panorama_5",
        "gui/presets/custom",
        "gui/presets/isles",
    ] {
        let path = root.join(format!("assets/minecraft/textures/{name}.png"));
        fs::create_dir_all(path.parent().unwrap()).unwrap();
        let mut encoder = png::Encoder::new(fs::File::create(path).unwrap(), 1024, 1024);
        encoder.set_color(png::ColorType::Rgba);
        encoder.set_depth(png::BitDepth::Eight);
        encoder
            .write_header()
            .unwrap()
            .write_image_data(&vec![255; 1024 * 1024 * 4])
            .unwrap();
    }
    let atlas = HudAtlas::build(&crate::resource_source::ResourceSource::directory(
        root.clone(),
    ))
    .unwrap();
    assert_eq!(
        (atlas.width, atlas.height, atlas.pixels.len()),
        (control.width, control.height, control.pixels.len())
    );
    assert!(!atlas.sprites.contains_key("gui/presets/custom"));
    let image = atlas
        .pictures
        .lock()
        .unwrap()
        .get("gui/presets/custom")
        .unwrap();
    assert_eq!((image.width, image.height), (1024, 1024));
    eprintln!(
        "Realms startup atlas: {}x{}, {} bytes, unchanged with eight 1024x1024 pictures",
        atlas.width,
        atlas.height,
        atlas.pixels.len()
    );
    fs::remove_dir_all(&root).unwrap();
}

fn png_at(root: &Path, relative: &str, width: u32, height: u32, rgba: &[u8]) {
    let path = root.join(relative);
    fs::create_dir_all(path.parent().unwrap()).unwrap();
    let mut image = png::Encoder::new(fs::File::create(path).unwrap(), width, height);
    image.set_color(png::ColorType::Rgba);
    image.set_depth(png::BitDepth::Eight);
    image
        .write_header()
        .unwrap()
        .write_image_data(rgba)
        .unwrap();
}

#[test]
fn standalone_texture_draws_source_rect_exact_path_pose_and_clip() {
    let root = temp_root("standalone-draw");
    // Exact path under assets/<ns>/<path>, no automatic textures/ or .png rewriting.
    let pixels = vec![
        10, 20, 30, 255, 40, 50, 60, 255, 70, 80, 90, 255, 100, 110, 120, 255,
    ];
    png_at(&root, "assets/mymod/book/chapter.png", 2, 2, &pixels);
    let source = crate::resource_source::ResourceSource::directory(root.clone());
    let atlas = HudAtlas::build(&source).unwrap();
    let id = mod_api::Identifier::parse("mymod:book/chapter.png").unwrap();

    let mut batch = HudBatch::scratch([320, 240]);
    crate::hud_layout::paint_translated(
        &mut batch,
        &atlas,
        &[
            crate::hud_layout::GuiDraw::Fill {
                x0: 0,
                y0: 0,
                x1: 4,
                y1: 4,
                color: 0xFFFF_FFFF,
            },
            crate::hud_layout::GuiDraw::Push(vec![crate::hud_layout::PoseOp::Translate(
                10.0, 20.0,
            )]),
            crate::hud_layout::GuiDraw::Texture {
                id: id.clone(),
                x: 2,
                y: 3,
                w: 16,
                h: 8,
                uv: [4.0, 2.0],
                src: [8, -4],
                tex: [16, 8],
                color: 0x8011_2233,
            },
            crate::hud_layout::GuiDraw::Pop,
        ],
        [5.0, 6.0],
    );

    assert_eq!(batch.pictures.len(), 1);
    assert_eq!(batch.pictures[0].pixels, pixels);
    let pic_id = batch.pictures[0].id;
    // Ordered between the fill (0..6) and the standalone texture (6..12).
    assert!(
        batch
            .blends
            .iter()
            .any(|(range, blend)| *range == (6..12) && *blend == Blend::Picture(pic_id)),
        "expected Blend::Picture run at 6..12, got {:?}",
        batch.blends
    );
    let quad = &batch.vertices[6..12];
    // Pose: translation [5, 6] + Push [10, 20] + draw [2, 3] = [17, 29], size [16, 8].
    assert_eq!(quad[0].pos, [17.0, 29.0]);
    assert_eq!(quad[1].pos, [33.0, 29.0]);
    assert_eq!(quad[2].pos, [33.0, 37.0]);
    assert_eq!(quad[5].pos, [17.0, 37.0]);
    // Unclamped innerBlit UVs: u = 4/16..12/16, v = 2/8..-2/8 (flipped by negative src_h).
    assert_eq!(quad[0].uv, [0.25, 0.25]);
    assert_eq!(quad[1].uv, [0.75, 0.25]);
    assert_eq!(quad[2].uv, [0.75, -0.25]);
    assert_eq!(quad[5].uv, [0.25, -0.25]);
    assert_eq!(quad[0].color, crate::hud_layout::abgr(0x8011_2233));

    // Clipping a second draw of the same texture (which merges into the Blend::Picture run)
    // leaves the first draw untouched and clips only the second.
    let clip_start = batch.vertices.len();
    crate::hud_layout::paint_translated(
        &mut batch,
        &atlas,
        &[crate::hud_layout::GuiDraw::Texture {
            id,
            x: 0,
            y: 0,
            w: 20,
            h: 10,
            uv: [32.0, 0.0],
            src: [16, 16],
            tex: [16, 16],
            color: 0xFFFF_FFFF,
        }],
        [0.0, 0.0],
    );
    batch.clip_since(clip_start, 0.0, 0.0, 10.0, 10.0);
    // Clipped quad stays inside x <= 10.0, while its UVs start at u = 2.0 (unclamped repeat).
    let clipped = &batch.vertices[clip_start..];
    assert_eq!(clipped.len(), 6);
    assert!(clipped.iter().all(|v| v.pos[0] >= 0.0 && v.pos[0] <= 10.0));
    assert_eq!(clipped[0].uv[0], 2.0);
    assert_eq!(clipped[1].uv[0], 2.5);
    assert!(
        batch
            .blends
            .iter()
            .filter(|(_, b)| *b == Blend::Picture(pic_id))
            .map(|(r, _)| r.len())
            .sum::<usize>()
            == 12,
        "picture blend runs must cover both quads: {:?}",
        batch.blends
    );
    fs::remove_dir_all(&root).unwrap();
}

#[test]
fn standalone_texture_honours_winning_mcmeta_sampler_and_caches_until_reload() {
    let root = temp_root("standalone-mcmeta");
    let pack = root.join("pack");
    let defaults = root.join("defaults");
    let rel = "assets/mymod/panels/bg.png";

    // Image only in defaults, mcmeta in higher pack -> pack's mcmeta applies.
    png_at(&defaults, rel, 1, 1, &[1, 2, 3, 255]);
    fs::create_dir_all(pack.join("assets/mymod/panels")).unwrap();
    fs::write(
        pack.join(format!("{rel}.mcmeta")),
        r#"{"texture":{"blur":true,"clamp":true}}"#,
    )
    .unwrap();

    let mut cache = Cache::new(
        &crate::resource_source::ResourceSource::directory(pack.clone()),
        &crate::resource_source::ResourceSource::directory(defaults.clone()),
    );
    let first = cache.get_standalone("mymod", "panels/bg.png");
    assert_eq!(first.pixels, [1, 2, 3, 255]);
    assert_eq!(
        first.flags,
        TextureFlags {
            blur: true,
            clamp: true
        }
    );
    let desc = sampler_descriptor(first.flags);
    assert_eq!(desc.mag_filter, wgpu::FilterMode::Linear);
    assert_eq!(desc.min_filter, wgpu::FilterMode::Linear);
    assert_eq!(desc.address_mode_u, wgpu::AddressMode::ClampToEdge);
    assert_eq!(desc.address_mode_v, wgpu::AddressMode::ClampToEdge);

    // Modifying the file on disk does not replace the strongly cached entry in this generation.
    png_at(&pack, rel, 1, 1, &[9, 8, 7, 255]);
    fs::remove_file(pack.join(format!("{rel}.mcmeta"))).unwrap();
    fs::write(
        defaults.join(format!("{rel}.mcmeta")),
        r#"{"texture":{"blur":true,"clamp":true}}"#,
    )
    .unwrap();
    let still_cached = cache.get_standalone("mymod", "panels/bg.png");
    assert!(Arc::ptr_eq(&first, &still_cached));

    // A new Cache (resource reload) loads the pack's image and ignores defaults' lower mcmeta.
    let mut reloaded = Cache::new(
        &crate::resource_source::ResourceSource::directory(pack.clone()),
        &crate::resource_source::ResourceSource::directory(defaults.clone()),
    );
    let second = reloaded.get_standalone("mymod", "panels/bg.png");
    assert_ne!(first.id, second.id);
    assert_eq!(second.pixels, [9, 8, 7, 255]);
    assert_eq!(second.flags, TextureFlags::default());
    let default_desc = sampler_descriptor(second.flags);
    assert_eq!(default_desc.mag_filter, wgpu::FilterMode::Nearest);
    assert_eq!(default_desc.address_mode_u, wgpu::AddressMode::Repeat);

    fs::remove_dir_all(&root).unwrap();
}

#[test]
fn standalone_texture_missing_or_undecodable_draws_shared_missing_texture() {
    let root = temp_root("standalone-missing");
    let pack = root.join("pack");
    let defaults = root.join("defaults");

    // Corrupt PNG in pack shadows valid PNG in defaults -> missing texture.
    png_at(&defaults, "assets/mymod/corrupt.png", 1, 1, &[1, 2, 3, 255]);
    fs::create_dir_all(pack.join("assets/mymod")).unwrap();
    fs::write(pack.join("assets/mymod/corrupt.png"), b"not a png").unwrap();

    // Valid PNG with malformed mcmeta -> missing texture.
    png_at(&pack, "assets/mymod/bad_meta.png", 1, 1, &[4, 5, 6, 255]);
    fs::write(
        pack.join("assets/mymod/bad_meta.png.mcmeta"),
        r#"{"texture":{"blur":"not_a_bool"}}"#,
    )
    .unwrap();

    let mut cache = Cache::new(
        &crate::resource_source::ResourceSource::directory(pack.clone()),
        &crate::resource_source::ResourceSource::directory(defaults.clone()),
    );
    let absent = cache.get_standalone("mymod", "does/not/exist.png");
    let corrupt = cache.get_standalone("mymod", "corrupt.png");
    let bad_meta = cache.get_standalone("mymod", "bad_meta.png");
    let escape = cache.get_standalone("mymod", "../escape.png");

    assert_eq!((absent.width, absent.height), (16, 16));
    assert_eq!(absent.pixels, missing_image());
    assert_eq!(absent.flags, TextureFlags::default());
    // One shared missing texture per generation.
    assert!(Arc::ptr_eq(&absent, &corrupt));
    assert!(Arc::ptr_eq(&absent, &bad_meta));
    assert!(Arc::ptr_eq(&absent, &escape));

    fs::remove_dir_all(&root).unwrap();
}
