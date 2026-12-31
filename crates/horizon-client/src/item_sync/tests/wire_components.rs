use super::*;

/// An `attack_range` patch keeps vanilla's field names across the wire: the
/// creative reach is `min_creative_reach`/`max_creative_reach`, not an
/// invented momentum, so predicates and `/data` read what the server sent.
#[test]
fn an_attack_range_patch_keeps_vanillas_field_names() {
    let mut components = vec![String::new(); component::ATTACK_RANGE as usize + 1];
    components[component::ATTACK_RANGE as usize] = "minecraft:attack_range".into();
    let items = ["minecraft:air", "minecraft:diamond_spear"];
    let builtin = item_registries(&items, components);
    let mut wire = Stack::new(1, 1);
    wire.added.push((
        component::ATTACK_RANGE,
        Component::AttackRange([1.0, 6.5, 2.0, 6.0, 0.5, 1.5]),
    ));
    let mut w = Writer::new();
    Slot::write(&Some(wire), &mut w);
    let wire = Slot::read(&mut Reader::new(&w.data)).unwrap().unwrap();
    let back = from_network(&wire, &builtin, &Dynamic::default());
    let tag = back
        .data()
        .and_then(|d| d.other("minecraft:attack_range"))
        .cloned()
        .expect("the component is kept");
    let field = |name: &str| tag.get(name).cloned();
    assert_eq!(
        field("min_creative_reach"),
        Some(Tag::Float(2.0f32.to_bits()))
    );
    assert_eq!(
        field("max_creative_reach"),
        Some(Tag::Float(6.0f32.to_bits()))
    );
    assert_eq!(field("hitbox_margin"), Some(Tag::Float(0.5f32.to_bits())));
    assert_eq!(field("min_attack_momentum"), None);
    assert_eq!(field("max_attack_momentum"), None);
}

/// A potion with no type, a colour, a name and a custom effect keeps all
/// of them across the wire (`PotionContents.STREAM_CODEC`), so the client
/// colours the bottle from the effect and lists it.
#[test]
fn custom_potion_contents_survive_the_wire() {
    let mut components = vec![String::new(); component::POTION_CONTENTS as usize + 1];
    components[component::POTION_CONTENTS as usize] = "minecraft:potion_contents".into();
    let items = ["minecraft:air", "minecraft:potion"];
    let names = |names: &[&str]| Ids::from_names(names.iter().map(|s| s.to_string()).collect());
    let builtin = Builtin {
        registries: [
            ("minecraft:item".to_owned(), names(&items)),
            (
                "minecraft:data_component_type".to_owned(),
                Ids::from_names(components),
            ),
            (
                "minecraft:mob_effect".to_owned(),
                names(&["minecraft:speed", "minecraft:slowness"]),
            ),
        ]
        .into(),
    };

    let dynamic = Dynamic::default();
    let effect = Tag::compound([
        ("id", Tag::String("minecraft:slowness".into())),
        ("amplifier", Tag::Int(2)),
        ("duration", Tag::Int(600)),
        ("ambient", Tag::Byte(1)),
        ("show_particles", Tag::Byte(0)),
        (
            "hidden_effect",
            Tag::compound([("amplifier", Tag::Int(1)), ("duration", Tag::Int(100))]),
        ),
    ]);
    let mut potion = ItemStack::new("minecraft:potion", 1);
    potion.data_mut().potion_extra = vec![
        ("custom_color".into(), Tag::Int(0x00FF_8800)),
        ("custom_effects".into(), Tag::List(vec![effect])),
        ("custom_name".into(), Tag::String("tea".into())),
    ];
    let wire = crate::lan::guest::stack_to_network(
        |name| items.iter().position(|i| *i == name).unwrap_or(0) as i32,
        |registry, name| builtin.get(registry)?.id(name),
        &Some(potion),
    );
    let mut w = Writer::new();
    Slot::write(&wire, &mut w);
    let wire = Slot::read(&mut Reader::new(&w.data)).unwrap().unwrap();
    let back = from_network(&wire, &builtin, &dynamic);
    assert_eq!(back.potion(), None);
    assert_eq!(
        back.custom_potion_effects(),
        [("minecraft:slowness".to_owned(), 600, 2)]
    );
    let instances = crate::brewing::contents_instances(&back);
    assert_eq!(instances.len(), 1);
    assert!(instances[0].ambient && !instances[0].visible);
    let extra = |key: &str| {
        back.data()
            .and_then(|d| d.potion_extra.iter().find(|(k, _)| k == key))
            .map(|(_, v)| v.clone())
    };
    let Some(Tag::List(effects)) = extra("custom_effects") else {
        panic!("no custom effects");
    };
    // The icon follows the particles when the saved effect has no flag.
    assert_eq!(effects[0].get("show_icon"), Some(&Tag::Byte(0)));
    let hidden = effects[0].get("hidden_effect").unwrap();
    assert_eq!(hidden.get("duration"), Some(&Tag::Int(100)));
    assert_eq!(extra("custom_color"), Some(Tag::Int(0x00FF_8800)));
    assert_eq!(extra("custom_name"), Some(Tag::String("tea".into())));
}

/// A bundle's contents cross the wire, so a server's client can draw
/// its tooltip (BundleContents' stream codec: a list of templates).
#[test]
fn a_bundle_keeps_its_contents_across_the_wire() {
    let mut components = vec![String::new(); 60];
    components[component::BUNDLE_CONTENTS as usize] = "minecraft:bundle_contents".into();
    let items = ["minecraft:air", "minecraft:bundle", "minecraft:stone"];
    let builtin = item_registries(&items, components);
    let dynamic = Dynamic {
        registries: Default::default(),
        ..Default::default()
    };
    let mut bundle = ItemStack::new("minecraft:bundle", 1);
    bundle.data_mut().bundle_contents = vec![ItemStack::new("minecraft:stone", 32)];
    let wire = crate::lan::guest::stack_to_network(
        |name| items.iter().position(|i| *i == name).unwrap_or(0) as i32,
        |_, _| None,
        &Some(bundle),
    )
    .unwrap();
    let back = from_network(&wire, &builtin, &dynamic);
    let contents = &back.data().expect("components").bundle_contents;
    assert_eq!(contents.len(), 1);
    assert_eq!(
        (&*contents[0].item, contents[0].count),
        ("minecraft:stone", 32)
    );
}

/// `custom_model_data` and `item_model` reach the client, whose item
/// model reads them (#4916): single player's window gets its stacks this way.
#[test]
fn model_components_cross_the_wire() {
    let mut components = vec![String::new(); 60];
    components[component::ITEM_MODEL as usize] = "minecraft:item_model".into();
    components[component::CUSTOM_MODEL_DATA as usize] = "minecraft:custom_model_data".into();
    let items = ["minecraft:air", "minecraft:stick"];
    let builtin = item_registries(&items, components);
    let given = crate::item_data::command_components(
        "[item_model='minecraft:emerald',custom_model_data={floats:[0.5f],flags:[1b],\
         strings:['gold'],colors:[16711680,[0.0f,1.0f,0.0f]]}]",
    )
    .unwrap();
    let (damage, extra) = crate::item_data::decode_components(Some(&given));
    let stick = ItemStack {
        damage,
        extra,
        ..ItemStack::new("minecraft:stick", 1)
    };
    let wire = crate::lan::guest::stack_to_network(
        |name| items.iter().position(|i| *i == name).unwrap_or(0) as i32,
        |_, _| None,
        &Some(stick),
    )
    .unwrap();
    let back = from_network(&wire, &builtin, &Dynamic::default());
    let data = back.data().expect("components");
    assert_eq!(
        crate::save::text(data.other("minecraft:item_model")).as_deref(),
        Some("minecraft:emerald")
    );
    let cmd = data
        .other("minecraft:custom_model_data")
        .expect("custom_model_data");
    let list = |key: &str| match cmd.get(key) {
        Some(Tag::List(l)) => l.clone(),
        other => panic!("{key}: {other:?}"),
    };
    assert_eq!(list("floats"), [Tag::Float(0.5f32.to_bits())]);
    assert_eq!(list("flags"), [Tag::Byte(1)]);
    assert_eq!(list("strings"), [Tag::String("gold".into())]);
    // The float triple arrives as the opaque int vanilla's codec makes of it.
    assert_eq!(
        list("colors"),
        [Tag::Int(16711680), Tag::Int(0xFF00FF00u32 as i32)]
    );
}

/// Both effective kinetic replacements and removals reach the client through
/// the inventory stream, including fields that do not affect the pose.
#[test]
fn kinetic_patches_survive_inventory_bytes() {
    use horizon_protocol::registry::SyncedNames;
    let mut components = vec![String::new(); component::KINETIC_WEAPON as usize + 1];
    components[component::KINETIC_WEAPON as usize] = "minecraft:kinetic_weapon".into();
    let mut sounds = vec![String::new(); 703];
    sounds[702] = "minecraft:entity.generic.eat".into();
    let builtin = Builtin {
        registries: [
            (
                "minecraft:item".into(),
                Ids::from_names(vec!["minecraft:air".into(), "minecraft:iron_spear".into()]),
            ),
            (
                "minecraft:data_component_type".into(),
                Ids::from_names(components),
            ),
            ("minecraft:sound_event".into(), Ids::from_names(sounds)),
        ]
        .into(),
    };
    // Payloads and component hashes from the real 26.3 KineticWeapon codec.
    for (patch, payload, hash) in [
        ("{}", "0a00000000000000003f8000000000", -982207288),
        (
            "{contact_cooldown_ticks:7,delay_ticks:40.0d,dismount_conditions:{max_duration_ticks:200.0f,min_speed:14.0f},knockback_conditions:{max_duration_ticks:400,min_relative_speed:5.0f},damage_conditions:{max_duration_ticks:600},forward_movement:0.5f,damage_multiplier:2.0f,sound:'minecraft:entity.generic.eat',hit_sound:{sound_id:'test:hit',range:12.0f}}",
            "072801c80141600000000000000190030000000040a0000001d80400000000000000003f0000004000000001bf05010008746573743a6869740141400000",
            -2132767252,
        ),
        (
            "{delay_ticks:40,sound:'entity.generic.eat'}",
            "0a28000000000000003f80000001bf0500",
            211783960,
        ),
        (
            "{delay_ticks:40,sound:{sound_id:'entity.generic.eat'}}",
            "0a28000000000000003f80000001001c6d696e6563726166743a656e746974792e67656e657269632e6561740000",
            -607516834,
        ),
        (
            "{delay_ticks:40,sound:{sound_id:'minecraft:entity.generic.eat',range:'oops'}}",
            "0a28000000000000003f80000001001c6d696e6563726166743a656e746974792e67656e657269632e6561740000",
            -607516834,
        ),
        (
            "{delay_ticks:40,hit_sound:'entity.generic.eat'}",
            "0a28000000000000003f8000000001bf05",
            -1337610829,
        ),
        (
            "{delay_ticks:40,hit_sound:{sound_id:'entity.generic.eat'}}",
            "0a28000000000000003f8000000001001c6d696e6563726166743a656e746974792e67656e657269632e65617400",
            -1544992499,
        ),
        (
            "{delay_ticks:40,hit_sound:{sound_id:'minecraft:entity.generic.eat',range:'oops'}}",
            "0a28000000000000003f8000000001001c6d696e6563726166743a656e746974792e67656e657269632e65617400",
            -1544992499,
        ),
    ] {
        let component = horizon_core::nbt::parse_snbt(patch).unwrap().0;
        for removed in [false, true] {
            let key = if removed {
                "!minecraft:kinetic_weapon"
            } else {
                "minecraft:kinetic_weapon"
            };
            let (_, extra) = crate::item_data::decode_components(Some(&Tag::compound([(
                key,
                component.clone(),
            )])));
            let source = ItemStack {
                extra,
                ..ItemStack::new("minecraft:iron_spear", 1)
            };
            let sent = crate::lan::guest::stack_to_network(
                |_| 1,
                |registry, name| builtin.get(registry)?.id(name),
                &Some(source),
            );
            let mut w = Writer::new();
            Slot::write(&sent, &mut w);
            let mut r = Reader::new(&w.data);
            let received = Slot::read(&mut r).unwrap().unwrap();
            assert_eq!(r.remaining(), 0);
            let back = from_network(&received, &builtin, &Dynamic::default());
            let value = back.data().unwrap().other(key).unwrap();
            if removed {
                assert!(received.removed.contains(&component::KINETIC_WEAPON));
            } else {
                let ticks = |key| horizon_world::datafix::dynamic::as_int(value.get(key), -1);
                assert_eq!(ticks("delay_ticks"), if patch == "{}" { 0 } else { 40 });
                let kinetic = received.component(component::KINETIC_WEAPON).unwrap();
                let Component::Raw(bytes) = kinetic else {
                    panic!("kinetic stream payload")
                };
                let hex: String = bytes.iter().map(|b| format!("{b:02x}")).collect();
                assert_eq!(hex, payload);
                let dynamic = Dynamic::default();
                let names = SyncedNames {
                    builtin: &builtin,
                    dynamic: &dynamic,
                };
                assert_eq!(kinetic.hash(component::KINETIC_WEAPON, &names), Some(hash));
                let full = patch.starts_with("{contact_cooldown_ticks");
                assert_eq!(ticks("contact_cooldown_ticks"), if full { 7 } else { 10 });
                if full {
                    assert_eq!(
                        value
                            .get("dismount_conditions")
                            .unwrap()
                            .get("max_duration_ticks"),
                        Some(&Tag::Int(200))
                    );
                    assert_eq!(
                        value
                            .get("knockback_conditions")
                            .unwrap()
                            .get("min_relative_speed"),
                        Some(&Tag::Float(5.0f32.to_bits()))
                    );
                    assert_eq!(
                        value
                            .get("damage_conditions")
                            .unwrap()
                            .get("max_duration_ticks"),
                        Some(&Tag::Int(600))
                    );
                    assert_eq!(value.get("sound"), component.get("sound"));
                    assert_eq!(value.get("hit_sound"), component.get("hit_sound"));
                    assert_eq!(
                        value.get("forward_movement"),
                        component.get("forward_movement")
                    );
                    assert_eq!(
                        value.get("damage_multiplier"),
                        component.get("damage_multiplier")
                    );
                }
                // Re-encoding the decoded saved component must reproduce the
                // actual stream bytes, including every non-pose field.
                let sent_again = crate::lan::guest::stack_to_network(
                    |_| 1,
                    |registry, name| builtin.get(registry)?.id(name),
                    &Some(back),
                );
                let mut again = Writer::new();
                Slot::write(&sent_again, &mut again);
                assert_eq!(again.data, w.data);
            }
        }
    }
}

/// An unbreakable damaged stack must keep both components through inventory
/// sync, including the integrated server's window (#5721).
#[test]
fn unbreakable_survives_inventory_sync() {
    let mut components = vec![String::new(); component::UNBREAKABLE as usize + 1];
    components[component::DAMAGE as usize] = "minecraft:damage".into();
    components[component::UNBREAKABLE as usize] = "minecraft:unbreakable".into();
    let builtin = item_registries(&["minecraft:air", "minecraft:diamond_hoe"], components);
    for unbreakable in [false, true] {
        let mut hoe = ItemStack::new("minecraft:diamond_hoe", 1);
        hoe.damage = 58;
        let marker = Tag::Compound(Default::default());
        if unbreakable {
            hoe.data_mut()
                .set_other("minecraft:unbreakable", Some(marker.clone()));
        }
        let sent = crate::lan::guest::stack_to_network(|_| 1, |_, _| None, &Some(hoe));
        let mut w = Writer::new();
        Slot::write(&sent, &mut w);
        let mut r = Reader::new(&w.data);
        let received = Slot::read(&mut r).unwrap().unwrap();
        assert_eq!(r.remaining(), 0);
        assert_eq!(
            received.component(component::UNBREAKABLE),
            unbreakable.then_some(&Component::Unit)
        );
        let back = from_network(&received, &builtin, &Dynamic::default());
        assert_eq!(
            (&*back.item, back.count, back.damage),
            ("minecraft:diamond_hoe", 1, 58)
        );
        assert_eq!(
            back.data().and_then(|d| d.other("minecraft:unbreakable")),
            unbreakable.then_some(&marker)
        );
    }
}

/// A silk-touched hive's bees and honey level reach the client, which reads
/// them for the hive's tooltip, its bundle weight and whether it stacks; an
/// empty hive sends neither, its item's defaults.
#[test]
fn hive_bees_and_honey_survive_inventory_sync() {
    let mut components = vec![String::new(); component::BEES as usize + 1];
    components[component::BEES as usize] = "minecraft:bees".into();
    components[component::BLOCK_STATE as usize] = "minecraft:block_state".into();
    let builtin = Builtin {
        registries: [
            (
                "minecraft:item".into(),
                Ids::from_names(vec!["minecraft:air".into(), "minecraft:beehive".into()]),
            ),
            (
                "minecraft:entity_type".into(),
                Ids::from_names(vec!["minecraft:allay".into(), "minecraft:bee".into()]),
            ),
            (
                "minecraft:data_component_type".into(),
                Ids::from_names(components),
            ),
        ]
        .into(),
    };
    let ids = |registry: &str, name: &str| {
        (registry == "minecraft:entity_type" && name == "minecraft:bee").then_some(1)
    };
    let bee = |ticks: i32, min_ticks: i32, age: i32| {
        Tag::compound([
            (
                "entity_data",
                Tag::compound([
                    ("id", Tag::String("minecraft:bee".into())),
                    ("Age", Tag::Int(age)),
                ]),
            ),
            ("ticks_in_hive", Tag::Int(ticks)),
            ("min_ticks_in_hive", Tag::Int(min_ticks)),
        ])
    };
    let sync = |hive: ItemStack| {
        let sent = crate::lan::guest::stack_to_network(|_| 1, ids, &Some(hive));
        let mut w = Writer::new();
        Slot::write(&sent, &mut w);
        let mut r = Reader::new(&w.data);
        let received = Slot::read(&mut r).unwrap().unwrap();
        assert_eq!(r.remaining(), 0);
        let carried = [component::BEES, component::BLOCK_STATE]
            .map(|kind| received.component(kind).is_some());
        (
            carried,
            from_network(&received, &builtin, &Dynamic::default()),
        )
    };
    let other = |stack: &ItemStack, name: &str| stack.data().and_then(|d| d.other(name)).cloned();

    let bees = Tag::List(vec![bee(120, 600, 0), bee(0, 2400, -24000)]);
    let honey = Tag::compound([("honey_level", Tag::String("3".into()))]);
    let mut full = ItemStack::new("minecraft:beehive", 1);
    full.data_mut()
        .set_other("minecraft:bees", Some(bees.clone()));
    full.data_mut()
        .set_other("minecraft:block_state", Some(honey.clone()));
    let (carried, back) = sync(full);
    assert_eq!(carried, [true, true]);
    assert_eq!(&*back.item, "minecraft:beehive");
    assert_eq!(other(&back, "minecraft:bees"), Some(bees));
    assert_eq!(other(&back, "minecraft:block_state"), Some(honey));

    let (carried, back) = sync(ItemStack::new("minecraft:beehive", 1));
    assert_eq!(carried, [false, false]);
    assert_eq!(other(&back, "minecraft:bees"), None);
    assert_eq!(other(&back, "minecraft:block_state"), None);
}

/// A stack's own `tool` and `attribute_modifiers` reach the client in
/// vanilla's stream layout (`Tool.STREAM_CODEC`,
/// `ItemAttributeModifiers.STREAM_CODEC`) and come back as their codecs
/// save them, so the client predicts mining and shows the tooltip from
/// the stack, not from its item (#14641). A removed one stays removed.
#[test]
fn a_stacks_tool_and_attribute_modifiers_cross_the_wire() {
    let mut components = vec![String::new(); component::TOOL as usize + 1];
    components[component::ATTRIBUTE_MODIFIERS as usize] = "minecraft:attribute_modifiers".into();
    components[component::TOOL as usize] = "minecraft:tool".into();
    let names = |n: &[&str]| Ids::from_names(n.iter().map(|s| s.to_string()).collect());
    let builtin = Builtin {
        registries: [
            (
                "minecraft:item".into(),
                names(&["minecraft:air", "minecraft:iron_pickaxe"]),
            ),
            (
                "minecraft:block".into(),
                names(&["minecraft:air", "minecraft:stone"]),
            ),
            // 26.3's first attribute ids: armor 1, attack_damage 3.
            (
                "minecraft:attribute".into(),
                names(&[
                    "minecraft:air_drag_modifier",
                    "minecraft:armor",
                    "minecraft:armor_toughness",
                    "minecraft:attack_damage",
                ]),
            ),
            (
                "minecraft:data_component_type".into(),
                Ids::from_names(components),
            ),
        ]
        .into(),
    };
    let ids = |registry: &str, name: &str| builtin.get(registry)?.id(name);
    let s = |v: &str| Tag::String(v.into());
    let f = |v: f32| Tag::Float(v.to_bits());
    let d = |v: f64| Tag::Double(v.to_bits());
    let mut pickaxe = ItemStack::new("minecraft:iron_pickaxe", 1);
    // As `/give` parses it: doubles, a short block id.
    pickaxe.data_mut().set_other(
        "minecraft:tool",
        Some(Tag::compound([
            (
                "rules",
                Tag::List(vec![
                    Tag::compound([
                        ("blocks", s("#minecraft:mineable/pickaxe")),
                        ("speed", d(50.0)),
                        ("correct_for_drops", Tag::Byte(1)),
                    ]),
                    Tag::compound([
                        ("blocks", Tag::List(vec![s("stone")])),
                        ("correct_for_drops", Tag::Byte(0)),
                    ]),
                ]),
            ),
            ("default_mining_speed", d(2.5)),
            ("can_destroy_blocks_in_creative", Tag::Byte(0)),
        ])),
    );
    pickaxe.data_mut().set_other(
        "minecraft:attribute_modifiers",
        Some(Tag::List(vec![
            Tag::compound([
                ("type", s("attack_damage")),
                ("id", s("base_attack_damage")),
                ("amount", d(20.0)),
                ("operation", s("add_value")),
                ("slot", s("mainhand")),
            ]),
            Tag::compound([
                ("type", s("minecraft:armor")),
                ("id", s("minecraft:x")),
                ("amount", Tag::Int(2)),
                ("operation", s("add_multiplied_total")),
                ("display", Tag::compound([("type", s("hidden"))])),
            ]),
        ])),
    );
    let sent = crate::lan::guest::stack_to_network(|_| 1, ids, &Some(pickaxe.clone()));
    let mut w = Writer::new();
    Slot::write(&sent, &mut w);
    let mut r = Reader::new(&w.data);
    let received = Slot::read(&mut r).unwrap().unwrap();
    assert_eq!(r.remaining(), 0);
    // Tool.STREAM_CODEC: two rules (a tag; one direct block), then the
    // default speed, the wear per block (1 by default) and creative breaking.
    let mut tool = Writer::new();
    tool.varint(2);
    tool.varint(0);
    tool.string("minecraft:mineable/pickaxe");
    tool.bool(true);
    tool.f32(50.0);
    tool.bool(true);
    tool.bool(true);
    tool.varint(2);
    tool.varint(1);
    tool.bool(false);
    tool.bool(true);
    tool.bool(false);
    tool.f32(2.5);
    tool.varint(1);
    tool.bool(false);
    assert_eq!(
        received.component(component::TOOL),
        Some(&Component::Raw(tool.data))
    );
    // Entry.STREAM_CODEC: attribute id, modifier id, amount, operation
    // (add_value 0, add_multiplied_total 2), slot group (any 0, mainhand
    // 1), display (default 0, hidden 1).
    let mut modifiers = Writer::new();
    modifiers.varint(2);
    for (attribute, id, amount, operation, slot, display) in [
        (3, "minecraft:base_attack_damage", 20.0, 0, 1, 0),
        (1, "minecraft:x", 2.0, 2, 0, 1),
    ] {
        modifiers.varint(attribute);
        modifiers.string(id);
        modifiers.f64(amount);
        modifiers.varint(operation);
        modifiers.varint(slot);
        modifiers.varint(display);
    }
    assert_eq!(
        received.component(component::ATTRIBUTE_MODIFIERS),
        Some(&Component::Raw(modifiers.data))
    );
    let back = from_network(&received, &builtin, &Dynamic::default());
    let other = |key: &str| back.data().and_then(|d| d.other(key)).cloned();
    // The host applies the stack's strings as they are, and an attribute it
    // cannot find is skipped: the bare `attack_damage` the stack was given
    // must already be `minecraft:attack_damage` there (`Identifier.CODEC`
    // reads a bare name as `minecraft:`'s), as it is on the wire.
    let items = horizon_items::items::Items::for_tests(Default::default());
    let host = pickaxe.default_attribute_modifiers(&items);
    assert_eq!(
        host.iter()
            .map(|m| (m.attribute.as_str(), m.id.as_str()))
            .collect::<Vec<_>>(),
        [
            ("minecraft:attack_damage", "minecraft:base_attack_damage"),
            ("minecraft:armor", "minecraft:x"),
        ]
    );
    assert_eq!(host, back.default_attribute_modifiers(&items));
    assert_eq!(
        other("minecraft:tool"),
        Some(Tag::compound([
            (
                "rules",
                Tag::List(vec![
                    Tag::compound([
                        ("blocks", s("#minecraft:mineable/pickaxe")),
                        ("speed", f(50.0)),
                        ("correct_for_drops", Tag::Byte(1)),
                    ]),
                    Tag::compound([
                        ("blocks", s("minecraft:stone")),
                        ("correct_for_drops", Tag::Byte(0)),
                    ]),
                ]),
            ),
            ("default_mining_speed", f(2.5)),
            ("can_destroy_blocks_in_creative", Tag::Byte(0)),
        ]))
    );
    assert_eq!(
        other("minecraft:attribute_modifiers"),
        Some(Tag::List(vec![
            Tag::compound([
                ("type", s("minecraft:attack_damage")),
                ("id", s("minecraft:base_attack_damage")),
                ("amount", d(20.0)),
                ("operation", s("add_value")),
                ("slot", s("mainhand")),
            ]),
            Tag::compound([
                ("type", s("minecraft:armor")),
                ("id", s("minecraft:x")),
                ("amount", d(2.0)),
                ("operation", s("add_multiplied_total")),
                ("display", Tag::compound([("type", s("hidden"))])),
            ]),
        ]))
    );

    let mut plain = ItemStack::new("minecraft:iron_pickaxe", 1);
    plain
        .data_mut()
        .set_other("!minecraft:tool", Some(Tag::Compound(Default::default())));
    let sent = crate::lan::guest::stack_to_network(|_| 1, ids, &Some(plain)).unwrap();
    assert_eq!(sent.removed, [component::TOOL]);
    assert!(sent.added.is_empty());
}

/// An ominous bottle's `ominous_bottle_amplifier` reaches the client
/// through the packet's bytes, so its tooltip names the Bad Omen level.
#[test]
fn an_ominous_bottle_keeps_its_amplifier_across_the_wire() {
    let mut components = vec![String::new(); 80];
    components[component::OMINOUS_BOTTLE_AMPLIFIER as usize] =
        "minecraft:ominous_bottle_amplifier".into();
    let items = ["minecraft:air", "minecraft:ominous_bottle"];
    let builtin = item_registries(&items, components);
    let dynamic = Dynamic {
        registries: Default::default(),
        ..Default::default()
    };
    for amplifier in [None, Some(0), Some(3)] {
        let mut bottle = ItemStack::new("minecraft:ominous_bottle", 1);
        if let Some(a) = amplifier {
            bottle.data_mut().ominous_amplifier = Some(a);
        }
        let wire = crate::lan::guest::stack_to_network(
            |name| items.iter().position(|i| *i == name).unwrap_or(0) as i32,
            |_, _| None,
            &Some(bottle),
        );
        let mut w = Writer::new();
        Slot::write(&wire, &mut w);
        let mut r = Reader::new(&w.data);
        let read = Slot::read(&mut r).unwrap().unwrap();
        assert_eq!(r.remaining(), 0);
        let back = from_network(&read, &builtin, &dynamic);
        assert_eq!(
            back.data().and_then(|d| d.ominous_amplifier),
            amplifier,
            "{amplifier:?}"
        );
    }
}

#[test]
fn direct_trim_uses_actual_model_on_both_sides_without_cached_wire() {
    let source = horizon_core::nbt::parse_snbt(r#"{id:"minecraft:diamond_chestplate",count:1,components:{"minecraft:trim":{material:{palette_id:"minecraft:gold",description:"Inline material"},pattern:{asset_id:"minecraft:coast",description:"Inline pattern",decal:0b}},"minecraft:custom_data":{keep:284}}}"#).unwrap().0;
    let modeled = crate::save::item_from_nbt(&source).unwrap();
    let network =
        crate::lan::guest::stack_to_network(|_| 1, |_, _| None, &Some(modeled.clone())).unwrap();
    assert!(matches!(
        network.component(component::TRIM),
        Some(Component::TrimDirect { .. })
    ));
    let mut writer = Writer::new();
    Slot::write(&Some(network), &mut writer);
    let mut reader = Reader::new(&writer.data);
    let decoded = Slot::read(&mut reader).unwrap().unwrap();
    assert_eq!(reader.remaining(), 0);
    let mut names = vec![String::new(); component::TRIM as usize + 1];
    names[component::TRIM as usize] = "minecraft:trim".into();
    names[component::CUSTOM_DATA as usize] = "minecraft:custom_data".into();
    let builtin = item_registries(&["minecraft:air", "minecraft:diamond_chestplate"], names);
    let mut back = from_network(&decoded, &builtin, &Dynamic::default());
    back.data_mut().wire = Default::default();
    assert_eq!(back, modeled);
    assert_eq!(crate::save::item_to_nbt(&back), source);
    let again = crate::lan::guest::stack_to_network(|_| 1, |_, _| None, &Some(back)).unwrap();
    assert!(matches!(
        again.component(component::TRIM),
        Some(Component::TrimDirect { .. })
    ));
}

/// What a creative client sends (`stack_to_network`) comes back whole on
/// the server: damage, both enchantment lists, repair cost, name, trim,
/// potion and stew effects.
#[test]
fn a_creative_stack_keeps_its_components_across_the_wire() {
    let mut components = vec![String::new(); 60];
    for (id, name) in [
        (component::MAX_DAMAGE, "minecraft:max_damage"),
        (component::DAMAGE, "minecraft:damage"),
        (component::CUSTOM_NAME, "minecraft:custom_name"),
        (component::ITEM_NAME, "minecraft:item_name"),
        (component::ENCHANTMENTS, "minecraft:enchantments"),
        (component::POTION_CONTENTS, "minecraft:potion_contents"),
        (component::REPAIR_COST, "minecraft:repair_cost"),
        (
            component::STORED_ENCHANTMENTS,
            "minecraft:stored_enchantments",
        ),
        (component::TRIM, "minecraft:trim"),
        (
            component::SUSPICIOUS_STEW_EFFECTS,
            "minecraft:suspicious_stew_effects",
        ),
    ] {
        components[id as usize] = name.to_owned();
    }
    let names = |n: &[&str]| n.iter().map(|s| s.to_string()).collect::<Vec<_>>();
    let builtin = Builtin {
        registries: [
            (
                "minecraft:item".to_owned(),
                Ids::from_names(names(&[
                    "minecraft:air",
                    "minecraft:diamond_chestplate",
                    "minecraft:splash_potion",
                    "minecraft:suspicious_stew",
                ])),
            ),
            (
                "minecraft:data_component_type".to_owned(),
                Ids::from_names(components),
            ),
            (
                "minecraft:potion".to_owned(),
                Ids::from_names(names(&["minecraft:water", "minecraft:swiftness"])),
            ),
            (
                "minecraft:mob_effect".to_owned(),
                Ids::from_names(names(&["minecraft:speed", "minecraft:fire_resistance"])),
            ),
        ]
        .into(),
    };
    let synced = |n: &[&str]| n.iter().map(|s| (s.to_string(), None)).collect::<Vec<_>>();
    let dynamic = Dynamic {
        registries: [
            (
                "minecraft:enchantment".to_owned(),
                synced(&["minecraft:protection", "minecraft:sharpness"]),
            ),
            (
                "minecraft:trim_material".to_owned(),
                synced(&["minecraft:gold"]),
            ),
            (
                "minecraft:trim_pattern".to_owned(),
                synced(&["minecraft:sentry"]),
            ),
        ]
        .into(),
        ..Default::default()
    };
    let mut stack = ItemStack::new("minecraft:diamond_chestplate", 1);
    stack.damage = 5;
    stack.enchant("minecraft:protection", 4);
    let d = stack.data_mut();
    d.set_other("minecraft:max_damage", Some(Tag::Int(500)));
    d.stored_enchantments
        .push((Arc::from("minecraft:sharpness"), 2));
    d.repair_cost = 9;
    d.custom_name = Some(Tag::String("Keeper".into()));
    // A translatable item name reaches the client as the same component.
    let item_name = Tag::compound([("translate", Tag::String("filled_map.monument".into()))]);
    d.other
        .push(("minecraft:item_name".into(), item_name.clone()));
    d.trim = Some(("minecraft:gold".into(), "minecraft:sentry".into()));
    let id = |registry: &str, name: &str| {
        builtin
            .get(registry)
            .and_then(|ids| ids.id(name))
            .or_else(|| dynamic.id(registry, name))
    };
    let wire = crate::lan::guest::stack_to_network(
        |name| {
            builtin
                .get("minecraft:item")
                .and_then(|i| i.id(name))
                .unwrap_or(0)
        },
        id,
        &Some(stack.clone()),
    )
    .unwrap();
    let back = from_network(&wire, &builtin, &dynamic);
    assert_eq!(back.item, stack.item);
    assert_eq!(back.damage, 5);
    let d = back.data().expect("components");
    assert_eq!(d.other("minecraft:max_damage"), Some(&Tag::Int(500)));
    assert_eq!(d.enchantments, vec![(Arc::from("minecraft:protection"), 4)]);
    assert_eq!(
        d.stored_enchantments,
        vec![(Arc::from("minecraft:sharpness"), 2)]
    );
    assert_eq!(d.repair_cost, 9);
    assert_eq!(d.custom_name_plain().as_deref(), Some("Keeper"));
    assert_eq!(d.other("minecraft:item_name"), Some(&item_name));
    assert_eq!(
        d.trim,
        Some(("minecraft:gold".into(), "minecraft:sentry".into()))
    );
    // PotionContents: the potion is a built-in registry, as a hub's
    // `SyncData::id` treats it, so the id has to come from there.
    let potion = ItemStack::new("minecraft:splash_potion", 1).with_potion("swiftness");
    let wire = crate::lan::guest::stack_to_network(
        |name| id("minecraft:item", name).unwrap_or(0),
        id,
        &Some(potion),
    )
    .unwrap();
    assert_eq!(
        from_network(&wire, &builtin, &dynamic).potion(),
        Some("minecraft:swiftness")
    );
    // SuspiciousStewEffects, as a creative tab's stew has them: without
    // them the server's stew gives no effect when eaten (#3137).
    let mut stew = ItemStack::new("minecraft:suspicious_stew", 1);
    stew.data_mut()
        .stew_effects
        .push((Arc::from("minecraft:fire_resistance"), 60));
    let wire = crate::lan::guest::stack_to_network(
        |name| id("minecraft:item", name).unwrap_or(0),
        id,
        &Some(stew),
    )
    .unwrap();
    let back = from_network(&wire, &builtin, &dynamic);
    assert_eq!(
        back.data().map(|d| d.stew_effects.clone()),
        Some(vec![(Arc::from("minecraft:fire_resistance"), 60)])
    );
}
