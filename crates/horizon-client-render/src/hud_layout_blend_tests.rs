//! `GuiDraw::Sprite` through [`paint`]: the blend a sprite asks for is the one it is drawn with.
use super::{Blend, GuiDraw, paint};
use crate::hud::{Blend as HudBlend, HudBatch, test_atlas};

fn sprite(blend: Blend) -> GuiDraw {
    GuiDraw::Sprite {
        // The test atlas has no art: an effect sprite falls back to the missing texture.
        sprite: "mob_effect/speed".into(),
        x: 0,
        y: 0,
        w: 15,
        h: 15,
        region: None,
        color: 0xFFFF_FFFF,
        blend,
    }
}

#[test]
fn each_sprite_is_drawn_with_the_blend_it_asks_for() {
    let atlas = test_atlas();
    for (asked, drawn) in [
        (Blend::Nausea, HudBlend::Additive),
        (Blend::Vignette, HudBlend::SpriteVignette),
        (Blend::Crosshair, HudBlend::Invert),
    ] {
        let mut batch = HudBatch::scratch([854, 480]);
        // The plain sprites around it must keep plain transparency.
        paint(
            &mut batch,
            &atlas,
            &[
                sprite(Blend::Textured),
                sprite(asked),
                sprite(Blend::Textured),
            ],
        );
        assert_eq!(batch.vertices.len(), 18, "three quads for {asked:?}");
        assert_eq!(
            batch.blends_since(0).collect::<Vec<_>>(),
            [(6..12, drawn)],
            "{asked:?}"
        );
    }
}
