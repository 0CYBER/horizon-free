#[test]
fn components_round_trip() {
    let mut stack = ItemStack::new("minecraft:diamond_sword", 1);
    stack.damage = 12;
    stack.enchant("minecraft:sharpness", 3);
    stack.enchant("minecraft:unbreaking", 2);
    stack.data_mut().repair_cost = 3;
    stack.data_mut().custom_name = Some(Tag::String("Blade".into()));
    let tag = encode_components(&stack).expect("components");
    let (damage, extra) = decode_components(Some(&tag));
    assert_eq!(damage, 12);
    let back = ItemStack {
        damage,
        extra,
        ..ItemStack::new("minecraft:diamond_sword", 1)
    };
    assert_eq!(back.enchantment_level("minecraft:sharpness"), 3);
    assert_eq!(back.enchantment_level("minecraft:unbreaking"), 2);
    assert_eq!(back.repair_cost(), 3);
    assert_eq!(back.custom_name().as_deref(), Some("Blade"));
}

#[test]
fn enchantment_ids_without_a_namespace_are_minecraft_ones() {
    let levels = Tag::compound([
        ("knockback", Tag::Int(2)),
        ("minecraft:sharpness", Tag::Int(1)),
    ]);
    let components = Tag::compound([("minecraft:enchantments", levels)]);
    let (_, extra) = decode_components(Some(&components));
    let stack = ItemStack {
        extra,
        ..ItemStack::new("minecraft:wooden_sword", 1)
    };
    assert_eq!(stack.enchantment_level("minecraft:knockback"), 2);
    assert_eq!(stack.enchantment_level("minecraft:sharpness"), 1);
}

#[test]
fn potion_ids_without_a_namespace_are_minecraft_ones() {
    let named = |id: &str| Tag::compound([("potion", Tag::String(id.into()))]);
    for (contents, id) in [
        (Tag::String("water".into()), "minecraft:water"),
        (named("water"), "minecraft:water"),
        (named(":water"), "minecraft:water"),
        (named("minecraft:water"), "minecraft:water"),
        (named("somemod:water"), "somemod:water"),
    ] {
        let components = Tag::compound([("minecraft:potion_contents", contents)]);
        let (_, extra) = decode_components(Some(&components));
        let stack = ItemStack {
            extra,
            ..ItemStack::new("minecraft:potion", 1)
        };
        assert_eq!(stack.potion(), Some(id));
    }
}

#[test]
fn component_ids_without_a_namespace_are_minecraft_ones() {
    for component in [
        r#"[can_break=[{blocks:["~stone","~dirt"]}]]"#,
        r#"[consumable={sound:"~a",on_consume_effects:[{type:"~remove_effects",effects:"~speed"}]}]"#,
        r#"[death_protection={death_effects:[{type:"~play_sound",sound:"~a"}]}]"#,
        r#"[debug_stick_state={"~oak_log":"axis"}]"#,
        r#"[equippable={slot:"head",equip_sound:{sound_id:"~a"}}]"#,
        r#"[kinetic_weapon={sound:"~a"}]"#,
        r#"[lock={components:{"~damage_type":"~arrow"},predicates:{"~potion_contents":{potions:"~luck"}}}]"#,
        r#"[lodestone_tracker={target:{dimension:"~overworld",pos:[I;1,2,3]}}]"#,
        r#"[potion_contents={custom_effects:[{id:"~speed"}]}]"#,
        r#"[potion_contents={custom_effects:[{id:"~speed",hidden_effect:{id:"~luck"}}]}]"#,
        r##"[provides_banner_patterns="#~pattern_item/creeper"]"##,
        r#"[suspicious_stew_effects=[{id:"~speed",duration:100}]]"#,
        r#"[use_remainder={id:"~stick",components:{"~item_model":"~a","!~lore":{}}}]"#,
        r#"[trim={material:"~iron",pattern:"~sentry"}]"#,
    ] {
        let decode = |namespace: &str| {
            let tag = command_components(&component.replace('~', namespace)).unwrap();
            decode_components(Some(&tag))
                .1
                .expect("the component is kept")
        };
        assert_eq!(decode(""), decode("minecraft:"), "{component}");
        assert_eq!(decode(":"), decode("minecraft:"), "{component}");
        assert_ne!(decode("somemod:"), decode("minecraft:"), "{component}");
    }
    let fox = |variant: &str| {
        command_components(&format!("[fox/variant={variant}]")).map(|tag| {
            let data = decode_components(Some(&tag)).1.unwrap();
            data.other("minecraft:fox/variant").cloned()
        })
    };
    assert_eq!(fox("\"red\""), Ok(Some(Tag::String("red".into()))));
}

#[test]
fn a_mods_consume_effect_keeps_its_data_as_typed() {
    let effect = r#"{type:"mymod:charge",sound:"ding",effects:["fast"]}"#;
    let tag = command_components(&format!("[death_protection={{death_effects:[{effect}]}}]"));
    let data = decode_components(Some(&tag.unwrap())).1.unwrap();
    let kept = data.other("minecraft:death_protection").unwrap();
    let Some(Tag::List(effects)) = kept.get("death_effects") else {
        panic!("{kept:?}");
    };
    assert_eq!(effects[0].get("sound"), Some(&Tag::String("ding".into())));
    assert_eq!(
        effects[0].get("effects"),
        Some(&Tag::List(vec![Tag::String("fast".into())]))
    );
}

#[test]
fn a_component_from_loot_equals_the_same_one_from_a_command() {
    let tag = command_components(r#"[item_model="stick"]"#).unwrap();
    let given = decode_components(Some(&tag)).1.unwrap();
    let mut looted = StackData::default();
    looted.set_loot_component("minecraft:item_model", &Some(Tag::String("stick".into())));
    assert_eq!(looted, *given);
}

#[test]
fn invalid_enchantment_levels_leave_the_other_entries_intact() {
    for component in ["minecraft:enchantments", "minecraft:stored_enchantments"] {
        for level in [-1, 0, 256, i32::MAX] {
            let components = Tag::compound([
                ("minecraft:damage", Tag::Int(12)),
                (
                    component,
                    Tag::compound([("looting", Tag::Int(level)), ("sharpness", Tag::Int(3))]),
                ),
            ]);
            let (damage, extra) = decode_components(Some(&components));
            let data = extra.unwrap();
            let levels = if component == "minecraft:enchantments" {
                data.enchantments.clone()
            } else {
                data.stored_enchantments.clone()
            };
            assert_eq!(damage, 12);
            assert_eq!(levels, vec![(Arc::from("minecraft:sharpness"), 3)]);
        }
    }
}

#[test]
fn custom_name_reads_the_extra_spans() {
    let name = Tag::compound([
        (
            "extra",
            Tag::List(vec![
                Tag::compound([("text", Tag::String("Games ".into()))]),
                Tag::compound([("text", Tag::String("Right click".into()))]),
            ]),
        ),
        ("text", Tag::String("".into())),
    ]);
    let components = Tag::compound([("minecraft:custom_name", name)]);
    let (_, extra) = decode_components(Some(&components));
    assert_eq!(
        extra.and_then(|d| d.custom_name_plain()).as_deref(),
        Some("Games Right click")
    );
}

#[test]
fn plain_custom_name_is_saved_as_a_string() {
    // Component.tryCollapseToString: `{text:"Cool"}` is written "Cool";
    // a style or a sibling keeps the compound.
    let decode = |name: Tag| {
        let components = Tag::compound([("minecraft:custom_name", name)]);
        decode_components(Some(&components))
            .1
            .unwrap()
            .custom_name
            .clone()
    };
    let plain = Tag::compound([("text", Tag::String("Cool".into()))]);
    assert_eq!(decode(plain), Some(Tag::String("Cool".into())));
    let styled = Tag::compound([
        ("text", Tag::String("Cool".into())),
        ("color", Tag::String("red".into())),
    ]);
    assert_eq!(decode(styled.clone()), Some(styled));
    let mut data = StackData::default();
    data.set_other(
        "minecraft:custom_name",
        Some(Tag::compound([("text", Tag::String("Loot".into()))])),
    );
    assert_eq!(data.custom_name, Some(Tag::String("Loot".into())));
}

#[test]
fn rich_custom_name_is_the_single_saved_value_after_rename() {
    let name = Tag::compound([
        ("text", Tag::String("".into())),
        (
            "extra",
            Tag::List(vec![
                Tag::compound([
                    ("text", Tag::String("A".into())),
                    ("color", Tag::String("#ff0000".into())),
                ]),
                Tag::compound([
                    ("text", Tag::String("B".into())),
                    ("color", Tag::String("#0000ff".into())),
                ]),
            ]),
        ),
    ]);
    let components = Tag::compound([("minecraft:custom_name", name.clone())]);
    let (_, extra) = decode_components(Some(&components));
    let mut stack = ItemStack {
        extra,
        ..ItemStack::new("minecraft:stick", 1)
    };
    assert_eq!(stack.custom_name().as_deref(), Some("AB"));
    assert_eq!(encode_components(&stack), Some(components));
    stack
        .data_mut()
        .set_other("minecraft:custom_name", Some(Tag::String("Changed".into())));
    assert_eq!(stack.custom_name().as_deref(), Some("Changed"));
    assert_eq!(
        encode_components(&stack)
            .unwrap()
            .get("minecraft:custom_name"),
        Some(&Tag::String("Changed".into()))
    );
}

#[test]
fn loot_name_preserves_plain_and_styled_components() {
    let mut stack = ItemStack::new("minecraft:stone", 1);
    stack
        .data_mut()
        .set_loot_name("minecraft:custom_name", &serde_json::json!("Rock"));
    assert_eq!(
        encode_components(&stack)
            .unwrap()
            .get("minecraft:custom_name"),
        Some(&Tag::String("Rock".into()))
    );
    let styled = serde_json::json!({"text": "Rock", "color": "red"});
    stack
        .data_mut()
        .set_loot_name("minecraft:custom_name", &styled);
    assert_eq!(
        encode_components(&stack)
            .unwrap()
            .get("minecraft:custom_name"),
        Some(&horizon_client_core::scoreboard::json_to_tag(&styled))
    );
}

#[test]
fn loot_component_keeps_a_styled_custom_name() {
    let name = serde_json::json!({"text":"Prize","color":"#ff8800"});
    let mut stack = ItemStack::new("minecraft:stick", 1);
    stack.data_mut().set_loot_component(
        "minecraft:custom_name",
        &Some(horizon_core::json_nbt::json_to_tag(&name).unwrap()),
    );
    assert_eq!(stack.custom_name().as_deref(), Some("Prize"));
    let expected = horizon_client_core::scoreboard::json_to_tag(&name);
    assert_eq!(
        encode_components(&stack)
            .unwrap()
            .get("minecraft:custom_name"),
        Some(&expected)
    );
    stack
        .data_mut()
        .set_loot_component("minecraft:custom_name", &None);
    assert!(stack.custom_name().is_none());
}

/// A chest's `set_components` patch: a potion's contents land where
/// drinking and splashing read them, not only in its saved form, and the
/// components Horizon keeps as saved stay so.
#[test]
fn a_loot_component_horizon_models_lands_in_its_field() {
    use serde_json::json;
    let mut swift = ItemStack::new("minecraft:splash_potion", 1);
    swift.data_mut().set_loot_component(
        "minecraft:potion_contents",
        &Some(
            horizon_core::json_nbt::json_to_tag(&json!({"potion": "minecraft:swiftness"})).unwrap(),
        ),
    );
    assert_eq!(swift.potion(), Some("minecraft:swiftness"));
    let mut custom = ItemStack::new("minecraft:potion", 1);
    let data = custom.data_mut();
    data.set_loot_component(
        "minecraft:custom_data",
        &Some(horizon_core::json_nbt::json_to_tag(&json!({"page": 3})).unwrap()),
    );
    data.set_loot_component(
        "minecraft:damage",
        &Some(horizon_core::json_nbt::json_to_tag(&json!(5)).unwrap()),
    );
    let effects = json!({"custom_effects": [{"id": "minecraft:resistance", "amplifier": 1, "duration": 1800}]});
    data.set_loot_component(
        "minecraft:potion_contents",
        &Some(horizon_core::json_nbt::json_to_tag(&effects).unwrap()),
    );
    assert_eq!(
        custom.custom_potion_effects(),
        [("minecraft:resistance".to_owned(), 1800, 1)]
    );
    let data = custom.data().unwrap();
    assert!(data.other("minecraft:custom_data").is_some());
    assert!(
        data.other("minecraft:damage").is_some(),
        "a damage set before stays"
    );
    // Saved as the codec writes it: the patch's contents with the icon
    // flag, an unsigned-byte amplifier and an int duration.
    let saved = encode_components(&custom).unwrap();
    assert_eq!(
        saved.get("minecraft:potion_contents").unwrap(),
        &horizon_core::nbt::parse_snbt(
            r#"{"custom_effects":[{"id":"minecraft:resistance","amplifier":1b,"duration":1800,"show_icon":1b}]}"#
        )
        .unwrap()
        .0
    );
    // A null value takes the potion away again.
    swift
        .data_mut()
        .set_loot_component("minecraft:potion_contents", &None);
    assert_eq!(swift.potion(), None);
}

/// `MobEffectInstance.Details` stores `amplifier` as an unsigned byte:
/// a saved byte of -1 (255) or -56 (200) must not clamp to 0, matching
/// active-effect loading. Other numeric tags go through
/// `Number.byteValue` first, as the codec does.
#[test]
fn saved_custom_potion_amplifier_decodes_as_an_unsigned_byte() {
    let cases = [
        (None, 0),
        (Some(Tag::Byte(0)), 0),
        (Some(Tag::Byte(3)), 3),
        (Some(Tag::Byte(127)), 127),
        (Some(Tag::Byte(-128)), 128),
        (Some(Tag::Byte(-56)), 200),
        (Some(Tag::Byte(-1)), 255),
        (Some(Tag::Int(256)), 0),
        (Some(Tag::Int(-1)), 255),
        (Some(Tag::Long(9007199254740993)), 1),
        (Some(Tag::Float(1.75f32.to_bits())), 1),
        (Some(Tag::Double((-1.75f64).to_bits())), 255),
    ];
    for (value, expected) in cases {
        let mut effect = vec![
            ("id", Tag::String("minecraft:resistance".into())),
            ("duration", Tag::Int(1800)),
        ];
        if let Some(value) = value.clone() {
            effect.push(("amplifier", value));
        }
        let mut stack = ItemStack::new("minecraft:potion", 1);
        stack.data_mut().potion_extra.push((
            "custom_effects".into(),
            Tag::List(vec![Tag::compound(effect)]),
        ));
        assert_eq!(
            stack.custom_potion_effects(),
            [("minecraft:resistance".to_owned(), 1800, expected)],
            "{value:?}"
        );
    }
}

#[test]
fn written_book_pages_may_be_component_lists() {
    // A page as Hypixel sends it through ViaVersion: a list, not a compound.
    let page = Tag::List(vec![
        Tag::compound([("text", Tag::String("".into()))]),
        Tag::compound([("text", Tag::String("Please read ".into()))]),
        Tag::compound([("text", Tag::String("the rules".into()))]),
    ]);
    let book = Tag::compound([
        (
            "title",
            Tag::compound([("raw", Tag::String("Rules".into()))]),
        ),
        ("author", Tag::String("Server".into())),
        (
            "pages",
            Tag::List(vec![
                page,
                Tag::compound([("raw", Tag::String("Two".into()))]),
            ]),
        ),
    ]);
    let components = Tag::compound([("minecraft:written_book_content", book)]);
    let (_, extra) = decode_components(Some(&components));
    let pages = extra.and_then(|d| d.written.clone()).map(|w| w.pages);
    assert_eq!(
        pages,
        Some(vec!["Please read the rules".to_owned(), "Two".to_owned()])
    );
}

#[test]
fn banner_layers_and_shield_base_round_trip() {
    let mut stack = ItemStack::new("minecraft:shield", 1);
    stack.data_mut().base_color = Some(Arc::from("red"));
    stack.data_mut().banner_patterns = vec![
        crate::banner_layer::BannerLayer::new("minecraft:flower", "black"),
        crate::banner_layer::BannerLayer::new("minecraft:border", "white"),
    ];
    let tag = encode_components(&stack).expect("components");
    let (_, extra) = decode_components(Some(&tag));
    let extra = extra.expect("data");
    assert_eq!(extra.base_color.as_deref(), Some("red"));
    assert_eq!(extra.banner_patterns, stack.data().unwrap().banner_patterns);
}

#[test]
fn banner_pattern_patch_elides_only_the_prototype_value() {
    let key = "minecraft:banner_patterns";
    let empty = Tag::List(Vec::new());
    let patch = Tag::compound([(key, empty.clone())]);
    let (_, shield) = decode_components_for_item("minecraft:shield", Some(&patch));
    assert!(shield.is_none());
    for id in ["minecraft:stone", "example:white_banner"] {
        let mut stack = ItemStack::new(id, 1);
        (stack.damage, stack.extra) = decode_components_for_item(id, Some(&patch));
        assert_eq!(stack.data().unwrap().other(key), Some(&empty));
        assert_eq!(encode_components(&stack), Some(patch.clone()));
    }

    let mut banner = ItemStack::new("minecraft:white_banner", 1);
    banner.data_mut().set_other(key, Some(empty));
    assert!(encode_components(&banner).is_none());

    let removed = "!minecraft:banner_patterns";
    let patch = Tag::compound([(removed, Tag::Compound(Default::default()))]);
    (banner.damage, banner.extra) = decode_components_for_item(&banner.item, Some(&patch));
    assert_eq!(banner.data().unwrap().other(removed), patch.get(removed));
    assert_eq!(encode_components(&banner), Some(patch));
}

#[test]
fn ominous_items_round_trip() {
    let mut banner = ItemStack::new("minecraft:white_banner", 1);
    banner.data_mut().ominous_banner = true;
    let tag = encode_components(&banner).unwrap();
    assert!(tag.get("minecraft:banner_patterns").is_some());
    let (_, back) = decode_components(Some(&tag));
    let back = back.unwrap();
    assert!(back.ominous_banner);
    assert!(back.other("minecraft:tooltip_display").is_none());

    banner.data_mut().set_other(
        "minecraft:tooltip_display",
        Some(Tag::Compound(Default::default())),
    );
    let (_, custom_display) = decode_components(encode_components(&banner).as_ref());
    assert_eq!(
        custom_display.unwrap().other("minecraft:tooltip_display"),
        Some(&Tag::Compound(Default::default()))
    );
    let mut bottle = ItemStack::new("minecraft:ominous_bottle", 1);
    bottle.data_mut().ominous_amplifier = Some(3);
    let (_, back) = decode_components(encode_components(&bottle).as_ref());
    assert_eq!(back.unwrap().ominous_amplifier, Some(3));
}
#[test]
fn plain_stacks_have_no_components() {
    let stack = ItemStack::new("minecraft:stone", 64);
    assert!(encode_components(&stack).is_none());
    let mut named = stack.clone();
    named.data_mut();
    named.tidy();
    assert_eq!(named, stack);
}

#[test]
fn books_store_enchantments() {
    let mut book = ItemStack::new("minecraft:enchanted_book", 1);
    book.enchant("minecraft:mending", 1);
    assert!(book.enchantments().is_empty());
    assert_eq!(book.stored_enchantments().len(), 1);
    upgrade(
        &mut book.data_mut().stored_enchantments,
        "minecraft:mending",
        1,
    );
    assert_eq!(book.crafting_enchantments()[0].1, 1);
    let book = ItemStack::new("minecraft:book", 1).transmute("minecraft:enchanted_book", 1);
    assert!(book.extra.is_none());
}
#[test]
fn command_components_decode_fireworks() {
    let tag = command_components(
        "[fireworks={flight_duration:2,explosions:[{shape:large_ball,colors:[I;16711680],has_twinkle:true}]},damage=3]",
    )
    .unwrap();
    let (damage, data) = decode_components(Some(&tag));
    assert_eq!(damage, 3);
    let (flight, explosions) = data.unwrap().fireworks.clone().unwrap();
    assert_eq!(flight, 2);
    assert_eq!(
        explosions[0].shape,
        crate::firework::FireworkShape::LargeBall
    );
    assert_eq!(explosions[0].colors, vec![0xFF0000]);
    assert!(explosions[0].twinkle && !explosions[0].trail);
}

#[test]
fn command_components_rejects_bare_component_without_equals() {
    assert_eq!(
        command_components("[custom_data]"),
        Err("expected '='".to_string())
    );
    assert_eq!(
        command_components("[!tool,custom_data]"),
        Err("expected '='".to_string())
    );
}

#[test]
fn component_keys_with_a_leading_colon_use_the_default_namespace() {
    let tag = command_components("[:max_stack_size=1]").unwrap();
    assert_eq!(tag.get("minecraft:max_stack_size"), Some(&Tag::Int(1)));

    let tag = command_components(
        r#"[bundle_contents=[{id:"minecraft:end_stone",count:50,components:{":max_stack_size":1}}]]"#,
    )
    .unwrap();
    let (_, data) = decode_components(Some(&tag));
    assert_eq!(
        data.unwrap().bundle_contents[0].own_max_stack_size(),
        Some(1)
    );
}

#[test]
fn debug_stick_state_round_trips() {
    let mut stack = ItemStack::new("minecraft:debug_stick", 1);
    stack
        .data_mut()
        .set_debug_stick_property("minecraft:oak_stairs", "facing");
    stack
        .data_mut()
        .set_debug_stick_property("minecraft:oak_stairs", "half");
    stack
        .data_mut()
        .set_debug_stick_property("minecraft:stone", "axis");

    let tag = encode_components(&stack).expect("debug stick components");
    let (_, extra) = decode_components(Some(&tag));
    let data = extra.expect("debug stick state");
    assert_eq!(
        data.debug_stick_property("minecraft:oak_stairs").as_deref(),
        Some("half")
    );
    assert_eq!(
        data.debug_stick_property("minecraft:stone").as_deref(),
        Some("axis")
    );
    assert_eq!(data.debug_stick_property("minecraft:dirt"), None);
}

/// The modelled component IDs, as `decode_components` read them before the
/// single pass: one `BTreeMap` lookup per ID, whether or not the item
/// carries it.
fn baseline_decode_components(components: Option<&Tag>) -> (u32, Option<Arc<StackData>>) {
    let Some(c) = components else {
        return (0, None);
    };
    let damage =
        horizon_world::datafix::dynamic::as_int(c.get("minecraft:damage"), 0).max(0) as u32;
    let potion = match c.get("minecraft:potion_contents") {
        Some(Tag::String(s)) => Some(Arc::from(s.to_string_lossy().as_str())),
        Some(t) => t
            .get("potion")
            .and_then(string)
            .map(|s| Arc::from(s.as_str())),
        None => None,
    };
    let potion_extra = match c.get("minecraft:potion_contents") {
        Some(Tag::Compound(map)) => map
            .iter()
            .filter(|(k, _)| k.to_string_lossy() != "potion")
            .map(|(k, v)| (k.to_string_lossy(), v.clone()))
            .collect(),
        _ => Vec::new(),
    };
    let (writable_pages, writable_filtered) = c
        .get("minecraft:writable_book_content")
        .map_or_else(|| (Vec::new(), Vec::new()), writable_pages_from_tag);
    let mut data = StackData {
        damage_set: damage == 0 && c.get("minecraft:damage").is_some(),
        death_protection: c
            .get("minecraft:death_protection")
            .and_then(|raw| crate::items::parse_death_effects(&consume_effects_json(raw)).ok())
            .map(Arc::new),
        consumable: c
            .get("minecraft:consumable")
            .cloned()
            .and_then(ConsumableComponent::new),
        kinetic_weapon: c
            .get("minecraft:kinetic_weapon")
            .cloned()
            .map(crate::kinetic_weapon::KineticComponent::new),

        enchantments: read_levels(c.get("minecraft:enchantments")),
        stored_enchantments: read_levels(c.get("minecraft:stored_enchantments")),
        repair_cost: c
            .get("minecraft:repair_cost")
            .and_then(int)
            .unwrap_or(0)
            .max(0) as u32,
        explicit_zero_damage: damage == 0 && c.get("minecraft:damage").is_some(),
        custom_name: c
            .get("minecraft:custom_name")
            .filter(|tag| read_text(tag).is_some())
            .cloned()
            .map(collapsed_text),
        potion,
        potion_extra,
        map_id: c.get("minecraft:map_id").and_then(int).map(|v| v as i32),
        banner_patterns: crate::banner_layer::layers_from_nbt(c.get("minecraft:banner_patterns")),
        base_color: c
            .get("minecraft:base_color")
            .and_then(string)
            .map(|s| Arc::from(s.as_str())),
        writable_pages,
        writable_filtered,
        written: c
            .get("minecraft:written_book_content")
            .map(written_book_from_tag),
        fireworks: c.get("minecraft:fireworks").map(|f| {
            let flight = f
                .get("flight_duration")
                .and_then(int)
                .unwrap_or(0)
                .clamp(0, 255) as u8;
            let explosions = match f.get("explosions") {
                Some(Tag::List(list)) => list.iter().map(explosion_from).collect(),
                _ => Vec::new(),
            };
            (flight, explosions)
        }),
        firework_explosion: c.get("minecraft:firework_explosion").map(explosion_from),
        dyed_color: c
            .get("minecraft:dyed_color")
            .and_then(horizon_core::color::rgb_color_from_tag),
        pot_decorations: c
            .get("minecraft:pot_decorations")
            .map(|p| {
                let side = |name: &str| p.get(name).and_then(template_from);
                Box::new([side("back"), side("left"), side("right"), side("front")])
            })
            .filter(|sides| !all_bricks(sides)),
        bundle_contents: match c.get("minecraft:bundle_contents") {
            Some(Tag::List(list)) => list.iter().filter_map(template_from).collect(),
            _ => Vec::new(),
        },
        stew_effects: match c.get("minecraft:suspicious_stew_effects") {
            Some(Tag::List(list)) => list
                .iter()
                .filter_map(|e| {
                    Some((
                        Arc::from(e.get("id").and_then(string)?.as_str()),
                        e.get("duration").and_then(int).unwrap_or(160) as i32,
                    ))
                })
                .collect(),
            _ => Vec::new(),
        },
        map_post_processing: match c.get("minecraft:map_post_processing") {
            Some(Tag::String(s)) => Some(u8::from(s.to_string_lossy() != "lock")),
            Some(t) => int(t).map(|v| v.clamp(0, 1) as u8),
            None => None,
        },
        charged: match c.get("minecraft:charged_projectiles") {
            Some(Tag::List(list)) => list
                .iter()
                .filter_map(crate::item_nbt::item_from_nbt)
                .collect(),
            _ => Vec::new(),
        },
        container: match c.get("minecraft:container") {
            Some(Tag::List(list)) => list
                .iter()
                .filter_map(|e| {
                    Some((
                        e.get("slot").and_then(int)?.clamp(0, 255) as u8,
                        template_from(e.get("item")?)?,
                    ))
                })
                .collect(),
            _ => Vec::new(),
        },
        ominous_banner: c
            .get("minecraft:item_name")
            .and_then(|n| n.get("translate"))
            .and_then(string)
            .as_deref()
            == Some("block.minecraft.ominous_banner")
            && matches!(
                c.get("minecraft:banner_patterns"),
                Some(Tag::List(layers)) if layers.len() == OMINOUS_LAYERS.len()),
        ominous_amplifier: c
            .get("minecraft:ominous_bottle_amplifier")
            .and_then(int)
            .map(|v| v.clamp(0, 4) as u8),
        trim: c.get("minecraft:trim").and_then(trim::from_nbt),
        bundle_selected: BundleSelected::default(),
        other: Vec::new(),
        wire: Wire::default(),
    };
    if let Tag::Compound(map) = c {
        for (k, v) in map {
            let key = k.to_string_lossy();
            let ominous_part = data.ominous_banner
                && (matches!(key.as_str(), "minecraft:item_name" | "minecraft:rarity")
                    || (key == "minecraft:tooltip_display" && v == &ominous_tooltip_display()));
            if key == "minecraft:stored_enchantments"
                && data.stored_enchantments.is_empty()
                && matches!(v, Tag::Compound(_))
            {
                data.other
                    .push((key, Tag::compound(Vec::<(&str, Tag)>::new())));
            } else if !MODELLED.contains(&key.as_str()) && !ominous_part {
                let value = canonical_other_component(&key, v);
                data.other.push((key, value));
            }
        }
        data.other.sort_by(|a, b| a.0.cmp(&b.0));
    }
    (damage, (!data.is_empty()).then(|| Arc::new(data)))
}
/// Components as saved: none, one kept ID, every modelled ID, and IDs the
/// model keeps in `other`, one of them with a non-ASCII unit.
fn component_cases() -> Vec<(&'static str, Tag)> {
    let parse = |text: &str| horizon_core::nbt::parse_snbt(text).unwrap().0;
    vec![
        ("not a compound", Tag::String("minecraft:damage".into())),
        ("empty", Tag::compound(Vec::<(&str, Tag)>::new())),
        (
            "one kept id",
            parse(r#"{"minecraft:custom_data":{fixture:"save batch"}}"#),
        ),
        (
            "every modelled id",
            parse(
                r#"{"minecraft:damage": 7,
                    "minecraft:potion_contents": {potion:"minecraft:water",custom_color:255,custom_effects:[{id:"minecraft:speed",duration:100,amplifier:1}]},
                    "minecraft:enchantments": {levels:{"minecraft:sharpness":3}},
                    "minecraft:stored_enchantments": {levels:{"minecraft:mending":1}},
                    "minecraft:repair_cost": 4,
                    "minecraft:custom_name": {text:"Blade",color:"red"},
                    "minecraft:map_id": 12,
                    "minecraft:banner_patterns": [{pattern:"minecraft:border",color:"blue"}],
                    "minecraft:base_color": "red",
                    "minecraft:writable_book_content": {pages:[{raw:"one"},{raw:"two",filtered:"2"}]},
                    "minecraft:written_book_content": {title:{raw:"T"},author:"A",generation:1,pages:[{raw:"p"}]},
                    "minecraft:fireworks": {flight_duration:2,explosions:[{shape:"large_ball",colors:[I;16711680],has_twinkle:true}]},
                    "minecraft:firework_explosion": {shape:"star",colors:[I;255]},
                    "minecraft:dyed_color": 16711680,
                    "minecraft:pot_decorations": {back:{id:"minecraft:brick"},front:{id:"minecraft:brick"}},
                    "minecraft:bundle_contents": [{id:"minecraft:stone",count:2}],
                    "minecraft:suspicious_stew_effects": [{id:"minecraft:poison",duration:100}],
                    "minecraft:map_post_processing": "lock",
                    "minecraft:charged_projectiles": [{id:"minecraft:arrow",count:1}],
                    "minecraft:container": [{slot:0,item:{id:"minecraft:stone",count:3}}],
                    "minecraft:ominous_bottle_amplifier": 2,
                    "minecraft:trim": {material:"minecraft:gold",pattern:"minecraft:coast"},
                    "minecraft:item_name": {translate:"block.minecraft.ominous_banner"},
                    "minecraft:rarity": "uncommon",
                    "minecraft:tooltip_display": {hide_tooltip:true}
                }"#,
            ),
        ),
        (
            "unknown and non-ASCII ids",
            parse(
                r#"{"minecraft:custom_data":{keep:1},"minecraft:future_component":"x","minecraft:damage\u00e9":3}"#,
            ),
        ),
    ]
}
/// One pass over the compound decodes every shape the per-ID lookups did,
/// including IDs kept in `other` and keys that are not ASCII.
#[test]
fn one_pass_decode_matches_the_per_id_lookups() {
    for (name, tag) in component_cases() {
        assert_eq!(
            decode_components(Some(&tag)),
            baseline_decode_components(Some(&tag)),
            "{name}"
        );
    }
    assert_eq!(decode_components(None), baseline_decode_components(None));
}
