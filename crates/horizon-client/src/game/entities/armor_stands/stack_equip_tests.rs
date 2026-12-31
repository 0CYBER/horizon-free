use super::stand_slot;
use horizon_client::items::{ItemInfo, ItemStack, Items};
use horizon_core::nbt::Tag;
use std::collections::{HashMap, HashSet};

/// `hand_equip_slot` with no entity type tags and no server.
fn hand_equip_slot(stack: &ItemStack, items: &Items) -> Option<(usize, &'static str)> {
    super::hand_equip_slot(stack, items, &HashMap::new(), None)
}

fn with_equippable(fields: Vec<(&str, Tag)>) -> ItemStack {
    let mut stack = ItemStack::new("minecraft:stick", 1);
    stack
        .data_mut()
        .set_other("minecraft:equippable", Some(Tag::compound(fields)));
    stack
}

/// A stack's own `equippable` slot, not its item type's, decides where a
/// right-click wears it; a removed component wears nowhere.
#[test]
fn the_hands_armour_slot_comes_from_the_stacks_equippable() {
    let items = Items::for_tests(Default::default());
    let helmet = with_equippable(vec![("slot", Tag::String("head".into()))]);
    assert_eq!(hand_equip_slot(&helmet, &items), Some((0, "head")));
    assert_eq!(
        hand_equip_slot(
            &with_equippable(vec![("slot", Tag::String("chest".into()))]),
            &items
        ),
        Some((1, "chest"))
    );
    let unsupported = with_equippable(vec![("slot", Tag::String("mainhand".into()))]);
    assert_eq!(hand_equip_slot(&unsupported, &items), None);
    let unswappable = with_equippable(vec![
        ("slot", Tag::String("head".into())),
        ("swappable", Tag::Byte(0)),
    ]);
    assert_eq!(hand_equip_slot(&unswappable, &items), None);

    // The item's own component answers while the stack removes it.
    let mut items = Items::for_tests(Default::default());
    std::sync::Arc::make_mut(&mut items.items).insert(
        "minecraft:iron_helmet".into(),
        ItemInfo {
            equip_slot: Some("head".into()),
            ..Default::default()
        },
    );
    let mut removed = ItemStack::new("minecraft:iron_helmet", 1);
    removed.data_mut().set_other(
        "!minecraft:equippable",
        Some(Tag::compound(Vec::<(&str, Tag)>::new())),
    );
    assert_eq!(hand_equip_slot(&removed, &items), None);
}

/// `Equippable.swapWithEquipmentSlot` reads only the component's slot,
/// `swappable` and `allowed_entities`: a stick's own component with an
/// equip sound wears it, a helmet's moved to the chest goes there, and
/// `allowed_entities` leaving the player out (an id, a list, a `#tag`)
/// passes (#20737).
#[test]
fn a_right_click_wears_any_component_shape_the_player_is_allowed() {
    let mut items = Items::for_tests(Default::default());
    std::sync::Arc::make_mut(&mut items.items).insert(
        "minecraft:diamond_helmet".into(),
        ItemInfo {
            equip_slot: Some("head".into()),
            ..Default::default()
        },
    );
    let hat = with_equippable(vec![
        ("slot", Tag::String("head".into())),
        (
            "equip_sound",
            Tag::String("minecraft:item.armor.equip_gold".into()),
        ),
    ]);
    assert_eq!(hand_equip_slot(&hat, &items), Some((0, "head")));

    let helmet = |fields: Vec<(&str, Tag)>| {
        let mut stack = ItemStack::new("minecraft:diamond_helmet", 1);
        stack
            .data_mut()
            .set_other("minecraft:equippable", Some(Tag::compound(fields)));
        stack
    };
    let moved = helmet(vec![
        ("slot", Tag::String("chest".into())),
        ("asset_id", Tag::String("minecraft:diamond".into())),
    ]);
    assert_eq!(hand_equip_slot(&moved, &items), Some((1, "chest")));

    let head = || ("slot", Tag::String("head".into()));
    let only = |allowed: Tag| helmet(vec![head(), ("allowed_entities", allowed)]);
    let zombie = || Tag::String("minecraft:zombie".into());
    let player = || Tag::String("player".into());
    assert_eq!(hand_equip_slot(&only(zombie()), &items), None);
    assert_eq!(hand_equip_slot(&only(Tag::List(vec![])), &items), None);
    assert_eq!(
        hand_equip_slot(&only(Tag::List(vec![zombie(), player()])), &items),
        Some((0, "head"))
    );
    let tags = HashMap::from([(
        "minecraft:wearers".to_owned(),
        HashSet::from(["minecraft:player".to_owned()]),
    )]);
    let wearers = only(Tag::String("#wearers".into()));
    assert_eq!(hand_equip_slot(&wearers, &items), None);
    assert_eq!(
        super::hand_equip_slot(&wearers, &items, &tags, None),
        Some((0, "head"))
    );
}

/// `ArmorStand.interact` puts a stack in the slot its `equippable` names,
/// not the one its item type names.
#[test]
fn an_armor_stands_slot_comes_from_the_stacks_equippable() {
    let items = Items::for_tests(Default::default());
    assert_eq!(
        stand_slot(
            &items,
            &with_equippable(vec![("slot", Tag::String("feet".into()))])
        ),
        2
    );
    assert_eq!(
        stand_slot(
            &items,
            &with_equippable(vec![("slot", Tag::String("offhand".into()))])
        ),
        1
    );
    assert_eq!(stand_slot(&items, &ItemStack::new("minecraft:stick", 1)), 0);
    let mut removed = ItemStack::new("minecraft:stick", 1);
    removed.data_mut().set_other(
        "!minecraft:equippable",
        Some(Tag::compound(Vec::<(&str, Tag)>::new())),
    );
    assert_eq!(stand_slot(&items, &removed), 0);
}
