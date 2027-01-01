use super::*;

/// The raid captain's banner keeps the name, rarity and hidden pattern
/// layers `Raid.getBannerComponentPatch` gives it, so a guest's copy reads
/// as the ominous banner rather than a white one (#12530).
#[test]
fn an_ominous_banner_keeps_its_name_across_the_wire() {
    let mut components = vec![String::new(); component::BANNER_PATTERNS as usize + 1];
    for (id, name) in [
        (component::ITEM_NAME, "minecraft:item_name"),
        (component::RARITY, "minecraft:rarity"),
        (component::TOOLTIP_DISPLAY, "minecraft:tooltip_display"),
        (component::BANNER_PATTERNS, "minecraft:banner_patterns"),
    ] {
        components[id as usize] = name.to_owned();
    }
    let items = ["minecraft:air", "minecraft:white_banner"];
    let builtin = item_registries(&items, components);
    let layers = crate::item_data::OMINOUS_LAYERS;
    let dynamic = Dynamic {
        registries: [(
            "minecraft:banner_pattern".to_owned(),
            layers
                .iter()
                .map(|(pattern, _)| (format!("minecraft:{pattern}"), None))
                .collect(),
        )]
        .into(),
        ..Default::default()
    };
    let id = |registry: &str, name: &str| {
        builtin
            .get(registry)
            .and_then(|ids| ids.id(name))
            .or_else(|| dynamic.id(registry, name))
    };
    let wire = crate::lan::guest::stack_to_network(
        |name| id("minecraft:item", name).unwrap_or(0),
        id,
        &Some(crate::mobs::raider::ominous_banner()),
    );
    // Read it as a peer does: the slot codec, then the components.
    let mut w = Writer::new();
    Slot::write(&wire, &mut w);
    let mut r = Reader::new(&w.data);
    let read = Slot::read(&mut r).unwrap().unwrap();
    assert_eq!(r.remaining(), 0);
    let back = from_network(&read, &builtin, &dynamic);
    let d = back.data().expect("components");
    assert!(d.ominous_banner, "the name reads as the ominous banner");
    assert_eq!(d.banner_patterns.len(), layers.len());
    // The modelled parts are not duplicated into `other`.
    assert_eq!(d.other("minecraft:item_name"), None);
    assert_eq!(d.other("minecraft:rarity"), None);
    assert_eq!(d.other("minecraft:tooltip_display"), None);
}

/// A painting's `painting/variant` (a `painting_variant` holder, id 110)
/// crosses the wire both ways: a server's creative slot gets the variant
/// its client picked, and a client's tooltip names the server's.
#[test]
fn a_painting_keeps_its_variant_across_the_wire() {
    let mut components = vec![String::new(); 111];
    components[110] = "minecraft:painting/variant".into();
    let items = ["minecraft:air", "minecraft:painting"];
    let builtin = item_registries(&items, components);
    let variants = ["minecraft:alban", "minecraft:kebab"];
    let dynamic = Dynamic {
        registries: [(
            "minecraft:painting_variant".to_owned(),
            variants.iter().map(|v| (v.to_string(), None)).collect(),
        )]
        .into(),
        ..Default::default()
    };
    // ItemStack.OPTIONAL_STREAM_CODEC: count 1, the painting, one added
    // component (110: the reference to kebab, its id plus one), none removed.
    let vanilla = [1u8, 1, 1, 0, 110, 2];
    let stack = Slot::read(&mut Reader::new(&vanilla)).unwrap().unwrap();
    let back = from_network(&stack, &builtin, &dynamic);
    let variant = |s: &ItemStack| {
        s.data()
            .and_then(|d| d.other("minecraft:painting/variant"))
            .cloned()
    };
    assert_eq!(variant(&back), Some(Tag::String("minecraft:kebab".into())));
    let mut alban = ItemStack::new("minecraft:painting", 1);
    alban.data_mut().set_other(
        "minecraft:painting/variant",
        Some(Tag::String("minecraft:alban".into())),
    );
    let wire = crate::lan::guest::stack_to_network(
        |name| items.iter().position(|i| *i == name).unwrap_or(0) as i32,
        |registry, name| dynamic.id(registry, name),
        &Some(alban.clone()),
    );
    let mut w = Writer::new();
    Slot::write(&wire, &mut w);
    assert_eq!(w.data, [1, 1, 1, 0, 110, 1]);
    let wire = Slot::read(&mut Reader::new(&w.data)).unwrap().unwrap();
    assert_eq!(
        variant(&from_network(&wire, &builtin, &dynamic)),
        variant(&alban)
    );
}

/// A stack's own `attribute_modifiers` (id 16) cross the wire both ways: a
/// server's patch reaches the client's stack as the list its attributes and
/// tooltip read in place of the item type's, a patch that removes the
/// component leaves it none, and a host sends both on as they came.
#[test]
fn a_stacks_own_attribute_modifiers_cross_the_wire() {
    use horizon_items::item_data::ModifierRow;
    let names = |n: &[&str]| n.iter().map(|s| s.to_string()).collect::<Vec<_>>();
    let mut components = vec![String::new(); 17];
    components[component::ATTRIBUTE_MODIFIERS as usize] = "minecraft:attribute_modifiers".into();
    let builtin = Builtin {
        registries: [
            (
                "minecraft:item".to_owned(),
                Ids::from_names(names(&["minecraft:air", "minecraft:diamond_helmet"])),
            ),
            (
                "minecraft:data_component_type".to_owned(),
                Ids::from_names(components),
            ),
            (
                "minecraft:attribute".to_owned(),
                Ids::from_names(names(&[
                    "minecraft:armor",
                    "minecraft:armor_toughness",
                    "minecraft:luck",
                ])),
            ),
        ]
        .into(),
    };
    let dynamic = Dynamic::default();
    let id = |registry: &str, name: &str| builtin.get(registry)?.id(name);
    let sent_on = |stack: ItemStack| {
        let wire = crate::lan::guest::stack_to_network(
            |name| id("minecraft:item", name).unwrap_or(0),
            id,
            &Some(stack),
        );
        let mut w = Writer::new();
        Slot::write(&wire, &mut w);
        w.data
    };
    let helmet = [ModifierRow::new(
        "minecraft:armor",
        "minecraft:armor.helmet",
        3.0,
        "add_value",
        "head",
    )];
    // ItemStack.OPTIONAL_STREAM_CODEC: one diamond helmet, one component
    // added: one entry, luck (id 2), `test:charm`, 1.5, add_value (0), the
    // head slot group (7) and the default display (0).
    let mut vanilla = Writer::new();
    for v in [1, 1, 1, 0, component::ATTRIBUTE_MODIFIERS, 1, 2] {
        vanilla.varint(v);
    }
    vanilla.string("test:charm");
    vanilla.f64(1.5);
    for v in [0, 7, 0] {
        vanilla.varint(v);
    }
    let stack = Slot::read(&mut Reader::new(&vanilla.data))
        .unwrap()
        .unwrap();
    let back = from_network(&stack, &builtin, &dynamic);
    assert_eq!(
        &*back.default_attribute_modifiers_or(&helmet),
        [ModifierRow::new(
            "minecraft:luck",
            "test:charm",
            1.5,
            "add_value",
            "head"
        )]
    );
    assert_eq!(sent_on(back), vanilla.data);
    // The same helmet with the component removed: no modifiers at all.
    let removed = [1, 1, 0, 1, component::ATTRIBUTE_MODIFIERS as u8];
    let stack = Slot::read(&mut Reader::new(&removed)).unwrap().unwrap();
    let back = from_network(&stack, &builtin, &dynamic);
    assert!(back.default_attribute_modifiers_or(&helmet).is_empty());
    assert_eq!(sent_on(back), removed);
}

/// A sign picked with its data (`SignBlockEntity.collectImplicitComponents`)
/// keeps its text across the wire both ways: `sign_text_front` and
/// `sign_text_back` (ids 119 and 120, `SignText.STREAM_CODEC`) reach the
/// client's stack, whose own placement puts the text on the sign (#8102).
#[test]
fn a_signs_text_crosses_the_wire() {
    let mut components = vec![String::new(); 121];
    components[119] = "minecraft:sign_text_front".into();
    components[120] = "minecraft:sign_text_back".into();
    let items = ["minecraft:air", "minecraft:oak_sign"];
    let builtin = item_registries(&items, components);
    let dynamic = Dynamic::default();
    let line = |s: &str| Tag::String(s.into());
    let text = |lines: [&str; 4], color: &str, glowing: i8| {
        Tag::compound([
            ("messages", Tag::List(lines.map(line).to_vec())),
            ("color", Tag::String(color.into())),
            ("has_glowing_text", Tag::Byte(glowing)),
        ])
    };
    let front = text(["Line one", "Line two", "", "Line four"], "black", 0);
    let back = text(["", "back", "", ""], "red", 1);
    let mut sign = ItemStack::new("minecraft:oak_sign", 1);
    sign.data_mut()
        .set_other("minecraft:sign_text_front", Some(front.clone()));
    sign.data_mut()
        .set_other("minecraft:sign_text_back", Some(back.clone()));
    let wire = crate::lan::guest::stack_to_network(
        |name| items.iter().position(|i| *i == name).unwrap_or(0) as i32,
        |_, _| None,
        &Some(sign),
    );
    let mut w = Writer::new();
    Slot::write(&wire, &mut w);
    let wire = Slot::read(&mut Reader::new(&w.data)).unwrap().unwrap();
    let client = from_network(&wire, &builtin, &dynamic);
    let data = client.data().expect("the sign's components");
    assert_eq!(data.other("minecraft:sign_text_front"), Some(&front));
    assert_eq!(data.other("minecraft:sign_text_back"), Some(&back));
}

/// `minecraft:custom_data` and `minecraft:custom_model_data` are part of
/// vanilla's DataComponentPatch, so they must cross integrated-server/LAN
/// inventory sync like any other component (item models read them back:
/// `item_model.rs`'s `custom_data_at`).
#[test]
fn custom_data_and_custom_model_data_survive_lan_sync() {
    let mut components = vec![String::new(); component::CUSTOM_MODEL_DATA as usize + 1];
    components[component::CUSTOM_DATA as usize] = "minecraft:custom_data".into();
    components[component::CUSTOM_MODEL_DATA as usize] = "minecraft:custom_model_data".into();
    let builtin = item_registries(&["minecraft:air", "minecraft:stick"], components);
    let dynamic = Dynamic::default();
    let mut item = ItemStack::new("minecraft:stick", 1);
    item.data_mut().set_other(
        "minecraft:custom_data",
        Some(Tag::compound([(
            "mymod_material",
            Tag::String("ruby".into()),
        )])),
    );
    item.data_mut().set_other(
        "minecraft:custom_model_data",
        Some(Tag::compound([
            ("colors", Tag::List(vec![Tag::Int(0x00a0_a0a0)])),
            ("flags", Tag::List(vec![Tag::Byte(1)])),
            ("floats", Tag::List(vec![Tag::Float(1.0f32.to_bits())])),
            ("strings", Tag::List(vec![Tag::String("mymod:ruby".into())])),
        ])),
    );
    let wire = crate::lan::guest::stack_to_network(
        |name| builtin.get("minecraft:item").unwrap().id(name).unwrap(),
        |_, _| None,
        &Some(item.clone()),
    );
    let mut w = Writer::new();
    Slot::write(&wire, &mut w);
    let received = Slot::read(&mut Reader::new(&w.data)).unwrap().unwrap();
    let back = from_network(&received, &builtin, &dynamic);
    let other = |s: &ItemStack, id: &str| s.data().and_then(|d| d.other(id)).cloned();
    assert_eq!(
        other(&back, "minecraft:custom_data"),
        other(&item, "minecraft:custom_data")
    );
    assert_eq!(
        other(&back, "minecraft:custom_model_data"),
        other(&item, "minecraft:custom_model_data")
    );
}

#[test]
fn rarity_survives_lan_sync_and_enchantment_upgrade() {
    let mut components = vec![String::new(); component::RARITY as usize + 1];
    components[component::RARITY as usize] = "minecraft:rarity".into();
    let builtin = item_registries(&["minecraft:air", "minecraft:stick"], components);
    let dynamic = Dynamic::default();
    let mut item = ItemStack::new("minecraft:stick", 1);
    item.data_mut()
        .set_other("minecraft:rarity", Some(Tag::String("epic".into())));
    item.enchant("minecraft:aqua_affinity", 1);

    let wire = crate::lan::guest::stack_to_network(
        |name| builtin.get("minecraft:item").unwrap().id(name).unwrap(),
        |_, _| None,
        &Some(item.clone()),
    );
    let mut w = Writer::new();
    Slot::write(&wire, &mut w);
    let received = Slot::read(&mut Reader::new(&w.data)).unwrap().unwrap();
    assert_eq!(
        received.component(component::RARITY),
        Some(&Component::Int(3))
    );

    let back = from_network(&received, &builtin, &dynamic);
    assert_eq!(
        back.data().and_then(|d| d.other("minecraft:rarity")),
        Some(&Tag::String("epic".into()))
    );
    assert_eq!(crate::item_tooltip::rarity(&back, "common"), "epic");
}

/// A cobblestone stack of 20 whose own limit is 16, plus a custom-data
/// marker, comes back with the same count, limit and marker. Removing the
/// component is a `!minecraft:max_stack_size` patch.
#[test]
fn a_stack_keeps_its_max_stack_size_across_the_wire() {
    let mut components = vec![String::new(); 2];
    components[component::CUSTOM_DATA as usize] = "minecraft:custom_data".into();
    components[component::MAX_STACK_SIZE as usize] = "minecraft:max_stack_size".into();
    let builtin = item_registries(&["minecraft:air", "minecraft:cobblestone"], components);
    let dynamic = Dynamic::default();
    let marker = Tag::compound([("marker", Tag::Byte(1))]);
    let mut item = ItemStack::new("minecraft:cobblestone", 20);
    item.data_mut()
        .set_other("minecraft:max_stack_size", Some(Tag::Int(16)));
    item.data_mut()
        .set_other("minecraft:custom_data", Some(marker.clone()));
    let wire = crate::lan::guest::stack_to_network(
        |name| builtin.get("minecraft:item").unwrap().id(name).unwrap(),
        |_, _| None,
        &Some(item),
    )
    .unwrap();
    let mut w = Writer::new();
    Slot::write(&Some(wire), &mut w);
    let received = Slot::read(&mut Reader::new(&w.data)).unwrap().unwrap();
    assert_eq!(received.count, 20);
    assert_eq!(
        received.component(component::MAX_STACK_SIZE),
        Some(&Component::Int(16))
    );
    let back = from_network(&received, &builtin, &dynamic);
    assert_eq!(back.count, 20);
    assert_eq!(
        back.data()
            .and_then(|d| d.other("minecraft:max_stack_size")),
        Some(&Tag::Int(16))
    );
    assert_eq!(
        back.data().and_then(|d| d.other("minecraft:custom_data")),
        Some(&marker)
    );

    let mut cleared = ItemStack::new("minecraft:cobblestone", 1);
    cleared.data_mut().set_other(
        "!minecraft:max_stack_size",
        Some(Tag::Compound(Default::default())),
    );
    let wire = crate::lan::guest::stack_to_network(
        |name| builtin.get("minecraft:item").unwrap().id(name).unwrap(),
        |_, _| None,
        &Some(cleared),
    )
    .unwrap();
    assert!(wire.removed.contains(&component::MAX_STACK_SIZE));
    let back = from_network(&wire, &builtin, &dynamic);
    assert!(
        back.data()
            .is_some_and(|d| d.other("!minecraft:max_stack_size").is_some())
    );
}

/// `DataComponentPatch` keeps every component a server took away, whatever reads it:
/// `iron_spear[!item_model]`, an invisible item, was drawn as the spear again.
#[test]
fn every_component_a_server_removes_stays_removed() {
    let builtin = item_registries(
        &["minecraft:air", "minecraft:iron_spear"],
        component::NAMES.iter().map(|s| s.to_string()).collect(),
    );
    let mut wire = Stack::new(1, 1);
    wire.removed = (0..component::NAMES.len() as i32).collect();
    let back = from_network(&wire, &builtin, &Dynamic::default());
    let data = back.data().unwrap();
    let kept = |name: &&str| data.other(&format!("!{name}")).is_none();
    let lost: Vec<_> = component::NAMES.iter().copied().filter(kept).collect();
    assert_eq!(lost, [""; 0]);
}

#[test]
fn a_network_disc_without_jukebox_playable_omits_the_song_tooltip() {
    use crate::item_tooltip::{jukebox_line, name_line, tooltip_display};

    let builtin = item_registries(
        &["minecraft:air", "minecraft:music_disc_13"],
        component::NAMES.iter().map(|s| s.to_string()).collect(),
    );
    let disc = crate::items::ItemInfo {
        jukebox_song: Some("minecraft:13".into()),
        ..Default::default()
    };
    let song = |wire: Stack| {
        let mut w = Writer::new();
        Slot::write(&Some(wire), &mut w);
        let received = Slot::read(&mut Reader::new(&w.data)).unwrap().unwrap();
        let stack = from_network(&received, &builtin, &Dynamic::default());
        assert_eq!(name_line(&stack, &|_| None), "Test");
        jukebox_line(&stack, Some(&disc), &tooltip_display(&stack, None), &|_| {
            None
        })
    };
    let mut wire = Stack::new(1, 1);
    wire.added.push((
        component::ITEM_NAME,
        Component::Text(Tag::String("Test".into())),
    ));
    assert_eq!(
        song(wire.clone()).as_deref(),
        Some("jukebox_song.minecraft.13")
    );
    wire.removed.push(component::JUKEBOX_PLAYABLE);
    assert_eq!(song(wire), None);
}

/// A server-sent `golden_sword[!minecraft:tool]` patch decodes to a
/// `!minecraft:tool` marker, so readers that gate on the tool component
/// (mining, and the piglin arm pose) see the removal instead of the
/// sword's prototype default.
#[test]
fn a_network_tool_removal_reaches_the_decoded_stack() {
    let mut components = vec![String::new(); component::TOOL as usize + 1];
    components[component::TOOL as usize] = "minecraft:tool".into();
    let builtin = item_registries(&["minecraft:air", "minecraft:golden_sword"], components);
    let dynamic = Dynamic::default();
    let mut wire = Stack::new(1, 1);
    wire.removed.push(component::TOOL);
    let back = from_network(&wire, &builtin, &dynamic);
    assert_eq!(&*back.item, "minecraft:golden_sword");
    assert!(
        back.data()
            .is_some_and(|d| d.other("!minecraft:tool").is_some()),
        "{back:?}"
    );
}

/// A server's `food` and `use_cooldown` are the stack's own, and taking them away leaves
/// none, not the item's: who may eat it and its cooldown group follow what was sent.
#[test]
fn a_servers_food_and_use_cooldown_reach_the_decoded_stack() {
    use crate::cooldowns::{self, UseCooldown};
    let mut components = vec![String::new(); component::USE_COOLDOWN as usize + 1];
    components[component::FOOD as usize] = "minecraft:food".into();
    components[component::USE_COOLDOWN as usize] = "minecraft:use_cooldown".into();
    let builtin = item_registries(&["minecraft:air", "minecraft:apple"], components);
    let received = |bytes: &[u8]| {
        let mut r = Reader::new(bytes);
        let wire = Slot::read(&mut r).unwrap().unwrap();
        assert_eq!(r.remaining(), 0);
        from_network(&wire, &builtin, &Dynamic::default())
    };
    let (food_id, cooldown_id) = (component::FOOD as u8, component::USE_COOLDOWN as u8);

    // One apple, two components added, none removed.
    let mut bytes = vec![1, 1, 2, 0];
    // FoodProperties: nutrition 3, saturation 0.5, canAlwaysEat.
    bytes.extend([food_id, 3, 0x3F, 0, 0, 0, 1]);
    // UseCooldown: 2 seconds, and a group without a namespace.
    bytes.extend([cooldown_id, 0x40, 0, 0, 0, 1, 4]);
    bytes.extend(b"dash");
    let own = received(&bytes);
    assert_eq!(food(&own, None), Some((3, 0.5)));
    assert!(can_always_eat(&own, false));
    let cooldown = cooldowns::component(&own, None).unwrap();
    assert_eq!(cooldown.ticks(), 40);
    assert_eq!(cooldown.group.as_deref(), Some("minecraft:dash"));

    let taken = received(&[1, 1, 0, 2, food_id, cooldown_id]);
    assert_eq!(food(&taken, Some((4, 2.4))), None);
    assert!(!can_always_eat(&taken, true));
    let items_own = UseCooldown {
        seconds: 1.0,
        group: None,
    };
    assert_eq!(cooldowns::component(&taken, Some(&items_own)), None);
}

#[test]
fn from_network_normalises_unknown_air_and_empty_stacks_to_empty() {
    let builtin = Builtin {
        registries: [(
            "minecraft:item".into(),
            Ids::from_names(vec!["minecraft:air".into(), "minecraft:stone".into()]),
        )]
        .into(),
    };
    let dynamic = Dynamic::default();
    let mut unknown = Stack::new(999, 7);
    unknown.wire = horizon_protocol::item::WirePatch(Some(Arc::from([0u8, 0])));
    for wire in [
        unknown,
        Stack::new(0, 5),
        Stack::new(1, 0),
        Stack::new(1, -2),
    ] {
        let decoded = from_network(&wire, &builtin, &dynamic);
        assert_eq!(decoded, ItemStack::new("minecraft:air", 0));
        assert!(decoded.extra.is_none());
    }

    let stone = from_network(&Stack::new(1, 3), &builtin, &dynamic);
    assert_eq!(stone, ItemStack::new("minecraft:stone", 3));
}

/// `Equippable.swappable` comes from the stack's component, saved or the
/// server's patch, and its slot does too.
#[test]
fn equippable_swappable_comes_from_the_stack() {
    let items = crate::items::Items::for_tests(Default::default());
    let mut helmet = ItemStack::new("minecraft:iron_helmet", 1);
    helmet.data_mut().set_other(
        "minecraft:equippable",
        Some(Tag::compound([("slot", Tag::String("head".into()))])),
    );
    assert_eq!(equippable_slot(&helmet, &items).as_deref(), Some("head"));
    assert!(equippable(&helmet, &items).unwrap().swappable);

    helmet.data_mut().set_other(
        "minecraft:equippable",
        Some(Tag::compound([
            ("slot", Tag::String("head".into())),
            ("swappable", Tag::Byte(0)),
        ])),
    );
    assert_eq!(equippable_slot(&helmet, &items).as_deref(), Some("head"));
    assert!(!equippable(&helmet, &items).unwrap().swappable);

    // The server's patch: slot 4 (head), a registry sound (26.4: present, then the holder), no asset id,
    // camera overlay or allowed entities, dispensable and swappable false,
    // then the fields this reader doesn't keep (damageOnHurt,
    // equipOnInteract and canBeSheared false, a registry shearing sound).
    // A patch carries the whole component, not just the prefix read here.
    // Both sounds are optional since 26.4, so each has its presence flag.
    let mut bytes = vec![4, 1, 1, 0, 0, 0, 0, 0, 0, 0, 0, 1, 1];
    let mut patch = vec![1, 0, component::EQUIPPABLE as u8, bytes.len() as u8];
    patch.append(&mut bytes);
    let mut stick = ItemStack::new("minecraft:stick", 1);
    stick.data_mut().wire = crate::item_data::Wire::new(stick.clone(), Arc::from(patch));
    assert_eq!(equippable_slot(&stick, &items).as_deref(), Some("head"));
    assert!(!equippable(&stick, &items).unwrap().swappable);
}

/// A patch's `equippable` value: slot 4 (head), a registry sound, no asset
/// id or camera overlay, `allowedEntities` appended by `entities`, then
/// `dispensable` and `swappable` both false, then the fields after them.
fn equippable_value(entities: impl FnOnce(&mut Writer)) -> Vec<u8> {
    let mut w = Writer::new();
    w.varint(4);
    w.bool(true); // the equip sound is optional since 26.4
    w.varint(1);
    w.bool(false);
    w.bool(false);
    w.bool(true);
    entities(&mut w);
    w.bool(false);
    w.bool(false);
    // damageOnHurt, equipOnInteract, canBeSheared and shearingSound are
    // part of the component even though this reader keeps none of them.
    w.bool(false);
    w.bool(false);
    w.bool(false);
    w.bool(true);
    w.varint(1);
    w.data
}

/// `Equippable.STREAM_CODEC` reads `allowedEntities` as a tag's id directly
/// after the 0, or a count of one plus entity type ids, then `dispensable`
/// and `swappable`: the extra int before the tag this reader once read
/// misaligned it and lost the flags.
#[test]
fn an_equippable_patch_reads_its_allowed_entities() {
    let tag = "minecraft:can_equip_saddle";
    let value = equippable_value(|w| {
        w.varint(0);
        w.string(tag);
    });
    let (decoded, allowed) = decode_equippable(&value).unwrap();
    assert_eq!(decoded.slot, "head");
    assert!(!decoded.swappable);
    assert_eq!(allowed, Some(AllowedEntities::Tag(tag.into())));

    // The same value on a stack: the server's patch sets the slot and the
    // swappable flag rather than the component's default.
    let items = crate::items::Items::for_tests(Default::default());
    let mut patch = vec![1, 0, component::EQUIPPABLE as u8, value.len() as u8];
    patch.extend_from_slice(&value);
    let mut stick = ItemStack::new("minecraft:stick", 1);
    stick.data_mut().wire = crate::item_data::Wire::new(stick.clone(), Arc::from(patch));
    let decoded = equippable(&stick, &items).unwrap();
    assert_eq!(decoded.slot, "head");
    assert!(!decoded.swappable);

    // Two entity type ids: the count is one more than the ids it holds.
    let value = equippable_value(|w| {
        w.varint(3);
        w.varint(47);
        w.varint(100);
    });
    let (decoded, allowed) = decode_equippable(&value).unwrap();
    assert_eq!(decoded.slot, "head");
    assert!(!decoded.swappable);
    assert_eq!(allowed, Some(AllowedEntities::Ids(vec![47, 100])));
}

/// `Equippable.canBeEquippedBy` of a server's patch: its `#tag` holds the
/// entity when the entity type tags do, its ids when the entity type
/// registry names the entity by one of them (#20737).
#[test]
fn an_equippable_patch_allows_only_its_entities() {
    let items = crate::items::Items::for_tests(Default::default());
    let on_stick = |value: Vec<u8>| {
        let mut patch = vec![1, 0, component::EQUIPPABLE as u8, value.len() as u8];
        patch.extend_from_slice(&value);
        let mut stick = ItemStack::new("minecraft:stick", 1);
        stick.data_mut().wire = crate::item_data::Wire::new(stick.clone(), Arc::from(patch));
        stick
    };
    let tagged = on_stick(equippable_value(|w| {
        w.varint(0);
        w.string("minecraft:wearers");
    }));
    let tags = HashMap::from([(
        "minecraft:wearers".to_owned(),
        HashSet::from(["minecraft:zombie".to_owned()]),
    )]);
    let allows = |stack: &ItemStack, entity: &str, builtin: Option<&Builtin>| {
        equippable_allows(stack, &items, entity, &tags, builtin)
    };
    assert!(allows(&tagged, "minecraft:zombie", None));
    assert!(!allows(&tagged, "minecraft:player", None));
    // An empty id list (a count of one) allows nobody, even with no registry to name ids.
    let nobody = on_stick(equippable_value(|w| {
        w.varint(1);
    }));
    assert!(!allows(&nobody, "minecraft:player", None));

    let mut builtin = Builtin::default();
    builtin.registries.insert(
        "minecraft:entity_type".into(),
        Ids::from_names(vec!["minecraft:player".into(), "minecraft:zombie".into()]),
    );
    // One id: the count is one more than the ids it holds.
    let zombies = on_stick(equippable_value(|w| {
        w.varint(2);
        w.varint(1);
    }));
    assert!(allows(&zombies, "minecraft:zombie", Some(&builtin)));
    assert!(!allows(&zombies, "minecraft:player", Some(&builtin)));
}

/// A server's writable book keeps each page's filtered text through the
/// wire conversion and the saved components: a `Filterable` page saves
/// as `{raw: ..}`, with `filtered` when the page has one.
#[test]
fn a_servers_writable_book_keeps_its_filtered_pages() {
    let mut components = vec![String::new(); component::WRITABLE_BOOK_CONTENT as usize + 1];
    components[component::WRITABLE_BOOK_CONTENT as usize] =
        "minecraft:writable_book_content".into();
    let builtin = item_registries(&["minecraft:air", "minecraft:writable_book"], components);
    let mut wire = Stack::new(1, 1);
    wire.added.push((
        component::WRITABLE_BOOK_CONTENT,
        Component::WritableBook {
            pages: vec!["hi".into(), "plain".into()],
            filtered: vec![Some("**".into()), None],
        },
    ));
    let book = from_network(&wire, &builtin, &Dynamic::default());
    let data = book.data().expect("writable content");
    assert_eq!(data.writable_pages, ["hi", "plain"]);
    assert_eq!(
        data.writable_filtered(),
        [Some("**".to_string()), None].as_slice()
    );
    let saved = crate::item_data::components_tag(0, Some(data)).expect("saved components");
    assert_eq!(
        saved.get("minecraft:writable_book_content"),
        Some(&Tag::compound([(
            "pages",
            Tag::List(vec![
                Tag::compound([
                    ("raw", Tag::String("hi".into())),
                    ("filtered", Tag::String("**".into())),
                ]),
                Tag::compound([("raw", Tag::String("plain".into()))]),
            ]),
        )])),
    );
}
