use super::*;

/// A quarter turn about a pivot (`translate`, then `rotate`, as a mod's compass needle
/// would push it) lays a fill's corners clockwise round that pivot on the screen.
#[test]
fn a_rotated_fill_turns_about_the_pivot() {
    let atlas = crate::hud::HudAtlas::build(&crate::resource_source::ResourceSource::directory(
        "/nonexistent/horizon-test-assets".into(),
    ))
    .unwrap();
    let mut batch = crate::hud::HudBatch::scratch([854, 480]);
    let draws = [
        GuiDraw::Push(vec![
            PoseOp::Translate(100.0, 50.0),
            PoseOp::Rotate(std::f32::consts::FRAC_PI_2),
        ]),
        GuiDraw::Fill {
            x0: 0,
            y0: 0,
            x1: 10,
            y1: 4,
            color: WHITE,
        },
        GuiDraw::Pop,
    ];
    paint(&mut batch, &atlas, &draws);
    let mut corners: Vec<[i32; 2]> = batch
        .vertices
        .iter()
        .map(|v| [v.pos[0].round() as i32, v.pos[1].round() as i32])
        .collect();
    corners.sort();
    corners.dedup();
    // (0,0) stays at the pivot, (10,0) goes 10 down, (0,4) 4 to the left.
    assert_eq!(corners, [[96, 50], [96, 60], [100, 50], [100, 60]]);
}
