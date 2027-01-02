//! `render_tooltip_transform`: a tooltip scaled and moved after the positioner placed it.
use super::*;
use mod_api::{ClientHost, Hooks, ModEntry, RenderTooltipTransformEvent};
use std::sync::{Arc, Mutex};

/// The scale and offset to answer, and the last content box and screen height asked about.
#[derive(Clone, Default)]
struct Answer(Arc<Mutex<(Option<(f32, [f32; 2])>, [i32; 5])>>);

#[mod_api::__subscriptions]
impl Hooks for Answer {
    fn render_tooltip_transform(
        &self,
        _: &dyn ClientHost,
        event: &mut RenderTooltipTransformEvent<'_>,
    ) {
        let mut state = self.0.lock().unwrap();
        state.1 = [
            event.x,
            event.y,
            event.width,
            event.height,
            event.screen_height,
        ];
        assert_eq!((event.scale, *event.offset), (1.0, [0.0, 0.0]));
        if let Some((scale, offset)) = state.0 {
            event.scale = scale;
            *event.offset = offset;
        }
    }
}

/// `GuiGraphicsExtractor.tooltip` with `linesBeforeExtraSpace` 0, as for a chat hover or an
/// effect: 10 from each line to the next.
#[test]
#[ignore = "daily"]
fn plain_tooltip_lines_are_evenly_spaced() {
    let lines = vec![(Text::literal("line"), 0xff12_3456); 3];
    crate::game::native_entity_refs::tests::with_game(|game| {
        let mut batch = HudBatch::scratch([320, 240]);
        game.draw_tooltip_lines(&mut batch, &lines, 10.0, 100.0);
        let text: Vec<_> = (batch.vertices.iter())
            .filter(|v| v.color == 0xff12_3456)
            .map(|v| v.pos[1])
            .collect();
        let a_line = text.len() / 3;
        assert!(a_line > 0);
        let steps = [1, 2].map(|i| text[i * a_line] - text[(i - 1) * a_line]);
        assert_eq!(steps, [10.0, 10.0]);
    });
}

#[test]
#[ignore = "daily"]
fn a_mod_scales_and_scrolls_a_tooltip_taller_than_the_screen() {
    let answer = Answer::default();
    let lines: Vec<_> = (0..60)
        .map(|i| (Text::literal(format!("line {i}")), u32::MAX))
        .collect();
    crate::game::native_entity_refs::tests::with_game(|game| {
        let draw = |game: &mut Game<'_>| {
            let mut batch = HudBatch::scratch([320, 240]);
            game.draw_tooltip_lines(&mut batch, &lines, 10.0, 20.0);
            batch
        };
        let stock = draw(game);
        let mods = vec![ModEntry::new("answer", Box::new(answer.clone()))].into();
        mod_platform::testing::with_mods(mods, || {
            let same = |a: &HudBatch, b: &HudBatch| {
                let bytes = |b: &HudBatch| bytemuck::cast_slice::<_, u8>(&b.vertices).to_vec();
                assert_eq!(bytes(a), bytes(b));
            };
            // A listener that answers nothing changes nothing.
            same(&draw(game), &stock);
            let [x, y, width, height, screen] = answer.0.lock().unwrap().1;
            assert_eq!((y, height, screen), (4, 598, 240), "taller than the screen");
            assert!(width > 0);

            let [x, y] = [x as f32, y as f32];
            // What is answered, and what is used of it: each is checked on its own.
            for ((scale, offset), (used, moved)) in [
                ((0.0, [0.0, 0.0]), (1.0, [0.0, 0.0])),
                ((-1.0, [0.0, 0.0]), (1.0, [0.0, 0.0])),
                ((f32::NAN, [f32::INFINITY, 0.0]), (1.0, [0.0, 0.0])),
                ((f32::NAN, [3.0, -100.0]), (1.0, [3.0, -100.0])),
                ((0.5, [f32::INFINITY, 0.0]), (0.5, [0.0, 0.0])),
                ((0.5, [3.0, -100.0]), (0.5, [3.0, -100.0])),
            ] {
                answer.0.lock().unwrap().0 = Some((scale, offset));
                let drawn = draw(game);
                assert_eq!(drawn.vertices.len(), stock.vertices.len());
                for (before, after) in stock.vertices.iter().zip(&drawn.vertices) {
                    let want = [
                        x + (before.pos[0] - x) * used + moved[0],
                        y + (before.pos[1] - y) * used + moved[1],
                    ];
                    assert!(
                        (after.pos[0] - want[0]).abs() < 1e-3
                            && (after.pos[1] - want[1]).abs() < 1e-3,
                        "{scale} {offset:?}: {:?} {want:?}",
                        after.pos
                    );
                }
            }
        });
    });
}
