//! The HUD atlas limit follows the device's `max_texture_dimension_2d` up to
//! [`MAX_ATLAS_SIDE`] (issue #25629): every GPU used to be clamped to
//! [`MAX_ATLAS_SIZE`] (16384), so a high-resolution server pack whose
//! HUD/font sprites need more than a 16384 side failed the whole reload
//! instead of laying out up to the device's 32768, within 1 GiB of RGBA.
use super::*;

/// `count` 8192-wide HUD/font sheets: three to a 32768-wide shelf row, one to a
/// 16384-wide one (8192 + 1 + 8192 = 16385). The pixels are empty because the
/// layout reads only the sizes, and this many real texels would be hundreds of MiB.
fn sheets(count: u32) -> Vec<PackedImage> {
    (0..count)
        .map(|i| (format!("gui/container/big{i}"), 8192, 1024, Vec::new()))
        .collect()
}

#[test]
fn a_32768_device_lays_out_a_pack_past_the_16384_clamp_up_to_one_gib() {
    // A device reporting 32768 is no longer clamped to 16384: 21 sheets take seven
    // rows of a 32768x7936 atlas, just under 1 GiB.
    note_atlas_limit(32768);
    assert_eq!(atlas_limit(), 32768);
    let (width, _, glyph_region) =
        HudAtlas::layout(&sheets(21), &HashSet::new(), atlas_limit()).unwrap();
    assert_eq!(width, 32768);
    assert!((glyph_region + GLYPH_ROWS).next_multiple_of(ROW_STEP) == 7 * 1024 + 512 + 256);

    // One sheet more needs an eighth row, so 8960 rows: within the device's side but
    // past 1 GiB, so it takes the reducing fallbacks.
    assert!(HudAtlas::layout(&sheets(22), &HashSet::new(), atlas_limit()).is_err());

    // The first set still needs them on a 16384 device.
    note_atlas_limit(16384);
    assert_eq!(atlas_limit(), 16384);
    assert!(HudAtlas::layout(&sheets(21), &HashSet::new(), atlas_limit()).is_err());

    // Leave the fallback in place for whatever runs next.
    note_atlas_limit(MAX_ATLAS_SIZE);
}

/// A 32768² atlas is 4 GiB, which wrapped to 0 bytes in `u32`.
#[test]
fn atlas_bytes_stop_at_one_gib() {
    assert_eq!(atlas_bytes(16384, 16384), Some(1 << 30));
    assert_eq!(atlas_bytes(16384, 16385), None);
    assert_eq!(atlas_bytes(32768, 32768), None);
}

/// A server pack's own 1024 px model textures (#28004): world item models draw from this atlas,
/// and vanilla's blocks and items atlases stitch a texture whatever its size.
#[test]
fn a_packs_own_model_textures_are_packed_whatever_their_size() {
    let root = tempfile::tempdir().unwrap();
    for (name, w, h) in [("item/lobby/sign", 1024, 1024), ("block/banner", 2048, 16)] {
        let file = root
            .path()
            .join(format!("assets/minecraft/textures/{name}.png"));
        std::fs::create_dir_all(file.parent().unwrap()).unwrap();
        let mut encoder = png::Encoder::new(std::fs::File::create(file).unwrap(), w, h);
        encoder.set_color(png::ColorType::Rgba);
        let pixels = vec![255; (w * h * 4) as usize];
        let mut writer = encoder.write_header().unwrap();
        writer.write_image_data(&pixels).unwrap();
    }
    let source = ResourceSource::directory(root.path().to_path_buf());
    let atlas = HudAtlas::build_over(&source, &ResourceSource::default()).unwrap();
    for (name, w, h) in [("item/lobby/sign", 1024, 1024), ("block/banner", 2048, 16)] {
        let size = atlas.sprites.get(name).map(|rect| (rect.w, rect.h));
        assert_eq!(size, Some((w, h)), "{name}");
    }
}

/// More model texels than the budget: only the largest are decoded smaller, a texture and its
/// maps counting and shrinking as one.
#[test]
fn only_the_largest_model_textures_are_decoded_smaller_past_the_budget() {
    let texture = |name: &str, sizes: &[u32]| {
        let sizes: Vec<_> = sizes.iter().map(|&s| (s, s)).collect();
        (name.to_owned(), name.to_owned(), sizes)
    };
    // `mapped` is the smaller image, but the largest with its two maps.
    let textures = [
        texture("small", &[64]),
        texture("plain", &[1024]),
        texture("mapped", &[512, 2048, 2048]),
    ];
    let planned = model_reducing::decode_sizes(&textures, 4 * 1024 * 1024);
    assert_eq!(planned, HashMap::from([("mapped".to_owned(), 1)]));
    assert!(model_reducing::decode_sizes(&textures, 1 << 28).is_empty());
}

/// One texture too many: the largest model texture and the largest custom item texture give
/// way, and the others keep every texel.
#[test]
fn a_texture_that_does_not_fit_leaves_the_others_alone() {
    let image = |name: &str, side: u32, value: u8| {
        let pixels = vec![value; (side * side * 4) as usize];
        (name.to_owned(), side, side, pixels)
    };
    let mut images = vec![
        image("item/huge", 2048, 1),
        image("horizon_cit:wide", 1100, 2),
        image("item/sign", 256, 3),
        image("item/gem", 32, 4),
    ];
    let mut sizes = HashMap::new();
    HudAtlas::layout_shrinking_largest(
        &mut images,
        &mut Vec::new(),
        &mut sizes,
        &HashSet::from(["horizon_cit:wide".to_owned()]),
        |_| {
            ["item/huge", "item/sign", "item/gem"]
                .map(str::to_owned)
                .into()
        },
        &HashSet::new(),
        1024,
    )
    .unwrap();
    let mut got: Vec<_> = images.iter().map(|i| (i.0.as_str(), i.1)).collect();
    got.sort();
    assert_eq!(
        got,
        [("item/gem", 32), ("item/huge", 256), ("item/sign", 256)]
    );
    assert_eq!(
        sizes,
        HashMap::from([("item/huge".to_owned(), (2048, 2048))])
    );
}

/// Row 617 of 4864 comes back from its UV as 616.99994: cut off, the scan would start a row
/// too high and miss a glyph's last row, here the only one with its rightmost texel.
#[test]
fn rune_letter_widths_survive_a_row_the_uv_cannot_hold() {
    let (width, height, row) = (128u32, 4864u32, 617u32);
    let sheet = Rect {
        u0: 0.0,
        v0: row as f32 / height as f32,
        u1: 1.0,
        v1: (row + 128) as f32 / height as f32,
        w: 128,
        h: 128,
    };
    let mut pixels = vec![0u8; (width * height * 4) as usize];
    // `A` (0x41) is the second cell of the fifth row of 8x8 cells.
    let (x, y) = (8 + 6, row + 4 * 8 + 7);
    pixels[((y * width + x) * 4 + 3) as usize] = 255;
    let sprites = HashMap::from([("font/ascii_sga".to_owned(), sheet)]);
    assert_eq!(galactic_widths(&sprites, &pixels, width, height)[0x41], 7);
}
