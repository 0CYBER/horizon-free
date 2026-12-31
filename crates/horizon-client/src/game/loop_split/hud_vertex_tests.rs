//! HUD vertex buffer reuse unit tests.

use bytemuck::Zeroable;
use horizon_client::hud::{HudBatch, HudVertex};
use horizon_client_render::hud::GuiScale;

#[test]
fn the_hud_vertex_room_is_reused() {
    let mut batch = HudBatch::scratch([854, 480]);
    batch.vertices.resize(1000, HudVertex::zeroed());
    let capacity = batch.vertices.capacity();
    batch.reset(
        [854, 480],
        GuiScale {
            requested: 0,
            unicode: false,
        },
    );
    assert!(batch.vertices.is_empty());
    assert!(batch.vertices.capacity() >= capacity);
}
