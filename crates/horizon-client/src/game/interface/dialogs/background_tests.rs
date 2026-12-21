use super::*;
use horizon_client::hud::{HudAtlas, Rect};

#[test]
fn a_configuration_dialog_keeps_the_panorama_visible() {
    let mut atlas = HudAtlas::build(&horizon_assets::resource_source::ResourceSource::directory(
        std::path::PathBuf::from("/nonexistent-horizon-dialog-background-test"),
    ))
    .unwrap();
    atlas.sprites.remove("gui/menu_background");
    let mut batch = HudBatch::scratch([640, 480]);
    draw_background(&mut batch, &atlas, false);
    assert_eq!(
        batch.vertices.len(),
        6,
        "only the menu overlay covers the panorama"
    );
    assert!(batch.vertices.iter().all(|v| v.color >> 24 == 160));
}

#[test]
fn dialogs_keep_the_menu_and_in_world_pack_backgrounds() {
    let mut atlas = HudAtlas::build(&horizon_assets::resource_source::ResourceSource::directory(
        std::path::PathBuf::from("/nonexistent-horizon-dialog-background-test"),
    ))
    .unwrap();
    for (name, u) in [
        ("gui/menu_background", 0.1),
        ("gui/inworld_menu_background", 0.6),
    ] {
        atlas.sprites.insert(
            name.into(),
            Rect {
                u0: u,
                v0: 0.2,
                u1: u + 0.1,
                v1: 0.3,
                w: 32,
                h: 32,
            },
        );
    }
    for (in_world, u) in [(false, 0.1), (true, 0.6)] {
        let mut batch = HudBatch::scratch([640, 480]);
        draw_background(&mut batch, &atlas, in_world);
        assert!(!batch.vertices.is_empty());
        assert!(
            batch
                .vertices
                .iter()
                .all(|v| v.uv[0] >= u && v.uv[0] <= u + 0.1)
        );
        assert!(batch.vertices.iter().all(|v| v.color == u32::MAX));
    }
}
