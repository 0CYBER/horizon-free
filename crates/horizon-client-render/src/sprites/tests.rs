use super::*;
use std::path::Path;

/// Past the arrays' layers, the namespaces with the most new textures give theirs up
/// first and share the missing texture, under their own names; vanilla's are never
/// given up.
#[test]
fn textures_past_the_layers_give_way_by_namespace() {
    let mut sprites = Sprites::default();
    let names = [
        "big:block/a",
        "big:block/b",
        "big:block/c",
        "small:block/x",
        "minecraft:block/stone",
    ];
    sprites.plan_within(names, 4);
    // Five new and four fit, one of them the missing texture's: two give way.
    let dropped: std::collections::BTreeSet<_> = sprites.dropped.iter().cloned().collect();
    assert_eq!(
        dropped,
        ["big:block/b".to_owned(), "big:block/c".to_owned()].into()
    );
    let missing = sprites.insert("big:block/c").unwrap();
    assert_eq!(sprites.insert("big:block/b").unwrap(), missing);
    assert_eq!(sprites.count(), 1);
    // Found by name too, as geometry that never inserts looks them up.
    assert_eq!(sprites.layers.get("big:block/b"), Some(&missing));
    assert_eq!(sprites.layers.get("big:block/a"), None);
    // A load that fits gives nothing up.
    let mut fits = Sprites::default();
    fits.plan_within(names, 5);
    assert!(fits.dropped.is_empty());
}
use std::fs::{self, File};
#[test]
fn archive_sprites_keep_deferred_reads_and_cache_on_their_reload_snapshot() -> Result<()> {
    use std::io::Write;
    let root = std::env::temp_dir().join(format!("horizon-archive-sprites-{}", std::process::id()));
    fs::create_dir_all(&root)?;
    let write = |path: &Path, red: u8| -> Result<()> {
        let mut bytes = Vec::new();
        {
            let mut encoder = png::Encoder::new(&mut bytes, 2, 4);
            encoder.set_color(png::ColorType::Rgba);
            encoder.set_depth(png::BitDepth::Eight);
            let pixels = [[red, 0, 0, 255].repeat(4), [0, red, 0, 255].repeat(4)].concat();
            encoder.write_header()?.write_image_data(&pixels)?;
        }
        let mut writer = zip::ZipWriter::new(File::create(path)?);
        for name in [
            "assets/demo/textures/block/flow.png",
            "assets/demo/textures/block/flow_n.png",
            "assets/demo/optifine/cit/flow.png",
            "assets/demo/optifine/ctm/flow.png",
        ] {
            writer.start_file(name, zip::write::SimpleFileOptions::default())?;
            writer.write_all(&bytes)?;
            writer.start_file(
                format!("{name}.mcmeta"),
                zip::write::SimpleFileOptions::default(),
            )?;
            writer.write_all(br#"{"animation":{"frametime":3,"frames":[1,0],"interpolate":true},"texture":{"alpha_cutoff_bias":0.25}}"#)?;
        }
        writer.finish()?;
        Ok(())
    };
    let jar = root.join("textures.jar");
    write(&jar, 10)?;
    let before = ResourceRoot::new(
        root.join("prepared"),
        root.join("cache"),
        ResourceSource::archive(&jar)?,
    );
    let mut sprites = Sprites::with_disk_cache(&before);
    sprites.prefetch(["demo:block/flow"]);
    let replacement = root.join("replacement.jar");
    write(&replacement, 20)?;
    fs::rename(&jar, root.join("old.jar"))?;
    fs::rename(replacement, &jar)?;
    // Insertion after replacement uses the retained source, both prefetched
    // textures and deferred reads outside textures/ (which bypass the cache).
    let layer = sprites.try_insert("demo:block/flow")?;
    assert_eq!(sprites.native[layer as usize].1[0][..4], [10, 0, 0, 255]);
    assert_eq!(sprites.animations[0].frame(0), 1);
    assert_eq!(sprites.mips[layer as usize].alpha_cutoff_bias, 0.25);
    for name in [
        "horizon_cit:demo/optifine/cit/flow",
        "assets/demo/optifine/ctm/flow.png",
    ] {
        let layer = if name.contains(':') {
            sprites.try_insert(name)?
        } else {
            sprites.insert_file(name)?
        };
        assert_eq!(sprites.native[layer as usize].1[0][..4], [10, 0, 0, 255]);
    }
    let (_, frames) = pbr_map(
        before.source(),
        "assets/demo/textures/block/flow.png",
        "_n",
        2,
        None,
    )
    .unwrap();
    assert_eq!(frames[0][..4], [10, 0, 0, 255]);
    let mut sheet = Sprites::new(before.source().clone());
    let tiles = sheet.insert_tiles("demo:block/flow", (1, 1), false)?;
    assert_eq!(sheet.native[tiles[0].unwrap() as usize].1.len(), 2);
    sprites.save_disk_cache();
    let mut cached = Sprites::with_disk_cache(&before);
    cached.prefetch(["demo:block/flow"]);
    assert!(
        cached.ready.is_empty(),
        "the retained snapshot hits the disk cache"
    );
    let layer = cached.try_insert("demo:block/flow")?;
    assert_eq!(cached.native[layer as usize].1[0][0], 10);
    let after = ResourceRoot::new(
        root.join("prepared"),
        root.join("cache"),
        ResourceSource::archive(&jar)?,
    );
    let mut reloaded = Sprites::with_disk_cache(&after);
    let layer = reloaded.try_insert("demo:block/flow")?;
    assert_eq!(reloaded.native[layer as usize].1[0][0], 20);
    assert!(!root.join("assets").exists());
    assert!(!root.join("prepared").exists());
    drop((sprites, sheet, cached, reloaded, before, after));
    fs::remove_dir_all(root)?;
    Ok(())
}
#[test]
fn native_frames_at_atlas_size_are_shared_without_resampling() {
    let pixels = vec![
        [10, 20, 30, 255].repeat((SPRITE_SIZE * SPRITE_SIZE) as usize),
        [40, 50, 60, 255].repeat((SPRITE_SIZE * SPRITE_SIZE) as usize),
    ];
    let native = Arc::new(pixels.clone());
    let smaller = Arc::new(vec![vec![12; 8 * 8 * 4], vec![34; 8 * 8 * 4]]);
    let metadata = r#"{"frametime":2}"#;
    let mut sprites = Sprites {
        native: vec![
            (SPRITE_SIZE, Arc::clone(&native), 1),
            (8, Arc::clone(&smaller), 0),
        ],
        animations: vec![
            test_frames(0, pixels.clone(), metadata),
            test_frames(1, smaller.as_ref().clone(), metadata),
        ],
        ..Default::default()
    };
    sprites.finish();
    // Both animations share their layers' decoded frames; a smaller one shows them
    // resampled to the layers' size.
    assert!(Arc::ptr_eq(
        sprites.animations[0].frames.raw_arc().unwrap(),
        &native
    ));
    assert!(Arc::ptr_eq(
        sprites.animations[1].frames.raw_arc().unwrap(),
        &smaller
    ));
    assert_eq!(sprites.animations[0].pixels(1), pixels[1].as_slice());
    let resized = resample(&smaller[0], 8, SPRITE_SIZE);
    assert_eq!(sprites.animations[1].frame_at(0, SPRITE_SIZE), resized);
    assert_eq!(&sprites.pixels[..pixels[1].len()], pixels[1].as_slice());
}
#[test]
fn the_texture_budget_picks_the_largest_side_that_fits() {
    // 1300 layers: vanilla's count, about.
    assert_eq!(side_within(512, 1300, DEFAULT_TEXTURE_BUDGET), 128);
    assert_eq!(side_within(512, 1300, 1536 << 20), 512);
    assert_eq!(side_within(64, 1300, 1536 << 20), 64);
    // Never under vanilla's size, whatever the budget.
    assert_eq!(side_within(512, 1300, 1), SPRITE_SIZE);
}
#[test]
fn mipmap_aware_and_ram_scaled_texture_budget() {
    assert_eq!(default_texture_budget_for_ram(Some(4 << 30)), 64 << 20);
    assert_eq!(default_texture_budget_for_ram(Some(8 << 30)), 128 << 20);
    assert_eq!(
        default_texture_budget_for_ram(Some(16 << 30)),
        DEFAULT_TEXTURE_BUDGET
    );
    // 1300 layers of 512 px mip0 = ~1.36 GB; with mipmap chain (~1.82 GB) it exceeds 1.5 GiB so drops to 256.
    assert_eq!(side_within(512, 1300, 1536 << 20), 512);
    assert_eq!(side_within_mipped(512, 1300, 1536 << 20), 256);
}
#[test]
fn labpbr_maps_follow_the_texture_budget() {
    // 1300 layers of 1024 px maps: 64 px at the default budget, 256 px at 1536 MiB.
    assert_eq!(
        side_within(1024, 1300, map_bytes(DEFAULT_TEXTURE_BUDGET)),
        64
    );
    assert_eq!(side_within(1024, 1300, map_bytes(1536 << 20)), 256);
}
#[test]
fn a_separate_pbr_budget_overrides_the_maps_without_touching_the_textures() {
    // Unset, the maps keep their quarter of the textures' budget.
    assert_eq!(
        map_budget(DEFAULT_TEXTURE_BUDGET, 0),
        map_bytes(DEFAULT_TEXTURE_BUDGET)
    );
    // Set, they ignore it: 1300 layers in 4 MiB pack at 16 px, in 384 MiB at 256 px.
    assert_eq!(side_within(1024, 1300, map_budget(1536 << 20, 4 << 20)), 16);
    assert_eq!(
        side_within(1024, 1300, map_budget(DEFAULT_TEXTURE_BUDGET, 384 << 20)),
        256
    );
}
#[test]
fn a_labpbr_map_selects_whole_texels_and_missing_layers_get_defaults() {
    // Selecting a texel preserves encoded channels, including categorical values.
    let frame = [
        [200, 100, 0, 255],
        [0, 0, 0, 0],
        [200, 100, 0, 255],
        [0, 0, 0, 0],
    ]
    .concat();
    assert_eq!(shrink_map(frame, 2, 1), (1, vec![200, 100, 0, 255]));
    let mut sprites = Sprites {
        native: vec![
            (SPRITE_SIZE, Arc::new(vec![vec![0; 16 * 16 * 4]]), 0),
            (SPRITE_SIZE, Arc::new(vec![vec![0; 16 * 16 * 4]]), 0),
        ],
        pbr: BTreeMap::from([(
            0,
            [
                Some((16, Arc::new(vec![[9, 8, 7, 6].repeat(16 * 16)]))),
                None,
            ],
        )]),
        ..Default::default()
    };
    sprites.finish();
    assert_eq!(sprites.pbr_size, 16);
    assert_eq!(sprites.normals[..4], [9, 8, 7, 6]);
    assert_eq!(sprites.normals[16 * 16 * 4..][..4], FLAT_NORMAL);
    assert_eq!(sprites.specular[..4], NO_SPECULAR);
    assert_eq!(sprites.specular.len(), 2 * 16 * 16 * 4);
}
/// Companion maps are kept like colour frames: a 16 px map's frames stay at 16 px beside a
/// 128 px map, and only the initial frame is made at the shared size. A sheet of 16448
/// such frames would be 16448 x 128^2 x 4 = 1,028 MiB per map resampled up front, against
/// 16448 x 16^2 x 4 = 16 MiB as stored; the material animator resamples the one frame it
/// shows (`gfx::material_animate`).
#[test]
fn companion_frames_keep_their_stored_size() {
    assert_eq!(16_448u64 * 128 * 128 * 4, 1_028 << 20);
    assert_eq!(16_448u64 * 16 * 16 * 4, 16_842_752);
    let maps: Vec<Vec<u8>> = (0..4u8).map(|i| [i, 1, 2, 255].repeat(16 * 16)).collect();
    let mut sprites = Sprites {
        native: vec![
            (16, Arc::new(vec![vec![0; 16 * 16 * 4]; 4]), 2),
            (128, Arc::new(vec![vec![0; 128 * 128 * 4]]), 0),
        ],
        pbr: BTreeMap::from([
            (0, [None, Some((16, Arc::new(maps.clone())))]),
            (
                1,
                [
                    None,
                    Some((128, Arc::new(vec![[7, 7, 7, 255].repeat(128 * 128)]))),
                ],
            ),
        ]),
        animations: vec![test_frames(
            0,
            vec![vec![0; 16 * 16 * 4]; 4],
            r#"{"frametime":1}"#,
        )],
        ..Default::default()
    };
    sprites.finish();
    assert_eq!(sprites.pbr_size, 128);
    assert_eq!(
        sprites.animations[0].material_frames(1),
        Some(maps.as_slice())
    );
    assert_eq!(sprites.animations[0].material_frames(0), None);
    assert_eq!(
        sprites.specular[..128 * 128 * 4],
        resample(&maps[2], 16, 128)
    );
}
#[test]
fn an_explicit_pbr_budget_keeps_maps_sharper_than_the_colours() {
    // `pbr_side` takes the budgets as arguments, so this never sets the process-wide
    // `PBR_BUDGET` that the other `finish()` tests read in parallel.
    let side = |pbr_mib: u64| pbr_side(64, 16, 1, DEFAULT_TEXTURE_BUDGET, pbr_mib << 20);
    assert_eq!(side(0), 16);
    assert_eq!(side(64), 64);
    let mut sprites = Sprites {
        native: vec![(16, Arc::new(vec![vec![0; 16 * 16 * 4]]), 0)],
        pbr: BTreeMap::from([(
            0,
            [
                Some((64, Arc::new(vec![[9, 8, 7, 6].repeat(64 * 64)]))),
                None,
            ],
        )]),
        ..Default::default()
    };
    sprites.finish();
    assert_eq!(
        sprites.pbr_size, 16,
        "without pbrBudgetMiB the maps follow the colours"
    );
}
#[test]
fn companion_grid_and_static_map_follow_colour_frame_selection() {
    let root = std::env::temp_dir().join(format!("horizon-companion-grid-{}", std::process::id()));
    fs::create_dir_all(&root).unwrap();
    let write = |name: &str, width, height, pixels: &[u8]| {
        let mut encoder = png::Encoder::new(File::create(root.join(name)).unwrap(), width, height);
        encoder.set_color(png::ColorType::Rgba);
        encoder.set_depth(png::BitDepth::Eight);
        encoder
            .write_header()
            .unwrap()
            .write_image_data(pixels)
            .unwrap();
    };
    write("grid.png", 4, 4, &[200, 200, 200, 255].repeat(16));
    let maps: Vec<u8> = (0..16)
        .flat_map(|i| {
            let cell = (i / 8) * 2 + (i % 4) / 2;
            [10 + cell as u8, 230, 65, 255]
        })
        .collect();
    write("grid_s.png", 4, 4, &maps);
    write("grid_n.png", 2, 2, &[128, 128, 255, 255].repeat(4));
    let metadata = r#"{"width":2,"height":2,"frametime":2,"interpolate":true,"frames":[3,1,2,0]}"#;
    let animation = AnimationMetadata::from_json(metadata).unwrap();
    let (side, frames) = pbr_map(
        &ResourceSource::directory(root.clone()),
        "grid.png",
        "_s",
        4,
        Some(&animation),
    )
    .unwrap();
    assert_eq!(side, 2);
    assert_eq!(
        frames.iter().map(|f| f[0]).collect::<Vec<_>>(),
        [10, 11, 12, 13]
    );
    let (_, normals) = pbr_map(
        &ResourceSource::directory(root.clone()),
        "grid.png",
        "_n",
        4,
        Some(&animation),
    )
    .unwrap();
    assert_eq!(normals.len(), 1);
    let mut sprite = test_frames(0, vec![vec![0; 16]; 4], metadata);
    sprite.materials = [Some(Arc::new(normals)), Some(Arc::new(frames))];
    for (tick, expected) in [(0, 13), (1, 13), (2, 11), (4, 12), (6, 10)] {
        assert_eq!(sprite.material_pixels(1, tick).unwrap()[0], expected);
        assert_eq!(&sprite.material_pixels(0, tick).unwrap()[..4], &FLAT_NORMAL);
    }
    fs::remove_dir_all(root).unwrap();
}
#[test]
fn textures_without_labpbr_maps_keep_none() {
    let mut sprites = Sprites {
        native: vec![(SPRITE_SIZE, Arc::new(vec![vec![0; 16 * 16 * 4]]), 0)],
        ..Default::default()
    };
    sprites.finish();
    assert!(sprites.normals.is_empty() && sprites.specular.is_empty());
}
#[test]
fn mipmap_option_keeps_real_16px_reductions() {
    for levels in 0..=4 {
        assert_eq!(sprite_mipmap_limit(levels, 32, 16, 6), levels + 1);
        assert_eq!(sprite_mipmap_limit(levels, 16, 16, 5), levels);
    }
}
#[test]
fn files_outside_textures_load_by_path() {
    let root = std::env::temp_dir().join(format!("horizon-sprite-file-{}", std::process::id()));
    let tile = "assets/minecraft/optifine/ctm/glass/0.png";
    fs::create_dir_all(root.join(tile).parent().unwrap()).unwrap();
    let mut encoder = png::Encoder::new(File::create(root.join(tile)).unwrap(), 16, 16);
    encoder.set_color(png::ColorType::Rgba);
    encoder.set_depth(png::BitDepth::Eight);
    let pixels: Vec<u8> = (0..256).flat_map(|i| [i as u8, 0, 0, 128]).collect();
    encoder
        .write_header()
        .unwrap()
        .write_image_data(&pixels)
        .unwrap();
    let mut sprites = Sprites::new(ResourceSource::directory(root.clone()));
    let layer = sprites.insert_file(tile).unwrap();
    assert_eq!(sprites.insert_file(tile).unwrap(), layer);
    assert!(sprites.translucent[layer as usize]);
    // A missing tile is an error, not the missing texture.
    assert!(
        sprites
            .insert_file("assets/minecraft/optifine/ctm/glass/1.png")
            .is_err()
    );
    assert_eq!(sprites.count(), 1);
    fs::remove_dir_all(&root).unwrap();
}
#[test]
fn tile_sheets_cut_into_a_layer_per_tile() {
    let root = std::env::temp_dir().join(format!("horizon-sprite-tiles-{}", std::process::id()));
    let file = root.join("assets/minecraft/textures/block/sheet.png");
    fs::create_dir_all(file.parent().unwrap()).unwrap();
    // 3 columns of 2 x 2 tiles over 4 rows of pixels: the pixel at (x, y) has red x, green
    // y; the middle column is transparent, and the top-right tile half see-through.
    let (w, h) = (6u32, 4u32);
    let pixels: Vec<u8> = (0..w * h)
        .flat_map(|i| {
            let (x, y) = (i % w, i / w);
            let alpha = match x / 2 {
                1 => 0,
                2 if y < 2 => 128,
                _ => 255,
            };
            [x as u8, y as u8, 0, alpha]
        })
        .collect();
    let mut encoder = png::Encoder::new(File::create(&file).unwrap(), w, h);
    encoder.set_color(png::ColorType::Rgba);
    encoder.set_depth(png::BitDepth::Eight);
    encoder
        .write_header()
        .unwrap()
        .write_image_data(&pixels)
        .unwrap();
    // Red and green of each pixel in a layer's frame.
    let texels = |sprites: &Sprites, layer: u32, frame: usize| -> Vec<(u8, u8)> {
        sprites.native[layer as usize].1[frame]
            .chunks(4)
            .map(|p| (p[0], p[1]))
            .collect()
    };
    let mut sprites = Sprites::new(ResourceSource::directory(root.clone()));
    let name = "minecraft:block/sheet";
    let own = sprites.insert(name).unwrap();
    // Still, as a 3 x 2 grid: the empty middle column draws nothing.
    let tiles = sprites.insert_tiles(name, (3, 2), false).unwrap();
    // The sheet's own layer now shows the top-left tile, at a tile's size.
    assert_eq!(texels(&sprites, own, 0), [(0, 0), (1, 0), (0, 1), (1, 1)]);
    assert_eq!(
        tiles.iter().map(Option::is_some).collect::<Vec<_>>(),
        [true, false, true, true, false, true]
    );
    let bottom_left = tiles[3].unwrap();
    assert_eq!(
        texels(&sprites, bottom_left, 0),
        [(0, 2), (1, 2), (0, 3), (1, 3)]
    );
    assert!(sprites.translucent[tiles[2].unwrap() as usize]);
    assert!(sprites.opaque[bottom_left as usize]);
    // Animated, as one row of tiles: two frames, the grid's top and then its bottom half;
    // per tile, each cell is the column of a tile's frames, which here is the same.
    fs::write(file.with_extension("png.mcmeta"), r#"{"animation":{}}"#).unwrap();
    for per_tile in [false, true] {
        let mut sprites = Sprites::new(ResourceSource::directory(root.clone()));
        let tiles = sprites.insert_tiles(name, (3, 1), per_tile).unwrap();
        let first = tiles[0].unwrap();
        assert_eq!(texels(&sprites, first, 0), [(0, 0), (1, 0), (0, 1), (1, 1)]);
        assert_eq!(texels(&sprites, first, 1), [(0, 2), (1, 2), (0, 3), (1, 3)]);
        assert_eq!(sprites.animations.len(), 2, "two non-empty tiles");
    }
    // Not a grid of square tiles.
    assert!(sprites.insert_tiles(name, (4, 1), false).is_err());
    assert!(sprites.insert_tiles(name, (3, 3), false).is_err());
    fs::remove_dir_all(&root).unwrap();
}
#[test]
fn custom_item_texture_ids_load_with_their_animation() {
    let root = std::env::temp_dir().join(format!("horizon-sprite-cit-{}", std::process::id()));
    let file = root.join("assets/minecraft/optifine/cit/a.png");
    fs::create_dir_all(file.parent().unwrap()).unwrap();
    let mut encoder = png::Encoder::new(File::create(&file).unwrap(), 16, 48);
    encoder.set_color(png::ColorType::Rgba);
    encoder.set_depth(png::BitDepth::Eight);
    let pixels: Vec<u8> = (0..16 * 48).flat_map(|_| [200, 10, 10, 255]).collect();
    encoder
        .write_header()
        .unwrap()
        .write_image_data(&pixels)
        .unwrap();
    fs::write(file.with_extension("png.mcmeta"), r#"{"animation":{}}"#).unwrap();
    let mut sprites = Sprites::new(ResourceSource::directory(root.clone()));
    sprites
        .insert("horizon_cit:minecraft/optifine/cit/a")
        .unwrap();
    fs::remove_dir_all(&root).unwrap();
    // The missing texture would not animate: this one is the file, in three frames.
    assert_eq!(sprites.animations.len(), 1);
    assert_eq!(sprites.animations[0].frame_count(), 3);
}
#[test]
fn custom_item_textures_skip_the_disk_cache() {
    let root = std::env::temp_dir().join(format!("horizon-sprite-cit-disk-{}", std::process::id()));
    // A realistic root: the cache's fingerprint walks the `textures` trees.
    let vanilla = root.join("assets/minecraft/textures/item/stick.png");
    let file = root.join("assets/minecraft/optifine/cit/a.png");
    let write = |path: &Path, red: u8| {
        fs::create_dir_all(path.parent().unwrap()).unwrap();
        let mut encoder = png::Encoder::new(File::create(path).unwrap(), 16, 16);
        encoder.set_color(png::ColorType::Rgba);
        encoder.set_depth(png::BitDepth::Eight);
        let pixels: Vec<u8> = (0..256).flat_map(|_| [red, 0, 0, 255]).collect();
        encoder
            .write_header()
            .unwrap()
            .write_image_data(&pixels)
            .unwrap();
    };
    write(&vanilla, 1);
    write(&file, 10);
    let id = "horizon_cit:minecraft/optifine/cit/a";
    let red = |sprites: &Sprites, layer: u32| sprites.native[layer as usize].1[0][0];
    let mut first = Sprites::with_disk_cache(&crate::resource_source::ResourceRoot::directory(
        root.clone(),
    ));
    let layer = first.insert(id).unwrap();
    assert_eq!(red(&first, layer), 10);
    first.save_disk_cache();
    // The pack's file changes; `textures/` does not, so a cached copy would still match.
    write(&file, 20);
    let mut second = Sprites::with_disk_cache(&crate::resource_source::ResourceRoot::directory(
        root.clone(),
    ));
    let layer = second.insert(id).unwrap();
    fs::remove_dir_all(&root).unwrap();
    assert_eq!(red(&second, layer), 20);
}
#[test]
fn custom_item_textures_mip_as_items() {
    let root = std::env::temp_dir().join(format!("horizon-sprite-cit-mip-{}", std::process::id()));
    let write = |rel: &str| {
        let path = root.join(rel);
        fs::create_dir_all(path.parent().unwrap()).unwrap();
        let mut encoder = png::Encoder::new(File::create(path).unwrap(), 16, 16);
        encoder.set_color(png::ColorType::Rgba);
        encoder.set_depth(png::BitDepth::Eight);
        // Any pixels: whether a texture mips as an item is part of the shared-layer key.
        let pixels: Vec<u8> = (0..256)
            .flat_map(|i| [9, 9, 9, if i % 2 == 0 { 255 } else { 0 }])
            .collect();
        encoder
            .write_header()
            .unwrap()
            .write_image_data(&pixels)
            .unwrap();
    };
    write("assets/a/textures/block/x.png");
    write("assets/a/textures/item/x.png");
    write("assets/minecraft/optifine/cit/x.png");
    let mut sprites = Sprites::new(ResourceSource::directory(root.clone()));
    let block = sprites.insert("a:block/x").unwrap();
    let item = sprites.insert("a:item/x").unwrap();
    let cit = sprites
        .insert("horizon_cit:minecraft/optifine/cit/x")
        .unwrap();
    fs::remove_dir_all(&root).unwrap();
    // The same pixels share a layer only with the same mipmap settings: the CIT texture's
    // are the item's.
    assert_ne!(block, item);
    assert_eq!(cit, item);
}
#[test]
fn prefetched_textures_take_the_layers_inserting_alone_gives() {
    let root = std::env::temp_dir().join(format!("horizon-sprite-prefetch-{}", std::process::id()));
    let png = |path: &str, side: u32, seed: u8| {
        let file = root.join(path);
        fs::create_dir_all(file.parent().unwrap()).unwrap();
        let mut encoder = png::Encoder::new(File::create(file).unwrap(), side, side);
        encoder.set_color(png::ColorType::Rgba);
        encoder.set_depth(png::BitDepth::Eight);
        let pixels: Vec<u8> = (0..side * side)
            .flat_map(|i| {
                [
                    seed,
                    i as u8,
                    (i >> 8) as u8,
                    if i % 3 == 0 { 0 } else { 255 },
                ]
            })
            .collect();
        encoder
            .write_header()
            .unwrap()
            .write_image_data(&pixels)
            .unwrap();
    };
    for i in 0..40u8 {
        png(
            &format!("assets/minecraft/textures/block/b{i}.png"),
            16 << (i % 3),
            i,
        );
    }
    // Two textures alike share a layer; a tile outside `textures/`, a broken file and a
    // missing one take the paths they take without prefetching.
    png("assets/minecraft/textures/block/same.png", 16, 3);
    png("assets/minecraft/optifine/ctm/glass/0.png", 32, 77);
    fs::write(
        root.join("assets/minecraft/textures/block/broken.png"),
        b"no png",
    )
    .unwrap();
    let names: Vec<String> = (0..40)
        .map(|i| format!("minecraft:block/b{}", (i * 7) % 40))
        .chain(["minecraft:block/same", "minecraft:block/broken"].map(String::from))
        .chain(["minecraft:block/missing", "minecraft:block/b3"].map(String::from))
        .collect();
    let tile = "assets/minecraft/optifine/ctm/glass/0.png";
    let load = |prefetch: bool| {
        let mut sprites = Sprites::new(ResourceSource::directory(root.clone()));
        if prefetch {
            sprites.prefetch(names.iter().map(String::as_str).chain([tile]));
        }
        let mut layers: Vec<u32> = names
            .iter()
            .map(|name| sprites.insert(name).unwrap())
            .collect();
        layers.push(sprites.insert_file(tile).unwrap());
        sprites.finish();
        (
            layers,
            sprites.layers,
            sprites.pixels,
            sprites.translucent,
            sprites.size,
        )
    };
    let alone = load(false);
    assert_eq!(load(true), alone);
    // The textures alike and the broken one's missing texture: fewer layers than names.
    assert!(alone.1.values().max().unwrap() + 1 < names.len() as u32);
    fs::remove_dir_all(&root).unwrap();
}
#[test]
fn identical_still_textures_share_a_layer() {
    let root = std::env::temp_dir().join(format!("horizon-sprite-share-{}", std::process::id()));
    let directory = root.join("assets/a/textures/block");
    fs::create_dir_all(&directory).unwrap();
    let write = |name: &str, red: u8| {
        let mut encoder = png::Encoder::new(File::create(directory.join(name)).unwrap(), 16, 16);
        encoder.set_color(png::ColorType::Rgba);
        encoder.set_depth(png::BitDepth::Eight);
        let pixels: Vec<u8> = (0..256).flat_map(|i| [red, i as u8, 0, 255]).collect();
        encoder
            .write_header()
            .unwrap()
            .write_image_data(&pixels)
            .unwrap();
    };
    write("one.png", 10);
    write("copy.png", 10);
    write("other.png", 20);
    let mut sprites = Sprites::new(ResourceSource::directory(root.clone()));
    let one = sprites.insert("a:block/one").unwrap();
    let copy = sprites.insert("a:block/copy").unwrap();
    let other = sprites.insert("a:block/other").unwrap();
    // The same pixels as an item sprite mip differently: a layer of its own.
    fs::create_dir_all(root.join("assets/a/textures/item")).unwrap();
    fs::copy(
        directory.join("one.png"),
        root.join("assets/a/textures/item/one.png"),
    )
    .unwrap();
    let item = sprites.insert("a:item/one").unwrap();
    fs::remove_dir_all(&root).unwrap();
    assert_eq!((one, copy, other, item), (0, 0, 1, 2));
    assert_eq!((sprites.count(), sprites.layers.len()), (3, 4));
    assert_eq!((sprites.opaque.len(), sprites.mips.len()), (3, 3));
    sprites.finish();
    assert_eq!(sprites.pixels.len(), 3 * 16 * 16 * 4);
}
#[test]
fn a_texture_a_connected_rule_matches_keeps_a_layer_of_its_own() {
    // A resource pack's transparent placeholders: a model's layer and a tile another
    // connected-texture rule chains onto (`matchTiles=./19.png`) have the same pixels. The
    // rule finds its faces by layer, so the one it names can't share the others'.
    let root = std::env::temp_dir().join(format!("horizon-sprite-apart-{}", std::process::id()));
    let directory = root.join("assets/a/textures/block");
    fs::create_dir_all(&directory).unwrap();
    let write = |name: &str| {
        let mut encoder = png::Encoder::new(File::create(directory.join(name)).unwrap(), 16, 16);
        encoder.set_color(png::ColorType::Rgba);
        encoder.set_depth(png::BitDepth::Eight);
        encoder
            .write_header()
            .unwrap()
            .write_image_data(&[0; 16 * 16 * 4])
            .unwrap();
    };
    for name in ["placeholder.png", "named.png", "again.png"] {
        write(name);
    }
    let mut sprites = Sprites::new(ResourceSource::directory(root.clone()));
    sprites.keep_apart(["a:block/named".to_owned()]);
    let placeholder = sprites.try_insert("a:block/placeholder").unwrap();
    let named = sprites.try_insert("a:block/named").unwrap();
    let again = sprites.try_insert("a:block/again").unwrap();
    fs::remove_dir_all(&root).unwrap();
    // The named one alone; the others still share.
    assert_ne!(named, placeholder);
    assert_eq!(again, placeholder);
    assert_eq!(sprites.count(), 2);
}
#[test]
fn a_32px_only_atlas_does_not_add_an_extra_mipmap() {
    let mut sprites = Sprites {
        native: vec![
            (32, Arc::new(vec![vec![255; 32 * 32 * 4]]), 0),
            (32, Arc::new(vec![vec![128; 32 * 32 * 4]]), 0),
        ],
        ..Default::default()
    };
    sprites.finish();
    assert_eq!((sprites.size, sprites.minimum_size), (32, 32));
    for level in 0..=4 {
        assert_eq!(
            sprite_mipmap_limit(level, sprites.size, sprites.minimum_size, 6),
            level
        );
    }
    sprites
        .native
        .push((16, Arc::new(vec![vec![255; 16 * 16 * 4]]), 0));
    sprites.finish();
    assert_eq!((sprites.size, sprites.minimum_size), (32, 16));
    assert_eq!(
        sprite_mipmap_limit(0, sprites.size, sprites.minimum_size, 6),
        1
    );
}

#[test]
fn hud_animation_resampling_uses_the_actual_frame_size() {
    for size in [16, 32, 64] {
        let animation = test_animation(size, 0);
        let resized = animation.resized_pixels(1, 16, 16);
        let last = (15 * size / 16) as u8;
        assert_eq!(&resized[15 * 4..16 * 4], &[last, 0, 99, 255]);
        assert_eq!(&resized[255 * 4..256 * 4], &[last, last, 99, 255]);
    }
}

#[test]
fn native_fire_sprites_register_full_animation_sequences() {
    let root = Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("../../.local/horizon-client")
        .join(horizon_core::VANILLA_VERSION);
    if !root
        .join("assets/minecraft/textures/block/fire_0.png")
        .exists()
    {
        return;
    }
    let mut sprites = Sprites::new(ResourceSource::directory(root.clone()));
    for name in ["fire_0", "fire_1", "soul_fire_0", "soul_fire_1"] {
        let layer = sprites.insert(&format!("minecraft:block/{name}")).unwrap();
        let animation = sprites
            .animations
            .iter()
            .find(|a| a.layer == layer)
            .expect("fire must be animated");
        assert_ne!(
            animation.pixels(animation.frame(0)),
            animation.pixels(animation.frame(1))
        );
        assert_ne!(
            animation.resized_pixels(animation.frame(0), 16, 16),
            animation.resized_pixels(animation.frame(1), 16, 16)
        );
        assert_eq!(
            animation.pixels(animation.frame(0)).len(),
            (SPRITE_SIZE * SPRITE_SIZE * 4) as usize
        );
    }
}

#[test]
fn native_32_pixel_animation_frames_keep_every_texel() {
    let root = std::env::temp_dir().join(format!(
        "horizon-sprite-detail-{}-{}",
        std::process::id(),
        std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .unwrap()
            .as_nanos()
    ));
    let directory = root.join("assets/test/textures");
    fs::create_dir_all(&directory).unwrap();
    let path = directory.join("flow.png");
    let mut pixels = Vec::new();
    for y in 0..64u8 {
        for x in 0..32u8 {
            pixels.extend([x, y, 0, 255]);
        }
    }
    let mut encoder = png::Encoder::new(File::create(&path).unwrap(), 32, 64);
    encoder.set_color(png::ColorType::Rgba);
    encoder.set_depth(png::BitDepth::Eight);
    encoder
        .write_header()
        .unwrap()
        .write_image_data(&pixels)
        .unwrap();
    fs::write(path.with_extension("png.mcmeta"), r#"{"animation":{}}"#).unwrap();
    let mut sprites = Sprites::new(ResourceSource::directory(root.clone()));
    sprites.insert("test:flow").unwrap();
    sprites.finish();
    let size = sprites.size;
    let initial = sprites.pixels.clone();
    let animation = sprites.animations[0].clone();
    fs::remove_dir_all(root).unwrap();
    assert_eq!(
        size, 32,
        "half a flowing-water frame must retain 16 texels, not 8"
    );
    assert_eq!(initial, pixels[..32 * 32 * 4]);
    assert_eq!(animation.pixels(animation.frame(1)), &pixels[32 * 32 * 4..]);
}

#[test]
fn animation_boundaries_and_repeated_frames_do_not_depend_on_render_rate() {
    let animation = SpriteAnimation {
        layer: 0,
        materials: [None, None],
        shape: None,
        frames: AnimationFrames::Raw(Arc::new(vec![vec![], vec![], vec![]])),
        clip: Arc::new(
            AnimationMetadata::from_json(
                r#"{"frames":[{"index":2,"time":8},{"index":1,"time":3},{"index":1,"time":2},0]}"#,
            )
            .unwrap()
            .clip(3)
            .unwrap()
            .unwrap(),
        ),
    };
    for (tick, frame) in [
        (0, 2),
        (7, 2),
        (8, 1),
        (10, 1),
        (11, 1),
        (12, 1),
        (13, 0),
        (14, 2),
        (29, 2),
        (u64::MAX, 2),
    ] {
        assert_eq!(animation.frame(tick), frame);
    }
}

#[test]
fn interpolated_animations_blend_towards_the_next_frame() {
    let animation = test_clip(16, 0, r#"{"frametime":4,"interpolate":true}"#);
    let blend = |frame, next, millis| FrameBlend {
        frame,
        next,
        millis,
    };
    for (tick, expected) in [
        (0, blend(0, 0, 0)),
        (1, blend(0, 1, 250)),
        (3, blend(0, 1, 750)),
        (4, blend(1, 1, 0)),
        (5, blend(1, 0, 250)),
        (8, blend(0, 0, 0)),
    ] {
        assert_eq!(animation.blend(tick), expected, "tick {tick}");
    }
    let stepped = test_clip(16, 0, r#"{"frametime":4}"#);
    assert_eq!(stepped.blend(1), blend(0, 0, 0));
    assert_eq!(stepped.blend(5), blend(1, 1, 0));
}

#[test]
fn animation_pack_compresses_frames_and_round_trips_pixels() {
    let frames: Vec<Vec<u8>> = (0..16u8)
        .map(|f| {
            let mut buf = Vec::with_capacity(64 * 64 * 4);
            for i in 0..64 * 64 {
                buf.extend_from_slice(&[(i & 3) as u8, ((i >> 6) & 3) as u8, f, 255]);
            }
            buf
        })
        .collect();
    let mut animation = test_frames(3, frames.clone(), r#"{"frametime":1}"#);
    let raw_bytes = animation.frame_ram_bytes();
    assert!(!animation.is_packed());
    assert_eq!(raw_bytes, 16 * 64 * 64 * 4);

    animation.pack();
    assert!(animation.is_packed());
    let packed_bytes = animation.frame_ram_bytes();
    assert!(
        packed_bytes * 4 < raw_bytes,
        "expected LZ4 pack to shrink repeated animation frames: packed={packed_bytes} raw={raw_bytes}"
    );
    // Packing again is idempotent.
    animation.pack();
    assert_eq!(animation.frame_count(), frames.len());
    for (i, expected) in frames.iter().enumerate() {
        assert_eq!(animation.pixels(i), expected.as_slice());
    }
    assert_eq!(animation.resized_pixels(2, 64, 64), frames[2]);
    assert_eq!(
        animation.resized_pixels(2, 32, 32),
        resample(&frames[2], 64, 32)
    );
    assert_eq!(animation.frame_at(2, 32), resample(&frames[2], 64, 32));
}

#[test]
fn fast_resample_paths_match_nearest_formula() {
    let reference = |frame: &[u8], from: u32, to: u32| -> Vec<u8> {
        let mut out = Vec::with_capacity(to as usize * to as usize * 4);
        for row in 0..to {
            let source_row = row * from / to;
            for column in 0..to {
                let offset = ((source_row * from + column * from / to) * 4) as usize;
                out.extend_from_slice(&frame[offset..offset + 4]);
            }
        }
        out
    };
    for (from, to) in [
        (8u32, 32u32),
        (16, 64),
        (32, 16),
        (64, 16),
        (24, 32),
        (16, 16),
    ] {
        let src: Vec<u8> = (0..from * from)
            .flat_map(|i| [i as u8, (i >> 2) as u8, (i >> 4) as u8, 255])
            .collect();
        assert_eq!(
            resample(&src, from, to),
            reference(&src, from, to),
            "{from}->{to}"
        );
    }
}

#[test]
fn repeated_finish_keeps_labpbr_maps_indexed_by_layer() {
    let normal_0 = vec![[10, 20, 30, 255].repeat(16 * 16)];
    let spec_0 = vec![
        [1, 2, 3, 255].repeat(16 * 16),
        [4, 5, 6, 255].repeat(16 * 16),
    ];
    let normal_1 = vec![[70, 80, 90, 255].repeat(16 * 16)];
    let mut sprites = Sprites {
        native: vec![(16, Arc::new(vec![vec![0; 16 * 16 * 4]; 2]), 1)],
        pbr: BTreeMap::from([(
            0,
            [
                Some((16, Arc::new(normal_0.clone()))),
                Some((16, Arc::new(spec_0.clone()))),
            ],
        )]),
        animations: vec![test_frames(
            0,
            vec![vec![0; 16 * 16 * 4]; 2],
            r#"{"frametime":1}"#,
        )],
        ..Default::default()
    };
    sprites.finish();
    assert_eq!(sprites.normals[..4], [10, 20, 30, 255]);
    assert_eq!(sprites.specular[..4], [4, 5, 6, 255]);
    assert_eq!(
        sprites.animations[0].material_frames(1),
        Some(spec_0.as_slice())
    );
    // Adding a second layer after the first layout keeps layer 0's maps and aligns layer 1's.
    sprites
        .native
        .push((16, Arc::new(vec![vec![0; 16 * 16 * 4]]), 0));
    sprites
        .pbr
        .insert(1, [Some((16, Arc::new(normal_1.clone()))), None]);
    sprites.finish();
    let layer_bytes = 16 * 16 * 4;
    assert_eq!(sprites.normals.len(), 2 * layer_bytes);
    assert_eq!(sprites.specular.len(), 2 * layer_bytes);
    assert_eq!(sprites.normals[..4], [10, 20, 30, 255]);
    assert_eq!(sprites.normals[layer_bytes..][..4], [70, 80, 90, 255]);
    assert_eq!(sprites.specular[..4], [4, 5, 6, 255]);
    assert_eq!(sprites.specular[layer_bytes..][..4], NO_SPECULAR);
    assert_eq!(
        sprites.animations[0].material_frames(0),
        Some(normal_0.as_slice())
    );
    assert_eq!(
        sprites.animations[0].material_frames(1),
        Some(spec_0.as_slice())
    );
}
