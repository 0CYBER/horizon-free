//! `GuiDraw::PlayerFace` through [`paint_translated_with_faces`]: face then hat layers, pose
//! transform, tint, vertical flip, default skin fallback for unknown UUIDs, and `draws_top`.
use super::{GuiDraw, GuiFaces, PoseOp, abgr, draws_top, paint, paint_translated_with_faces};
use crate::hud::{HudAtlas, HudBatch, Rect};

const LISTED_UUID: u128 = 0x1111_2222_3333_4444_5555_6666_7777_8888;
const UNKNOWN_UUID: u128 = 0x9999_aaaa_bbbb_cccc_dddd_eeee_ffff_0000;
const LISTED_SKIN: &str = "skins/listed_player_skin";

fn atlas_with_skins() -> HudAtlas {
    let mut atlas = HudAtlas::build(&crate::resource_source::ResourceSource::directory(
        "/nonexistent/horizon-test-assets".into(),
    ))
    .unwrap();
    let unit = Rect {
        u0: 0.0,
        v0: 0.0,
        u1: 1.0,
        v1: 1.0,
        w: 64,
        h: 64,
    };
    atlas.sprites.insert(LISTED_SKIN.into(), unit);
    atlas
        .sprites
        .insert(crate::tab_list::default_skin(UNKNOWN_UUID).into(), unit);
    atlas
}

struct StubFaces;
impl GuiFaces for StubFaces {
    fn face_skin(&mut self, uuid: u128) -> String {
        if uuid == LISTED_UUID {
            LISTED_SKIN.to_owned()
        } else {
            crate::tab_list::default_skin(uuid).to_owned()
        }
    }
}

#[test]
fn listed_player_face_draws_face_then_hat_with_pose_size_and_tint() {
    let atlas = atlas_with_skins();
    let mut batch = HudBatch::scratch([854, 480]);
    let tint = 0x80AA_BBCC;
    let draws = [
        GuiDraw::Push(vec![PoseOp::Translate(10.0, 20.0)]),
        GuiDraw::PlayerFace {
            uuid: LISTED_UUID,
            x: 4,
            y: 6,
            size: 12,
            hat: true,
            flip: false,
            color: tint,
        },
        GuiDraw::Pop,
    ];
    paint_translated_with_faces(&mut batch, &atlas, &draws, [2.0, 3.0], &mut StubFaces);

    // 2 quads (face, then hat) = 12 vertices.
    assert_eq!(batch.vertices.len(), 12);
    let expected_color = abgr(tint);
    for (quad_idx, quad) in batch.vertices.as_chunks::<6>().0.iter().enumerate() {
        let min_x = quad.iter().map(|v| v.pos[0]).fold(f32::INFINITY, f32::min);
        let max_x = quad
            .iter()
            .map(|v| v.pos[0])
            .fold(f32::NEG_INFINITY, f32::max);
        let min_y = quad.iter().map(|v| v.pos[1]).fold(f32::INFINITY, f32::min);
        let max_y = quad
            .iter()
            .map(|v| v.pos[1])
            .fold(f32::NEG_INFINITY, f32::max);
        assert_eq!((min_x, max_x, min_y, max_y), (16.0, 28.0, 29.0, 41.0));
        assert!(quad.iter().all(|v| v.color == expected_color));

        let min_u = quad.iter().map(|v| v.uv[0]).fold(f32::INFINITY, f32::min);
        let max_u = quad
            .iter()
            .map(|v| v.uv[0])
            .fold(f32::NEG_INFINITY, f32::max);
        let expected_u = if quad_idx == 0 {
            (8.0 / 64.0, 16.0 / 64.0)
        } else {
            (40.0 / 64.0, 48.0 / 64.0)
        };
        assert_eq!((min_u, max_u), expected_u);
    }
}

#[test]
fn hat_off_flip_unknown_uuid_default_skin_and_draws_top() {
    let atlas = atlas_with_skins();

    // Without hat: only the face quad is emitted, upright.
    let mut upright = HudBatch::scratch([854, 480]);
    let face_no_hat = [GuiDraw::PlayerFace {
        uuid: LISTED_UUID,
        x: 10,
        y: 20,
        size: 8,
        hat: false,
        flip: false,
        color: 0xFFFF_FFFF,
    }];
    paint_translated_with_faces(
        &mut upright,
        &atlas,
        &face_no_hat,
        [0.0, 0.0],
        &mut StubFaces,
    );
    assert_eq!(upright.vertices.len(), 6);
    assert_eq!(upright.vertices[0].uv[1], 8.0 / 64.0);
    assert_eq!(upright.vertices[2].uv[1], 16.0 / 64.0);

    // Flipped with hat: both quads have reversed V (16/64 at top, 8/64 at bottom).
    let mut flipped = HudBatch::scratch([854, 480]);
    let face_flipped = [GuiDraw::PlayerFace {
        uuid: LISTED_UUID,
        x: 10,
        y: 20,
        size: 8,
        hat: true,
        flip: true,
        color: 0xFFFF_FFFF,
    }];
    paint_translated_with_faces(
        &mut flipped,
        &atlas,
        &face_flipped,
        [0.0, 0.0],
        &mut StubFaces,
    );
    assert_eq!(flipped.vertices.len(), 12);
    for quad in flipped.vertices.as_chunks::<6>().0 {
        assert_eq!(quad[0].uv[1], 16.0 / 64.0);
        assert_eq!(quad[2].uv[1], 8.0 / 64.0);
    }

    // Unknown UUID still draws its default skin face instead of nothing.
    let mut unknown = HudBatch::scratch([854, 480]);
    let unknown_draw = [GuiDraw::PlayerFace {
        uuid: UNKNOWN_UUID,
        x: 0,
        y: 5,
        size: 16,
        hat: true,
        flip: false,
        color: 0xFFFF_FFFF,
    }];
    paint_translated_with_faces(
        &mut unknown,
        &atlas,
        &unknown_draw,
        [0.0, 0.0],
        &mut StubFaces,
    );
    assert_eq!(unknown.vertices.len(), 12);

    // Plain paint (no face source) skips PlayerFace; draws_top includes its y.
    let mut plain = HudBatch::scratch([854, 480]);
    paint(&mut plain, &atlas, &unknown_draw);
    assert!(plain.vertices.is_empty());
    assert_eq!(draws_top(&unknown_draw), Some(5));
}
