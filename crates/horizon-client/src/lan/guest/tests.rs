fn round_trip_slot(sent: Option<Stack>) -> Stack {
    let mut writer = Writer::new();
    horizon_protocol::item::Slot::write(&sent, &mut writer);
    let mut reader = Reader::new(&writer.data);
    let received = horizon_protocol::item::Slot::read(&mut reader)
        .unwrap()
        .unwrap();
    assert_eq!(reader.remaining(), 0);
    received
}

/// A player head's `minecraft:profile` reaches the client: by name, by name and id with a
/// textures property, and a head with no properties takes the skin of the player who is on.
#[test]
fn a_player_heads_profile_is_sent_and_resolved_from_the_player_who_is_on() {
    use horizon_core::nbt::parse_snbt;
    let stack_of = |snbt: &str| {
        let (tag, _) = parse_snbt(snbt).unwrap();
        let mut s = crate::items::ItemStack::new("minecraft:player_head", 1);
        s.data_mut().set_other("minecraft:profile", Some(tag));
        s
    };
    let head = |snbt: &str| {
        let mut out = network_stack(&|_| 1, &|_, _| None, &stack_of(snbt));
        let kinds: Vec<i32> = out.added.iter().map(|(k, _)| *k).collect();
        assert_eq!(kinds, vec![component::PROFILE], "{snbt}");
        let Component::Profile(p) = out.added.remove(0).1 else {
            panic!("{snbt}")
        };
        p
    };
    // A bare name and a name field are the same partial profile.
    for snbt in [r#""Notch""#, r#"{name:"Notch"}"#] {
        let p = head(snbt);
        assert_eq!(
            (p.name.as_deref(), p.id, p.properties.is_empty()),
            (Some("Notch"), None, true)
        );
    }
    // The textures a mod wrote, with no name or id.
    let p = head(r#"{properties:[{name:"textures",value:"abc",signature:"sig"}]}"#);
    assert_eq!((p.name, p.id), (None, None));
    assert_eq!(
        p.properties,
        vec![("textures".into(), "abc".into(), Some("sig".into()))]
    );
    // The id as an int array.
    let p = head(r#"{id:[I;1,2,3,4],name:"A"}"#);
    assert_eq!(p.id, Some(0x0000_0001_0000_0002_0000_0003_0000_0004));
    // A removal patch stays a removal.
    let mut s = crate::items::ItemStack::new("minecraft:player_head", 1);
    s.data_mut()
        .set_other("!minecraft:profile", Some(Tag::Byte(0)));
    assert_eq!(
        network_stack(&|_| 1, &|_, _| None, &s).removed,
        vec![component::PROFILE]
    );

    // Resolution: only a profile without properties is filled, by name in any case or by id.
    let on = |id: Option<u128>, name: Option<&str>| {
        let hit = id == Some(7) || name.is_some_and(|n| n.eq_ignore_ascii_case("Alex"));
        hit.then(|| {
            (
                "Alex".to_string(),
                7u128,
                vec![("textures".to_string(), "skin".to_string(), None)],
            )
        })
    };
    let mut out = network_stack(&|_| 1, &|_, _| None, &stack_of(r#""aLEX""#));
    resolve_profile(&mut out, on);
    let Component::Profile(p) = &out.added[0].1 else {
        panic!()
    };
    assert_eq!((p.name.as_deref(), p.id), (Some("Alex"), Some(7)));
    assert_eq!(p.properties, vec![("textures".into(), "skin".into(), None)]);
    // Someone who is not on stays a partial profile for the client to resolve.
    let mut out = network_stack(&|_| 1, &|_, _| None, &stack_of(r#""Nobody""#));
    resolve_profile(&mut out, on);
    let Component::Profile(p) = &out.added[0].1 else {
        panic!()
    };
    assert_eq!(
        (p.name.as_deref(), p.id, p.properties.is_empty()),
        (Some("Nobody"), None, true)
    );
    // Textures a mod wrote are never replaced.
    let mut out = network_stack(
        &|_| 1,
        &|_, _| None,
        &stack_of(r#"{name:"Alex",properties:[{name:"textures",value:"mine"}]}"#),
    );
    resolve_profile(&mut out, on);
    let Component::Profile(p) = &out.added[0].1 else {
        panic!()
    };
    assert_eq!(p.properties[0].1, "mine");
}

/// A player told of another level is unsettled at far terrain before the packet is queued:
/// until the tick settles it again, its requests wait and no tile is sent.
#[test]
fn a_respawn_unsettles_the_players_far_terrain() {
    use crate::lod_net::{Request, Service, Wire};
    #[derive(Default)]
    struct Tap(std::sync::Mutex<Vec<Vec<u8>>>);
    impl Wire for Tap {
        fn send(&self, data: Vec<u8>) {
            self.0.lock().unwrap().push(data);
        }
        fn backlog(&self) -> usize {
            0
        }
    }
    let (tx, _rx) = std::sync::mpsc::channel();
    let guest = Guest::new(
        super::Joined {
            conn: 3,
            uuid: 3,
            name: "Alex".into(),
            properties: Vec::new(),
            info: horizon_protocol::packets::configuration::ClientInformation::new(8),
            brand: "horizon".into(),
            sender: super::PlayerSender::new(tx, Default::default()),
            latency: Default::default(),
            address: "127.0.0.1:25565".parse().unwrap(),
            expected: false,
        },
        13,
        [0.0, 64.0, 0.0],
        8,
    );
    let service = Service::with_workers(64, Vec::new(), 1);
    let tap = Arc::new(Tap::default());
    let seat = service.front().seat(3, tap.clone());
    guest.sender.set_far_seat(&seat);
    // Out of reach, so that a judged request is refused at once.
    let far_off = |id| {
        Request {
            id,
            x: 1 << 20,
            z: 0,
            stride: 1,
            approximate: false,
        }
        .encode()
    };
    let now = std::time::Instant::now();
    seat.settle([0.0; 3], "minecraft:overworld", None, None);
    seat.request(&far_off(1), now);
    assert_eq!(tap.0.lock().unwrap().len(), 1);
    guest.send(&play::Clientbound::Respawn(play::Respawn {
        spawn: play::SpawnInfo {
            dimension_type: 1,
            dimension: "minecraft:the_nether".into(),
            game_type: 0,
            previous_game_type: None,
            flat: false,
            last_death: None,
            portal_cooldown: 0,
            sea_level: 32,
        },
        keep: 3,
    }));
    seat.request(&far_off(2), now);
    assert_eq!(
        tap.0.lock().unwrap().len(),
        1,
        "judged against the old level"
    );
    seat.settle([0.0; 3], "minecraft:the_nether", None, None);
    assert_eq!(tap.0.lock().unwrap().len(), 2);
    // Any other packet leaves it settled.
    guest.send(&play::Clientbound::SetTime(play::SetTime {
        game_time: 0,
        clocks: Vec::new(),
    }));
    seat.request(&far_off(3), now);
    assert_eq!(tap.0.lock().unwrap().len(), 3);
}

/// A consumable a client made goes out as `Consumable.STREAM_CODEC`. A byte
/// flag is `Codec.BOOL` (non-zero is true). An unknown animation is refused.
#[test]
fn a_saved_consumable_is_written_as_the_stream_codec() {
    use horizon_core::nbt::parse_snbt;
    let (value, _) = parse_snbt(
        r#"{consume_seconds:3.2f,animation:"toot_horn",sound:"minecraft:block.fire.ambient",has_consume_particles:0b,on_consume_effects:[{type:"minecraft:apply_effects",effects:[{id:"minecraft:nausea",amplifier:7b,duration:2400,show_particles:0b,show_icon:0b}]}]}"#,
    )
    .unwrap();
    let ids = |registry: &str, name: &str| match (registry, name) {
        ("minecraft:sound_event", "minecraft:block.fire.ambient") => Some(300),
        ("minecraft:mob_effect", "minecraft:nausea") => Some(8),
        _ => None,
    };
    let Some(horizon_protocol::item::Component::Raw(bytes)) =
        builtin_component("minecraft:consumable", &value, &ids)
    else {
        panic!("not written");
    };
    let mut w = horizon_protocol::buf::Writer::new();
    w.f32(3.2);
    w.varint(8);
    w.bool(true);
    w.varint(301);
    w.bool(false);
    w.varint(1);
    w.varint(0);
    w.varint(1);
    w.varint(8);
    w.varint(7);
    w.varint(2400);
    w.bool(false);
    w.bool(false);
    w.bool(false);
    w.bool(false);
    w.f32(1.0);
    assert_eq!(bytes, w.data);
    let (defaults, _) = parse_snbt("{}").unwrap();
    let Some(horizon_protocol::item::Component::Raw(default_bytes)) =
        builtin_component("minecraft:consumable", &defaults, &ids)
    else {
        panic!("default consumable not written");
    };
    let mut dw = horizon_protocol::buf::Writer::new();
    dw.f32(1.6);
    dw.varint(1);
    dw.bool(false);
    dw.bool(true);
    dw.varint(0);
    assert_eq!(default_bytes, dw.data);
    let (unknown, _) = parse_snbt(r#"{animation:"juggle"}"#).unwrap();
    assert!(builtin_component("minecraft:consumable", &unknown, &ids).is_none());
}

#[test]
fn builtin_predicate_streams_keep_typed_conjunctions_and_reject_whole_unknown_forms() {
    let ids = |registry: &str, name: &str| match (registry, name) {
        ("minecraft:block", "minecraft:chest") => Some(245),
        ("minecraft:data_component_type", "minecraft:custom_name") => Some(component::CUSTOM_NAME),
        ("minecraft:data_component_predicate_type", "minecraft:custom_data") => Some(4),
        _ => None,
    };
    // Original value boundaries independently consumed by the pinned Java codecs.
    for (input, expected) in [
        (
            r#"{blocks:"minecraft:chest",nbt:"{Lock:{}}"}"#,
            "010102f50100010a0a00044c6f636b00000000",
        ),
        (
            r#"{blocks:"minecraft:chest",components:{"minecraft:custom_name":"Box"}}"#,
            "010102f50100000106080003426f7800",
        ),
        (
            r#"{blocks:"minecraft:chest",predicates:{"minecraft:custom_data":{a:1}}}"#,
            "010102f5010000000101040800057b613a317d",
        ),
    ] {
        let tag = horizon_core::nbt::parse_snbt(input).unwrap().0;
        let encoded = builtin_component("minecraft:can_break", &tag, &ids).unwrap();
        let Component::Raw(bytes) = encoded else {
            panic!("fresh encoding")
        };
        let hex: String = bytes.iter().map(|b| format!("{b:02x}")).collect();
        assert_eq!(hex, expected, "{input}");
        let mut stack = horizon_protocol::item::Stack::new(1, 1);
        stack
            .added
            .push((component::CAN_BREAK, Component::Raw(bytes)));
        let decoded = round_trip_slot(Some(stack));
        assert!(decoded.component(component::CAN_BREAK).is_some());
    }
    for input in [
        r#"{blocks:"minecraft:chest",unknown:1}"#,
        r#"{blocks:"minecraft:chest",state:{age:{min:"3",unknown:"7"}}}"#,
        r#"{blocks:"minecraft:chest",components:{"minecraft:custom_name":"Box","minecraft:damage":1}}"#,
        r#"{blocks:"minecraft:chest",predicates:{"minecraft:custom_data":{a:1},"minecraft:damage":{}}}"#,
        r#"[{blocks:"minecraft:chest"},{blocks:"minecraft:missing"}]"#,
        r#"{blocks:"minecraft:chest",nbt:"{a:1} trailing"}"#,
    ] {
        let tag = horizon_core::nbt::parse_snbt(input).unwrap().0;
        assert!(
            builtin_component("minecraft:can_break", &tag, &ids).is_none(),
            "{input}"
        );
    }
}

/// A `tool` or `attribute_modifiers` the writers cannot encode is left out
/// of the packet, whole, as `can_break`'s is.
#[test]
fn a_tool_or_modifier_the_writers_cannot_encode_is_dropped_whole() {
    let ids = |registry: &str, name: &str| match (registry, name) {
        ("minecraft:block", "minecraft:stone") => Some(1),
        ("minecraft:attribute", "minecraft:attack_damage") => Some(3),
        _ => None,
    };
    let parse = |snbt: &str| horizon_core::nbt::parse_snbt(snbt).unwrap().0;
    let entry = |extra: &str| {
        format!(r#"[{{type:"attack_damage",id:"x",amount:2.0d,operation:"add_value"{extra}}}]"#)
    };
    // The forms the cases below spoil all encode.
    for (name, snbt) in [
        (
            "minecraft:tool",
            r#"{rules:[{blocks:"minecraft:stone"}]}"#.to_owned(),
        ),
        ("minecraft:attribute_modifiers", entry("")),
        (
            "minecraft:attribute_modifiers",
            entry(r#",display:{type:"override",value:"x"}"#),
        ),
    ] {
        let encoded = builtin_component(name, &parse(&snbt), &ids);
        assert!(encoded.is_some(), "{name} {snbt}");
    }
    for (name, snbt) in [
        // No rules; a rule without blocks, or with a block the registry lacks.
        ("minecraft:tool", "{}".to_owned()),
        ("minecraft:tool", "{rules:[{speed:2.0f}]}".to_owned()),
        (
            "minecraft:tool",
            r#"{rules:[{blocks:"minecraft:missing"}]}"#.to_owned(),
        ),
        // A speed that is no number; a negative wear (`NON_NEGATIVE_INT`).
        (
            "minecraft:tool",
            r#"{rules:[{blocks:"minecraft:stone",speed:"fast"}]}"#.to_owned(),
        ),
        (
            "minecraft:tool",
            "{rules:[],damage_per_block:-1}".to_owned(),
        ),
        // Not a list; an unknown attribute, operation, slot group or display type.
        ("minecraft:attribute_modifiers", "{}".to_owned()),
        (
            "minecraft:attribute_modifiers",
            entry("").replace("attack_damage", "missing"),
        ),
        (
            "minecraft:attribute_modifiers",
            entry("").replace("add_value", "multiply"),
        ),
        ("minecraft:attribute_modifiers", entry(r#",slot:"tail""#)),
        (
            "minecraft:attribute_modifiers",
            entry(r#",display:{type:"loud"}"#),
        ),
        // An entry without its modifier id; an override without its text.
        (
            "minecraft:attribute_modifiers",
            entry("").replace(r#"id:"x","#, ""),
        ),
        (
            "minecraft:attribute_modifiers",
            entry(r#",display:{type:"override"}"#),
        ),
    ] {
        let encoded = builtin_component(name, &parse(&snbt), &ids);
        assert!(encoded.is_none(), "{name} {snbt}");
    }
    // Through the stack: the bad component is neither added nor removed.
    let mut stack = ItemStack::new("minecraft:iron_pickaxe", 1);
    stack
        .data_mut()
        .set_other("minecraft:tool", Some(parse("{}")));
    let sent = stack_to_network(|_| 1, ids, &Some(stack)).unwrap();
    assert!(sent.component(component::TOOL).is_none());
    assert!(sent.removed.is_empty());
}

#[test]
fn builtin_removal_markers_survive_actual_saved_stack_adoption() {
    for (name, kind) in [
        (
            "minecraft:provides_trim_material",
            component::PROVIDES_TRIM_MATERIAL,
        ),
        (
            "minecraft:provides_banner_patterns",
            component::PROVIDES_BANNER_PATTERNS,
        ),
        ("minecraft:can_place_on", component::CAN_PLACE_ON),
        ("minecraft:can_break", component::CAN_BREAK),
    ] {
        let input = Tag::compound([
            ("id", Tag::String("minecraft:stone".into())),
            ("count", Tag::Int(1)),
            (
                "components",
                Tag::Compound(
                    [(
                        format!("!{name}").as_str().into(),
                        Tag::Compound(Default::default()),
                    )]
                    .into(),
                ),
            ),
        ]);
        let actual = horizon_items::item_nbt::item_from_nbt(&input).unwrap();
        assert!(actual.data().unwrap().other(&format!("!{name}")).is_some());
        let sent = stack_to_network(|_| 1, |_, _| None, &Some(actual)).unwrap();
        assert_eq!(sent.removed, [kind]);
        assert!(sent.added.is_empty());
    }
}

#[test]
fn built_in_and_unmodelled_removals_round_trip_through_the_peer_registry() {
    let mut item = ItemStack::new("minecraft:stone", 1);
    for id in [
        "minecraft:unbreakable",
        "minecraft:item_model",
        "example:unmodelled",
    ] {
        item.data_mut().set_other(id, None);
        item.data_mut()
            .set_other(&format!("!{id}"), Some(Tag::Compound(Default::default())));
    }
    let sent = stack_to_network(
        |_| 1,
        |registry, name| {
            assert_eq!(registry, "minecraft:data_component_type");
            match name {
                "minecraft:unbreakable" => Some(4),
                "minecraft:item_model" => Some(10),
                "example:unmodelled" => Some(300),
                _ => None,
            }
        },
        &Some(item),
    );
    let mut received = round_trip_slot(sent);
    received.removed.sort_unstable();
    assert_eq!(received.removed, [4, 10, 300]);
    assert!(received.added.is_empty());
}

#[test]
fn lore_lines_reach_the_client() {
    let lines = vec![
        Tag::compound([("text", Tag::String("Buy 400".into()))]),
        Tag::compound([
            ("text", Tag::String("▲ 2.0%".into())),
            ("color", Tag::String("green".into())),
        ]),
    ];
    let mut item = ItemStack::new("minecraft:diamond", 1);
    item.data_mut()
        .other
        .push(("minecraft:lore".into(), Tag::List(lines.clone())));
    let sent = stack_to_network(|_| 7, |_, _| None, &Some(item));
    let received = round_trip_slot(sent);
    assert_eq!(
        received.component(component::LORE),
        Some(&Component::Lore(lines))
    );
}

#[test]
fn a_saved_glider_reaches_the_client() {
    let mut item = ItemStack::new("minecraft:diamond_chestplate", 1);
    item.data_mut()
        .set_other("minecraft:glider", Some(Tag::Compound(Default::default())));
    let sent = stack_to_network(|_| 7, |_, _| None, &Some(item));
    let received = round_trip_slot(sent);
    // A unit component: the client reads its presence (`glider_and_slot`).
    assert!(received.component(component::GLIDER).is_some());
}

#[test]
fn rarity_reaches_the_client() {
    let mut item = ItemStack::new("minecraft:stick", 1);
    item.data_mut()
        .set_other("minecraft:rarity", Some(Tag::String("epic".into())));
    let sent = stack_to_network(|_| 7, |_, _| None, &Some(item));
    let received = round_trip_slot(sent);
    assert_eq!(
        received.component(component::RARITY),
        Some(&Component::Int(3))
    );
}

#[test]
fn styled_custom_name_survives_inventory_sync() {
    let name = Tag::compound([
        ("text", Tag::String("Red".into())),
        ("color", Tag::String("#ff0000".into())),
        ("italic", Tag::Byte(0)),
    ]);
    let mut item = ItemStack::new("minecraft:stick", 1);
    item.data_mut().custom_name = Some(name.clone());
    let sent = stack_to_network(|_| 7, |_, _| None, &Some(item));
    let received = round_trip_slot(sent);
    assert_eq!(
        received.component(component::CUSTOM_NAME),
        Some(&Component::Text(name))
    );
}

#[test]
fn a_stacks_tooltip_display_reaches_the_client() {
    let synced_id = |registry: &str, name: &str| match (registry, name) {
        ("minecraft:data_component_type", "minecraft:enchantments") => {
            Some(component::ENCHANTMENTS)
        }
        ("minecraft:data_component_type", "minecraft:lore") => Some(component::LORE),
        _ => None,
    };
    let mut pickaxe = ItemStack::new("minecraft:diamond_pickaxe", 1);
    assert_eq!(
        stack_to_network(|_| 7, synced_id, &Some(pickaxe.clone()))
            .unwrap()
            .component(component::TOOLTIP_DISPLAY),
        None
    );
    pickaxe.data_mut().set_other(
        "minecraft:tooltip_display",
        Some(Tag::compound([
            ("hide_tooltip", Tag::Byte(1)),
            (
                "hidden_components",
                Tag::List(vec![
                    Tag::String("minecraft:enchantments".into()),
                    Tag::String("minecraft:not_a_component".into()),
                    Tag::String("minecraft:lore".into()),
                ]),
            ),
        ])),
    );
    let sent = stack_to_network(|_| 7, synced_id, &Some(pickaxe)).unwrap();
    assert_eq!(
        sent.component(component::TOOLTIP_DISPLAY),
        Some(&Component::TooltipDisplay {
            split: true,
            hide: true,
            hidden: vec![component::ENCHANTMENTS, component::LORE],
        })
    );
    // The raid captain's banner adds its hidden layers to the stack's own.
    let mut banner = ItemStack::new("minecraft:white_banner", 1);
    banner.data_mut().ominous_banner = true;
    banner.data_mut().set_other(
        "minecraft:tooltip_display",
        Some(Tag::compound([(
            "hidden_components",
            Tag::List(vec![Tag::String("minecraft:lore".into())]),
        )])),
    );
    let sent = stack_to_network(|_| 7, synced_id, &Some(banner)).unwrap();
    assert_eq!(
        sent.component(component::TOOLTIP_DISPLAY),
        Some(&Component::TooltipDisplay {
            split: true,
            hide: false,
            hidden: vec![component::LORE, component::BANNER_PATTERNS],
        })
    );
}

#[test]
fn potions_go_as_potion_registry_ids() {
    let synced_id = |registry: &str, name: &str| match (registry, name) {
        ("minecraft:potion", "minecraft:swiftness") => Some(14),
        _ => None,
    };
    let potion = ItemStack::new("minecraft:splash_potion", 1).with_potion("swiftness");
    let stack = stack_to_network(|_| 7, synced_id, &Some(potion)).unwrap();
    assert_eq!(
        stack.component(component::POTION_CONTENTS),
        Some(&Component::Potion {
            potion: Some(14),
            color: None,
            rest: Vec::new(),
        })
    );
}

#[test]
fn custom_potion_contents_reach_the_client() {
    let synced_id = |registry: &str, name: &str| match (registry, name) {
        ("minecraft:mob_effect", "minecraft:speed") => Some(1),
        _ => None,
    };
    let send = |potion: &ItemStack| {
        stack_to_network(|_| 7, synced_id, &Some(potion.clone()))
            .unwrap()
            .component(component::POTION_CONTENTS)
            .cloned()
    };
    let mut potion = ItemStack::new("minecraft:potion", 1);
    assert_eq!(send(&potion), None);
    // Only a colour: no type, no effects.
    potion.data_mut().potion_extra = vec![("custom_color".into(), Tag::Int(0x00FF_8800))];
    assert_eq!(
        send(&potion),
        Some(Component::Potion {
            potion: None,
            color: Some(0x00FF_8800),
            rest: Vec::new(),
        })
    );
    // A colour, an effect for 600 ticks whose saved unsigned amplifier
    // byte is 200 (the default particles and icon), an effect the
    // connection has no id for, and a name: with no type.
    let effect = |id: &str| {
        Tag::compound([
            ("id", Tag::String(id.into())),
            ("amplifier", Tag::Byte(-56)),
            ("duration", Tag::Int(600)),
        ])
    };
    potion.data_mut().potion_extra = vec![
        ("custom_color".into(), Tag::Int(0x00FF_8800)),
        (
            "custom_effects".into(),
            Tag::List(vec![effect("minecraft:speed"), effect("minecraft:unknown")]),
        ),
        ("custom_name".into(), Tag::String("Tea".into())),
    ];
    // `PotionContents.STREAM_CODEC`: the effects (id, amplifier, duration,
    // ambient, particles, icon, no hidden effect) then the optional name.
    let mut tail = Writer::new();
    tail.varint(1);
    for v in [1, 200, 600] {
        tail.varint(v);
    }
    for b in [false, true, true, false] {
        tail.bool(b);
    }
    tail.bool(true);
    tail.string("Tea");
    assert_eq!(
        send(&potion),
        Some(Component::Potion {
            potion: None,
            color: Some(0x00FF_8800),
            rest: tail.data,
        })
    );
}

#[test]
fn trims_go_as_synced_registry_references() {
    let mut chestplate = ItemStack::new("minecraft:diamond_chestplate", 1);
    chestplate.data_mut().trim = Some(("minecraft:gold".into(), "coast".into()));
    let synced_id = |registry: &str, name: &str| match (registry, name) {
        ("minecraft:trim_material", "minecraft:gold") => Some(4),
        ("minecraft:trim_pattern", "minecraft:coast") => Some(1),
        _ => None,
    };
    let stack = stack_to_network(|_| 7, synced_id, &Some(chestplate.clone())).unwrap();
    assert_eq!(
        stack.component(component::TRIM),
        Some(&Component::Trim {
            material: 4,
            pattern: 1
        })
    );
    // A name the connection's registry lacks sends no trim.
    chestplate.data_mut().trim = Some(("minecraft:x".into(), "coast".into()));
    let stack = stack_to_network(|_| 7, synced_id, &Some(chestplate)).unwrap();
    assert_eq!(stack.component(component::TRIM), None);
}

#[test]
fn goat_horns_send_their_instrument_by_registry_id() {
    let mut horn = ItemStack::new("minecraft:goat_horn", 1);
    horn.data_mut().other.push((
        "minecraft:instrument".into(),
        horizon_core::nbt::Tag::String("minecraft:sing_goat_horn".into()),
    ));
    let synced_id = |registry: &str, name: &str| match (registry, name) {
        ("minecraft:instrument", "minecraft:sing_goat_horn") => Some(1),
        _ => None,
    };
    let stack = stack_to_network(|_| 7, synced_id, &Some(horn)).unwrap();
    assert_eq!(
        stack.component(component::INSTRUMENT),
        Some(&Component::Instrument(1))
    );
}

#[test]
fn a_player_handle_keeps_its_identity_when_respawn_resets_the_body() {
    use mod_api::{__private::game::player_ref, EntityRef, WorldEpoch};
    let mut guest = guest_at([0.5, 64.0, 0.5]);
    guest.death_time = 20;
    guest.death_canceled = true;
    let epoch = WorldEpoch::new(7);
    let before = player_ref(EntityRef::new(epoch, guest.entity_id as u32), guest.uuid);

    // This is the respawn reset, with no motion/resources needed for identity.
    let _ = guest.new_body(false);
    let after = player_ref(EntityRef::new(epoch, guest.entity_id as u32), guest.uuid);
    assert_eq!(before, after);
    assert_eq!(guest.death_time, 0);
    assert!(!guest.death_canceled);
}

#[test]
fn the_client_has_loaded_once_it_says_so_or_after_60_ticks_and_not_while_dead() {
    let mut g = guest_at([0.0; 3]);
    assert!(!g.client_loaded());
    g.load_timeout -= 59;
    assert!(!g.client_loaded());
    g.load_timeout -= 1;
    assert!(g.client_loaded());
    g.dead = true;
    assert!(!g.client_loaded());
}

#[test]
fn a_dead_player_leaves_its_vehicle_when_its_body_is_removed() {
    let mut g = guest_at([0.5, -120.0, 0.5]);
    g.vehicle = Some(7);
    g.vehicle_good = Some([0.5, -120.0, 0.5]);
    g.dead = true;
    // LivingEntity.tickDeath: the body sits in the boat for 19 ticks...
    for tick in 1..20 {
        assert!(!g.tick_death(), "tick {tick}");
        assert_eq!(g.vehicle, Some(7), "tick {tick}");
    }
    // ...then remove(KILLED)'s setRemoved stops its riding, so the
    // respawned player is not put back into the boat.
    assert!(g.tick_death());
    assert_eq!((g.vehicle, g.vehicle_good), (None, None));
}

#[test]
fn a_block_action_must_be_within_reach() {
    let context = horizon_world::native_load_context::LoadContext::new(
        horizon_world::native_load_context::DataLoadOrigin::ServerDataLoad,
        Arc::new(horizon_world::native_load_context::LoadInputs::new(
            Default::default(),
            std::path::PathBuf::new(),
        )),
        [],
    )
    .loop_context(horizon_world::native_load_context::LoopSide::Server, []);
    let mut g = guest_at([0.5, 64.0, 0.5]);
    // Survival (4.5 + 1 from the eyes): five blocks off horizontally,
    // not one further.
    assert!(g.may_reach_block(&context, [5, 64, 0]));
    assert!(!g.may_reach_block(&context, [6, 64, 0]));
    // Creative's 5.0 reaches one block further.
    g.game_mode = CREATIVE;
    assert!(g.may_reach_block(&context, [6, 64, 0]));
    assert!(!g.may_reach_block(&context, [7, 64, 0]));
    // With no body yet the sneak flag gives the eye height: a block at
    // the edge above is gone once crouched.
    g.game_mode = SURVIVAL;
    assert!(g.may_reach_block(&context, [0, 71, 0]));
    g.sneaking = true;
    assert!(!g.may_reach_block(&context, [0, 71, 0]));
}

#[test]
fn block_interaction_range_hook_extends_and_shortens_per_block() {
    crate::native_client_hooks::test_hooks::install();
    let settings =
        std::env::temp_dir().join(format!("horizon-block-reach-test-{}", std::process::id()));
    let file = settings.join("rules_mod").join("reach");
    std::fs::create_dir_all(file.parent().unwrap()).unwrap();
    std::fs::write(&file, "1").unwrap();
    let inputs = Arc::new(horizon_world::native_load_context::LoadInputs::new(
        Default::default(),
        settings,
    ));
    let context = horizon_world::native_load_context::LoadContext::new(
        horizon_world::native_load_context::DataLoadOrigin::ServerDataLoad,
        inputs,
        [],
    )
    .loop_context(
        horizon_world::native_load_context::LoopSide::Server,
        ["rules_mod"],
    );

    let g = guest_at([0.5, 64.0, 0.5]);
    // Hook extends reach to [10, 64, 0] and refuses [2, 64, 0], leaving others unchanged.
    assert!(g.may_reach_block(&context, [10, 64, 0]));
    assert!(!g.may_reach_block(&context, [10, 64, 1]));
    assert!(!g.may_reach_block(&context, [2, 64, 0]));
    assert!(g.may_reach_block(&context, [3, 64, 0]));
    assert!(g.within_interaction_range(&context, [10, 64, 0], 4.0));
    assert!(!g.within_interaction_range(&context, [10, 64, 1], 4.0));
    assert!(!g.within_interaction_range(&context, [2, 64, 0], 4.0));
}

/// `within_block_range` reads the guest's `BLOCK_INTERACTION_RANGE`
/// attribute, not the survival/creative defaults `may_reach_block`
/// falls back to without a body: a modified range reaches further at
/// the same buffer.
#[test]
fn within_block_range_reads_the_guests_block_interaction_range() {
    let Some((_assets, resources)) = resources() else {
        return;
    };
    let mut g = guest_at([0.5, 64.0, 0.5]);
    // Survival (4.5 + 1 from the eyes): five blocks off horizontally,
    // not one further.
    assert!(g.within_block_range([5, 64, 0], 1.0));
    assert!(!g.within_block_range([6, 64, 0], 1.0));
    // `/attribute ... block_interaction_range base set 9`.
    let mut m = PlayerMotion::new(&resources, Vec3::new(0.5, 64.0, 0.5)).unwrap();
    set_base(&mut m, "minecraft:block_interaction_range", 9.0);
    g.motion = Some(Box::new(m));
    assert!(g.within_block_range([10, 64, 0], 1.0));
    assert!(!g.within_block_range([11, 64, 0], 1.0));
}

/// A shulker box's `minecraft:container` crosses to a guest, so its
/// tooltip can list the items it holds (#2979).
#[test]
fn shulker_contents_survive_inventory_sync() {
    let name = Tag::compound([("text", Tag::String("Gold bit".into()))]);
    let mut inner = ItemStack::new("minecraft:diamond", 2);
    inner.data_mut().custom_name = Some(name);
    let mut boxed = ItemStack::new("minecraft:shulker_box", 1);
    boxed.data_mut().container = vec![(0, inner)];
    let id = |name: &str| if name.ends_with(":diamond") { 22 } else { 7 };

    let sent = stack_to_network(id, |_, _| None, &Some(boxed));
    let received = round_trip_slot(sent);

    let Some(Component::Raw(bytes)) = received.component(component::CONTAINER) else {
        panic!("the stack carried no container component");
    };
    // ItemContainerContents.STREAM_CODEC: the slot count, then one
    // optional template per slot.
    let mut r = Reader::new(bytes);
    assert_eq!(r.count(256).unwrap(), 1);
    assert!(r.bool().unwrap());
    let template = horizon_protocol::item::Template::read(&mut r).unwrap();
    assert_eq!(r.remaining(), 0);
    assert_eq!((template.item, template.count), (22, 2));
    assert!(matches!(
        template.component(component::CUSTOM_NAME),
        Some(Component::Text(_))
    ));
}

fn assert_dims(got: Dimensions, want: (f32, f32, f32), what: &str) {
    let close = |a: f32, b: f32| (a - b).abs() <= 1e-5 * b.abs().max(1.0);
    assert!(
        close(got.width, want.0) && close(got.height, want.1) && close(got.eye_height, want.2),
        "{what}: {got:?}, want {want:?}"
    );
}

/// `ServerPlayer.restoreFrom(old, false)` takes the base values
/// (`assignBaseValues`), then `setHealth(getMaxHealth())`: a player whose
/// max health base was set comes back with that much, not 20, and a
/// permanent modifier (`/attribute ... modifier add`) does not count, as
/// it stays with the dead body. The attribute's range is 1..1024.
#[test]
fn a_respawned_player_has_the_max_health_of_their_base_values() {
    use horizon_world::attributes::{Modifier, Operation};
    let Some((_assets, resources)) = resources() else {
        return;
    };
    for (base, bonus, want) in [
        (40.0, 0.0, 40.0),
        (10.0, 0.0, 10.0),
        (20.0, 20.0, 20.0),
        (0.0, 0.0, 1.0),
        (2048.0, 0.0, 1024.0),
    ] {
        let mut g = guest_at([0.5, 64.0, 0.5]);
        let mut m = PlayerMotion::new(&resources, Vec3::new(0.5, 64.0, 0.5)).unwrap();
        set_base(&mut m, "minecraft:max_health", base);
        let key = m.attributes.key("minecraft:max_health").unwrap();
        let handle = m.attributes.get_instance(Some(key)).unwrap().unwrap();
        let bonus = Modifier::new("test:bonus", bonus, Operation::AddValue).unwrap();
        m.attributes
            .edit(&handle, |a, o| a.add_permanent(bonus, o))
            .unwrap();
        g.motion = Some(Box::new(m));
        assert!(g.new_body(false).is_some());
        assert_eq!(g.respawn_health(&resources), want, "base {base}");
    }
    // No body to take anything from: the default.
    let g = guest_at([0.5, 64.0, 0.5]);
    assert_eq!(g.respawn_health(&resources), 20.0);
}

/// #3684: a glide the client announced (`START_FALL_FLYING`) is the
/// player's pose before its body's own tick has taken it: the box in
/// between is the gliding one at the player's scale, not at scale 1 (a
/// 0.6 box on a player 0.1 or 2 times as big sent them back from a wall).
#[test]
fn a_glide_announced_before_the_body_ticks_has_the_scaled_box() {
    let Some((_assets, resources)) = resources() else {
        return;
    };
    for (scale, side) in [(0.1_f64, 0.06_f32), (2.0, 1.2)] {
        let mut g = guest_at([0.5, 64.0, 0.5]);
        let mut m = PlayerMotion::new(&resources, Vec3::new(0.5, 64.0, 0.5)).unwrap();
        set_base(&mut m, "minecraft:scale", scale);
        m.set_pose(Pose::Standing).unwrap();
        g.motion = Some(Box::new(m));
        g.fall_flying = true;
        assert_eq!(g.pose(), Pose::FallFlying);
        assert_ne!(g.motion.as_ref().unwrap().pose, Pose::FallFlying);
        let d = g.dimensions();
        assert_dims(
            d,
            (side, side, side * (0.4 / 0.6)),
            &format!("scale {scale}"),
        );
    }
}

/// `body_extent()` is the stored body's largest reach from the feet (1.8 without a body): what a splash potion
/// widens its search by.
#[test]
fn body_extent_follows_the_stored_body() {
    let Some((_assets, resources)) = resources() else {
        return;
    };
    let mut g = guest_at([0.5, 64.0, 0.5]);
    assert_eq!(g.body_extent(), 1.8);
    let mut m = PlayerMotion::new(&resources, Vec3::new(0.5, 64.0, 0.5)).unwrap();
    set_base(&mut m, "minecraft:scale", 2.0);
    m.set_pose(Pose::Standing).unwrap();
    g.motion = Some(Box::new(m));
    assert!((g.body_extent() - 3.6).abs() < 1e-5, "{}", g.body_extent());
}

#[test]
fn told_selected_records_the_predicted_drop() {
    use crate::lan::PlayerSender;
    let (tx, _rx) = std::sync::mpsc::channel();
    let mut guest = Guest::new(
        Joined {
            conn: 2,
            uuid: 2,
            name: "Dropper".into(),
            properties: Vec::new(),
            info: horizon_protocol::packets::configuration::ClientInformation::new(2),
            brand: "test".into(),
            sender: PlayerSender::new(tx, Arc::default()),
            latency: Arc::new(AtomicI32::new(0)),
            address: "127.0.0.1:25565".parse().unwrap(),
            expected: false,
        },
        2,
        [0.5, 64.0, 0.5],
        0,
    );
    guest.selected = 3;
    guest.inventory[3] = Some(ItemStack::new("minecraft:netherrack", 63));
    guest.told_selected();
    // Dropping one is already known to the client (63); the pickup that
    // refills the slot must then differ from `menu_sent` and be sent.
    assert_eq!(guest.menu_sent[39].as_ref().map(|s| s.count), Some(63));
    guest.inventory[3].as_mut().unwrap().count = 64;
    assert_ne!(guest.menu_sent[39], guest.menu_slot(39));
}

#[test]
fn guest_body_yaw_survives_dimension_transfer_and_resets_on_respawn() {
    let mut guest = guest_at([0.5, 64.0, 0.5]);
    assert_eq!(guest.body_yaw, 0.0);
    guest.body_yaw = 412.5;
    let _ = guest.new_body(true);
    assert_eq!(guest.body_yaw, 412.5);
    let _ = guest.new_body(false);
    assert_eq!(guest.body_yaw, 0.0);
}

#[test]
fn guest_tick_head_turn_clamps_body_yaw_within_head_limit() {
    let mut guest = guest_at([0.5, 64.0, 0.5]);
    guest.yaw = 180.0;
    guest.tick_head_turn(false);
    assert_eq!(guest.body_yaw, -130.0);

    // Within the 50-degree deadband, body_yaw stays unchanged.
    guest.yaw = 0.0;
    guest.body_yaw = 30.0;
    guest.tick_head_turn(false);
    assert_eq!(guest.body_yaw, 30.0);

    // Blocking tightens Player.getMaxHeadRotationRelativeToBody to 15 degrees.
    guest.tick_head_turn(true);
    assert_eq!(guest.body_yaw, 15.0);

    // A mod-assigned body_yaw beyond 50 degrees is pulled back to the limit.
    guest.yaw = 0.0;
    guest.body_yaw = 412.5;
    guest.tick_head_turn(false);
    assert_eq!(guest.body_yaw, 410.0);
}

/// Respawn, dimension change and reconnect clear the last-sent exhaustion so the
/// next vitals pass sends it again. Production reset paths call
/// [`Guest::reset_sent_exhaustion`].
#[test]
fn resetting_sent_exhaustion_asks_for_another_send() {
    let mut guest = guest_at([0.5, 64.0, 0.5]);
    assert_eq!(guest.sent_exhaustion, None);
    guest.sent_exhaustion = Some(1.25);
    assert!(!horizon_protocol::exhaustion_sync::changed(
        guest.sent_exhaustion,
        1.25
    ));
    guest.reset_sent_exhaustion();
    assert!(horizon_protocol::exhaustion_sync::changed(
        guest.sent_exhaustion,
        1.25
    ));
}
