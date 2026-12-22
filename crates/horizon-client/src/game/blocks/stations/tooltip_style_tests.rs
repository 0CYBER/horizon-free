use super::draw_tooltip_box;
use horizon_client::hud::{HudAtlas, HudBatch, Rect};
use horizon_client::items::{ItemInfo, ItemStack, Items};
use horizon_core::identifier::Identifier;
use horizon_core::nbt::Tag;
use std::collections::HashMap;
use std::sync::Arc;

#[test]
fn tooltip_box_uses_item_default_style_and_respects_patch_override_and_removal() {
    let mut items = Items::for_tests(HashMap::new());
    Arc::make_mut(&mut items.items).insert(
        Arc::from("test:relic"),
        ItemInfo {
            id: Arc::from("test:relic"),
            tooltip_style: Some("lobby:gold".into()),
            components: vec!["minecraft:tooltip_style".into()],
            ..ItemInfo::default()
        },
    );
    let mut atlas = HudAtlas::build(&horizon_assets::resource_source::ResourceSource::directory(
        std::path::PathBuf::from("/nonexistent/horizon-test-assets"),
    ))
    .unwrap();
    let sprite = |u0: f32| Rect {
        u0,
        v0: 0.0,
        u1: u0 + 0.125,
        v1: 0.125,
        w: 16,
        h: 16,
    };
    let in_sprite =
        |uv: [f32; 2], r: Rect| (r.u0..=r.u1).contains(&uv[0]) && (r.v0..=r.v1).contains(&uv[1]);
    let draw = |atlas: &HudAtlas, stack: Option<&ItemStack>| {
        let mut batch = HudBatch::scratch([320, 240]);
        draw_tooltip_box(
            &mut batch,
            atlas,
            &items,
            stack,
            None,
            [0xf0100010, 0x505000ff, 0x5028007f],
            [40.0, 30.0, 60.0, 8.0],
        );
        batch
            .vertices
            .iter()
            .map(|v| (v.uv, v.color))
            .collect::<Vec<_>>()
    };

    let plain = ItemStack::new("test:relic", 1);
    let fills = draw(&atlas, None);
    assert_eq!(fills.len(), 7 * 6);
    // Without the style's sprites in the atlas, the default style falls back to fills.
    assert_eq!(draw(&atlas, Some(&plain)), fills);

    let gold_rects = [sprite(0.0), sprite(0.25)];
    for (name, rect) in horizon_client::ui::tooltip_style_sprites("lobby", "gold")
        .into_iter()
        .zip(gold_rects)
    {
        atlas.sprites.insert(name, rect);
    }
    let rare_rects = [sprite(0.5), sprite(0.75)];
    for (name, rect) in horizon_client::ui::tooltip_style_sprites("sunfall", "rare")
        .into_iter()
        .zip(rare_rects)
    {
        atlas.sprites.insert(name, rect);
    }

    // Plain stack draws the item definition's default `lobby:gold` background and frame.
    let gold_quads = draw(&atlas, Some(&plain));
    assert_ne!(gold_quads, fills);
    assert!(
        gold_quads
            .iter()
            .all(|&(uv, color)| color == u32::MAX && gold_rects.iter().any(|&r| in_sprite(uv, r)))
    );
    for rect in gold_rects {
        assert!(gold_quads.iter().any(|&(uv, _)| in_sprite(uv, rect)));
    }

    // Removal patch `!minecraft:tooltip_style` suppresses the default and falls back to fills.
    let mut removed = ItemStack::new("test:relic", 1);
    removed.data_mut().set_other(
        "!minecraft:tooltip_style",
        Some(Tag::Compound(Default::default())),
    );
    assert_eq!(draw(&atlas, Some(&removed)), fills);

    // Stack patch overrides the item definition's default.
    let mut patched = ItemStack::new("test:relic", 1);
    patched.data_mut().set_other(
        "minecraft:tooltip_style",
        Some(Tag::String("sunfall:rare".into())),
    );
    let rare_quads = draw(&atlas, Some(&patched));
    assert_ne!(rare_quads, fills);
    assert_ne!(rare_quads, gold_quads);
    assert!(
        rare_quads
            .iter()
            .all(|&(uv, color)| color == u32::MAX && rare_rects.iter().any(|&r| in_sprite(uv, r)))
    );
    for rect in rare_rects {
        assert!(rare_quads.iter().any(|&(uv, _)| in_sprite(uv, rect)));
    }
}

#[test]
fn tooltip_box_without_a_style_draws_the_default_sprites_unless_colours_changed() {
    let items = Items::for_tests(HashMap::new());
    let mut atlas = HudAtlas::build(&horizon_assets::resource_source::ResourceSource::directory(
        std::path::PathBuf::from("/nonexistent/horizon-test-assets"),
    ))
    .unwrap();
    let rects = [0.0, 0.5].map(|u0| Rect {
        u0,
        v0: 0.0,
        u1: u0 + 0.125,
        v1: 0.125,
        w: 16,
        h: 16,
    });
    for (part, rect) in ["background", "frame"].into_iter().zip(rects) {
        atlas
            .sprites
            .insert(format!("gui/sprites/tooltip/{part}"), rect);
    }
    let within = |r: &Rect, uv: [f32; 2]| {
        (r.u0..=r.u1).contains(&uv[0]) && (r.v0..=r.v1).contains(&uv[1])
    };
    let in_sprite = |uv| rects.iter().any(|r| within(r, uv));
    let draw = |background: u32, style: Option<&Identifier>| {
        let mut batch = HudBatch::scratch([320, 240]);
        let stick = ItemStack::new("minecraft:stick", 1);
        draw_tooltip_box(
            &mut batch,
            &atlas,
            &items,
            Some(&stick),
            style,
            [background, 0x505000ff, 0x5028007f],
            [40.0, 30.0, 60.0, 8.0],
        );
        batch.vertices
    };
    let sprites = draw(0xf0100010, None);
    assert!(sprites.iter().all(|v| in_sprite(v.uv)));
    for rect in &rects {
        assert!(sprites.iter().any(|v| within(rect, v.uv)));
    }
    let missing = Identifier::parse("lobby:gold").unwrap();
    for fills in [draw(0xffff0000, None), draw(0xf0100010, Some(&missing))] {
        assert!(!fills.is_empty());
        assert!(fills.iter().all(|v| !in_sprite(v.uv)));
    }
}
