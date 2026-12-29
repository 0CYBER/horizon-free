//! `Tooltip.createForItem` wraps an item's lines at 170 pixels unless its `tooltip_display` has
//! `split_lines` false; a trade offer, a text component's item and the creative search do not.
use super::*;
use horizon_core::nbt::Tag;
use mod_api::{
    ClientHost, Flow, Hooks, ModEntry, RenderTooltipGatherComponentsEvent, RenderTooltipPreEvent,
};
use std::sync::{Arc, Mutex};

const NAME: &str = "This is a very long custom item name that vanilla wraps over several lines";

/// The elements each tooltip was drawn with.
#[derive(Clone, Default)]
struct Drawn(Arc<Mutex<Vec<TooltipElement>>>);
#[mod_api::__subscriptions]
impl Hooks for Drawn {
    fn render_tooltip_pre(
        &self,
        _: &dyn ClientHost,
        event: &mut RenderTooltipPreEvent<'_>,
    ) -> Flow {
        *self.0.lock().unwrap() = event.elements.to_vec();
        Flow::Continue
    }
}

impl Drawn {
    fn lines(&self) -> Vec<horizon_client::text::Text> {
        let elements = std::mem::take(&mut *self.0.lock().unwrap());
        elements
            .into_iter()
            .filter_map(|element| match element {
                TooltipElement::Text(text, _) => Some(text.try_into_engine(&()).unwrap()),
                TooltipElement::Image(_) => None,
            })
            .collect()
    }
}

fn stick(name: &str) -> ItemStack {
    let mut stack = ItemStack::new("minecraft:stick", 1);
    stack.data_mut().custom_name = Some(Tag::String(name.into()));
    stack
}

/// Puts an image of this height before every tooltip's title.
struct Before(f32);
#[mod_api::__subscriptions]
impl Hooks for Before {
    fn render_tooltip_gather_components(
        &self,
        _: &dyn ClientHost,
        event: &mut RenderTooltipGatherComponentsEvent<'_>,
    ) -> Flow {
        let image = TooltipImage {
            source: mod_api::TooltipImageSource::Bundle(event.stack.clone()),
            size: [8.0, self.0],
        };
        event.elements.insert(0, TooltipElement::Image(image));
        Flow::Continue
    }
}

#[test]
#[ignore = "daily"]
fn an_items_long_lines_wrap_unless_its_display_keeps_them_whole() {
    let drawn = Drawn::default();
    let mods = vec![ModEntry::new("tooltip_wrap", Box::new(drawn.clone()))].into();
    mod_platform::testing::with_mods(mods, || {
        crate::game::native_entity_refs::tests::with_game(|game| {
            let mut batch = HudBatch::scratch([640, 480]);
            let long = stick(NAME);
            game.draw_stack_tooltip(&mut batch, &long, 10.0, 20.0);
            let lines = drawn.lines();
            assert!(lines.len() > 1, "{} line", lines.len());
            let font = &game.gui.atlas.font;
            assert!(lines.iter().all(|line| font.width_text(line) <= 170.0));
            let words: Vec<_> = lines.iter().map(|line| line.plain()).collect();
            assert_eq!(words.join(" "), NAME);

            // The gap follows the whole title: another line comes after all of them.
            let title = lines.len();
            let rest = (horizon_client::text::Text::literal("Rest"), u32::MAX);
            let named = game.stack_tooltip_lines(&long, false, false);
            let (elements, title_lines) = game
                .gather_tooltip(
                    &long,
                    vec![named[0].clone(), rest],
                    Vec::new(),
                    (640.0, 480.0),
                    true,
                )
                .unwrap();
            assert_eq!((elements.len(), title_lines), (title + 1, title));

            game.draw_stack_tooltip(&mut batch, &stick("Short name"), 10.0, 20.0);
            assert_eq!(drawn.lines().len(), 1);

            let mut described = stick("Short name");
            described.data_mut().set_other(
                "minecraft:lore",
                Some(Tag::List(vec![Tag::String(NAME.into())])),
            );
            game.draw_stack_tooltip(&mut batch, &described, 10.0, 20.0);
            let lines = drawn.lines();
            assert_eq!(lines[0].plain(), "Short name");
            assert!(lines.len() > 2, "{} lines", lines.len());
            let font = &game.gui.atlas.font;
            assert!(lines.iter().all(|line| font.width_text(line) <= 170.0));
            let words: Vec<_> = lines[1..].iter().map(|line| line.plain()).collect();
            assert_eq!(words.join(" "), NAME, "the lore keeps its text");

            let mut whole = long.clone();
            whole.data_mut().set_other(
                "minecraft:tooltip_display",
                Some(Tag::compound([("split_lines", Tag::Byte(0))])),
            );
            game.draw_stack_tooltip(&mut batch, &whole, 10.0, 20.0);
            assert_eq!(drawn.lines().len(), 1, "split_lines is false");

            game.draw_unsplit_stack_tooltip(&mut batch, &long, 10.0, 20.0);
            assert_eq!(
                drawn.lines().len(),
                1,
                "a trade offer or a hovered component"
            );

            let indexed = game.creative_search_tooltip_lines(&long);
            assert!(indexed.iter().any(|line| line == NAME), "{indexed:?}");
        });
    });
}

#[test]
#[ignore = "daily"]
fn a_leading_space_breaks_before_an_overwide_tooltip_word() {
    let drawn = Drawn::default();
    let mods = vec![ModEntry::new("tooltip_wrap", Box::new(drawn.clone()))].into();
    mod_platform::testing::with_mods(mods, || {
        crate::game::native_entity_refs::tests::with_game(|game| {
            let name = format!(" {}", "M".repeat(30));
            let mut item = stick(&name);
            item.data_mut().set_other(
                "minecraft:lore",
                Some(Tag::List(vec![
                    Tag::String("Header".into()),
                    Tag::String("".into()),
                    Tag::String(name.as_str().into()),
                ])),
            );
            let mut batch = HudBatch::scratch([640, 480]);
            game.draw_stack_tooltip(&mut batch, &item, 10.0, 20.0);
            let lines = drawn.lines();
            // 26.4.1 Tooltip.createForItem with the default font (6 px per M).
            let full = "M".repeat(28);
            assert_eq!(
                lines.iter().map(|line| line.plain()).collect::<Vec<_>>(),
                ["", &full, "MM", "Header", "", "", &full, "MM"]
            );
            assert!(
                lines
                    .iter()
                    .flat_map(|line| line.chars())
                    .all(|(_, style)| style.is_italic())
            );
        });
    });
}

/// The gap comes after the whole title when a mod puts an image before it, drawn or dropped.
#[test]
#[ignore = "daily"]
fn an_image_before_a_wrapped_title_keeps_the_gap_after_it() {
    for (height, images) in [(0.0, 0), (f32::NAN, 0), (8.0, 1)] {
        let mods = vec![ModEntry::new("tooltip_before", Box::new(Before(height)))].into();
        mod_platform::testing::with_mods(mods, || {
            crate::game::native_entity_refs::tests::with_game(|game| {
                let long = stick(NAME);
                let mut lines = game.stack_tooltip_lines(&long, false, false);
                lines.truncate(1);
                lines.push((horizon_client::text::Text::literal("Rest"), u32::MAX));
                let (elements, title) = game
                    .gather_tooltip(&long, lines, Vec::new(), (640.0, 480.0), true)
                    .unwrap();
                assert!(title > images + 1, "height {height}: the title wraps");
                assert_eq!(elements.len(), title + 1, "height {height}");
                let is_image = elements
                    .iter()
                    .map(|element| matches!(element, Element::Image(_)));
                assert!(
                    is_image.eq((0..=title).map(|index| index < images)),
                    "height {height}"
                );

                // The only gap is between the title's last line and the one after it.
                let sizes: Vec<_> = elements
                    .iter()
                    .map(|element| match element {
                        Element::Text(..) => [0.0, 10.0],
                        Element::Image(image) => image.size,
                    })
                    .collect();
                let (_, offsets) = layout(&sizes, title);
                for index in 1..=title {
                    let gap = offsets[index] - offsets[index - 1] - sizes[index - 1][1];
                    let expected = if index == title { 2.0 } else { 0.0 };
                    assert_eq!(gap, expected, "height {height}, element {index}");
                }
            });
        });
    }
}
