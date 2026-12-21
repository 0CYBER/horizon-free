use super::*;

fn atlas() -> HudAtlas {
    HudAtlas::build(&horizon_assets::resource_source::ResourceSource::directory(
        std::path::PathBuf::from("/nonexistent/horizon-test-assets"),
    ))
    .unwrap()
}

/// The bounds of every quad's six vertices, in draw order.
fn quads(batch: &HudBatch) -> Vec<[f32; 4]> {
    batch
        .vertices
        .as_chunks::<6>()
        .0
        .iter()
        .map(|q| {
            let (mut x0, mut y0) = (f32::MAX, f32::MAX);
            let (mut x1, mut y1) = (f32::MIN, f32::MIN);
            for v in q {
                x0 = x0.min(v.pos[0]);
                y0 = y0.min(v.pos[1]);
                x1 = x1.max(v.pos[0]);
                y1 = y1.max(v.pos[1]);
            }
            [x0, y0, x1, y1]
        })
        .collect()
}

fn fill(x0: i32, y0: i32, x1: i32, y1: i32) -> Draw {
    Draw::Fill {
        x0,
        y0,
        x1,
        y1,
        color: -1,
    }
}

fn scissor(x0: i32, y0: i32, x1: i32, y1: i32) -> Draw {
    Draw::Scissor { x0, y0, x1, y1 }
}

/// `GuiGraphicsExtractor.ScissorStack.push`: a scissor inside another is
/// intersected with it (`ScreenRectangle.intersection`), and the outer one
/// still clips what is drawn after the inner one closes.
#[test]
fn a_nested_scissor_is_intersected_with_the_one_around_it() {
    let atlas = atlas();
    let mut batch = HudBatch::scratch([320, 240]);
    {
        let batch = &mut batch;
        let atlas = &atlas;
        let draws = &[
            scissor(10, 10, 100, 100),
            fill(0, 0, 200, 200),
            scissor(50, 50, 300, 300),
            fill(0, 0, 400, 400),
            Draw::NoScissor,
            fill(0, 0, 200, 200),
            Draw::NoScissor,
        ];
        let tooltip = paint(batch, atlas, draws);
        paint_tooltip(batch, atlas, draws, tooltip);
    };
    assert_eq!(
        quads(&batch),
        [
            [10.0, 10.0, 100.0, 100.0],
            [50.0, 50.0, 100.0, 100.0],
            [10.0, 10.0, 100.0, 100.0],
        ]
    );
}

/// A scissor with no scissor around it is cut to the screen, as
/// `ScissorStack.push` intersects with the screen while the stack is empty.
#[test]
fn a_scissor_wider_than_the_screen_is_cut_to_it() {
    let atlas = atlas();
    let mut batch = HudBatch::scratch([320, 240]);
    {
        let batch = &mut batch;
        let atlas = &atlas;
        let draws = &[
            scissor(-50, -50, 500, 500),
            fill(-100, -100, 600, 600),
            Draw::NoScissor,
        ];
        let tooltip = paint(batch, atlas, draws);
        paint_tooltip(batch, atlas, draws, tooltip);
    };
    assert_eq!(quads(&batch), [[0.0, 0.0, 320.0, 240.0]]);
}

/// A scissor that misses the one around it intersects to
/// `ScreenRectangle.empty()`: nothing inside it is drawn, and the outer
/// scissor takes over again when it closes.
#[test]
fn a_scissor_outside_the_one_around_it_draws_nothing() {
    let atlas = atlas();
    let mut batch = HudBatch::scratch([320, 240]);
    {
        let batch = &mut batch;
        let atlas = &atlas;
        let draws = &[
            scissor(10, 10, 50, 50),
            fill(0, 0, 200, 200),
            scissor(60, 60, 90, 90),
            fill(0, 0, 200, 200),
            Draw::NoScissor,
            fill(0, 0, 200, 200),
            Draw::NoScissor,
            fill(0, 0, 200, 200),
        ];
        let tooltip = paint(batch, atlas, draws);
        paint_tooltip(batch, atlas, draws, tooltip);
    };
    assert_eq!(
        quads(&batch),
        [
            [10.0, 10.0, 50.0, 50.0],
            [10.0, 10.0, 50.0, 50.0],
            [0.0, 0.0, 200.0, 200.0],
        ]
    );
}
