fn check_lodestone_saved_default(decoded: bool) {
    const TRACKER: &str = "minecraft:lodestone_tracker";
    const CUSTOM: &str = "minecraft:custom_data";
    let target = Tag::compound([
        ("dimension", Tag::String("minecraft:overworld".into())),
        ("pos", Tag::IntArray(vec![12, 200, 12])),
    ]);
    let custom = Tag::compound([("keep", Tag::Int(17))]);
    assert_eq!(
        encode_components(&ItemStack::new("minecraft:compass", 1)),
        None
    );
    let mut only_custom = ItemStack::new("minecraft:compass", 1);
    only_custom
        .data_mut()
        .set_other(CUSTOM, Some(custom.clone()));
    assert_eq!(
        encode_components(&only_custom),
        Some(Tag::compound([(CUSTOM, custom.clone())]))
    );
    // The valid false and absent controls precede the old true-default failure.
    for (tracked, has_target) in [
        (Some(false), true),
        (None, true),
        (Some(true), true),
        (Some(true), false),
    ] {
        let mut fields = Vec::new();
        let mut expected_fields = Vec::new();
        if has_target {
            fields.push(("target", target.clone()));
            expected_fields.push(("target", target.clone()));
        }
        if let Some(value) = tracked {
            fields.push(("tracked", Tag::Byte(i8::from(value))));
            if !value {
                expected_fields.push(("tracked", Tag::Byte(0)));
            }
        }
        let source = Tag::compound(fields);
        let input = Tag::compound([(TRACKER, source.clone()), (CUSTOM, custom.clone())]);
        let expected = Tag::compound([
            (TRACKER, Tag::compound(expected_fields)),
            (CUSTOM, custom.clone()),
        ]);
        let stack = if decoded {
            let (damage, extra) = decode_components(Some(&input));
            ItemStack {
                damage,
                extra,
                ..ItemStack::new("minecraft:compass", 1)
            }
        } else {
            let mut fresh = ItemStack::new("minecraft:compass", 1);
            assert!(fresh.extra.is_none());
            fresh.data_mut().set_other(TRACKER, Some(source.clone()));
            fresh.data_mut().set_other(CUSTOM, Some(custom.clone()));
            fresh
        };
        {
            assert_eq!(stack.data().unwrap().other(TRACKER), Some(&source));
            assert_eq!(encode_components(&stack), Some(expected.clone()));
            assert_eq!(components_tag(0, stack.data()), Some(input.clone()));
            let saved = crate::item_nbt::item_to_nbt(&stack);
            assert_eq!(saved.get("components"), Some(&expected));
            assert_eq!(
                saved.get("id"),
                Some(&Tag::String("minecraft:compass".into()))
            );
            assert_eq!(saved.get("count"), Some(&Tag::Int(1)));
            assert_eq!(stack.data().unwrap().other(TRACKER), Some(&source));
        }
    }
    let mut targetless = ItemStack::new("minecraft:compass", 1);
    targetless
        .data_mut()
        .set_other(TRACKER, Some(Tag::compound([("tracked", Tag::Byte(1))])));
    assert_eq!(
        encode_components(&targetless),
        Some(Tag::compound([(
            TRACKER,
            Tag::Compound(Default::default())
        )]))
    );
}

#[test]
fn lodestone_tracker_saved_default_decoded() {
    check_lodestone_saved_default(true);
}

#[test]
fn lodestone_tracker_saved_default_fresh_model() {
    check_lodestone_saved_default(false);
}

#[test]
fn numeric_damage_decodes_and_saves_as_a_modelled_int() {
    let keep = Tag::compound([("keep", Tag::Int(87))]);
    for (raw, expected) in [
        (None, 0),
        (Some(Tag::Byte(1)), 1),
        (Some(Tag::Short(1)), 1),
        (Some(Tag::Int(1)), 1),
        (Some(Tag::Long(4_294_967_297)), 1),
        (Some(Tag::Float(1.5_f32.to_bits())), 1),
        (Some(Tag::Double(2.75_f64.to_bits())), 2),
        (Some(Tag::Float((-0.5_f32).to_bits())), 0),
        (
            Some(Tag::Float(2_147_483_648_f32.to_bits())),
            i32::MAX as u32,
        ),
        (Some(Tag::Double(1.0e20_f64.to_bits())), i32::MAX as u32),
    ] {
        let mut entries = vec![("minecraft:custom_data", keep.clone())];
        if let Some(raw) = &raw {
            entries.push(("minecraft:damage", raw.clone()));
        }
        let (damage, extra) = decode_components(Some(&Tag::compound(entries)));
        let loaded = ItemStack {
            damage,
            extra,
            ..ItemStack::new("minecraft:diamond_pickaxe", 1)
        };
        assert_eq!(loaded.damage, expected, "{raw:?}");
        assert!(loaded.wire_patch().is_none());
        assert!(loaded.data().unwrap().other("minecraft:damage").is_none());
        let saved = crate::item_nbt::item_to_nbt(&loaded);
        assert_eq!(
            saved
                .get("components")
                .and_then(|c| c.get("minecraft:damage")),
            raw.is_some().then_some(&Tag::Int(expected as i32)),
            "{raw:?}"
        );
        assert_eq!(
            saved
                .get("components")
                .unwrap()
                .get("minecraft:custom_data"),
            Some(&keep)
        );
        // No retained source or wire patch: only modelled damage is saved.
        let mut fresh = ItemStack::new("minecraft:diamond_pickaxe", 1);
        fresh.damage = expected;
        fresh
            .data_mut()
            .set_other("minecraft:custom_data", Some(keep.clone()));
        fresh.data_mut().damage_set = expected == 0 && raw.is_some();
        assert_eq!(crate::item_nbt::item_to_nbt(&fresh), saved);
    }
}

#[test]
fn potion_custom_effect_icons_save_the_codec_default() {
    let parse = |text: &str| horizon_core::nbt::parse_snbt(text).unwrap().0;
    for (flags, icon) in [
        ("", 1),
        (",show_icon:0b", 0),
        (",show_icon:1b", 1),
        (",show_particles:0b", 0),
        (",show_particles:0b,show_icon:0b", 0),
        (",show_particles:0b,show_icon:1b,ambient:1b", 1),
    ] {
        let contents = |amplifier: &str, suffix: &str| {
            format!(
                r#"{{potion:"minecraft:water",custom_color:123456,custom_effects:[{{id:"minecraft:speed",duration:100,amplifier:{amplifier}{suffix}}}]}}"#
            )
        };
        let input = parse(&format!(
            r#"{{"minecraft:potion_contents":{},"minecraft:custom_data":{{keep:7}}}}"#,
            contents("2", flags)
        ));
        // The saved amplifier is the codec's unsigned byte, not the
        // spelling it was decoded from.
        let expected = parse(&format!(
            r#"{{"minecraft:potion_contents":{},"minecraft:custom_data":{{keep:7}}}}"#,
            contents("2b", &format!("{flags},show_icon:{icon}b"))
        ));
        let (damage, extra) = decode_components(Some(&input));
        let decoded = ItemStack {
            damage,
            extra,
            ..ItemStack::new("minecraft:potion", 1)
        };
        assert_eq!(
            encode_components(&decoded),
            Some(expected.clone()),
            "decoded {flags}"
        );
        // Build a model directly, without decoded input or a retained raw patch.
        let mut fresh = ItemStack::new("minecraft:potion", 1);
        fresh.data_mut().potion = Some(Arc::from("minecraft:water"));
        let potion = input.get("minecraft:potion_contents").unwrap();
        for name in ["custom_color", "custom_effects"] {
            fresh
                .data_mut()
                .potion_extra
                .push((name.into(), potion.get(name).unwrap().clone()));
        }
        fresh.data_mut().set_other(
            "minecraft:custom_data",
            input.get("minecraft:custom_data").cloned(),
        );
        assert_eq!(encode_components(&fresh), Some(expected), "modeled {flags}");
    }
    assert!(encode_components(&ItemStack::new("minecraft:potion", 1)).is_none());
    let mut base = ItemStack::new("minecraft:potion", 1);
    base.data_mut().potion = Some(Arc::from("minecraft:water"));
    assert_eq!(
        encode_components(&base),
        Some(parse(
            r#"{"minecraft:potion_contents":{potion:"minecraft:water"}}"#
        ))
    );
}

#[test]
fn map_decoration_types_round_trip_with_default_namespaces() {
    let parse = |text| horizon_core::nbt::parse_snbt(text).unwrap().0;
    let source = parse(
        r#"{"minecraft:map_decorations":{a:{type:"minecraft:mansion",x:10.5d,z:-20.0d,rotation:90.0f},"a+b":{type:"red_x",x:-1.25d,z:2.75d,rotation:-45.5f}},"minecraft:custom_data":{keep:7}}"#,
    );
    let expected = parse(
        r#"{"minecraft:map_decorations":{a:{type:"minecraft:mansion",x:10.5d,z:-20.0d,rotation:90.0f},"a+b":{type:"minecraft:red_x",x:-1.25d,z:2.75d,rotation:-45.5f}},"minecraft:custom_data":{keep:7}}"#,
    );
    let leading = parse(
        r#"{"minecraft:map_decorations":{a:{type:":mansion",x:10.5d,z:-20.0d,rotation:90.0f},"a+b":{type:":red_x",x:-1.25d,z:2.75d,rotation:-45.5f}},"minecraft:custom_data":{keep:7}}"#,
    );
    assert!(decode_components(None).1.is_none());
    for input in [&source, &expected, &leading] {
        let (damage, extra) = decode_components(Some(input));
        assert_eq!(
            extra.as_ref().unwrap().other("minecraft:map_decorations"),
            expected.get("minecraft:map_decorations")
        );
        let loaded = ItemStack {
            damage,
            extra,
            ..ItemStack::new("minecraft:filled_map", 1)
        };
        assert_eq!(encode_components(&loaded), Some(expected.clone()));
        // A fresh model has no original NBT or retained component source.
        let mut fresh = ItemStack::new("minecraft:filled_map", 1);
        assert!(fresh.extra.is_none());
        for id in ["minecraft:map_decorations", "minecraft:custom_data"] {
            fresh.data_mut().set_other(id, input.get(id).cloned());
        }
        assert_eq!(encode_components(&fresh), Some(expected.clone()));
        assert!(fresh.data().unwrap().map_id.is_none());
    }
}

#[test]
fn empty_map_decoration_patch_uses_filled_map_prototype() {
    let parse = |text| horizon_core::nbt::parse_snbt(text).unwrap().0;
    let empty = parse(r#"{"minecraft:map_decorations":{}}"#);
    assert!(decode_components(None).1.is_none());
    assert!(encode_components(&ItemStack::new("minecraft:filled_map", 1)).is_none());
    let mut fresh = ItemStack::new("minecraft:filled_map", 1);
    fresh
        .data_mut()
        .other
        .push(("minecraft:map_decorations".into(), parse("{}")));
    // The value codec has no item prototype; only the saved patch elides it.
    assert_eq!(components_tag(0, fresh.data()), Some(empty.clone()));
    assert!(encode_components(&fresh).is_none());
    let (damage, extra) = decode_components(Some(&empty));
    let loaded = ItemStack {
        damage,
        extra,
        ..ItemStack::new("minecraft:filled_map", 1)
    };
    let saved = crate::item_nbt::item_to_nbt(&loaded);
    assert_eq!(saved, parse(r#"{id:"minecraft:filled_map",count:1}"#));
    let back = crate::item_nbt::item_from_nbt(&saved).unwrap();
    assert!(encode_components(&back).is_none());
    let keep = parse(r#"{"minecraft:map_decorations":{},"minecraft:custom_data":{keep:7}}"#);
    let (damage, extra) = decode_components(Some(&keep));
    let stack = ItemStack {
        damage,
        extra,
        ..ItemStack::new("minecraft:filled_map", 1)
    };
    assert_eq!(
        encode_components(&stack),
        Some(parse(r#"{"minecraft:custom_data":{keep:7}}"#))
    );
}

#[test]
fn nondefault_map_decoration_patches_round_trip() {
    let parse = |text| horizon_core::nbt::parse_snbt(text).unwrap().0;
    let nonempty = parse(
        r#"{"minecraft:map_decorations":{"a+b":{type:"minecraft:red_x",x:-1.25d,z:2.75d,rotation:-45.5f}},"minecraft:custom_data":{keep:7}}"#,
    );
    let removed = parse(r#"{"!minecraft:map_decorations":{},"minecraft:custom_data":{keep:7}}"#);
    let empty = parse(r#"{"minecraft:map_decorations":{}}"#);
    for (item, components) in [
        ("minecraft:filled_map", &nonempty),
        ("minecraft:stone", &nonempty),
        ("minecraft:filled_map", &removed),
        ("minecraft:stone", &empty),
        ("minecraft:map", &empty),
    ] {
        let (damage, extra) = decode_components(Some(components));
        let stack = ItemStack {
            damage,
            extra,
            ..ItemStack::new(item, 1)
        };
        assert_eq!(
            encode_components(&stack),
            Some(components.clone()),
            "{item}"
        );
        let back = crate::item_nbt::item_from_nbt(&crate::item_nbt::item_to_nbt(&stack)).unwrap();
        assert_eq!(encode_components(&back), Some(components.clone()), "{item}");
    }
}

fn check_hive_saved_patch(decoded: bool) {
    let parse = |text| horizon_core::nbt::parse_snbt(text).unwrap().0;
    let zero = parse(r#"{"minecraft:block_state":{honey_level:"0"}}"#);
    let keep =
        parse(r#"{"minecraft:block_state":{honey_level:"0"},"minecraft:custom_data":{keep:34}}"#);
    let custom = parse(r#"{"minecraft:custom_data":{keep:34}}"#);
    let one = parse(r#"{"minecraft:block_state":{honey_level:"1"}}"#);
    let empty = parse(r#"{"minecraft:block_state":{}}"#);
    let extra = parse(r#"{"minecraft:block_state":{honey_level:"0",facing:"south"}}"#);
    let removed = parse(r#"{"!minecraft:block_state":{},"minecraft:custom_data":{keep:34}}"#);
    for item in ["minecraft:beehive", "minecraft:bee_nest", "minecraft:stone"] {
        assert!(encode_components(&ItemStack::new(item, 1)).is_none());
        for source in [&zero, &keep, &one, &empty, &extra, &removed] {
            let mut stack = ItemStack::new(item, 1);
            if decoded {
                (stack.damage, stack.extra) = decode_components(Some(source));
            } else {
                // A fresh model, without retained source NBT.
                assert!(stack.extra.is_none());
                let Tag::Compound(entries) = source else {
                    unreachable!()
                };
                for (id, value) in entries {
                    stack
                        .data_mut()
                        .set_other(&id.to_string_lossy(), Some(value.clone()));
                }
            }
            let before = stack.data().cloned();
            assert_eq!(
                components_tag(stack.damage, stack.data()),
                Some(source.clone())
            );
            let saved = encode_components(&stack);
            // Saved patch canonicalization must not change live/unsaved values.
            assert_eq!(stack.data(), before.as_ref());
            assert_eq!(
                components_tag(stack.damage, stack.data()),
                Some(source.clone())
            );
            let expected = if item != "minecraft:stone" && source == &zero {
                None
            } else if item != "minecraft:stone" && source == &keep {
                Some(custom.clone())
            } else {
                Some(source.clone())
            };
            assert_eq!(saved, expected, "{item}, decoded={decoded}, {source:?}");
            let tag = crate::item_nbt::item_to_nbt(&stack);
            assert_eq!(tag.get("components"), expected.as_ref());
            let back = crate::item_nbt::item_from_nbt(&tag).unwrap();
            assert_eq!(encode_components(&back), expected);
        }
    }
}

fn check_max_stack_saved_prototype(decoded: bool) {
    use horizon_world::loot::PackOverlay;
    let root =
        std::env::temp_dir().join(format!("h088-prototypes-{}-{decoded}", std::process::id()));
    std::fs::create_dir_all(root.join("data/minecraft/loot_table")).unwrap();
    std::fs::write(root.join("items.json"), r#"{"minecraft:iron_helmet":{"minecraft:max_stack_size":1},"minecraft:stone":{"minecraft:max_stack_size":64},"minecraft:ender_pearl":{"minecraft:max_stack_size":16},"audit:changed":{"minecraft:max_stack_size":7},"audit:missing":{}}"#).unwrap();
    let items = Items::catalog(
        &root,
        &PackOverlay::NONE,
        &horizon_world::item_defaults::read(&root).unwrap(),
    )
    .unwrap();
    let parse = |text| horizon_core::nbt::parse_snbt(text).unwrap().0;
    for (id, prototype, has_default) in [
        ("minecraft:iron_helmet", 1, true),
        ("minecraft:stone", 64, true),
        ("minecraft:ender_pearl", 16, true),
        ("audit:changed", 7, true),
        ("audit:missing", 64, false),
        ("audit:unknown", 7, false),
    ] {
        assert!(encode_components_with_items(&ItemStack::new(id, 1), &items).is_none());
        for (key, value) in [
            ("minecraft:max_stack_size", Tag::Int(prototype)),
            ("minecraft:max_stack_size", Tag::Int(3)),
            ("!minecraft:max_stack_size", parse("{}")),
        ] {
            let input = Tag::compound([
                (key, value.clone()),
                ("minecraft:custom_data", parse("{keep:88}")),
            ]);
            let mut stack = ItemStack::new(id, 1);
            if decoded {
                (stack.damage, stack.extra) = decode_components(Some(&input));
            } else {
                assert!(stack.extra.is_none());
                stack.data_mut().set_other(key, Some(value.clone()));
                stack
                    .data_mut()
                    .set_other("minecraft:custom_data", Some(parse("{keep:88}")));
            }
            let before = stack.clone();
            assert_eq!(
                components_tag(stack.damage, stack.data()),
                Some(input.clone())
            );
            assert_eq!(
                encode_components(&stack),
                Some(input.clone()),
                "context-free API stays unchanged"
            );
            // A value equal to the prototype's drops, as does removing a
            // component the prototype lacks (`applyPatch`, here only
            // `audit:missing`, whose entry is empty); a value the
            // prototype does not give stays, as does anything of an item
            // with no prototype entry at all.
            let default =
                (key == "minecraft:max_stack_size" && value == Tag::Int(prototype) && has_default)
                    || (key.starts_with('!') && id == "audit:missing");
            let expected = if default {
                Some(parse(r#"{"minecraft:custom_data":{keep:88}}"#))
            } else {
                Some(input.clone())
            };
            assert_eq!(
                encode_components_with_items(&stack, &items),
                expected,
                "{id}, decoded={decoded}"
            );
            assert_eq!(
                crate::item_nbt::item_to_nbt_with_items(&stack, &items).get("components"),
                expected.as_ref()
            );
            assert_eq!(stack, before, "no live stack mutation");
            assert_eq!(components_tag(stack.damage, stack.data()), Some(input));
        }
        // Removing a sole default must also omit the empty components compound.
        let mut only = ItemStack::new(id, 1);
        only.data_mut()
            .set_other("minecraft:max_stack_size", Some(Tag::Int(prototype)));
        assert_eq!(
            encode_components_with_items(&only, &items).is_none(),
            has_default
        );
    }
    // Reload the same known item's prototype through the real catalog loader.
    std::fs::write(
        root.join("items.json"),
        r#"{"minecraft:stone":{"minecraft:max_stack_size":7}}"#,
    )
    .unwrap();
    let changed = Items::catalog(
        &root,
        &PackOverlay::NONE,
        &horizon_world::item_defaults::read(&root).unwrap(),
    )
    .unwrap();
    assert_eq!(items.get("minecraft:stone").unwrap().max_stack, 64);
    assert_eq!(changed.get("minecraft:stone").unwrap().max_stack, 7);
    for size in [7, 64] {
        let mut stack = ItemStack::new("minecraft:stone", 1);
        stack
            .data_mut()
            .set_other("minecraft:max_stack_size", Some(Tag::Int(size)));
        assert_eq!(
            encode_components_with_items(&stack, &items).is_none(),
            size == 64
        );
        assert_eq!(
            encode_components_with_items(&stack, &changed).is_none(),
            size == 7
        );
    }
    std::fs::remove_dir_all(root).unwrap();
}

#[test]
fn decoded_max_stack_saved_patch_uses_loaded_prototype() {
    check_max_stack_saved_prototype(true);
}
#[test]
fn modeled_max_stack_saved_patch_uses_loaded_prototype() {
    check_max_stack_saved_prototype(false);
}

/// A saved patch is the decoded values re-encoded by their codecs: a
/// float field spelled as a double saves as a float, an amplifier as a
/// byte, codec defaults (`dispensable`, a potion effect's ambient,
/// `seed`, empty pages) save nothing, a one-item holder set saves as
/// the bare reference and a remainder count of one saves nothing.
/// Identifier fields of `use_cooldown` and `container_loot` save namespaced.
#[test]
fn cooldown_group_and_loot_table_save_namespaced() {
    let parse = |text: &str| horizon_core::nbt::parse_snbt(text).unwrap().0;
    let got = canonical_component_value(
        "minecraft:use_cooldown",
        &parse(r#"{seconds:2.0f,cooldown_group:"group"}"#),
    );
    assert_eq!(
        got,
        parse(r#"{seconds:2.0f,cooldown_group:"minecraft:group"}"#)
    );
    let got = canonical_component_value(
        "minecraft:container_loot",
        &parse(r#"{loot_table:"chests/simple_dungeon"}"#),
    );
    assert_eq!(
        got,
        parse(r#"{loot_table:"minecraft:chests/simple_dungeon"}"#)
    );
}

#[test]
fn saved_components_take_their_codecs_tag_types() {
    let parse = |text: &str| horizon_core::nbt::parse_snbt(text).unwrap().0;
    let saved = |patch: &str| {
        let tag = Tag::compound([
            ("id", Tag::String("minecraft:stone".into())),
            ("count", Tag::Int(1)),
            ("components", parse(patch)),
        ]);
        crate::item_nbt::item_from_nbt(&tag).unwrap()
    };
    let components = |stack: &ItemStack| {
        crate::item_nbt::item_to_nbt(stack)
            .get("components")
            .cloned()
    };
    assert_eq!(
        components(&saved(
            r#"{"minecraft:minimum_attack_charge":1.0d,"minecraft:potion_duration_scale":0.25d,"minecraft:use_cooldown":{seconds:0.5d}}"#
        )),
        Some(parse(
            r#"{"minecraft:minimum_attack_charge":1.0f,"minecraft:potion_duration_scale":0.25f,"minecraft:use_cooldown":{seconds:0.5f}}"#
        ))
    );
    assert_eq!(
        components(&saved(
            r#"{"minecraft:kinetic_weapon":{damage_multiplier:1.2d,delay_ticks:8,forward_movement:0.38d,dismount_conditions:{max_duration_ticks:50,min_speed:9.0d}}}"#
        )),
        Some(parse(
            r#"{"minecraft:kinetic_weapon":{damage_multiplier:1.2f,delay_ticks:8,forward_movement:0.38f,dismount_conditions:{max_duration_ticks:50,min_speed:9.0f}}}"#
        ))
    );
    assert_eq!(
        components(&saved(
            r#"{"minecraft:repairable":{items:["minecraft:stick"]},"minecraft:use_remainder":{id:"minecraft:bowl",count:1}}"#
        )),
        Some(parse(
            r#"{"minecraft:repairable":{items:"minecraft:stick"},"minecraft:use_remainder":{id:"minecraft:bowl"}}"#
        ))
    );
    // A nested template count above the default of one is kept.
    assert_eq!(
        components(&saved(
            r#"{"minecraft:use_remainder":{id:"minecraft:bowl",count:3}}"#
        )),
        Some(parse(
            r#"{"minecraft:use_remainder":{id:"minecraft:bowl",count:3}}"#
        ))
    );
    assert_eq!(
        components(&saved(
            r#"{"minecraft:weapon":{item_damage_per_attack:2,disable_blocking_for_seconds:5.0d},"minecraft:food":{nutrition:2,saturation:0.5d,can_always_eat:false},"minecraft:equippable":{slot:"head",dispensable:true}}"#
        )),
        Some(parse(
            r#"{"minecraft:weapon":{item_damage_per_attack:2,disable_blocking_for_seconds:5.0f},"minecraft:food":{nutrition:2,saturation:0.5f},"minecraft:equippable":{slot:"head"}}"#
        ))
    );
    assert_eq!(
        components(&saved(
            r#"{"minecraft:potion_contents":{custom_effects:[{id:"minecraft:speed",amplifier:1,duration:200,ambient:false,show_particles:true}]},"minecraft:container_loot":{loot_table:"minecraft:chests/simple_dungeon",seed:0},"minecraft:tooltip_display":{hide_tooltip:false,hidden_components:[]},"minecraft:writable_book_content":{pages:[]}}"#
        )),
        Some(parse(
            r#"{"minecraft:potion_contents":{custom_effects:[{id:"minecraft:speed",amplifier:1b,duration:200,show_icon:1b}]},"minecraft:container_loot":{loot_table:"minecraft:chests/simple_dungeon"},"minecraft:tooltip_display":{},"minecraft:writable_book_content":{}}"#
        ))
    );
    // An amplifier above 127 is the unsigned byte (200 saves as -56b).
    assert_eq!(
        components(&saved(
            r#"{"minecraft:potion_contents":{custom_effects:[{id:"minecraft:speed",amplifier:200,duration:40}]}}"#
        )),
        Some(parse(
            r#"{"minecraft:potion_contents":{custom_effects:[{id:"minecraft:speed",amplifier:-56b,duration:40,show_icon:1b}]}}"#
        ))
    );
}

/// Empty lists that are a codec's default save nothing (`death_effects`,
/// `custom_effects`, `custom_model_data`'s), a template's empty
/// components save nothing, and bare holder references (a mob effect
/// id, a potion id, a sound, a `#tag`) save namespaced.
#[test]
fn saved_components_omit_empty_default_lists_and_namespace_bare_ids() {
    let parse = |text: &str| horizon_core::nbt::parse_snbt(text).unwrap().0;
    let components = |patch: &str| {
        let tag = Tag::compound([
            ("id", Tag::String("minecraft:stone".into())),
            ("count", Tag::Int(1)),
            ("components", parse(patch)),
        ]);
        let stack = crate::item_nbt::item_from_nbt(&tag).unwrap();
        crate::item_nbt::item_to_nbt(&stack)
            .get("components")
            .cloned()
    };
    assert_eq!(
        components(r#"{"minecraft:death_protection":{death_effects:[]}}"#),
        Some(parse(r#"{"minecraft:death_protection":{}}"#))
    );
    assert_eq!(
        components(
            r#"{"minecraft:potion_contents":{potion:"swiftness",custom_effects:[{id:"speed",duration:5}]}}"#
        ),
        Some(parse(
            r#"{"minecraft:potion_contents":{potion:"minecraft:swiftness",custom_effects:[{id:"minecraft:speed",duration:5,show_icon:1b}]}}"#
        ))
    );
    assert_eq!(
        components(r#"{"minecraft:potion_contents":{custom_effects:[]}}"#),
        Some(parse(r#"{"minecraft:potion_contents":{}}"#))
    );
    assert_eq!(
        components(r#"{"minecraft:use_remainder":{id:"bowl",components:{}}}"#),
        Some(parse(
            r#"{"minecraft:use_remainder":{id:"minecraft:bowl"}}"#
        ))
    );
    assert_eq!(
        components(r#"{"minecraft:kinetic_weapon":{sound:"entity.generic.eat"}}"#),
        Some(parse(
            r#"{"minecraft:kinetic_weapon":{sound:"minecraft:entity.generic.eat"}}"#
        ))
    );
    assert_eq!(
        components(r##"{"minecraft:repairable":{items:"#planks"}}"##),
        Some(parse(
            r##"{"minecraft:repairable":{items:"#minecraft:planks"}}"##
        ))
    );
    assert_eq!(
        components(r#"{"minecraft:custom_model_data":{floats:[],flags:[],strings:[],colors:[]}}"#),
        Some(parse(r#"{"minecraft:custom_model_data":{}}"#))
    );
    assert_eq!(
        components(r#"{"minecraft:custom_model_data":{floats:[],strings:["a"]}}"#),
        Some(parse(r#"{"minecraft:custom_model_data":{strings:["a"]}}"#))
    );
}

/// A saved applied effect's amplifier is an unsigned byte; reloading
/// it (consumable or death protection) keeps its magnitude, and a
/// mod's own consume-effect payload saves unchanged.
#[test]
fn saved_consume_effect_amplifiers_and_native_payloads_survive() {
    let parse = |text: &str| horizon_core::nbt::parse_snbt(text).unwrap().0;
    let stack = |patch: &str| {
        let tag = Tag::compound([
            ("id", Tag::String("minecraft:stone".into())),
            ("count", Tag::Int(1)),
            ("components", parse(patch)),
        ]);
        crate::item_nbt::item_from_nbt(&tag).unwrap()
    };
    let applied = stack(
        r#"{"minecraft:consumable":{on_consume_effects:[{type:"minecraft:apply_effects",effects:[{id:"minecraft:speed",amplifier:2,duration:40}]}]},"minecraft:death_protection":{death_effects:[{type:"minecraft:apply_effects",effects:[{id:"minecraft:speed",amplifier:3,duration:40}]}]}}"#,
    );
    let saved = crate::item_nbt::item_to_nbt(&applied);
    assert_eq!(
        saved.get("components"),
        Some(&parse(
            r#"{"minecraft:consumable":{on_consume_effects:[{type:"minecraft:apply_effects",effects:[{id:"minecraft:speed",amplifier:2b,duration:40,show_icon:1b}]}]},"minecraft:death_protection":{death_effects:[{type:"minecraft:apply_effects",effects:[{id:"minecraft:speed",amplifier:3b,duration:40,show_icon:1b}]}]}}"#
        ))
    );
    let reloaded = crate::item_nbt::item_from_nbt(&saved).unwrap();
    let amplifier = |effect: &crate::items::ConsumeEffect| match effect {
        crate::items::ConsumeEffect::ApplyEffects { effects, .. } => effects[0].amplifier,
        _ => panic!("apply_effects"),
    };
    assert_eq!(amplifier(&reloaded.consumable(None).unwrap().effects[0]), 2);
    assert_eq!(amplifier(&reloaded.death_protection(None).unwrap()[0]), 3);
    let native = stack(
        r#"{"minecraft:consumable":{on_consume_effects:[{type:"example:custom",probability:1.0d,effects:["minecraft:speed"]}]}}"#,
    );
    assert_eq!(
        crate::item_nbt::item_to_nbt(&native).get("components"),
        Some(&parse(
            r#"{"minecraft:consumable":{on_consume_effects:[{type:"example:custom",probability:1.0d,effects:["minecraft:speed"]}]}}"#
        ))
    );
}

/// A live `components_tag` read of a nested template already carries the
/// codec's float (decode canonicalizes numeric tags).
#[test]
fn live_nested_templates_keep_live_spellings() {
    let parse = |text: &str| horizon_core::nbt::parse_snbt(text).unwrap().0;
    let tag = Tag::compound([
        ("id", Tag::String("minecraft:bundle".into())),
        ("count", Tag::Int(1)),
        (
            "components",
            parse(
                r#"{"minecraft:bundle_contents":[{id:"minecraft:stone",components:{"minecraft:use_cooldown":{seconds:0.5d}}}]}}"#,
            ),
        ),
    ]);
    let stack = crate::item_nbt::item_from_nbt(&tag).unwrap();
    assert_eq!(
        components_tag(stack.damage, stack.data()),
        Some(parse(
            r#"{"minecraft:bundle_contents":[{id:"minecraft:stone",components:{"minecraft:use_cooldown":{seconds:0.5f}}}]}}"#
        ))
    );
    assert_eq!(
        crate::item_nbt::item_to_nbt(&stack).get("components"),
        Some(&parse(
            r#"{"minecraft:bundle_contents":[{id:"minecraft:stone",components:{"minecraft:use_cooldown":{seconds:0.5f}}}]}}"#
        ))
    );
}

/// A byte `custom_color` and a float `show_particles` with no
/// `show_icon` save and reload to a stack that still matches.
#[test]
fn potion_colour_and_float_icon_match_after_save() {
    let parse = |text: &str| horizon_core::nbt::parse_snbt(text).unwrap().0;
    let tag = Tag::compound([
        ("id", Tag::String("minecraft:potion".into())),
        ("count", Tag::Int(1)),
        (
            "components",
            parse(
                r#"{"minecraft:potion_contents":{custom_color:1b,custom_effects:[{id:"minecraft:speed",show_particles:0.0f}]}}"#,
            ),
        ),
    ]);
    let stack = crate::item_nbt::item_from_nbt(&tag).unwrap();
    let saved = crate::item_nbt::item_to_nbt(&stack);
    let reloaded = crate::item_nbt::item_from_nbt(&saved).unwrap();
    assert!(stack.matches_saved(&reloaded));
}

/// Bare ids and sounds in a consumable's or death protection's typed
/// effects (`speed`, `entity.generic.eat`, a removed effect) save
/// namespaced; the planned stack still matches the reloaded one.
#[test]
fn consumable_and_death_bare_ids_match_after_save() {
    let parse = |text: &str| horizon_core::nbt::parse_snbt(text).unwrap().0;
    let tag = Tag::compound([
        ("id", Tag::String("minecraft:stone".into())),
        ("count", Tag::Int(1)),
        (
            "components",
            parse(
                r#"{"minecraft:consumable":{sound:"entity.generic.eat",on_consume_effects:[{type:"minecraft:apply_effects",effects:[{id:"speed",duration:5}]},{type:"minecraft:play_sound",sound:"entity.generic.eat"},{type:"minecraft:remove_effects",effects:"haste"}]},"minecraft:death_protection":{death_effects:[{type:"minecraft:apply_effects",effects:[{id:"speed",amplifier:1,duration:5}]}]}}"#,
            ),
        ),
    ]);
    let stack = crate::item_nbt::item_from_nbt(&tag).unwrap();
    let saved = crate::item_nbt::item_to_nbt(&stack);
    assert_eq!(
        saved
            .get("components")
            .and_then(|components| components.get("minecraft:consumable"))
            .and_then(|consumable| consumable.get("sound")),
        Some(&Tag::String("minecraft:entity.generic.eat".into()))
    );
    let reloaded = crate::item_nbt::item_from_nbt(&saved).unwrap();
    assert!(stack.matches_saved(&reloaded));
}

/// An explicit `potion_duration_scale` equal to a pack prototype
/// (but not the vanilla lingering default) stays in the saved patch,
/// so a reloaded dropped stack keeps its scale.
#[test]
fn lingering_potion_scale_matching_a_pack_prototype_survives_save() {
    let parse = |text: &str| horizon_core::nbt::parse_snbt(text).unwrap().0;
    let Tag::Compound(prototype) = parse(r#"{"minecraft:potion_duration_scale":0.5f}"#) else {
        panic!("prototype compound");
    };
    let mut items = Items::for_tests(Default::default());
    items.component_defaults = Arc::new(std::collections::HashMap::from([(
        "minecraft:lingering_potion".to_owned(),
        prototype,
    )]));
    let mut stack = ItemStack::new("minecraft:lingering_potion", 1);
    stack.data_mut().set_other(
        "minecraft:potion_duration_scale",
        Some(Tag::Float(0.5f32.to_bits())),
    );
    assert_eq!(
        encode_components_with_items(&stack, &items),
        Some(parse(r#"{"minecraft:potion_duration_scale":0.5f}"#))
    );
    let saved = crate::item_nbt::item_to_nbt_with_items(&stack, &items);
    let reloaded = crate::item_nbt::item_from_nbt(&saved).unwrap();
    assert_eq!(reloaded.potion_duration_scale(), 0.5);
}

/// A patch value equal to the item's prototype as the codec reads it
/// (doubles for the prototype's floats, spelled-out defaults) is no
/// part of the saved patch against that prototype, and cleaning a
/// stack the same way leaves nothing to save; a differing value stays.
#[test]
fn prototype_equal_values_leave_the_saved_patch_as_codecs_read() {
    let prototype = horizon_core::json_nbt::json_to_compound(
        serde_json::json!({
            "minecraft:enchantable": {"value": 1},
            "minecraft:equippable": {"slot": "head"},
            "minecraft:attack_range": {"min_reach": 2.0, "max_reach": 4.5},
            "minecraft:attribute_modifiers": [
                {"type": "minecraft:attack_damage", "amount": 5.0, "id": "minecraft:base_attack_damage", "operation": "add_value", "slot": "mainhand"}
            ]
        })
        .as_object()
        .unwrap(),
    )
    .unwrap();
    let mut items = Items::for_tests(Default::default());
    items.component_defaults = Arc::new(std::collections::HashMap::from([(
        "minecraft:diamond_sword".to_owned(),
        prototype.clone(),
    )]));
    let parse = |text: &str| horizon_core::nbt::parse_snbt(text).unwrap().0;
    let sword = |patch: &str| {
        crate::item_nbt::item_from_nbt(&Tag::compound([
            ("id", Tag::String("minecraft:diamond_sword".into())),
            ("count", Tag::Int(1)),
            ("components", parse(patch)),
        ]))
        .unwrap()
    };
    let equal = sword(
        r#"{"minecraft:enchantable":{value:1},"minecraft:equippable":{slot:"head",dispensable:true,swappable:true,damage_on_hurt:true},"minecraft:attack_range":{min_reach:2.0d,max_reach:4.5d},"minecraft:attribute_modifiers":[{type:"attack_damage",amount:5.0d,id:"base_attack_damage",operation:"add_value",slot:"mainhand"}]}"#,
    );
    assert_eq!(
        encode_components_with_items(&equal, &items),
        None,
        "every value is the prototype's as read"
    );
    let mut cleaned = equal.clone();
    assert!(clean_stack(&mut cleaned, &items.component_defaults));
    assert_eq!(encode_components(&cleaned), None);
    let changed = sword(
        r#"{"minecraft:equippable":{slot:"chest",dispensable:true},"minecraft:enchantable":{value:14}}"#,
    );
    assert_eq!(
        encode_components_with_items(&changed, &items),
        Some(parse(
            r#"{"minecraft:enchantable":{value:14},"minecraft:equippable":{slot:"chest"}}"#
        ))
    );
}
#[test]
fn decoded_hive_saved_patch_uses_whole_prototype() {
    check_hive_saved_patch(true);
}

#[test]
fn fresh_hive_saved_patch_uses_whole_prototype() {
    check_hive_saved_patch(false);
}

#[test]
fn an_absent_enchantments_component_is_not_enchantable() {
    let mut stack = ItemStack::new("minecraft:diamond_sword", 1);
    stack.data_mut().set_other(
        "!minecraft:enchantments",
        Some(horizon_core::nbt::Tag::compound(Vec::<(
            &str,
            horizon_core::nbt::Tag,
        )>::new())),
    );
    stack.enchant("minecraft:sharpness", 1);
    assert!(stack.enchantments().is_empty());
    let mut book = ItemStack::new("minecraft:enchanted_book", 1);
    book.data_mut().set_other(
        "!minecraft:stored_enchantments",
        Some(horizon_core::nbt::Tag::compound(Vec::<(
            &str,
            horizon_core::nbt::Tag,
        )>::new())),
    );
    book.enchant("minecraft:sharpness", 1);
    assert!(book.stored_enchantments().is_empty());
}
