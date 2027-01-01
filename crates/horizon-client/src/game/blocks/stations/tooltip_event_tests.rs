//! `item_tooltip` (`ItemTooltipEvent`) fires for every tooltip the stack shows, whatever
//! parts of it `minecraft:tooltip_display` hides (#21193: a stack hiding only
//! `minecraft:attribute_modifiers` lost the event to a shadowed `shown`).
use super::*;
use horizon_core::nbt::Tag;
use mod_api::{ClientHost, Hooks, ModEntry, Mods};
use std::sync::Arc;
use std::sync::atomic::{AtomicUsize, Ordering};

struct Count(Arc<AtomicUsize>);
#[mod_api::__subscriptions]
impl Hooks for Count {
    fn item_tooltip(&self, _: &dyn ClientHost, _: &mut mod_api::ItemTooltipEvent<'_>) {
        self.0.fetch_add(1, Ordering::Relaxed);
    }
}

/// How many times `item_tooltip` fires for `stack`'s tooltip with
/// `hidden` in its `tooltip_display.hidden_components`; `nested` builds it as a
/// crossbow's projectile, which vanilla never posts `ItemTooltipEvent` for.
fn fired(item: &str, hidden: &str, nested: bool) -> usize {
    let count = Arc::new(AtomicUsize::new(0));
    let mods: Mods = vec![ModEntry::new(
        "count-tooltip",
        Box::new(Count(count.clone())),
    )]
    .into();
    crate::game::api_values::install_parts(&mods).unwrap();
    mod_platform::testing::with_mods(mods, || {
        crate::game::native_entity_refs::tests::with_game(|game| {
            let mut stack = ItemStack::new(item, 1);
            stack.data_mut().set_other(
                "minecraft:tooltip_display",
                Some(Tag::compound([(
                    "hidden_components",
                    Tag::List(vec![Tag::String(hidden.into())]),
                )])),
            );
            game.build_stack_tooltip_lines(&stack, nested, false, false, true);
        })
    });
    count.load(Ordering::Relaxed)
}

#[test]
#[ignore = "daily"]
fn item_tooltip_fires_when_another_component_is_hidden() {
    assert_eq!(fired("minecraft:stick", "minecraft:unbreakable", false), 1);
}

#[test]
#[ignore = "daily"]
fn item_tooltip_fires_when_attribute_modifiers_are_hidden() {
    assert_eq!(
        fired("minecraft:paper", "minecraft:attribute_modifiers", false),
        1
    );
}

#[test]
#[ignore = "daily"]
fn item_tooltip_stays_silent_for_a_nested_projectile() {
    assert_eq!(fired("minecraft:arrow", "minecraft:unbreakable", true), 0);
    assert_eq!(
        fired("minecraft:arrow", "minecraft:attribute_modifiers", true),
        0
    );
}

/// Whether the event said that lore shows.
struct ShowsLore(Arc<std::sync::Mutex<Vec<bool>>>);
#[mod_api::__subscriptions]
impl Hooks for ShowsLore {
    fn item_tooltip(&self, _: &dyn ClientHost, event: &mut mod_api::ItemTooltipEvent<'_>) {
        self.0
            .lock()
            .unwrap()
            .push(event.display.shows("minecraft:lore"));
    }
}

#[test]
#[ignore = "daily"]
fn item_tooltip_hears_what_the_items_default_hides() {
    let shown = Arc::new(std::sync::Mutex::new(Vec::new()));
    let mods: Mods = vec![ModEntry::new(
        "default-display",
        Box::new(ShowsLore(shown.clone())),
    )]
    .into();
    crate::game::api_values::install_parts(&mods).unwrap();
    mod_platform::testing::with_mods(mods, || {
        crate::game::native_entity_refs::tests::with_game(|game| {
            let mut items = game.items().clone();
            Arc::make_mut(&mut items.items)
                .get_mut("minecraft:stick")
                .unwrap()
                .tooltip_display = Some(Tag::compound([(
                "hidden_components",
                Tag::List(vec![Tag::String("minecraft:lore".into())]),
            )]));
            game.server_items = Some(Arc::new(items));
            for item in ["minecraft:stick", "minecraft:paper"] {
                let stack = ItemStack::new(item, 1);
                game.build_stack_tooltip_lines(&stack, false, false, false, true);
            }
        })
    });
    assert_eq!(*shown.lock().unwrap(), [false, true]);
}
