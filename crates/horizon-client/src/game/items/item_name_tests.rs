#![cfg(test)]
//! `ItemPart::item_name` (`Item.getName(ItemStack)`): one item names each stack from its
//! components consistently across hover name, tooltips, hotbar highlight, command feedback,
//! and anvil rename comparisons, while `minecraft:custom_name` still wins everywhere.
use super::native_entity_refs::tests::with_game;
use horizon_client::items::ItemStack;
use horizon_client::menu::{Kind, Menu};
use horizon_client::text::Text;
use horizon_core::nbt::Tag;
use mod_api::{
    ClientHost, HighlightTipEvent, Hooks, ItemNameEvent, ItemPart, Registrar, RegistrationContext,
    TooltipElement,
};
use std::sync::atomic::{AtomicU32, Ordering};

static ASKED: AtomicU32 = AtomicU32::new(0);

#[derive(Clone)]
struct DataModel;

#[mod_api::horizon_part]
impl ItemPart for DataModel {
    fn item_name(&self, _: &dyn mod_api::Host, event: &mut ItemNameEvent<'_>) {
        ASKED.fetch_add(1, Ordering::Relaxed);
        if event.stack.count() > 1 {
            *event.name = Some(mod_api::Text::literal("Zombie Data Model"));
        }
    }

    fn highlight_tip(&self, _: &dyn ClientHost, event: &mut HighlightTipEvent<'_>) {
        let base = event.name.plain();
        *event.name = mod_api::Text::literal(format!("{base} [Tier 1]"));
    }
}

struct Parts;

#[mod_api::__subscriptions]
impl Hooks for Parts {
    fn register(&self, r: &mut dyn Registrar, _: &RegistrationContext) {
        let key = r.item_key("minecraft:stick");
        r.item_part(key, DataModel);
    }
}

#[test]
#[ignore = "daily"]
fn a_part_names_its_stacks_everywhere_the_game_names_them() {
    crate::game::in_own_process(
        "game::item_name_tests::a_part_names_its_stacks_everywhere_the_game_names_them",
        || {
            let mods: mod_api::Mods =
                vec![mod_api::ModEntry::new("models", Box::new(Parts))].into();
            mod_platform::testing::with_mods(mods.clone(), || {
                crate::game::api_values::install_parts(&mods).unwrap();
                with_game(|game| {
                    // Stack whose part supplies a name (count > 1).
                    let named = ItemStack::new("minecraft:stick", 2);
                    assert_eq!(game.hover_name(&named), "Zombie Data Model");
                    assert_eq!(game.stack_hover_name(&named), "Zombie Data Model");
                    assert_eq!(game.styled_stack_name(&named).plain(), "Zombie Data Model");
                    assert_eq!(
                        game.stack_display_name(&named).plain(),
                        "[Zombie Data Model]"
                    );

                    // Tooltip first line shows the part-supplied name.
                    let tooltip = game
                        .item_resource_tooltip(&named, false, false)
                        .expect("tooltip for stick");
                    let TooltipElement::Text(first_line, _) = &tooltip[0] else {
                        panic!("expected text first line in tooltip");
                    };
                    assert_eq!(first_line.plain(), "Zombie Data Model");

                    // Hotbar highlight starts from the part-supplied name, and highlight_tip
                    // still layers on top of it.
                    game.settings.notification_display_time = 1.0;
                    game.inventory[0] = Some(named.clone());
                    game.selected = 0;
                    game.tick_hud();
                    assert_eq!(
                        game.tool_highlight
                            .last
                            .as_ref()
                            .map(|last| last.hover_name.plain()),
                        Some("Zombie Data Model".to_owned())
                    );
                    assert_eq!(
                        game.tool_highlight.tip,
                        Some(Text::literal("Zombie Data Model [Tier 1]"))
                    );

                    // AnvilMenu compares against the part-supplied hover name: typing it back
                    // unchanged does not count as a rename and produces no result.
                    let env = game.menu_env();
                    let mut anvil = Menu::new(Kind::Anvil);
                    anvil.set_slot(&env, 0, Some(named.clone()));
                    anvil.rename(&env, "Zombie Data Model");
                    assert_eq!(anvil.slot(2), None, "unchanged part name is not a rename");
                    assert_eq!(anvil.data[0], 0);

                    // Changing to a different name does rename as usual.
                    anvil.rename(&env, "Boss Model");
                    let renamed_out = anvil.slot(2).expect("different name produces a rename");
                    assert_eq!(renamed_out.custom_name().as_deref(), Some("Boss Model"));
                    assert_eq!(anvil.data[0], 1);

                    // Stack the part leaves as None keeps vanilla's name.
                    let plain_stick = ItemStack::new("minecraft:stick", 1);
                    let vanilla_stick = game.pack.names.display_item("minecraft:stick");
                    assert_eq!(game.hover_name(&plain_stick), vanilla_stick);
                    assert_eq!(game.styled_stack_name(&plain_stick).plain(), vanilla_stick);
                    assert_eq!(
                        game.stack_display_name(&plain_stick).plain(),
                        format!("[{vanilla_stick}]")
                    );

                    // Another item with no part is never asked.
                    let before_other = ASKED.load(Ordering::Relaxed);
                    let apple = ItemStack::new("minecraft:apple", 2);
                    let vanilla_apple = game.pack.names.display_item("minecraft:apple");
                    assert_eq!(game.hover_name(&apple), vanilla_apple);
                    assert_eq!(game.styled_stack_name(&apple).plain(), vanilla_apple);
                    assert_eq!(
                        game.stack_display_name(&apple).plain(),
                        format!("[{vanilla_apple}]")
                    );
                    assert_eq!(ASKED.load(Ordering::Relaxed), before_other);

                    // `minecraft:custom_name` still wins over the part everywhere.
                    let mut custom = ItemStack::new("minecraft:stick", 2);
                    custom.data_mut().custom_name = Some(Tag::String("My Favourite".into()));
                    assert_eq!(game.hover_name(&custom), "My Favourite");
                    assert_eq!(game.styled_stack_name(&custom).plain(), "My Favourite");
                    assert_eq!(game.stack_display_name(&custom).plain(), "[My Favourite]");
                    let custom_tooltip = game
                        .item_resource_tooltip(&custom, false, false)
                        .expect("tooltip for custom-named stick");
                    let TooltipElement::Text(custom_first, _) = &custom_tooltip[0] else {
                        panic!("expected text first line in tooltip");
                    };
                    assert_eq!(custom_first.plain(), "My Favourite");
                });
            });
        },
    );
}
