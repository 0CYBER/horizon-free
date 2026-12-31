use crate::hud::{claimed_size_png, grey_png};
use horizon_assets::resource_source::Resource;

/// A block texture whose header claims more pixels than a full atlas is refused from its
/// header, as an undecodable one is, before memory for its pixels is reserved.
#[test]
fn a_sprite_claiming_a_huge_size_is_refused() {
    let error = super::decode_rgba(&claimed_size_png(16_385, 16_384)).unwrap_err();
    assert!(
        error.to_string().contains("16385x16384 PNG is larger"),
        "{error}"
    );
}

#[test]
fn a_sprite_at_the_side_limit_still_decodes() {
    let side = crate::atlas_sources::MAX_SPRITE_SIDE as u32;
    let (width, height, rgba) = super::decode_rgba(&grey_png(side, 1)).unwrap();
    assert_eq!((width, height, rgba.len()), (side, 1, side as usize * 4));
}

fn decode_sprite(png: &[u8], mcmeta: Option<&str>) -> crate::Result<crate::sprite_cache::Decoded> {
    let path = "assets/minecraft/textures/block/test.png";
    let files = mcmeta.map(|text| {
        (
            format!("{path}.mcmeta"),
            Resource::bytes(text.as_bytes().to_vec()),
        )
    });
    let source = super::ResourceSource::indexed(files.into_iter().collect());
    super::Sprites::decode(
        &source,
        "minecraft:block/test",
        Some(png),
        super::MAX_SPRITE_RGBA_BYTES,
        |_, _, _| true,
    )
}

/// A valid PNG with a 1x1 `.mcmeta` frame size would be cut into one allocation per
/// texel (67 million for 8192x8192); the frame count is refused before any is made.
#[test]
fn a_frame_size_that_splits_a_sprite_into_millions_of_frames_is_refused() {
    let mcmeta = r#"{"animation":{"width":1,"height":1}}"#;
    let Err(error) = decode_sprite(&grey_png(1024, 1024), Some(mcmeta)) else {
        panic!("a million frames must be refused");
    };
    assert!(error.to_string().contains("frames"), "{error}");
    let ok = decode_sprite(&grey_png(256, 256), Some(mcmeta)).unwrap();
    assert_eq!(ok.frames.len(), 256 * 256);
}

/// A real 32768x1 (or 1x32768) PNG is a few hundred bytes and decodes to 128 KiB; its
/// square of 32768 (4 GiB) is never made: the frame keeps its shape until the layers' size
/// is known.
#[test]
fn a_sprite_far_from_square_keeps_its_shape() {
    let side = crate::atlas_sources::MAX_SPRITE_SIDE as u32;
    for (width, height) in [(side, 1), (1, side)] {
        let decoded = decode_sprite(&grey_png(width, height), None).unwrap();
        assert_eq!((decoded.side, decoded.frame_size), (side, [width, height]));
        assert_eq!(decoded.frames.len(), 1);
        assert_eq!(decoded.frames[0].len(), side as usize * 4);
    }
}

/// An RGBA image whose texel at (x, y) is unlike its neighbours'.
fn pattern(width: u32, height: u32) -> Vec<u8> {
    (0..width * height)
        .flat_map(|i| {
            let (x, y) = (i % width, i / width);
            [x as u8, y as u8, (x * 7 + y * 13) as u8, 255]
        })
        .collect()
}
fn png_of(width: u32, height: u32, pixels: &[u8]) -> Vec<u8> {
    let mut encoded = Vec::new();
    let mut encoder = png::Encoder::new(&mut encoded, width, height);
    encoder.set_color(png::ColorType::Rgba);
    encoder.set_depth(png::BitDepth::Eight);
    let mut writer = encoder.write_header().unwrap();
    writer.write_image_data(pixels).unwrap();
    writer.finish().unwrap();
    encoded
}

#[test]
fn sprite_sheet_limit_precedes_pixel_buffer_admission() {
    let result = super::Sprites::decode(
        &super::ResourceSource::default(),
        "demo:block/sheet",
        Some(&grey_png(16, 32)),
        16 * 16 * 4,
        |_, _, _| panic!("an over-budget sheet must not reach pixel buffer admission"),
    );
    assert!(
        result
            .err()
            .unwrap()
            .to_string()
            .contains("sprite decoded size limit")
    );
}

#[test]
fn prefetch_accounts_for_split_scratch_before_decoding_an_animation() {
    let path = "assets/demo/textures/block/strip.png";
    let image = pattern(16, 32);
    let mut sprites = super::Sprites::new(super::ResourceSource::indexed(
        [
            (path.to_owned(), Resource::bytes(png_of(16, 32, &image))),
            (
                format!("{path}.mcmeta"),
                Resource::bytes(br#"{"animation":{"frames":[1,0]}}"#.to_vec()),
            ),
        ]
        .into_iter()
        .collect(),
    ));
    // Its two retained frames fit, but not while the whole sheet is also in memory.
    sprites.memory.ready = 3000;
    let name = "demo:block/strip";
    sprites.prefetch([name]);
    assert!(sprites.ready.is_empty());
    assert_eq!(sprites.ready_bytes, 0);
    assert_eq!(sprites.try_insert(name).unwrap(), 0);
    let animation = &sprites.animations[0];
    assert_eq!(animation.frame(0), 1);
    assert_eq!(animation.pixels(1), &image[16 * 16 * 4..]);
}

#[test]
fn saturated_prefetch_keeps_insert_order_and_cannot_bypass_native_budget() {
    let mut files = std::collections::BTreeMap::new();
    let ids = [
        "demo:block/a",
        "demo:block/b",
        "demo:block/c",
        "demo:block/d",
    ];
    let red = |name: &str| name.as_bytes()[name.len() - 1];
    for name in ids {
        files.insert(
            crate::atlas_sources::texture_resource(name, "textures"),
            Resource::bytes(png_of(16, 16, &[red(name), 0, 0, 255].repeat(256))),
        );
    }
    let mut sprites = super::Sprites::new(super::ResourceSource::indexed(files));
    // Each PNG decodes to 1024 pixel bytes, plus its one frame table entry.
    sprites.memory.ready = 1800;
    sprites.memory.native = 2400;
    sprites.prefetch(ids[..3].iter().copied());
    assert_eq!(sprites.ready.len(), 1);
    let ready = ids[..3]
        .iter()
        .copied()
        .find(|&name| sprites.ready.contains_key(name))
        .unwrap();
    let deferred: Vec<_> = ids[..3].iter().copied().filter(|&id| id != ready).collect();
    sprites.prefetch(deferred.iter().copied());
    assert_eq!(
        sprites.ready.len(),
        1,
        "a second batch must share the budget"
    );
    assert_eq!(sprites.try_insert(deferred[0]).unwrap(), 0);
    assert_eq!(sprites.try_insert(ready).unwrap(), 1);
    assert_eq!(sprites.native[0].1[0][0], red(deferred[0]));
    assert_eq!(sprites.native[1].1[0][0], red(ready));
    assert_eq!(sprites.ready_bytes, 0);

    // Refilled readiness is only staging; an insert now has no native room.
    sprites.prefetch([deferred[1]]);
    assert!(sprites.ready.contains_key(deferred[1]));
    let missing = sprites.insert(deferred[1]).unwrap();
    assert_eq!(missing, 2);
    assert_eq!(sprites.native[missing as usize].1[0][..4], [0, 0, 0, 255]);
    assert!(sprites.try_insert(ids[3]).is_err());
    assert_eq!(sprites.count(), 3);
}

/// What Horizon did before frames kept their shape: the region squared at its longer side,
/// then that square resampled to `size`.
fn squared_then_resampled(
    pixels: &[u8],
    stride: u32,
    [x, y, w, h]: [u32; 4],
    size: u32,
) -> Vec<u8> {
    let side = w.max(h);
    let mut square = Vec::new();
    for row in 0..side {
        let source_row = y + row * h / side;
        for column in 0..side {
            let offset = ((source_row * stride + x + column * w / side) * 4) as usize;
            square.extend_from_slice(&pixels[offset..offset + 4]);
        }
    }
    super::resample(&square, side, size)
}

/// The one-pass layer picks the same texels as squaring then resampling, for square and
/// non-square regions, scaled up, down and kept.
#[test]
fn a_region_layer_matches_squaring_then_resampling() {
    for (w, h, size) in [
        (16, 16, 16),
        (16, 16, 32),
        (16, 16, 8),
        (24, 10, 32),
        (24, 10, 24),
        (24, 10, 16),
        (10, 24, 32),
        (7, 3, 16),
        (1, 32, 16),
        (32, 1, 64),
        (64, 2, 1024),
    ] {
        let stride = w + 5;
        let pixels = pattern(stride, h + 4);
        assert_eq!(
            super::region_layer(&pixels, stride, [3, 2, w, h], size),
            squared_then_resampled(&pixels, stride, [3, 2, w, h], size),
            "{w}x{h} to {size}"
        );
    }
}

/// Layers and animation frames after `finish` are byte for byte what they were when frames
/// were squared at decoding: a square-frame strip, an interpolated sheet of 24x10 frames,
/// and a still 24x10 texture.
#[test]
fn finished_layers_are_unchanged() {
    for (width, height, frame, mcmeta) in [
        (16, 48, [16, 16], Some(r#"{"animation":{}}"#)),
        (
            24,
            40,
            [24, 10],
            Some(r#"{"animation":{"width":24,"height":10,"interpolate":true}}"#),
        ),
        (24, 10, [24, 10], None),
    ] {
        let pixels = pattern(width, height);
        let path = "assets/minecraft/textures/block/test.png";
        let mut files = vec![(
            path.to_owned(),
            horizon_assets::resource_source::Resource::bytes(png_of(width, height, &pixels)),
        )];
        if let Some(text) = mcmeta {
            files.push((
                format!("{path}.mcmeta"),
                Resource::bytes(text.as_bytes().to_vec()),
            ));
        }
        let source = super::ResourceSource::indexed(files.into_iter().collect());
        let mut sprites = super::Sprites::new(source);
        sprites.insert("minecraft:block/test").unwrap();
        sprites.finish();
        let [fw, fh] = frame;
        let expected: Vec<Vec<u8>> = (0..height / fh)
            .map(|i| squared_then_resampled(&pixels, width, [0, i * fh, fw, fh], sprites.size))
            .collect();
        assert_eq!(sprites.pixels, expected[0], "{width}x{height}");
        match mcmeta {
            Some(_) => {
                let animation = &sprites.animations[0];
                let frames: Vec<Vec<u8>> = (0..animation.frame_count())
                    .map(|f| animation.frame_at(f, sprites.size))
                    .collect();
                assert_eq!(frames, expected);
            }
            None => assert!(sprites.animations.is_empty()),
        }
    }
}

/// 1024x8224 with 1024x32 frames (257 of them) decodes to 32 MiB and loads; charged as 257
/// squares of 1024 it passed a full atlas and was refused. A small sheet of the same shape
/// loads with its frames as cut, and at the real size only the layers' size decides: its
/// frames animate at layers of 512 and below and stay still at 1024 (257 x 1024^2 texels
/// is 0.4% over a full atlas).
#[test]
fn a_sheet_of_wide_frames_loads() {
    let mcmeta = r#"{"animation":{"width":64,"height":2}}"#;
    let decoded = decode_sprite(&grey_png(64, 2 * 257), Some(mcmeta)).unwrap();
    assert_eq!((decoded.side, decoded.frame_size), (64, [64, 2]));
    assert_eq!(decoded.frames.len(), 257);
    assert!(decoded.frames.iter().all(|f| f.len() == 64 * 2 * 4));
    assert!(super::check_frames(512, 257).is_ok());
    assert!(super::check_frames(1024, 257).is_err());
}

/// An animated HUD sprite is read before `finish` squares its frames: it reads each
/// frame as its square would, and as it does once squared.
#[test]
fn a_frame_not_yet_square_resizes_as_its_square() {
    let frame = pattern(4, 2);
    let square = super::region_layer(&frame, 4, [0, 0, 4, 2], 4);
    let mut wide = super::test_frames(0, vec![frame.clone(), frame], r#"{"frametime":1}"#);
    let squared = super::test_frames(0, vec![square.clone(), square], r#"{"frametime":1}"#);
    wide.shape = Some([4, 2]);
    for (width, height) in [(4, 4), (8, 8), (3, 5), (16, 2)] {
        assert_eq!(
            wide.resized_pixels(1, width, height),
            squared.resized_pixels(1, width, height),
            "{width}x{height}"
        );
    }
}

/// Opacity under a quad reads the frame's own texels: a 4x1 frame whose last texel is
/// see-through is opaque under its left three quarters only.
#[test]
fn opacity_of_a_frame_not_yet_square() {
    let mut frame = [9, 9, 9, 255].repeat(4);
    frame[15] = 0;
    let sprites = super::Sprites {
        native: vec![(4, std::sync::Arc::new(vec![frame]), 0)],
        shapes: std::collections::HashMap::from([(0, [4, 1])]),
        opaque: vec![false],
        ..Default::default()
    };
    let quad = |u: f32| [[0.0, 0.0], [u, 0.0], [u, 1.0], [0.0, 1.0]];
    assert!(sprites.region_opaque(0, &quad(0.75)));
    assert!(!sprites.region_opaque(0, &quad(1.0)));
}

/// `finish` makes only the frame a layer shows first at the layers' size: 65 frames of
/// 2048x1 (520 KiB as decoded) would be 65 x 2048^2 texels (1.06 GiB) squared. The animation
/// keeps its decoded frames; the animator charges what it would build (`gfx::animate`).
#[test]
fn finish_makes_only_the_first_frame_at_the_layers_size() {
    let frames: Vec<Vec<u8>> = (0..65u8).map(|i| [i, 0, 0, 255].repeat(2048)).collect();
    let native = std::sync::Arc::new(frames.clone());
    let mut sprites = super::Sprites {
        native: vec![(2048, native.clone(), 0)],
        shapes: std::collections::HashMap::from([(0, [2048, 1])]),
        pbr: std::collections::BTreeMap::new(),
        animations: vec![super::test_frames(0, frames, r#"{"frametime":1}"#)],
        ..Default::default()
    };
    sprites.finish();
    assert_eq!(sprites.size, 2048);
    assert!(std::sync::Arc::ptr_eq(
        sprites.animations[0].frames.raw_arc().unwrap(),
        &native
    ));
    assert_eq!(sprites.pixels.len(), 2048 * 2048 * 4);
    assert_eq!(sprites.pixels[..4], [0, 0, 0, 255]);
}

/// A 1024x4112 sheet of 16x16 frames (16448 of them) beside 128 px textures: squared at the
/// layers' size its frames would be 1,028 MiB, while the animator builds them at their own
/// 16 px edge (about 21.4 MiB of chains, `gfx::animate`) and plays them. A small sheet of
/// 16x16 frames beside a 128 px texture keeps its frames as decoded, and shows each as the
/// frames squared at 128 did.
#[test]
fn small_frames_beside_large_textures_keep_their_size() {
    assert!(super::check_frames(16, 16_448).is_ok());
    let sheet = pattern(32, 32);
    let path = "assets/minecraft/textures/block/test.png";
    let large = "assets/minecraft/textures/block/large.png";
    let bytes = |b: Vec<u8>| Resource::bytes(b);
    let mcmeta = r#"{"animation":{"width":16,"height":16}}"#;
    let source = super::ResourceSource::indexed(
        [
            (path.to_owned(), bytes(png_of(32, 32, &sheet))),
            (format!("{path}.mcmeta"), bytes(mcmeta.as_bytes().to_vec())),
            (large.to_owned(), bytes(grey_png(128, 128))),
        ]
        .into_iter()
        .collect(),
    );
    let mut sprites = super::Sprites::new(source);
    sprites.insert("minecraft:block/test").unwrap();
    sprites.insert("minecraft:block/large").unwrap();
    sprites.finish();
    assert_eq!(sprites.size, 128);
    let animation = &sprites.animations[0];
    assert_eq!(animation.frame_count(), 4);
    for f in 0..4u32 {
        assert_eq!(animation.pixels(f as usize).len(), 16 * 16 * 4);
        let region = [f % 2 * 16, f / 2 * 16, 16, 16];
        assert_eq!(
            animation.frame_at(f as usize, 128),
            squared_then_resampled(&sheet, 32, region, 128)
        );
    }
}

/// The LabPBR sizing of a tall, narrow companion map: its side is clamped before the
/// budget is charged, which overflowed `u64` for 1024 layers of a 2^28 side.
#[test]
fn the_layer_size_of_a_huge_side_stays_in_range() {
    let maps = super::map_bytes(super::DEFAULT_TEXTURE_BUDGET);
    assert_eq!(
        super::side_within(1 << 28, super::LAYERS_AT_LEAST, maps),
        128
    );
    assert_eq!(super::side_within(u32::MAX, 1, u64::MAX), 16_384);
    // Every input at its maximum: no overflow, the smallest side.
    assert_eq!(
        super::side_within(u32::MAX, u64::MAX, u64::MAX),
        super::SPRITE_SIZE
    );
    assert_eq!(super::side_within(16_385, 1, u64::MAX), 16_384);
}

/// Still textures share a layer when their squares are equal: a patterned 2x4 texture and
/// a 4x4 copy with each column doubled, as before frames kept their shape.
#[test]
fn stills_with_equal_squares_hash_alike() {
    use std::hash::Hasher;
    let hash = |frame: &[u8], shape: [u32; 2]| {
        let mut hasher = std::collections::hash_map::DefaultHasher::new();
        super::hash_square(frame, shape, &mut hasher);
        hasher.finish()
    };
    let narrow = pattern(2, 4);
    let doubled: Vec<u8> = narrow.chunks(4).flat_map(|p| [p, p].concat()).collect();
    assert_eq!(hash(&narrow, [2, 4]), hash(&doubled, [4, 4]));
    assert_ne!(hash(&narrow, [2, 4]), hash(&pattern(4, 4), [4, 4]));
}

#[test]
fn a_tall_animation_strip_still_loads() {
    let decoded = decode_sprite(&grey_png(16, 64), Some(r#"{"animation":{}}"#)).unwrap();
    assert_eq!((decoded.side, decoded.frames.len()), (16, 4));
    assert_eq!(decoded.frames[3], [128, 128, 128, 255].repeat(256));
}

/// A strip of 16x16 frames a little over 32768 pixels tall (about 2 MiB) loads in the Java
/// game: its sheet is longer than any texture side, its frames are small.
#[test]
fn a_strip_longer_than_any_texture_side_loads() {
    let height = crate::atlas_sources::MAX_SPRITE_SIDE as u32 + 16;
    let decoded = decode_sprite(&grey_png(16, height), Some(r#"{"animation":{}}"#)).unwrap();
    assert_eq!(
        (decoded.side, decoded.frames.len()),
        (16, height as usize / 16)
    );
}

/// The largest frame the check lets through is 1 GiB, too heavy to decode in CI: its edges
/// are tested on the check alone.
#[test]
fn frames_are_bounded_by_the_atlas() {
    let atlas = crate::hud::MAX_ATLAS_SIZE;
    assert_eq!(super::check_frames(atlas, 1), Ok(()));
    assert!(super::check_frames(atlas + 1, 1).is_err());
    assert!(super::check_frames(atlas, 2).is_err());
    assert_eq!(super::check_frames(16, atlas * atlas / 256), Ok(()));
    assert!(super::check_frames(16, atlas * atlas / 256 + 1).is_err());
    assert!(super::check_frames(u32::MAX, u32::MAX).is_err());
}

#[test]
fn read_png_dimensions_refuses_huge_claimed_size() {
    let path = "assets/minecraft/textures/block/huge.png";
    let source = super::ResourceSource::indexed(
        [(
            path.to_owned(),
            Resource::bytes(claimed_size_png(16_385, 16_384)),
        )]
        .into_iter()
        .collect(),
    );
    let error = super::read_png_dimensions(&source, path).unwrap_err();
    assert!(
        error.to_string().contains("16385x16384 PNG is larger"),
        "{error}"
    );
}

#[test]
fn insert_flat_registers_an_opaque_white_layer_once() {
    let mut sprites = super::Sprites::default();
    let first = sprites
        .insert_flat(crate::fluid_render::FLAT_SPRITE)
        .unwrap();
    let second = sprites
        .insert_flat(crate::fluid_render::FLAT_SPRITE)
        .unwrap();
    assert_eq!(first, second);
    assert_eq!(
        sprites.layers.get(crate::fluid_render::FLAT_SPRITE),
        Some(&first)
    );
    assert_eq!(sprites.native.len(), 1);
    assert_eq!(sprites.native[0].0, super::SPRITE_SIZE);
    assert!(sprites.opaque[0]);
    assert!(!sprites.translucent[0]);
    assert!(sprites.native[0].1[0].iter().all(|&b| b == 255));
}

#[test]
fn limited_layers_check_the_winning_png_on_every_request() -> crate::Result<()> {
    let name = "demo:block/snow";
    let path = "assets/demo/textures/block/snow.png";
    let png = png_of(1, 1, &[7, 0, 0, 255]);
    let limit = png.len() as u64;
    let source = super::ResourceSource::layered(
        [(path.into(), Resource::bytes(png))].into(),
        super::ResourceSource::indexed([(path.into(), Resource::bytes(vec![0]))].into()),
    );
    let mut sprites = super::Sprites::new(source);
    let layer = sprites.try_insert_limited(name, limit)?;
    assert_eq!(sprites.native[layer as usize].1[0][0], 7);
    assert!(sprites.insert_limited(name, limit - 1).is_err());
    assert!(sprites.try_insert_limited(name, limit - 1).is_err());
    assert_eq!(sprites.insert_limited(name, limit)?, layer);
    assert_eq!(sprites.try_insert_limited(name, limit)?, layer);

    let mut reloaded = super::Sprites::new(super::ResourceSource::indexed(
        [(path.into(), Resource::bytes(vec![0]))].into(),
    ));
    assert!(reloaded.try_insert_limited(name, limit).is_err());
    assert!(!reloaded.layers.contains_key(name));
    reloaded.insert_limited(name, limit)?;
    assert!(reloaded.missing_sprites().contains(name));
    Ok(())
}

/// `insert` stands in the missing texture for a name that does not load, and that layer
/// must not pass as a loaded sprite afterwards: `try_insert` refuses it and the name is
/// among the missing sprites.
#[test]
fn a_failed_load_is_not_a_loaded_sprite_for_try_insert() {
    let mut sprites = super::Sprites::default();
    let layer = sprites.insert("demo:block/oil").unwrap();
    assert_eq!(sprites.layers["demo:block/oil"], layer);
    assert!(sprites.try_insert("demo:block/oil").is_err());
    assert!(sprites.missing_sprites().contains("demo:block/oil"));
}

/// A resource texture shipped under the flat name keeps its own layer: `insert_flat`
/// registers its synthetic white layer instead of reusing those pixels.
#[test]
fn insert_flat_never_reuses_a_resource_texture_under_its_name() {
    let name = crate::fluid_render::FLAT_SPRITE;
    let path = crate::atlas_sources::texture_resource(name, "textures");
    let mut sprites = super::Sprites::new(super::ResourceSource::indexed(
        [(
            path,
            Resource::bytes(png_of(16, 16, &vec![9u8; 16 * 16 * 4])),
        )]
        .into_iter()
        .collect(),
    ));
    let resource = sprites.try_insert(name).unwrap();
    assert_eq!(sprites.native[resource as usize].1[0][0], 9);
    let flat = sprites.insert_flat(name).unwrap();
    assert_ne!(flat, resource);
    assert_eq!(sprites.layers[name], flat);
    assert!(sprites.native[flat as usize].1[0].iter().all(|&b| b == 255));
    assert_eq!(sprites.insert_flat(name).unwrap(), flat);
}

#[test]
fn oversized_sprites_retain_native_pixels_while_normal_packs_stay_unchanged() {
    let oversized_32 = pattern(32, 32);
    let normal_16 = pattern(16, 16);
    let non_square_32x16 = pattern(32, 16);
    let mut sprites = super::Sprites {
        native: vec![
            (32, std::sync::Arc::new(vec![oversized_32.clone()]), 0),
            (16, std::sync::Arc::new(vec![normal_16.clone()]), 0),
            (32, std::sync::Arc::new(vec![non_square_32x16.clone()]), 0),
        ],
        shapes: std::collections::HashMap::from([(2, [32, 16])]),
        pbr: std::collections::BTreeMap::new(),
        ..Default::default()
    };
    let at = |layer| crate::block_sprites::SpriteRef {
        array: 0,
        layer,
        animated: false,
        cutout: false,
    };

    // Budget small enough that `side_within_mipped` chooses 16 px for 3 layers:
    // 32x32 and 32x16 exceed the array edge, 16x16 fits.
    sprites.lay_out_with_budget(true, 3 * 16 * 16 * 4 * 2);
    assert_eq!(sprites.size, 16);
    assert_eq!(sprites.pixels.len(), 3 * 16 * 16 * 4);
    assert!(sprites.oversized_pixels.contains_key(&0));
    assert!(!sprites.oversized_pixels.contains_key(&1));
    assert!(sprites.oversized_pixels.contains_key(&2));

    let req = [at(0), at(1), at(2)];
    let got = crate::block_sprites::sprite_pixels(
        &sprites.pixels,
        &sprites.oversized_pixels,
        sprites.size,
        u32::MAX,
        &req,
    );
    assert_eq!(got[0].as_deref(), Some(oversized_32.as_slice()));
    assert_eq!(got[1].as_deref(), Some(normal_16.as_slice()));
    let mut expected_non_square = Vec::new();
    super::region_layer_into(
        &non_square_32x16,
        32,
        [0, 0, 32, 16],
        32,
        &mut expected_non_square,
    );
    assert_eq!(got[2].as_deref(), Some(expected_non_square.as_slice()));
    assert_eq!(
        crate::block_sprites::sprite_pixel_bytes(
            sprites.pixels.len(),
            &sprites.oversized_pixels,
            sprites.size,
            u32::MAX,
            &req,
        ),
        (32 * 32 * 4 + 16 * 16 * 4 + 32 * 32 * 4) as u64
    );

    // With enough budget, the array edge is 32 px: nothing is oversized and readback uses the
    // array-edge squares.
    sprites.lay_out_with_budget(true, super::DEFAULT_TEXTURE_BUDGET);
    assert_eq!(sprites.size, 32);
    assert!(sprites.oversized_pixels.is_empty());
    let normal_pack = crate::block_sprites::sprite_pixels(
        &sprites.pixels,
        &sprites.oversized_pixels,
        sprites.size,
        u32::MAX,
        &req,
    );
    assert_eq!(normal_pack[0].as_deref(), Some(oversized_32.as_slice()));
    assert_eq!(normal_pack[1].as_ref().map(Vec::len), Some(32 * 32 * 4));
    assert_eq!(
        normal_pack[2].as_deref(),
        Some(expected_non_square.as_slice())
    );
    assert_eq!(
        crate::block_sprites::sprite_pixel_bytes(
            sprites.pixels.len(),
            &sprites.oversized_pixels,
            sprites.size,
            u32::MAX,
            &req,
        ),
        (3 * 32 * 32 * 4) as u64
    );

    // Server / no-pixel layout drops retained oversized frames too.
    sprites.lay_out_with_budget(false, 3 * 16 * 16 * 4 * 2);
    assert!(sprites.oversized_pixels.is_empty());
    assert_eq!(
        crate::block_sprites::sprite_pixels(
            &sprites.pixels,
            &sprites.oversized_pixels,
            sprites.size,
            u32::MAX,
            &[at(0)],
        ),
        [None]
    );
    assert_eq!(
        crate::block_sprites::sprite_pixel_bytes(
            sprites.pixels.len(),
            &sprites.oversized_pixels,
            sprites.size,
            u32::MAX,
            &[at(0)],
        ),
        0
    );
}

#[test]
fn region_opaque_matches_texel_scan_across_frames_and_shapes() {
    use std::sync::Arc;
    let mut sprites = super::Sprites::default();

    // Layer 0: 16x16 animated with holes in different frames at (2, 3) and (12, 11).
    let mut f0 = vec![255u8; 16 * 16 * 4];
    f0[(3 * 16 + 2) * 4 + 3] = 0;
    let mut f1 = vec![255u8; 16 * 16 * 4];
    f1[(11 * 16 + 12) * 4 + 3] = 128;
    sprites.opaque.push(false);
    sprites.translucent.push(true);
    sprites.mips.push(crate::mipmap::Settings::default());
    sprites
        .native
        .push((16, Arc::new(vec![f0.clone(), f1.clone()]), 0));
    sprites.alpha_prefix.push(std::sync::OnceLock::new());
    sprites.native_charges.push(0);

    // Layer 1: non-square 16x8 (`shapes = [16, 8]`) with a hole at (14, 6).
    let mut rect = vec![255u8; 16 * 8 * 4];
    rect[(6 * 16 + 14) * 4 + 3] = 0;
    sprites.opaque.push(false);
    sprites.translucent.push(false);
    sprites.mips.push(crate::mipmap::Settings::default());
    sprites.native.push((16, Arc::new(vec![rect.clone()]), 0));
    sprites.alpha_prefix.push(std::sync::OnceLock::new());
    sprites.native_charges.push(0);
    sprites.shapes.insert(1, [16, 8]);

    // Layer 2: opaque 16x16 for the `show_as` invalidation check below.
    let solid = vec![255u8; 16 * 16 * 4];
    sprites.opaque.push(false);
    sprites.translucent.push(false);
    sprites.mips.push(crate::mipmap::Settings::default());
    sprites.native.push((16, Arc::new(vec![solid]), 0));
    sprites.alpha_prefix.push(std::sync::OnceLock::new());
    sprites.native_charges.push(0);

    let linear_scan = |layer: u32, uv: &[[f32; 2]; 4]| -> bool {
        let (side, frames, _) = &sprites.native[layer as usize];
        let [width, height] = sprites.shapes.get(&layer).copied().unwrap_or([*side; 2]);
        let side = *side as usize;
        let (width, height) = (width as usize, height as usize);
        let range = |axis: usize| {
            let lo = uv.iter().map(|p| p[axis]).fold(f32::INFINITY, f32::min);
            let hi = uv.iter().map(|p| p[axis]).fold(f32::NEG_INFINITY, f32::max);
            let clamp = |v: f32| (v.max(0.0) as usize).min(side);
            clamp((lo * side as f32).floor())..clamp((hi * side as f32).ceil())
        };
        let source = |r: std::ops::Range<usize>, extent: usize| match r.is_empty() {
            true => 0..0,
            false => {
                let map = |i: usize| (i as u64 * extent as u64 / side as u64) as usize;
                map(r.start)..map(r.end - 1) + 1
            }
        };
        let (cols, rows) = (source(range(0), width), source(range(1), height));
        frames.iter().all(|frame| {
            rows.clone()
                .all(|y| cols.clone().all(|x| frame[(y * width + x) * 4 + 3] == 255))
        })
    };

    let uv_box = |u0: f32, v0: f32, u1: f32, v1: f32| [[u0, v0], [u1, v0], [u1, v1], [u0, v1]];
    let cases = [
        uv_box(0.0, 0.0, 1.0, 1.0),
        uv_box(0.0, 0.0, 0.5, 0.5),
        uv_box(0.5, 0.0, 1.0, 0.5),
        uv_box(0.5, 0.5, 1.0, 1.0),
        uv_box(0.0, 0.5, 0.5, 1.0),
        uv_box(2.0 / 16.0, 3.0 / 16.0, 3.0 / 16.0, 4.0 / 16.0),
        uv_box(3.0 / 16.0, 3.0 / 16.0, 4.0 / 16.0, 4.0 / 16.0),
        uv_box(0.5, 0.5, 0.5, 0.5),
        // A hole above-left of the box, which `D - B - C + A` underflowed on.
        uv_box(4.0 / 16.0, 4.0 / 16.0, 8.0 / 16.0, 8.0 / 16.0),
    ];
    for layer in [0u32, 1u32] {
        for uv in &cases {
            assert_eq!(
                sprites.region_opaque(layer, uv),
                linear_scan(layer, uv),
                "layer {layer} uv {uv:?}"
            );
        }
    }
    assert!(sprites.alpha_prefix[0].get().is_some());
    assert!(sprites.alpha_prefix[1].get().is_some());

    // `finish` drops the tables and later queries rebuild them.
    sprites.lay_out_with_budget(true, super::DEFAULT_TEXTURE_BUDGET);
    assert!(sprites.alpha_prefix[0].get().is_none());
    assert!(!sprites.region_opaque(0, &uv_box(0.0, 0.0, 0.5, 0.5)));
    assert!(sprites.region_opaque(0, &uv_box(0.5, 0.0, 1.0, 0.5)));

    // `show_as` drops the cached table when a layer's pixels change.
    sprites.show_as(0, 2);
    assert!(sprites.alpha_prefix[0].get().is_none());
    assert!(sprites.region_opaque(0, &uv_box(0.0, 0.0, 1.0, 1.0)));
}
