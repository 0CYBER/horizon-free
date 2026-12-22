//! Shapes whose corners are cut in pixel steps, like the sky's art (docs/design-system.md, "Night").
//! The fill is rectangles that don't overlap, so a translucent plate keeps one opacity. There is
//! no stroke: plates sit flush, with no outline. One canvas paints them all: a plate costs two
//! elements, however many steps it has.
use crate::theme::night::{self, Night};
use gpui::{canvas, div, point, prelude::*, px, rgba, Bounds, Div, Pixels, Rgba};

/// `c` at opacity `a`.
pub fn alpha(c: u32, a: f32) -> Rgba {
    rgba(c << 8 | (a * 255.).round() as u32)
}

/// A plate: `card` at its opacity, each corner cut in two [`night::PIXEL_CORNER`] steps. Its content goes in as children, as on any div.
pub fn plate(n: &Night) -> Div {
    // The glass look has no stepped corners: a glass plate round at 16.
    if crate::glass_ui::on() {
        return crate::glass::plate(horizon_theme::glass::radius::POPOVER);
    }
    cut(night::PIXEL_CORNER, 2, Some(alpha(n.card, n.card_alpha)))
}

/// A box of any size whose corners are cut in `steps` steps of `step` px, `fill` inside.
pub fn cut(step: f32, steps: usize, fill: Option<Rgba>) -> Div {
    let quads: Vec<_> = fill
        .into_iter()
        .flat_map(|c| fill_rects(step, steps).into_iter().map(move |r| (r, c)))
        .collect();
    div().relative().child(
        canvas(
            |_, _, _| {},
            move |bounds, (), window, _| {
                for (r, c) in quads {
                    window.paint_quad(gpui::fill(r.within(bounds), c));
                }
            },
        )
        .absolute()
        .top_0()
        .left_0()
        .size_full(),
    )
}

/// A distance from the box's start (left, top) or end (right, bottom) edge.
#[derive(Clone, Copy, Debug)]
enum Edge {
    Start(f32),
    End(f32),
}

/// A rectangle between two vertical and two horizontal edges, for a box whose size isn't known yet.
#[derive(Clone, Copy, Debug)]
struct Rect {
    x: (Edge, Edge),
    y: (Edge, Edge),
}

impl Rect {
    /// Measured from the corner that `right` and `bottom` name: `x`, `y` from it, `w` × `h`.
    fn at(right: bool, bottom: bool, x: f32, y: f32, w: f32, h: f32) -> Rect {
        let span = |far: bool, a: f32, len: f32| {
            if far {
                (Edge::End(a + len), Edge::End(a))
            } else {
                (Edge::Start(a), Edge::Start(a + len))
            }
        };
        Rect {
            x: span(right, x, w),
            y: span(bottom, y, h),
        }
    }

    /// A band `h` tall, `y` from the top (or bottom), `inset` from both sides.
    fn across(inset: f32, bottom: bool, y: f32, h: f32) -> Rect {
        let mut r = Rect::at(false, bottom, 0., y, 0., h);
        r.x = (Edge::Start(inset), Edge::End(inset));
        r
    }

    /// Where it falls in a box with these bounds.
    fn within(self, b: Bounds<Pixels>) -> Bounds<Pixels> {
        let span = |(from, to): (Edge, Edge), start: Pixels, len: Pixels| {
            let at = |e| match e {
                Edge::Start(a) => start + px(a),
                Edge::End(a) => start + len - px(a),
            };
            (at(from), at(to))
        };
        let (left, right) = span(self.x, b.origin.x, b.size.width);
        let (top, bottom) = span(self.y, b.origin.y, b.size.height);
        Bounds::from_corners(point(left, top), point(right, bottom))
    }
}

/// The fill: a strip per step at the top and the bottom, each `step` further in, and the middle.
fn fill_rects(step: f32, steps: usize) -> Vec<Rect> {
    let deep = steps as f32 * step;
    let mut rects = Vec::new();
    for i in 0..steps {
        for bottom in [false, true] {
            rects.push(Rect::across(
                deep - i as f32 * step,
                bottom,
                i as f32 * step,
                step,
            ));
        }
    }
    rects.push(Rect {
        x: (Edge::Start(0.), Edge::End(0.)),
        y: (Edge::Start(deep), Edge::End(deep)),
    });
    rects
}

#[cfg(test)]
mod tests {
    use super::*;

    /// The pixels `rects` cover in a `w` × `h` box, counting overlaps.
    fn raster(rects: &[Rect], w: usize, h: usize) -> Vec<Vec<u8>> {
        let at = |e: Edge, size: usize| match e {
            Edge::Start(a) => a as usize,
            Edge::End(a) => size - a as usize,
        };
        let mut grid = vec![vec![0u8; w]; h];
        for r in rects {
            for row in grid.iter_mut().take(at(r.y.1, h)).skip(at(r.y.0, h)) {
                for cell in row.iter_mut().take(at(r.x.1, w)).skip(at(r.x.0, w)) {
                    *cell += 1;
                }
            }
        }
        grid
    }

    #[test]
    fn fill_never_overlaps_itself() {
        for (step, steps) in [(4., 2), (4., 1), (2., 2)] {
            let fill = raster(&fill_rects(step, steps), 40, 30);
            assert!(
                fill.iter().flatten().all(|&c| c <= 1),
                "fill {step}×{steps}"
            );
        }
    }

    #[test]
    fn rectangles_land_in_the_box_they_are_painted_in() {
        let b = Bounds::new(point(px(10.), px(20.)), gpui::size(px(100.), px(50.)));
        let r = Rect::across(8., true, 4., 4.).within(b);
        assert_eq!(
            (r.left(), r.right(), r.top(), r.bottom()),
            (px(18.), px(102.), px(62.), px(66.))
        );
    }

    #[test]
    fn the_corners_are_cut_in_steps() {
        let fill = raster(&fill_rects(4., 2), 40, 30);
        let row = |y: usize| fill[y].iter().position(|&c| c == 1);
        assert_eq!(
            [row(0), row(4), row(8), row(29)],
            [Some(8), Some(4), Some(0), Some(8)]
        );
        assert_eq!(fill[0].iter().rposition(|&c| c == 1), Some(31));
    }
}
