//! A command names an item it has no translation for by its description id as vanilla does
//! (`Item.getDescriptionId`): `item.<namespace>.<path>` unless a block shares its id.
//! An untranslated content mod item was named `block.*` because the `item.*` key was missing.
use crate::game::*;

fn named(item: &str) -> String {
    let mut name = String::new();
    crate::game::native_entity_refs::tests::with_game(|game| {
        name = game.stack_display_name(&ItemStack::new(item, 1)).plain();
    });
    name
}

#[test]
#[ignore = "daily"]
fn an_untranslated_mod_item_is_named_by_its_item_key() {
    assert_eq!(named("test_mod:test_item"), "[item.test_mod.test_item]");
    assert_eq!(named("minecraft:raw_iron"), "[Raw Iron]");
    assert_eq!(named("minecraft:stone"), "[Stone]");
}
