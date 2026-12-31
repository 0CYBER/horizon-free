//! GUI pointer projection unit tests.

use super::*;
use horizon_client_render::hud::GuiScale;
use winit::dpi::PhysicalPosition;

#[test]
fn odd_window_projects_the_whole_gui_and_keeps_fractional_input() {
    let metrics = Game::gui_metrics(
        [1282, 721],
        GuiScale {
            requested: 3,
            unicode: false,
        },
    );
    let at = |x, y| metrics.project(PhysicalPosition::new(x, y));
    let inside = at(940.0, 350.0);
    assert_eq!(inside.position, (402320.0 / 1282.0, 84350.0 / 721.0));
    assert_eq!(inside.pixel(), (313.0, 116.0));
    assert_ne!(inside.input(), inside.pixel());
    let hovered = |p| horizon_client::ui::hovered(p, 114.0, 108.0, 200.0, 20.0);
    assert!(hovered(inside.pixel()));
    assert!(!hovered(at(941.0, 350.0).pixel()));
    assert!(!hovered(at(941.0, 350.0).input()));
    assert_eq!(at(1282.0, 721.0).pixel(), (428.0, 241.0));
    assert_eq!(at(-1.0, -4.0).pixel(), (0.0, -1.0));
    let almost = at(314.0 * 1282.0 / 428.0 - 1e-8, 350.0);
    assert!(hovered(almost.pixel()));
    assert!(hovered(almost.input()));
    let from = at(940.0, 350.0);
    let to = at(940.0 + 1.0 / 65536.0, 350.0);
    assert_eq!(
        metrics.drag_delta(from, to),
        [428.0 / 1282.0 / 65536.0, 0.0]
    );
    let edge = metrics.project(metrics.window_position((314.0, 108.5)));
    assert_eq!(edge.input(), (314.0, 108.5));
    assert!(!hovered(edge.pixel()));
}

#[test]
fn hidpi_window_and_framebuffer_use_their_own_units() {
    let mut metrics = Game::gui_metrics(
        [2564, 1442],
        GuiScale {
            requested: 3,
            unicode: false,
        },
    );
    let physical = metrics.project(PhysicalPosition::new(1282.0, 721.0));
    assert_eq!(physical.position, (427.5, 240.5));
    metrics.screen = [1282, 721];
    let logical = metrics.project(PhysicalPosition::new(641.0, 360.5));
    assert_eq!(logical.position, physical.position);
}
