use super::*;

#[test]
fn an_empty_slot_cycles_its_icons_every_30_ticks_and_fades_the_next_in_over_4() {
    let icons = ["helmet", "sword", "chestplate"];
    let mut slot = CyclingSlot::default();
    slot.advance(100, &icons);
    // The first icon, fully shown, until the 30th tick.
    assert_eq!(slot.shown(0.5), vec![("helmet", 1.0)]);
    slot.advance(129, &icons);
    assert_eq!(slot.shown(0.5), vec![("helmet", 1.0)]);
    // The 30th tick moves to the next icon, which fades in over 4 ticks while the
    // one before fades out.
    slot.advance(130, &icons);
    assert_eq!(slot.shown(0.0), vec![("helmet", 1.0), ("sword", 0.0)]);
    // A fractional frame delta advances the fade (`tick % 30 + a`).
    assert_eq!(slot.shown(0.5), vec![("helmet", 0.875), ("sword", 0.125)]);
    assert_eq!(slot.shown(2.0), vec![("helmet", 0.5), ("sword", 0.5)]);
    assert_eq!(slot.shown(4.0), vec![("sword", 1.0)]);
    // A new list starts again from its first icon, keeping the tick count.
    slot.advance(131, &["ingot"]);
    assert_eq!(slot.shown(0.0), vec![("ingot", 1.0)]);
    // No icons, nothing shown.
    slot.advance(132, &[]);
    assert!(slot.shown(0.0).is_empty());
}

#[test]
fn the_icons_of_a_smithing_slot_follow_the_template() {
    let (base, n, additions, m) =
        smithing_slot_icons(Some("minecraft:netherite_upgrade_smithing_template"));
    assert_eq!(base[..n].len(), 11);
    assert_eq!(additions[..m], ["ingot"]);
    let (base, n, additions, m) =
        smithing_slot_icons(Some("minecraft:coast_armor_trim_smithing_template"));
    assert_eq!(base[..n], ["helmet", "chestplate", "leggings", "boots"]);
    assert_eq!(additions[..m].len(), 7);
    assert_eq!(smithing_slot_icons(Some("minecraft:stick")).1, 0);
    assert_eq!(smithing_slot_icons(None).3, 0);
}

/// `render_tooltip_pre` sees a tooltip's lines, stack and screen, can move the point it hangs
/// from, and cancels it; with no mod the point is the cursor's.
#[test]
#[ignore = "daily"]
fn a_tooltip_pre_answer_moves_or_cancels_the_tooltip() {
    use mod_api::{self, ClientHost, Hooks, ModEntry, Mods, RenderTooltipPreEvent};
    use std::sync::atomic::{AtomicU8, Ordering};

    static MODE: AtomicU8 = AtomicU8::new(0);
    struct Mod;
    #[mod_api::__subscriptions]
    impl Hooks for Mod {
        fn render_tooltip_pre(
            &self,
            _: &dyn ClientHost,
            event: &mut RenderTooltipPreEvent<'_>,
        ) -> mod_api::Flow {
            assert_eq!(event.elements.len(), 1);
            assert!(
                matches!(&event.elements[0], TooltipElement::Text(t, _) if *t == mod_api::Text::literal("Tip"))
            );
            assert_eq!((event.place.x, event.place.y), (10, 20));
            assert_eq!((event.screen_width, event.screen_height), (320, 240));
            match MODE.load(Ordering::Relaxed) {
                1 => {
                    event.place.x = 50;
                    event.place.y = 60;
                }
                2 => {
                    event.draw.gui_draw_item_with(
                        &mod_api::ItemStack::new(
                            mod_api::__private::item_key("minecraft:diamond").unwrap(),
                            5,
                        )
                        .unwrap(),
                        [16.0, 32.0],
                        Some("7"),
                    );
                    return mod_api::Flow::Cancel;
                }
                _ => {}
            }
            mod_api::Flow::Continue
        }
    }
    let lines = vec![(Text::literal("Tip"), u32::MAX)];
    let mods: Mods = vec![ModEntry::new("pre", Box::new(Mod))].into();
    mod_platform::testing::with_mods(mods, || {
        super::super::native_entity_refs::tests::with_game(|game| {
            let mut batch = HudBatch::scratch([320, 240]);
            let mut pre = |game: &super::Game<'_>| {
                game.tooltip_pre(&mut batch, None, &lines, &[], (10.6, 20.4), (320.0, 240.0))
            };
            MODE.store(0, Ordering::Relaxed);
            // Unmoved, the cursor's own fractional point stays.
            assert_eq!(pre(game), Some((10.6, 20.4)));
            MODE.store(1, Ordering::Relaxed);
            assert_eq!(pre(game), Some((50.0, 60.0)));
            MODE.store(2, Ordering::Relaxed);
            assert_eq!(pre(game), None);
            assert!(
                !batch.vertices.is_empty(),
                "custom drawing survives tooltip cancellation"
            );
        });
    });
}

#[test]
fn tooltip_position_rounds_and_stays_within_bounds() {
    let (x, y) = tooltip_position((10.3, 20.7), (640.0, 360.0), (100.0, 20.0));
    assert_eq!((x, y), (22.0, 9.0));

    // When overflowing right boundary, flips to left
    let (x, _y) = tooltip_position((600.0, 50.0), (640.0, 360.0), (100.0, 20.0));
    assert_eq!(x, 484.0);

    // Clamps to min 4.0 margin
    let (x, y) = tooltip_position((50.0, 50.0), (100.0, 100.0), (120.0, 20.0));
    assert_eq!(x, 4.0);
    assert_eq!(y, 38.0);

    // Near top screen edge
    let (_x, y) = tooltip_position((50.0, 5.0), (640.0, 360.0), (100.0, 20.0));
    assert_eq!(y, 4.0);
}
