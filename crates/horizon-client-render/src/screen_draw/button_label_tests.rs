use super::*;

fn atlas() -> HudAtlas {
    HudAtlas::build(&horizon_assets::resource_source::ResourceSource::directory(
        (std::path::Path::new("/nonexistent/horizon-test-assets")).to_owned(),
    ))
    .unwrap()
}
/// A label made of `n` copies of one letter.
fn label(n: usize) -> Text {
    Text::literal("W".repeat(n))
}
/// The calls of one button: its sprite, then (the scissor,) the label.
fn draw(m: &Measure, text: &Text, w: i32, now_ms: i64) -> Vec<Draw> {
    let mut out = Vec::new();
    button(&mut out, m, text, 10, 20, w, 20, true, false, now_ms);
    out
}
/// `WithInactiveMessage`: a disabled button's message is grey, not white.
#[test]
fn an_inactive_buttons_label_is_grey() {
    let atlas = atlas();
    let m = Measure(&atlas.font);
    let mut out = Vec::new();
    button(
        &mut out,
        &m,
        &Text::literal("Go"),
        10,
        20,
        100,
        20,
        false,
        false,
        0,
    );
    let color = out
        .iter()
        .find_map(|d| match d {
            Draw::Text { text, .. } => text.spans.iter().find_map(|s| s.style.color),
            _ => None,
        })
        .expect("the label is drawn with its inactive style");
    assert_eq!(color & 0xFF_FFFF, 0xA0_A0A0);
}
fn scissor_of(draws: &[Draw]) -> Option<[i32; 4]> {
    draws.iter().find_map(|d| match d {
        Draw::Scissor { x0, y0, x1, y1 } => Some([*x0, *y0, *x1, *y1]),
        _ => None,
    })
}
fn text_x(draws: &[Draw]) -> i32 {
    draws
        .iter()
        .find_map(|d| match d {
            Draw::Text { x, .. } => Some(*x),
            _ => None,
        })
        .expect("the label is drawn")
}
/// A button `overflow` px too narrow for `text`, whatever the font.
fn width_overflowing_by(m: &Measure, text: &Text, overflow: i32) -> i32 {
    m.width(text) - overflow + 4
}

/// `defaultScrollingHelper`: `pos` runs from the far end (`maxPosition`, at
/// time 0) to 0 at half the period (`max(maxPosition * 0.5, 3)` seconds)
/// and back, with `maxPosition / 2` a quarter of the way.
#[test]
fn the_offset_follows_the_vanilla_period_and_easing() {
    // 8 px over: a 4 s period. At 3 s the cosine is a hair below 0, so
    // `pos` is a hair below 4 and the `(int)` cast truncates it to 3.
    let at = |ms| scroll_offset(8, ms);
    assert_eq!(
        [at(0), at(1000), at(2000), at(3000), at(4000)],
        [8, 4, 0, 3, 8]
    );
    // 1 px over: the 3 s minimum period, so 1.5 s is the other end.
    assert_eq!([scroll_offset(1, 0), scroll_offset(1, 1500)], [1, 0]);
    // 40 px over: a 20 s period.
    assert_eq!(
        [
            scroll_offset(40, 0),
            scroll_offset(40, 5000),
            scroll_offset(40, 10000),
            scroll_offset(40, 20000)
        ],
        [40, 20, 0, 40]
    );
    // It never leaves [0, maxPosition], and the minimum period is 3 s even
    // for a tiny overflow.
    for max in 1..200 {
        for ms in (0..60_000).step_by(37) {
            let pos = scroll_offset(max, ms);
            assert!((0..=max).contains(&pos), "{max} {ms} {pos}");
        }
    }
    assert_eq!(scroll_offset(2, 1500), 0);
    // tools/test_pack_screen_parity.py runs vanilla's own
    // `defaultScrollingHelper` at fixed clocks for the scrolling labels.
}

/// The bug: a label wider than the button panicked in `i32::clamp`. Now it
/// is left-aligned, clipped to the button's contents and slides with the
/// clock, and every pixel of it stays inside that box.
#[test]
fn a_label_wider_than_its_button_scrolls_inside_its_box() {
    let atlas = atlas();
    let m = Measure(&atlas.font);
    let text = label(24);
    let w = width_overflowing_by(&m, &text, 8);
    let (left, right) = (10 + 2, 10 + w - 2);
    for (ms, x) in [(0, left - 8), (1000, left - 4), (2000, left)] {
        let draws = draw(&m, &text, w, ms);
        assert_eq!(scissor_of(&draws), Some([left, 20, right, 40]), "{ms}");
        assert_eq!(text_x(&draws), x, "{ms}");
        // The scissor wraps the text and nothing else.
        assert!(matches!(draws[1], Draw::Scissor { .. }));
        assert!(matches!(draws[2], Draw::Text { .. }));
        assert_eq!(draws[3], Draw::NoScissor);
        assert_eq!(draws.len(), 4);
        // Painted, no vertex of the label leaves the box.
        let mut batch = HudBatch::scratch([320, 240]);
        {
            let batch = &mut batch;
            let atlas = &atlas;
            let draws = &draws[1..];
            let tooltip = paint(batch, atlas, draws);
            paint_tooltip(batch, atlas, draws, tooltip);
        };
        assert!(!batch.vertices.is_empty());
        for v in &batch.vertices {
            assert!(
                (left as f32..=right as f32).contains(&v.pos[0])
                    && (20.0..=40.0).contains(&v.pos[1]),
                "{ms}: {:?}",
                v.pos
            );
        }
    }
}

/// A label as wide as the room is centred as before and takes no scissor;
/// one pixel more scrolls.
#[test]
fn the_scroll_starts_one_pixel_past_the_room() {
    let atlas = atlas();
    let m = Measure(&atlas.font);
    let text = label(10);
    let lw = m.width(&text);
    let fits = draw(&m, &text, lw + 4, 0);
    assert_eq!(scissor_of(&fits), None);
    assert_eq!(text_x(&fits), 10 + 2);
    assert_eq!(fits.len(), 2);
    let over = draw(&m, &text, lw + 3, 0);
    assert_eq!(scissor_of(&over), Some([12, 20, 10 + lw + 3 - 2, 40]));
    // maxPosition 1: the far end at time 0, the near one 1.5 s later.
    assert_eq!(text_x(&over), 12 - 1);
    assert_eq!(text_x(&draw(&m, &text, lw + 3, 1500)), 12);
}

/// A label that fits stays where it was: centred on the button.
#[test]
fn a_label_that_fits_is_centred() {
    let atlas = atlas();
    let m = Measure(&atlas.font);
    let text = label(6);
    let lw = m.width(&text);
    for w in [lw + 5, lw + 6, 150, 200] {
        let draws = draw(&m, &text, w, 12345);
        assert_eq!(scissor_of(&draws), None);
        let (left, right) = (10 + 2, 10 + w - 2);
        assert_eq!(text_x(&draws), (left + right) / 2 - lw / 2, "{w}");
    }
}

/// An empty label, and a button too narrow to hold anything (a 1-px one
/// has a negative room), neither panic nor draw outside it.
#[test]
fn empty_labels_and_tiny_buttons_do_not_panic() {
    let atlas = atlas();
    let m = Measure(&atlas.font);
    for text in [Text::empty(), label(1), label(30)] {
        for w in [-5, 0, 1, 2, 3, 4, 5, 150] {
            for ms in [0, 1, 1499, 1500, 123_456_789] {
                let draws = draw(&m, &text, w, ms);
                let mut batch = HudBatch::scratch([320, 240]);
                {
                    let batch = &mut batch;
                    let atlas = &atlas;
                    let draws = &draws;
                    let tooltip = paint(batch, atlas, draws);
                    paint_tooltip(batch, atlas, draws, tooltip);
                };
                if let Some([x0, _, x1, _]) = scissor_of(&draws) {
                    // Whatever scrolled is clipped to the (maybe empty) box.
                    for v in batch.vertices.iter().skip(sprite_vertices(&atlas, w)) {
                        assert!(
                            x1 <= x0 || (x0 as f32..=x1 as f32).contains(&v.pos[0]),
                            "{w} {ms}: {:?}",
                            v.pos
                        );
                    }
                }
            }
        }
    }
    // 4 px wide leaves no room: an empty label fits it (0 <= 0).
    assert_eq!(scissor_of(&draw(&m, &Text::empty(), 4, 0)), None);
    // 1 px wide: the room is -3 px, even an empty label overflows it.
    assert!(scissor_of(&draw(&m, &Text::empty(), 1, 0)).is_some());
}

/// The vertices of the button's sprite alone.
fn sprite_vertices(atlas: &HudAtlas, w: i32) -> usize {
    let mut batch = HudBatch::scratch([320, 240]);
    let mut out = Vec::new();
    sprite(&mut out, "widget/button", 10, 20, w, 20);
    {
        let batch = &mut batch;
        let draws = &out;
        let tooltip = paint(batch, atlas, draws);
        paint_tooltip(batch, atlas, draws, tooltip);
    };
    batch.vertices.len()
}
