//! What vanilla's codecs leave out as they decode a saved item. An upgraded
//! world can hold values no codec accepts; vanilla's next save lacks them.
//! Only the bad value goes: `Codec.unboundedMap` and `DataComponentPatch.CODEC`
//! report the error and keep the rest (`TagValueInput` takes the partial
//! result), so the stack, its count and its other components stay.
use horizon_client_core::registries::Registries;
use horizon_core::identifier::Identifier;
use horizon_core::nbt::{Compound, Tag, parse_snbt_fully};
use horizon_world::datafix::dynamic::{as_number, namespaced_eq};

/// An id `registry` holds. Deliberately unlike vanilla, which leaves out any id
/// it does not have: one in another namespace than `minecraft` counts as known,
/// so that opening a world without its mod or pack does not destroy it.
fn known(id: &str, registry: &Registries, kind: &str) -> bool {
    let Ok(id) = Identifier::parse(id) else {
        return false;
    };
    let ids = registry.ids(kind);
    id.namespace() != "minecraft" || ids.is_empty() || ids.contains(&id.to_string())
}

/// The item stacks a saved block entity, entity or player keeps, as
/// `ItemStack.CODEC` reads them against `registry` (the world's own, with its
/// packs and mods). True when something was left out. Riders and a player's
/// vehicle are entities of their own: each is read here as it loads, and one
/// that does not load keeps its items as saved.
pub fn drop_undecodable(record: &mut Tag, registry: &Registries) -> bool {
    let Tag::Compound(record) = record else {
        return false;
    };
    // A mod's record is the mod's to read.
    if matches!(record.get(&"id".into()), Some(Tag::String(id))
        if Identifier::parse(&id.to_string_lossy()).is_ok_and(|id| id.namespace() != "minecraft"))
    {
        return false;
    }
    let mut changed = false;
    for key in [
        "item",
        "Item",
        "RecordItem",
        "Book",
        "FireworksItem",
        "weapon",
    ] {
        if let Some(item) = record.get_mut(&key.into()) {
            changed |= stack(item, registry);
        }
    }
    for key in ["Items", "Inventory", "EnderItems"] {
        if let Some(Tag::List(items)) = record.get_mut(&key.into()) {
            for item in items {
                changed |= stack(item, registry);
            }
        }
    }
    if let Some(Tag::Compound(slots)) = record.get_mut(&"equipment".into()) {
        for item in slots.values_mut() {
            changed |= stack(item, registry);
        }
    }
    if let Some(Tag::List(offers)) = record
        .get_mut(&"Offers".into())
        .and_then(|offers| offers.get_mut("Recipes"))
    {
        for offer in offers {
            if let Some(sell) = offer.get_mut("sell") {
                changed |= stack(sell, registry);
            }
        }
    }
    changed
}

/// The values of component `key`, which a patch can also name without its namespace, or both ways
/// at once.
fn component<'a>(components: &'a mut Compound, key: &'a str) -> impl Iterator<Item = &'a mut Tag> {
    components
        .iter_mut()
        .filter(move |(id, _)| namespaced_eq(&id.to_string_lossy(), key))
        .map(|(_, value)| value)
}

/// Removes component `key` if its value is not `decodable`. True when it did.
fn remove_unless(components: &mut Compound, key: &str, decodable: impl Fn(&Tag) -> bool) -> bool {
    let before = components.len();
    components.retain(|id, value| !namespaced_eq(&id.to_string_lossy(), key) || decodable(value));
    components.len() != before
}

/// `Codec.string(0, 32)`.
fn book_title(title: &Tag) -> bool {
    matches!(title, Tag::String(title) if title.to_string_lossy().encode_utf16().count() <= 32)
}

/// `ItemEnchantments.CODEC`: an unknown id or a level out of range leaves the others.
fn enchantment_levels(levels: &mut Tag, registry: &Registries) -> bool {
    // A `levels` wrapper is the form before 1.21.5, which the item reader still takes.
    let wrapped = matches!(levels.get("levels"), Some(Tag::Compound(_)));
    let levels = if wrapped {
        levels.get_mut("levels")
    } else {
        Some(levels)
    };
    let Some(Tag::Compound(levels)) = levels else {
        return false;
    };
    // An emptied map stays: whether it equals the item's prototype, which a mod can change, is
    // for `clean_stack` to say.
    let before = levels.len();
    levels.retain(|id, level| {
        known(&id.to_string_lossy(), registry, "minecraft:enchantment")
            && as_number(level).is_some_and(|level| (1..=255).contains(&level.int_value()))
    });
    levels.len() != before
}

/// One saved stack and the stacks its components hold.
fn stack(tag: &mut Tag, registry: &Registries) -> bool {
    let Tag::Compound(stack_fields) = tag else {
        return false;
    };
    if !matches!(stack_fields.get(&"id".into()), Some(Tag::String(_))) {
        return false;
    }
    let Some(Tag::Compound(components)) = stack_fields.get_mut(&"components".into()) else {
        return false;
    };
    let mut changed = false;
    for key in ["minecraft:enchantments", "minecraft:stored_enchantments"] {
        changed |= remove_unless(components, key, |levels| matches!(levels, Tag::Compound(_)));
        for levels in component(components, key) {
            changed |= enchantment_levels(levels, registry);
        }
    }
    // `TypedEntityData.codec(EntityType.CODEC)`: no registered `id`, no component. The data can
    // also be written out as SNBT (`CustomData.COMPOUND_TAG_CODEC`).
    let registered = |data: &Tag| {
        matches!(data.get("id"), Some(Tag::String(id))
            if known(&id.to_string_lossy(), registry, "minecraft:entity_type"))
    };
    changed |= remove_unless(components, "minecraft:entity_data", |data| match data {
        Tag::String(text) => {
            parse_snbt_fully(&text.to_string_lossy()).is_ok_and(|data| registered(&data))
        }
        data => registered(data),
    });
    // `WrittenBookContent.CODEC`: `title` and `author` are required. A bad value in an optional
    // field leaves the rest.
    changed |= remove_unless(components, "minecraft:written_book_content", |book| {
        matches!(book.get("author"), Some(Tag::String(_)))
            && book
                .get("title")
                .is_some_and(|title| book_title(title) || title.get("raw").is_some_and(book_title))
    });
    changed |= nested(components, registry);
    if changed && components.is_empty() {
        stack_fields.remove(&"components".into());
    }
    changed
}

fn nested(components: &mut Compound, registry: &Registries) -> bool {
    let mut changed = false;
    for value in component(components, "minecraft:container") {
        let Tag::List(entries) = value else { continue };
        for item in entries.iter_mut().filter_map(|entry| entry.get_mut("item")) {
            changed |= stack(item, registry);
        }
    }
    for key in ["minecraft:bundle_contents", "minecraft:charged_projectiles"] {
        for value in component(components, key) {
            let Tag::List(items) = value else { continue };
            for item in items {
                changed |= stack(item, registry);
            }
        }
    }
    for key in ["minecraft:use_remainder", "minecraft:sulfur_cube_content"] {
        for item in component(components, key) {
            changed |= stack(item, registry);
        }
    }
    for value in component(components, "minecraft:pot_decorations") {
        let Tag::Compound(sides) = value else {
            continue;
        };
        for item in sides.values_mut() {
            changed |= stack(item, registry);
        }
    }
    changed
}

#[cfg(test)]
mod tests {
    use super::*;
    use horizon_core::nbt::parse_snbt;

    fn registry() -> Registries {
        let mut registry = Registries::default();
        registry.set_enchantment_ids(vec![
            "minecraft:sharpness".into(),
            "minecraft:mending".into(),
            "pack:zap".into(),
        ]);
        registry
            .by_registry
            .entry("minecraft:entity_type".into())
            .or_default()
            .ids = vec!["minecraft:bat".into()];
        registry
    }

    /// `items` saved in a chest, decoded, equals `expected` (vanilla's
    /// `ItemStack.CODEC` re-encodes).
    fn check(items: &str, expected: &str) {
        let chest = |items: &str| {
            parse_snbt(&format!("{{id:'minecraft:chest',Items:[{items}]}}"))
                .unwrap()
                .0
        };
        let mut record = chest(items);
        assert_eq!(
            drop_undecodable(&mut record, &registry()),
            items != expected
        );
        assert_eq!(record, chest(expected));
    }

    #[test]
    fn an_unregistered_enchantment_leaves_its_siblings() {
        check(
            "{id:'minecraft:diamond_sword',count:1,components:{'minecraft:enchantments':\
             {'null':2,'minecraft:sharpness':3,'pack:zap':1},'minecraft:damage':5}}",
            "{id:'minecraft:diamond_sword',count:1,components:{'minecraft:enchantments':\
             {'minecraft:sharpness':3,'pack:zap':1},'minecraft:damage':5}}",
        );
        check(
            "{id:'minecraft:enchanted_book',count:1,components:{'minecraft:stored_enchantments':\
             {'minecraft:null':1,'minecraft:mending':1}}}",
            "{id:'minecraft:enchanted_book',count:1,components:{'minecraft:stored_enchantments':\
             {'minecraft:mending':1}}}",
        );
        // Nothing left: the empty map stays an override until the item's prototype is at hand.
        check(
            "{id:'minecraft:diamond_sword',count:1,components:{'minecraft:enchantments':\
             {'minecraft:null':2}}}",
            "{id:'minecraft:diamond_sword',count:1,components:{'minecraft:enchantments':{}}}",
        );
        // Inside a shulker box.
        check(
            "{id:'minecraft:shulker_box',count:1,components:{'minecraft:container':[{slot:0,\
             item:{id:'minecraft:bow',count:1,components:{'minecraft:enchantments':{'null':1}}}},\
             {slot:1,item:{id:'minecraft:stone',count:2}}]}}",
            "{id:'minecraft:shulker_box',count:1,components:{'minecraft:container':[{slot:0,\
             item:{id:'minecraft:bow',count:1,components:{'minecraft:enchantments':{}}}},{slot:1,item:{id:'minecraft:stone',count:2}}]}}",
        );
    }

    /// What vanilla 26.4.1 keeps of these through `TagValueInput.read` and `ItemStack.CODEC`.
    #[test]
    fn an_enchantment_level_out_of_range_leaves_its_siblings() {
        for key in ["minecraft:enchantments", "minecraft:stored_enchantments"] {
            let sword = |levels: &str| {
                format!("{{id:'minecraft:diamond_sword',count:1,components:{{'{key}':{levels}}}}}")
            };
            for level in ["256", "0", "-1", "500", "'two'"] {
                check(
                    &sword(&format!(
                        "{{'minecraft:mending':1,'minecraft:sharpness':{level}}}"
                    )),
                    &sword("{'minecraft:mending':1}"),
                );
            }
            for level in ["1", "255", "3s"] {
                let kept = sword(&format!("{{'minecraft:sharpness':{level}}}"));
                check(&kept, &kept);
            }
        }
    }

    #[test]
    fn a_component_of_the_wrong_type_is_dropped() {
        let item = |components: &str| {
            format!(
                "{{id:'minecraft:bat_spawn_egg',count:1,components:{{{components}'minecraft:custom_name':'x'}}}}"
            )
        };
        for bad in [
            "'minecraft:written_book_content':7,",
            "'minecraft:entity_data':7,",
            "'minecraft:entity_data':'{id:\"Bat\"}',",
            "'minecraft:enchantments':7,",
            "'minecraft:stored_enchantments':[],",
        ] {
            check(&item(bad), &item(""));
        }
        // `TagParser.FLATTENED_CODEC`: the data as text.
        let text = item("'minecraft:entity_data':'{id:\"minecraft:bat\"}',");
        check(&text, &text);
    }

    /// Every component whose codec holds an `ItemStackTemplate`.
    #[test]
    fn stacks_inside_components_are_decoded_too() {
        let bow = |levels: &str| {
            format!(
                "{{id:'minecraft:bow',count:1,components:{{'minecraft:enchantments':{{{levels}'minecraft:mending':1}}}}}}"
            )
        };
        for (key, open, close) in [
            ("container", "[{slot:0,item:", "}]"),
            ("bundle_contents", "[", "]"),
            ("charged_projectiles", "[", "]"),
            ("use_remainder", "", ""),
            ("sulfur_cube_content", "", ""),
            ("pot_decorations", "{back:", "}"),
        ] {
            let item = |levels: &str| {
                format!(
                    "{{id:'minecraft:stone',count:1,components:{{'minecraft:{key}':{open}{}{close}}}}}",
                    bow(levels)
                )
            };
            check(&item("'minecraft:null':1,"), &item(""));
        }
    }

    #[test]
    fn an_arrows_weapon_is_decoded_too() {
        let arrow = |levels: &str| {
            parse_snbt(&format!(
                "{{id:'minecraft:arrow',weapon:{{id:'minecraft:bow',count:1,components:\
                 {{'minecraft:enchantments':{{{levels}'minecraft:mending':1}}}}}}}}"
            ))
            .unwrap()
            .0
        };
        let mut record = arrow("'minecraft:null':1,");
        assert!(drop_undecodable(&mut record, &registry()));
        assert_eq!(record, arrow(""));
    }

    /// The forms the item reader takes besides vanilla's own.
    #[test]
    fn short_component_names_and_the_old_levels_wrapper_are_cleaned_too() {
        for (levels, kept) in [
            (
                "{enchantments:{'null':1,sharpness:3}}",
                "{enchantments:{sharpness:3}}",
            ),
            // Both names at once: the reader takes the later one.
            (
                "{enchantments:{sharpness:1},'minecraft:enchantments':{'null':1,mending:1}}",
                "{enchantments:{sharpness:1},'minecraft:enchantments':{mending:1}}",
            ),
            (
                "{'minecraft:enchantments':{levels:{'null':1,'minecraft:sharpness':3}}}",
                "{'minecraft:enchantments':{levels:{'minecraft:sharpness':3}}}",
            ),
            (
                "{bundle_contents:[{id:'minecraft:bow',count:1,components:{entity_data:{id:'Bat'}}}]}",
                "{bundle_contents:[{id:'minecraft:bow',count:1}]}",
            ),
        ] {
            let item = |components: &str| {
                format!("{{id:'minecraft:bundle',count:1,components:{components}}}")
            };
            check(&item(levels), &item(kept));
        }
    }

    #[test]
    fn an_unregistered_entity_type_drops_only_the_entity_data() {
        check(
            "{id:'minecraft:bat_spawn_egg',count:3,components:{'minecraft:entity_data':\
             {CustomName:'Egg 0',id:'Bat'},'minecraft:custom_name':'x'}}",
            "{id:'minecraft:bat_spawn_egg',count:3,components:{'minecraft:custom_name':'x'}}",
        );
        check(
            "{id:'minecraft:pig_spawn_egg',count:1,components:{'minecraft:entity_data':\
             {id:'minecraft:nothing'}}}",
            "{id:'minecraft:pig_spawn_egg',count:1}",
        );
        for kept in ["bat", "minecraft:bat", "mod:ghost"] {
            let egg = format!(
                "{{id:'minecraft:bat_spawn_egg',count:1,components:{{'minecraft:entity_data':\
                 {{id:'{kept}',Health:1.0f}}}}}}"
            );
            check(&egg, &egg);
        }
    }

    #[test]
    fn a_written_book_without_an_author_loses_only_its_content() {
        check(
            "{id:'minecraft:written_book',count:1,components:{'minecraft:written_book_content':\
             {title:{raw:''}},'minecraft:custom_name':'x'}}",
            "{id:'minecraft:written_book',count:1,components:{'minecraft:custom_name':'x'}}",
        );
        let signed = "{id:'minecraft:written_book',count:1,components:\
             {'minecraft:written_book_content':{title:{raw:''},author:''}}}";
        check(signed, signed);
        let book = |content: &str| {
            format!(
                "{{id:'minecraft:written_book',count:1,components:\
                 {{'minecraft:written_book_content':{content},'minecraft:custom_name':'x'}}}}"
            )
        };
        let (fits, long) = ("a".repeat(32), "a".repeat(33));
        for content in [
            "{title:{raw:'abc'},author:3}".to_owned(),
            "{title:3,author:'x'}".to_owned(),
            "{title:{raw:3},author:'x'}".to_owned(),
            format!("{{title:{{raw:'{long}'}},author:'x'}}"),
        ] {
            check(
                &book(&content),
                "{id:'minecraft:written_book',count:1,components:{'minecraft:custom_name':'x'}}",
            );
        }
        for content in [
            format!("{{title:{{raw:'{fits}'}},author:'x'}}"),
            "{title:'abc',author:'x'}".to_owned(),
        ] {
            check(&book(&content), &book(&content));
        }
    }
}
