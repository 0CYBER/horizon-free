use super::*;

fn quad(layer: u32, light: u32, corners: [([f32; 3], [f32; 2]); 4]) -> [Vertex; 4] {
    corners.map(|(pos, uv)| Vertex {
        pos,
        uv,
        layer,
        color: 0xFF20_40FF,
        light,
        ..bytemuck::Zeroable::zeroed()
    })
}

#[test]
fn a_beam_face_becomes_one_sprite_copy_per_repeat() {
    // `block_entity_render::beam`'s corner order: 0 and 3 at the end (v1), 1 and 2 at the
    // start (v2); the sprite's v range (0.25, height 0.5) in the light bytes.
    let wrap = (0.25f32 * 65535.0).round() as u32 | ((0.5f32 * 65535.0).round() as u32) << 16;
    let face = quad(
        6,
        wrap,
        [
            ([0.0, 3.0, 0.0], [0.9, 3.0]),
            ([0.0, 0.0, 0.0], [0.9, 0.0]),
            ([1.0, 0.0, 0.0], [0.1, 0.0]),
            ([1.0, 3.0, 0.0], [0.1, 3.0]),
        ],
    );
    let mut out = Vec::new();
    beam_segments(&face, &mut out);
    assert_eq!(out.len(), 12, "three repeats, three pieces");
    for (k, piece) in out.chunks(4).enumerate() {
        let (bottom, top) = (k as f32, k as f32 + 1.0);
        assert_eq!([piece[0].pos[1], piece[1].pos[1]], [top, bottom]);
        assert_eq!([piece[2].pos[1], piece[3].pos[1]], [bottom, top]);
        for v in piece {
            assert!((0.25 - 1e-4..=0.75 + 1e-4).contains(&v.uv[1]), "{:?}", v.uv);
            assert_eq!(v.layer, 0);
            assert_eq!(v.light, 0x0000_f0f0);
            assert_eq!(v.color, 0xFF20_40FF);
        }
        assert!((piece[0].uv[1] - 0.75).abs() < 1e-4 && (piece[1].uv[1] - 0.25).abs() < 1e-4);
        assert_eq!([piece[0].uv[0], piece[2].uv[0]], [0.9, 0.1]);
    }
}

#[test]
fn a_very_tall_beam_is_cut_into_at_most_64_pieces() {
    let face = quad(
        6,
        0xFFFF_0000,
        [
            ([0.0, 2000.0, 0.0], [1.0, 2000.0]),
            ([0.0, 0.0, 0.0], [1.0, 0.0]),
            ([1.0, 0.0, 0.0], [0.0, 0.0]),
            ([1.0, 2000.0, 0.0], [0.0, 2000.0]),
        ],
    );
    let mut out = Vec::new();
    beam_segments(&face, &mut out);
    assert!(out.len() / 4 <= 64, "{} pieces", out.len() / 4);
    let top = out.iter().map(|v| v.pos[1]).fold(f32::MIN, f32::max);
    let bottom = out.iter().map(|v| v.pos[1]).fold(f32::MAX, f32::min);
    assert_eq!(
        (bottom, top),
        (0.0, 2000.0),
        "the pieces still span the whole beam"
    );
}

#[test]
fn portal_faces_take_the_whole_portal_texture_at_full_light() {
    let mut face = quad(9, 0, [([0.0; 3], [0.0; 2]); 4]).to_vec();
    as_portal_texture(&mut face);
    let uvs: Vec<[f32; 2]> = face.iter().map(|v| v.uv).collect();
    assert_eq!(uvs, [[0.0, 0.0], [0.0, 1.0], [1.0, 1.0], [1.0, 0.0]]);
    assert!(
        face.iter()
            .all(|v| v.layer == 0 && v.color == 0xFFFF_FFFF && v.light == 0x0000_f0f0)
    );
}

#[test]
fn horizon_keeps_no_portal_or_beam_face_under_a_pack() {
    let mut run = Vec::new();
    for layer in [0, 6, 9, 10, 2] {
        run.extend(quad(layer, 0, [([0.0; 3], [0.0; 2]); 4]));
    }
    let mut rest = Vec::new();
    extend_without_portals(&mut rest, &run);
    let kept: Vec<u32> = rest.chunks(4).map(|q| q[0].layer).collect();
    assert_eq!(kept, [0, 2]);
}
