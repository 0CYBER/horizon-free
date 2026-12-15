//! `GuiDraw::Triangles` through [`paint`]: per-corner ARGB colours, current pose and clip,
//! and whole-call refusal of non-finite corners (before or after the pose).
use super::{GuiDraw, GuiVertex, PoseOp, paint};
use crate::hud::{HudAtlas, HudBatch};

fn atlas() -> HudAtlas {
    HudAtlas::build(&crate::resource_source::ResourceSource::directory(
        "/nonexistent/horizon-test-assets".into(),
    ))
    .unwrap()
}

fn vertex(x: f32, y: f32, argb: u32) -> GuiVertex {
    GuiVertex { pos: [x, y], argb }
}

/// Each vertex's position and packed colour.
fn vertices(batch: &HudBatch) -> Vec<([f32; 2], u32)> {
    batch.vertices.iter().map(|v| (v.pos, v.color)).collect()
}

#[test]
fn shaded_triangles_land_in_the_batch_under_the_current_pose_with_packed_colours() {
    let atlas = atlas();
    let mut batch = HudBatch::scratch([854, 480]);
    let (red, green, blue) = (0x80FF_0000, 0xFF00_FF00, 0x4000_00FF);
    paint(
        &mut batch,
        &atlas,
        &[
            GuiDraw::Push(vec![PoseOp::Translate(10.0, 20.0), PoseOp::Scale(2.0, 3.0)]),
            GuiDraw::Triangles(vec![[
                vertex(1.0, 2.0, red),
                vertex(4.0, 2.0, green),
                vertex(1.0, 5.0, blue),
            ]]),
            GuiDraw::Pop,
        ],
    );
    // Literal packed RGBA expectations (not `abgr(..)`), so a red/blue swap in `abgr`
    // cannot pass by construction: red 0x80FF_0000 packs to 0x8000_00FF, blue to 0x40FF_0000.
    let a = ([12.0, 26.0], 0x8000_00FF);
    let b = ([18.0, 26.0], 0xFF00_FF00);
    let c = ([12.0, 35.0], 0x40FF_0000);
    assert_eq!(vertices(&batch), [a, b, c, a, c, c]);
}

#[test]
fn a_clipped_shaded_triangle_stays_in_the_clip_and_keeps_its_colour_ramp() {
    let atlas = atlas();
    let mut batch = HudBatch::scratch([854, 480]);
    let (top, bottom) = (0xFFFF_0000, 0x0000_00FF);
    paint(
        &mut batch,
        &atlas,
        &[GuiDraw::Triangles(vec![[
            vertex(0.0, 0.0, top),
            vertex(10.0, 0.0, top),
            vertex(0.0, 8.0, bottom),
        ]])],
    );
    batch.clip_since(0, 0.0, 0.0, 10.0, 4.0);
    assert!(!batch.vertices.is_empty());
    assert!(
        batch
            .vertices
            .iter()
            .all(|v| v.pos[0] >= 0.0 && v.pos[0] <= 10.0 && v.pos[1] >= 0.0 && v.pos[1] <= 4.0)
    );
    // The uncut corner keeps its literal packed colour: top is ARGB red 0xFFFF_0000,
    // packed RGBA 0xFF00_00FF (the midpoint below is red/blue-symmetric and cannot pin the swap).
    assert_eq!(
        batch
            .vertices
            .iter()
            .find(|v| v.pos == [0.0, 0.0])
            .expect("uncut corner at (0, 0)")
            .color,
        0xFF00_00FF
    );
    // Halfway down the vertical edge (0, 4), the colour is halfway between top and bottom.
    let mid = batch
        .vertices
        .iter()
        .find(|v| v.pos == [0.0, 4.0])
        .expect("cut vertex at (0, 4)")
        .color
        .to_le_bytes();
    for (g, w) in mid.into_iter().zip([128u8, 0, 128, 128]) {
        assert!(g.abs_diff(w) <= 1, "{mid:?} is not near {w}");
    }
}

#[test]
fn a_non_finite_corner_before_or_after_pose_refuses_the_whole_call() {
    let atlas = atlas();
    let mut batch = HudBatch::scratch([854, 480]);
    let valid = [
        vertex(0.0, 0.0, 0xFFFF_FFFF),
        vertex(10.0, 0.0, 0xFFFF_FFFF),
        vertex(0.0, 10.0, 0xFFFF_FFFF),
    ];
    // Second triangle has NaN: the first valid triangle in the same call must not draw.
    paint(
        &mut batch,
        &atlas,
        &[GuiDraw::Triangles(vec![
            valid,
            [
                vertex(f32::NAN, 0.0, 0xFFFF_FFFF),
                vertex(10.0, 0.0, 0xFFFF_FFFF),
                vertex(0.0, 10.0, 0xFFFF_FFFF),
            ],
        ])],
    );
    assert!(batch.vertices.is_empty());

    // Infinite input corner also refuses the whole call.
    paint(
        &mut batch,
        &atlas,
        &[GuiDraw::Triangles(vec![
            valid,
            [
                vertex(0.0, f32::INFINITY, 0xFFFF_FFFF),
                vertex(10.0, 0.0, 0xFFFF_FFFF),
                vertex(0.0, 10.0, 0xFFFF_FFFF),
            ],
        ])],
    );
    assert!(batch.vertices.is_empty());

    // Finite corner that overflows to infinity under the active pose refuses the whole call.
    paint(
        &mut batch,
        &atlas,
        &[
            GuiDraw::Push(vec![PoseOp::Scale(2.0, 1.0)]),
            GuiDraw::Triangles(vec![
                valid,
                [
                    vertex(f32::MAX, 0.0, 0xFFFF_FFFF),
                    vertex(10.0, 0.0, 0xFFFF_FFFF),
                    vertex(0.0, 10.0, 0xFFFF_FFFF),
                ],
            ]),
            GuiDraw::Pop,
        ],
    );
    assert!(batch.vertices.is_empty());
}
