mod atlas;
mod text_and_batch;

use atlas::write_png;

#[test]
fn scale_one_filter_keeps_a_row_on_a_cell_boundary() {
    let mut pixels = vec![0; 24 * 24 * 4];
    for x in 0..24 {
        pixels[(24 + x) * 4..(24 + x) * 4 + 4].copy_from_slice(&[255, 255, 255, 255]);
    }
    let result = super::resample_rgba(&pixels, 24, 24, 16, 16);
    assert!(result.as_chunks::<4>().0.iter().any(|pixel| pixel[3] != 0));
}
use super::*;

#[test]
fn consecutive_blur_calls_keep_separate_snapshots() {
    let mut hud = HudBatch::scratch([640, 480]);
    hud.blur_region([5.0, 5.0, 40.0, 40.0], 0.0, 5.0);
    hud.blur_region([5.0, 5.0, 40.0, 40.0], 0.0, 5.0);
    assert_eq!(
        hud.blur_regions(0..u32::MAX).collect::<Vec<_>>(),
        [(0..6, 5.0), (6..12, 5.0)]
    );
}

#[test]
fn a_blur_region_is_clipped_and_appended_with_its_corners() {
    let mut hud = HudBatch::scratch([640, 480]);
    hud.blur_region([0.0, 0.0, 40.0, 20.0], 99.0, 5.0);
    let mut other = HudBatch::scratch([640, 480]);
    other.blur_region([0.0, 0.0, 40.0, 20.0], 4.0, 8.0);
    other.clip_since(0, 20.0, 0.0, 40.0, 20.0);
    hud.append(&mut other);
    let regions: Vec<_> = hud.blur_regions(0..u32::MAX).collect();
    assert_eq!(regions, [(0..6, 5.0), (6..12, 8.0)]);
    assert_eq!(hud.vertices[0].depth, 10.0, "the radius fits the height");
    // The cut quad's left edge is at the rectangle's centre.
    let cut = &hud.vertices[6..];
    assert!(
        cut.iter()
            .all(|v| v.pos[0] >= 20.0 && v.glint_uv == [20.0, 10.0])
    );
    assert!(cut.iter().all(|v| v.uv[0] == v.pos[0] - 20.0));
}

#[test]
fn an_appended_batch_keeps_its_scenes_apart() {
    let clip = [0, 0, 64, 64];
    let scene = |pass| Blend::DepthScene {
        clip,
        pass,
        overlay: None,
    };
    let mut hud = HudBatch::scratch([64, 64]);
    hud.next_scene_pass = 2;
    hud.blends.push((0..1, scene(0)));
    hud.blends.push((1..2, scene(1)));
    let mut draw = HudBatch::scratch([64, 64]);
    draw.blends.push((0..1, scene(0)));
    hud.append(&mut draw);
    let passes: Vec<u32> = hud
        .blends
        .iter()
        .filter_map(|(_, blend)| match blend {
            Blend::DepthScene { pass, .. } => Some(*pass),
            _ => None,
        })
        .collect();
    assert_eq!(passes, [0, 1, 2]);
    // The counter moves on, so a scene drawn after the merge is distinct too.
    assert_eq!(hud.next_scene_pass, 3);
}
#[test]
fn scratch_batch_ignores_view_settings() {
    let batch = HudBatch::scratch([960, 720]);
    let expected = horizon_client_input::window::GuiSize::new([960, 720], 0, false);
    assert_eq!(batch.scale, expected.scale as f32);
    assert_eq!([batch.width, batch.height], expected.size.map(|v| v as f32));
}
#[test]
fn scaled_text_grows_from_its_top_left_and_a_bad_scale_draws_nothing() {
    let atlas = test_atlas();
    let text = crate::text::Text::literal("FPS: 60");
    let bounds = |batch: &HudBatch| {
        batch.vertices.iter().fold(
            [
                f32::INFINITY,
                f32::INFINITY,
                f32::NEG_INFINITY,
                f32::NEG_INFINITY,
            ],
            |[a, b, c, d], v| {
                [
                    a.min(v.pos[0]),
                    b.min(v.pos[1]),
                    c.max(v.pos[0]),
                    d.max(v.pos[1]),
                ]
            },
        )
    };
    let mut plain = HudBatch::scratch([320, 240]);
    let width = plain.text_styled(&atlas, &text, 10.0, 20.0, u32::MAX, true);
    assert!(!plain.vertices.is_empty());
    assert!(width > 0.0);
    // Scale 1.0 is the unscaled draw, vertex for vertex.
    let mut same = HudBatch::scratch([320, 240]);
    let same_width = same.text_styled_scaled(&atlas, &text, 10.0, 20.0, u32::MAX, true, 1.0);
    assert_eq!(same_width, width);
    assert_eq!(
        same.vertices.iter().map(|v| v.pos).collect::<Vec<_>>(),
        plain.vertices.iter().map(|v| v.pos).collect::<Vec<_>>()
    );
    // Scale 2.0 doubles every offset from (10, 20), shadow included, and
    // the returned width.
    let mut big = HudBatch::scratch([320, 240]);
    let big_width = big.text_styled_scaled(&atlas, &text, 10.0, 20.0, u32::MAX, true, 2.0);
    assert_eq!(big_width, width * 2.0);
    assert_eq!(big.vertices.len(), plain.vertices.len());
    let [x0, y0, x1, y1] = bounds(&plain);
    assert_eq!(
        bounds(&big),
        [
            10.0 + (x0 - 10.0) * 2.0,
            20.0 + (y0 - 20.0) * 2.0,
            10.0 + (x1 - 10.0) * 2.0,
            20.0 + (y1 - 20.0) * 2.0,
        ]
    );
    for scale in [0.0, -1.0, f32::NAN, f32::INFINITY] {
        let mut batch = HudBatch::scratch([320, 240]);
        assert_eq!(
            batch.text_styled_scaled(&atlas, &text, 10.0, 20.0, u32::MAX, true, scale),
            0.0,
            "scale {scale}"
        );
        assert!(batch.vertices.is_empty(), "scale {scale}");
    }
}
#[test]
fn animated_texture_metadata_ignores_trailing_pack_signature() {
    let meta = r#"{"animation":{"frametime":2,"width":2,"height":2}}
// High Contrast pack signature"#;
    let animation = animation_of(Some(meta)).expect("the first JSON value is metadata");
    assert_eq!(animation.frame_size(8, 4), [2, 2]);
    let pixels = (0..8 * 4).flat_map(|i| [i as u8, 0, 0, 255]).collect();
    let (_, height, first) = first_frame((8, 4, pixels), Some(&animation));
    assert_eq!(height, 2);
    assert_eq!(first.len(), 2 * 2 * 4);
}

#[test]
fn object_skin_revision_tracks_changes_and_capacity_clear() {
    let mut atlas = HudAtlas::boot();
    atlas.set_object_skin("name:player".into(), "skins/server".into());
    let revision = atlas.object_skins_revision;
    atlas.set_object_skin("name:player".into(), "skins/server".into());
    assert_eq!(atlas.object_skins_revision, revision);
    atlas.set_object_skin("name:player".into(), "skins/inline".into());
    assert_ne!(atlas.object_skins_revision, revision);
    for i in 1..1024 {
        atlas.set_object_skin(format!("name:{i}"), "skins/server".into());
    }
    let revision = atlas.object_skins_revision;
    atlas.set_object_skin("name:overflow".into(), "skins/server".into());
    assert_ne!(atlas.object_skins_revision, revision);
    assert_eq!(atlas.object_skins.len(), 1);
    let revision = atlas.object_skins_revision;
    atlas.clear_object_skins();
    assert_ne!(atlas.object_skins_revision, revision);
    assert!(atlas.object_skins.is_empty());
}

/// The mod image slot and the dynamic texture page are paid only by a game with a client
/// mod loaded; no sprite name reaches the page.
#[test]
fn the_mod_image_slot_exists_only_when_a_mod_is_loaded() {
    let root = Path::new("/nonexistent/horizon-test-assets");
    let plain = HudAtlas::build(&horizon_assets::resource_source::ResourceSource::directory(
        root.to_path_buf(),
    ))
    .unwrap();
    assert!(!plain.sprites.contains_key(MOD_IMAGE_SPRITE));
    let with_mod = HudAtlas::build_over_with_image(
        &horizon_assets::resource_source::ResourceSource::directory(root.to_path_buf()),
        &horizon_assets::resource_source::ResourceSource::directory(root.to_path_buf()),
        true,
    )
    .unwrap();
    assert!(with_mod.sprites.contains_key(MOD_IMAGE_SPRITE));
}

#[test]
fn dumping_the_atlas_writes_its_pixels_and_sprite_rects() {
    let root = std::env::temp_dir().join("horizon-atlas-dump-test");
    let _ = fs::remove_dir_all(&root);
    let pixels: Vec<u8> = (0..4u8).flat_map(|i| [i, 0, 0, 255]).collect();
    let rect = |u0: f32, v0: f32| Rect {
        u0,
        v0,
        u1: u0 + 0.5,
        v1: v0 + 0.5,
        w: 8,
        h: 8,
    };
    let sprites = HashMap::from([
        ("particle/smoke".to_string(), rect(0.5, 0.0)),
        ("gui/sprites/bars/experience".to_string(), rect(0.0, 0.5)),
    ]);
    let path = dump_atlas(
        &root,
        "minecraft_textures_atlas_gui",
        2,
        2,
        &pixels,
        &sprites,
    )
    .expect("the dump writes");
    assert_eq!(path, root.join("minecraft_textures_atlas_gui.png"));
    let written = fs::read(&path).expect("the PNG is there");
    let (width, height, rgba) = decode_bytes(&written).expect("the PNG decodes");
    assert_eq!((width, height), (2, 2));
    assert_eq!(rgba, pixels);
    // Sorted by sprite name, rects in texels, as `dumpSpriteNames` writes them.
    let mut expected = String::from("gui/sprites/bars/experience\tx=0\ty=1\tw=1\th=1\n");
    expected.push_str("particle/smoke\tx=1\ty=0\tw=1\th=1\n");
    assert_eq!(
        fs::read_to_string(root.join("minecraft_textures_atlas_gui.txt")).unwrap(),
        expected
    );
    // A build with no texels in hand writes no file at all.
    let empty = dump_atlas(&root, "empty", 2, 2, &[], &sprites);
    assert!(empty.is_err());
    assert!(!root.join("empty.png").exists());
    let _ = fs::remove_dir_all(&root);
}

#[test]
fn image_formats_are_told_apart_by_their_leading_bytes() {
    let png = [0x89, b'P', b'N', b'G', 0x0D, 0x0A, 0x1A, 0x0A, 0, 0];
    assert!(matches!(ImageFormat::sniff(&png), Some(ImageFormat::Png)));
    // RIFF with a WEBP tag at byte 8; RIFF alone is not enough (WAV is
    // RIFF too).
    let mut webp = b"RIFF    WEBPVP8 ".to_vec();
    assert!(matches!(ImageFormat::sniff(&webp), Some(ImageFormat::WebP)));
    webp[8..12].copy_from_slice(b"WAVE");
    assert!(ImageFormat::sniff(&webp).is_none());
    assert!(matches!(
        ImageFormat::sniff(&[0xFF, 0xD8, 0xFF, 0xE0]),
        Some(ImageFormat::Jpeg)
    ));
    // Too short to be any of them, and plainly something else.
    assert!(ImageFormat::sniff(b"RIFF").is_none());
    assert!(ImageFormat::sniff(b"").is_none());
    assert!(ImageFormat::sniff(b"<html>").is_none());
}

#[test]
fn a_fetched_image_may_not_claim_more_than_4096_squared() {
    assert!(check_fetched_size(4096, 4096).is_ok());
    assert!(check_fetched_size(4097, 4096).is_err());
    assert!(check_fetched_size(16_383, 16_383).is_err());
}

fn rgba_encoder<W: std::io::Write>(out: W, width: u32, height: u32) -> png::Encoder<'static, W> {
    let mut encoder = png::Encoder::new(out, width, height);
    encoder.set_color(png::ColorType::Rgba);
    encoder.set_depth(png::BitDepth::Eight);
    encoder
}

fn encoded_rgba(width: u32, height: u32, pixels: &[u8]) -> Vec<u8> {
    let mut encoded = Vec::new();
    let mut writer = rgba_encoder(&mut encoded, width, height)
        .write_header()
        .unwrap();
    writer.write_image_data(pixels).unwrap();
    writer.finish().unwrap();
    encoded
}

/// A fetched PNG is refused by the size its own header claims, before the
/// reader makes the pixel buffer: a few hundred bytes of payload would
/// otherwise ask for 64 MiB or much more.
#[test]
fn a_fetched_png_is_refused_by_the_size_its_header_claims() {
    let mut encoded = encoded_rgba(2, 2, &[7; 16]);
    assert!(matches!(
        ImageFormat::sniff(&encoded),
        Some(ImageFormat::Png)
    ));
    assert_eq!(
        decode_image_bytes(&encoded).expect("a small PNG decodes").0,
        2
    );

    // The same image, its IHDR claiming one pixel row past the limit: the
    // CRC is ignored on purpose, so this stands in for a hostile header.
    let ihdr = encoded.windows(4).position(|w| w == b"IHDR").expect("IHDR");
    encoded[ihdr + 4..ihdr + 8].copy_from_slice(&4097u32.to_be_bytes());
    encoded[ihdr + 8..ihdr + 12].copy_from_slice(&4096u32.to_be_bytes());
    let refused = decode_image_bytes(&encoded).expect_err("the size is refused");
    assert!(
        refused.to_string().contains("too large to decode"),
        "{refused}"
    );
}

/// Only the network path reads WebP and JPEG: a resource pack's texture
/// stays PNG-only, as vanilla's `NativeImage.read` is.
#[test]
fn decode_bytes_stays_png_only() {
    let jpeg = [0xFF, 0xD8, 0xFF, 0xE0, 0, 0x10];
    assert!(decode_bytes(&jpeg).is_err());
    let webp = b"RIFF\x00\x00\x00\x00WEBPVP8 ";
    assert!(decode_bytes(webp).is_err());
}

/// A pack PNG of a few dozen bytes whose header claims one row more than a full atlas would
/// make the decoder reserve 1 GiB; it is refused from its header, with nothing reserved.
#[test]
fn decode_bytes_refuses_a_png_claiming_a_huge_size() {
    let error = decode_bytes(&claimed_size_png(16_385, 16_384)).unwrap_err();
    assert!(
        error.to_string().contains("16385x16384 PNG is larger"),
        "{error}"
    );
}

#[test]
fn png_sizes_are_bounded_by_a_full_atlas() {
    let texels = MAX_ATLAS_SIZE * MAX_ATLAS_SIZE;
    assert_eq!(check_png_size(MAX_ATLAS_SIZE, MAX_ATLAS_SIZE), Ok(()));
    assert_eq!(check_png_size(16, texels / 16), Ok(()));
    assert_eq!(check_png_size(texels, 1), Ok(()));
    assert!(check_png_size(MAX_ATLAS_SIZE + 1, MAX_ATLAS_SIZE).is_err());
    assert!(check_png_size(texels + 1, 1).is_err());
    assert!(check_png_size(u32::MAX, u32::MAX).is_err());
}

/// A strip of 16x16 frames longer than any texture side holds about 2 MiB and loads.
#[test]
fn decode_bytes_reads_a_strip_longer_than_any_texture_side() {
    let height = crate::atlas_sources::MAX_SPRITE_SIDE as u32 + 16;
    let (width, read_height, rgba) = decode_bytes(&grey_png(16, height)).unwrap();
    assert_eq!((width, read_height), (16, height));
    assert_eq!(rgba.len(), 16 * height as usize * 4);
    assert_eq!(rgba[..4], [128, 128, 128, 255]);
}

/// A HUD sprite's first frame whose square no atlas holds keeps the whole image, as frame
/// metadata that doesn't fit does; an ordinary strip gives its first square frame.
#[test]
fn a_first_frame_too_large_to_square_keeps_the_image() {
    let wide = AnimationMetadata::from_json(r#"{"width":16385,"height":1}"#).unwrap();
    let image = (16_385, 2, vec![7; 16_385 * 2 * 4]);
    let (w, h, pixels) = first_frame(image, Some(&wide));
    assert_eq!((w, h, pixels.len()), (16_385, 2, 16_385 * 2 * 4));
    let strip = AnimationMetadata::from_json("{}").unwrap();
    let (w, h, pixels) = first_frame((16, 32, vec![7; 16 * 32 * 4]), Some(&strip));
    assert_eq!((w, h, pixels.len()), (16, 16, 16 * 16 * 4));
}

#[test]
fn decode_bytes_ignores_crc_checksum_error() {
    let mut encoded = encoded_rgba(
        2,
        2,
        &[
            255, 0, 0, 255, 0, 255, 0, 255, 0, 0, 255, 255, 255, 255, 255, 255,
        ],
    );
    let idat_pos = encoded
        .windows(4)
        .position(|w| w == b"IDAT")
        .expect("IDAT chunk");
    let len = u32::from_be_bytes([
        encoded[idat_pos - 4],
        encoded[idat_pos - 3],
        encoded[idat_pos - 2],
        encoded[idat_pos - 1],
    ]) as usize;
    let crc_pos = idat_pos + 4 + len;
    encoded[crc_pos] ^= 0xFF;

    let (w, h, rgba) = decode_bytes(&encoded).expect("should decode despite bad CRC");
    assert_eq!(w, 2);
    assert_eq!(h, 2);
    assert_eq!(rgba.len(), 16);
}

#[test]
fn decode_bytes_ignores_a_bad_ihdr_checksum() {
    let mut encoded = encoded_rgba(2, 2, &[7; 16]);
    // The IHDR chunk's CRC is the 4 bytes after its 13 data bytes.
    let ihdr = encoded.windows(4).position(|w| w == b"IHDR").unwrap();
    encoded[ihdr + 4 + 13] ^= 0xFF;
    let (w, h, rgba) = decode_bytes(&encoded).expect("a bad IHDR CRC decodes, as stb_image's");
    assert_eq!((w, h, rgba.len()), (2, 2, 16));
}

/// `clip_since` as it was: every quad taken out, and what is kept of each put back.
fn clip_by_copy(batch: &mut HudBatch, start: usize, x0: f32, y0: f32, x1: f32, y1: f32) {
    let quads: Vec<[HudVertex; 6]> = batch.vertices[start..].as_chunks::<6>().0.to_vec();
    batch.vertices.truncate(start);
    let mut moved = Vec::new();
    for q in quads {
        moved.push(batch.vertices.len() as u32);
        let corners = [q[0], q[1], q[2], q[5]];
        let (mut x_lo, mut x_hi) = (f32::INFINITY, f32::NEG_INFINITY);
        let (mut y_lo, mut y_hi) = (f32::INFINITY, f32::NEG_INFINITY);
        for v in &corners {
            x_lo = x_lo.min(v.pos[0]);
            x_hi = x_hi.max(v.pos[0]);
            y_lo = y_lo.min(v.pos[1]);
            y_hi = y_hi.max(v.pos[1]);
        }
        let find = |x: f32, y: f32| corners.iter().find(|v| v.pos == [x, y]).copied();
        let rect = (
            find(x_lo, y_lo),
            find(x_hi, y_lo),
            find(x_hi, y_hi),
            find(x_lo, y_hi),
        );
        let (Some(tl), Some(tr), Some(br), Some(bl)) = rect else {
            for tri in [[q[0], q[1], q[2]], [q[3], q[4], q[5]]] {
                let area = (tri[1].pos[0] - tri[0].pos[0]) * (tri[2].pos[1] - tri[0].pos[1])
                    - (tri[2].pos[0] - tri[0].pos[0]) * (tri[1].pos[1] - tri[0].pos[1]);
                if area == 0.0 {
                    continue;
                }
                let mut poly = tri.to_vec();
                for (axis, limit, keep_below) in
                    [(0, x0, false), (0, x1, true), (1, y0, false), (1, y1, true)]
                {
                    poly = clip_polygon(&poly, axis, limit, keep_below);
                }
                for i in 1..poly.len().saturating_sub(1) {
                    let (a, b, c) = (poly[0], poly[i], poly[i + 1]);
                    batch.vertices.extend_from_slice(&[a, b, c, a, c, c]);
                }
            }
            continue;
        };
        let (cx0, cy0) = (x_lo.max(x0), y_lo.max(y0));
        let (cx1, cy1) = (x_hi.min(x1), y_hi.min(y1));
        if cx0 >= cx1 || cy0 >= cy1 {
            continue;
        }
        let t = |p: f32, lo: f32, hi: f32| if hi == lo { 0.0 } else { (p - lo) / (hi - lo) };
        let corner = |x, y| {
            clip_corner::clip_corner(
                [tl, tr, br, bl],
                [x, y],
                [t(x, x_lo, x_hi), t(y, y_lo, y_hi)],
            )
        };
        let c = [
            corner(cx0, cy0),
            corner(cx1, cy0),
            corner(cx1, cy1),
            corner(cx0, cy1),
        ];
        batch.vertices.extend([0, 1, 2, 0, 2, 3].map(|i| c[i]));
    }
    moved.push(batch.vertices.len() as u32);
    let at = |v: u32| moved[((v as usize).saturating_sub(start) / 6).min(moved.len() - 1)];
    for (range, _) in &mut batch.blends {
        if range.start as usize >= start {
            *range = at(range.start)..at(range.end);
        }
    }
    batch.blends.retain(|(range, _)| !range.is_empty());
}

#[test]
fn a_clip_in_place_is_the_clip_by_copy() {
    let mut seed = 0x2545_f491_u64;
    let mut next = move || {
        seed ^= seed << 13;
        seed ^= seed >> 7;
        seed ^= seed << 17;
        (seed >> 11) as f32 / (1u64 << 53) as f32
    };
    let vertex = |x: f32, y: f32, color: u32| HudVertex {
        pos: [x, y],
        uv: [x / 64.0, y / 64.0],
        color,
        depth: 0.0,
        glint_uv: [0.0, 0.0],
        cit_tint: u32::MAX,
        text: 0,
    };
    for case in 0..80 {
        let mut batch = HudBatch::scratch([854, 480]);
        let start = (next() * 3.0) as usize * 6;
        for _ in 0..start {
            batch.vertices.push(vertex(-500.0, -500.0, 1));
        }
        let quads = 1 + (next() * 24.0) as usize;
        for i in 0..quads {
            let (x, y) = (next() * 120.0 - 10.0, next() * 120.0 - 10.0);
            let (w, h) = (next() * 40.0 + 1.0, next() * 40.0 + 1.0);
            let color = i as u32;
            let c = [
                vertex(x, y, color),
                vertex(x + w, y, color),
                vertex(x + w, y + h, color),
                vertex(x, y + h, color),
            ];
            let q = [0, 1, 2, 0, 2, 3].map(|k| c[k]);
            batch.vertices.extend_from_slice(&q);
        }
        let len = batch.vertices.len() as u32;
        batch.blends.push((start as u32..len, Blend::Alpha));
        let mut by_copy = HudBatch::scratch([854, 480]);
        by_copy.vertices = batch.vertices.clone();
        by_copy.blends = batch.blends.clone();
        batch.clip_since(start, 10.0, 10.0, 80.0, 80.0);
        clip_by_copy(&mut by_copy, start, 10.0, 10.0, 80.0, 80.0);
        let bytes = |b: &HudBatch| bytemuck::cast_slice::<HudVertex, u8>(&b.vertices).to_vec();
        assert!(bytes(&batch) == bytes(&by_copy), "case {case}: vertices");
        assert_eq!(batch.blends, by_copy.blends, "case {case}: blends");
    }
}

#[test]
fn clipping_growth_keeps_following_quads_and_their_blends() {
    let uv = [[0.0, 0.0], [1.0, 0.0], [1.0, 1.0], [0.0, 1.0]];
    let outside = [[20.0, 1.0], [22.0, 1.0], [22.0, 3.0], [20.0, 3.0]];
    let inside = [[10.0, 1.0], [12.0, 1.0], [12.0, 3.0], [10.0, 3.0]];
    let triangle = [[0.0, 0.0], [16.0, 0.0], [0.0, 16.0], [0.0, 16.0]];
    for discard_first in [false, true] {
        let mut batch = HudBatch::scratch([320, 240]);
        let mut draw = |corners, color, blend| {
            let start = batch.vertices.len();
            batch.quad(corners, uv, color);
            batch.blend_since(start, blend);
        };
        // The cut triangle emits 12 vertices. A discarded first quad leaves six slots
        // for its growth, otherwise clipping must move the unread quads out of the way.
        if discard_first {
            draw(outside, 0xff00_00ff, Blend::Picture(1));
        }
        draw(triangle, 0xff00_ff00, Blend::Additive);
        draw(inside, 0xff00_ffff, Blend::Invert);
        draw(outside, 0xffff_0000, Blend::Picture(2));

        let mut by_copy = HudBatch::scratch([320, 240]);
        by_copy.vertices = batch.vertices.clone();
        by_copy.blends = batch.blends.clone();
        batch.clip_since(0, -1.0, -1.0, 17.0, 4.0);
        clip_by_copy(&mut by_copy, 0, -1.0, -1.0, 17.0, 4.0);
        assert_eq!(
            bytemuck::cast_slice::<HudVertex, u8>(&batch.vertices),
            bytemuck::cast_slice::<HudVertex, u8>(&by_copy.vertices),
            "discard_first={discard_first}"
        );
        assert_eq!(
            batch.blends, by_copy.blends,
            "discard_first={discard_first}"
        );
        assert_eq!(batch.vertices.len(), 18);
        assert_eq!(
            batch.blends,
            [(0..12, Blend::Additive), (12..18, Blend::Invert)]
        );
    }
}

#[test]
fn clipping_in_place_preserves_every_vertex_inside_the_clip() {
    const QUADS: usize = 4000;
    let vertex = |x: f32, y: f32| HudVertex {
        pos: [x, y],
        uv: [0.0, 0.0],
        color: 1,
        depth: 0.0,
        glint_uv: [0.0, 0.0],
        cit_tint: u32::MAX,
        text: 0,
    };
    let fill = || {
        let mut batch = HudBatch::scratch([854, 480]);
        for i in 0..QUADS {
            let x = (i % 80) as f32;
            let y = (i / 80) as f32;
            let c = [
                vertex(x, y),
                vertex(x + 0.5, y),
                vertex(x + 0.5, y + 0.5),
                vertex(x, y + 0.5),
            ];
            batch.vertices.extend([0, 1, 2, 0, 2, 3].map(|k| c[k]));
        }
        batch
    };
    let bytes = |b: &HudBatch| bytemuck::cast_slice::<HudVertex, u8>(&b.vertices).to_vec();
    let mut left = fill();
    let mut right = fill();
    left.clip_since(0, 0.0, 0.0, 100.0, 100.0);
    clip_by_copy(&mut right, 0, 0.0, 0.0, 100.0, 100.0);
    assert_eq!(bytes(&left), bytes(&right));
    assert_eq!(left.vertices.len(), QUADS * 6);
}

#[test]
fn clip_since_keeps_the_visible_part_of_a_straddling_triangle() {
    let mut batch = HudBatch::scratch([320, 240]);
    let start = batch.vertices.len();
    // A right triangle (a quad `a, b, c, c`) whose centre lies outside the rect.
    batch.quad(
        [[0.0, 0.0], [16.0, 0.0], [0.0, 16.0], [0.0, 16.0]],
        [[0.0, 0.0], [1.0, 0.0], [0.0, 1.0], [0.0, 1.0]],
        u32::MAX,
    );
    batch.clip_since(start, 0.0, 0.0, 16.0, 4.0);
    assert!(!batch.vertices.is_empty());
    assert!(batch.vertices.iter().all(|v| v.pos[1] <= 4.0));
    let area: f32 = batch
        .vertices
        .as_chunks::<3>()
        .0
        .iter()
        .map(|t| {
            ((t[1].pos[0] - t[0].pos[0]) * (t[2].pos[1] - t[0].pos[1])
                - (t[2].pos[0] - t[0].pos[0]) * (t[1].pos[1] - t[0].pos[1]))
                .abs()
                / 2.0
        })
        .sum();
    // Rows 0..4 of the triangle: 16 * 16 / 2 - 12 * 12 / 2.
    assert!((area - 56.0).abs() < 1e-3, "{area}");
}

#[test]
fn clip_since_moves_blend_ranges_with_their_vertices() {
    let mut batch = HudBatch::scratch([320, 240]);
    let start = batch.vertices.len();
    let tri = |batch: &mut HudBatch, y: f32| {
        batch.quad(
            [[0.0, y], [8.0, y], [0.0, y + 8.0], [0.0, y + 8.0]],
            [[0.0; 2]; 4],
            u32::MAX,
        );
    };
    tri(&mut batch, 100.0); // outside, dropped
    let foil = batch.vertices.len();
    tri(&mut batch, 0.0); // straddles the bottom edge
    batch.blend_since(foil, Blend::Additive);
    batch.clip_since(start, 0.0, 0.0, 16.0, 4.0);
    assert_eq!(
        batch.blends,
        [(0..batch.vertices.len() as u32, Blend::Additive)]
    );
}

#[test]
fn clip_since_keeps_the_depth_of_an_item_or_scene_face() {
    let mut batch = HudBatch::scratch([320, 240]);
    let start = batch.vertices.len();
    // Two axis-aligned model faces at different depths, as an item model or a
    // `draw_scene` picture leaves them after `depth_since`.
    let uv = [[0.0, 0.0], [1.0, 0.0], [1.0, 1.0], [0.0, 1.0]];
    batch.quad_3d(
        [
            [0.0, 0.0, 1.0],
            [8.0, 0.0, 1.0],
            [8.0, 8.0, 1.0],
            [0.0, 8.0, 1.0],
        ],
        uv,
        u32::MAX,
    );
    batch.quad_3d(
        [
            [2.0, 2.0, 3.0],
            [6.0, 2.0, 3.0],
            [6.0, 6.0, 5.0],
            [2.0, 6.0, 5.0],
        ],
        uv,
        u32::MAX,
    );
    batch.depth_since(start, [0.0, 0.0, 320.0, 240.0]);
    let before = batch.vertices.clone();
    assert!(before.iter().any(|v| v.depth > 0.0));
    // A clip containing both faces leaves every attribute as it was.
    batch.clip_since(start, 0.0, 0.0, 16.0, 16.0);
    assert_eq!(batch.vertices.len(), before.len());
    for (v, w) in batch.vertices.iter().zip(&before) {
        assert_eq!((v.pos, v.color, v.text), (w.pos, w.color, w.text));
        let near = |a: f32, b: f32| (a - b).abs() < 1e-6;
        assert!(near(v.depth, w.depth), "depth {} vs {}", v.depth, w.depth);
        assert!(near(v.uv[0], w.uv[0]) && near(v.uv[1], w.uv[1]));
    }
    // A clip cutting the sloped face keeps its depth across the cut.
    batch.clip_since(start, 0.0, 0.0, 16.0, 4.0);
    let sloped: Vec<_> = batch.vertices[6..]
        .iter()
        .map(|v| (v.pos[1], v.depth))
        .collect();
    let at = |y: f32| before[6..].iter().find(|v| v.pos[1] == y).unwrap().depth;
    for (y, depth) in sloped {
        let want = at(2.0) + (at(6.0) - at(2.0)) * (y - 2.0) / 4.0;
        assert!((depth - want).abs() < 1e-6, "y {y}: {depth} vs {want}");
    }
}
