use super::*;
use crate::adapter::{ServerVersion, ids::Way};

use crate::text::literal;

include!("tests/versioned.rs");

fn round<T: PartialEq + std::fmt::Debug, C: Codec<T>>(v: T) {
    let mut w = Writer::new();
    C::write(&v, &mut w);
    let mut r = Reader::new(&w.data);
    assert_eq!(C::read(&mut r).unwrap(), v);
    assert_eq!(r.remaining(), 0);
}

/// A stack holding bundles `depth` deep, each the only stack in the one around it.
fn nested_bundles(depth: usize) -> Vec<u8> {
    // count (or item) 1, item (or count) 1, one added component, none removed: bundle_contents, one stack.
    let level = [1, 1, 1, 0, component::BUNDLE_CONTENTS as u8, 1];
    let mut bytes = level.repeat(depth);
    bytes.extend([1, 1, 0, 0]);
    bytes
}

/// The stack network threads get: 2 MiB. The debug builds of Windows and of ARM64 targets have
/// frames larger than that budget allows for `MAX_NESTING` levels (their release builds fit, as
/// x86-64 Linux's builds do), so there it gets 4 MiB.
const NETWORK_STACK: usize = if cfg!(all(any(windows, target_arch = "aarch64"), debug_assertions)) {
    4
} else {
    2
} << 20;

/// Runs `f` on a thread with the network threads' stack.
fn on_network_stack<T: Send + 'static>(f: impl FnOnce() -> T + Send + 'static) -> T {
    std::thread::Builder::new()
        .stack_size(NETWORK_STACK)
        .spawn(f)
        .unwrap()
        .join()
        .unwrap()
}

/// Decodes `bytes` as a slot on a thread with the network threads' stack.
fn read_on_network_stack(bytes: Vec<u8>) -> Result<Option<Stack>> {
    on_network_stack(move || Slot::read(&mut Reader::new(&bytes)))
}

#[test]
fn items_nested_without_end_are_refused_instead_of_overflowing_the_stack() {
    // About 1.2 MB, under the 2 MiB frame cap: without a limit this aborts the process.
    assert!(read_on_network_stack(nested_bundles(200_000)).is_err());
    // A potion whose effect hides an effect that hides another, 200,000 times over.
    let mut potion = vec![1, 1, 1, 0, component::POTION_CONTENTS as u8, 0, 0, 1, 5];
    potion.extend([0, 1, 0, 0, 0, 1].repeat(200_000));
    potion.extend([0, 1, 0, 0, 0, 0, 0]);
    assert!(read_on_network_stack(potion).is_err());
    // A can_break predicate whose exact component matcher holds another can_break, 200,000 deep.
    let mut predicate = vec![1, 1, 1, 0, component::CAN_BREAK as u8];
    predicate.extend([1, 0, 0, 0, 1, component::CAN_BREAK as u8].repeat(200_000));
    predicate.extend([0]);
    assert!(read_on_network_stack(predicate).is_err());
}

/// Twenty shulker boxes each holding the next reach a 1.21.8 client in one pass; converting each level's
/// container once per check (three times) took about 3^20 conversions, a stall for a tiny item.
#[test]
fn nested_containers_reach_a_1_21_8_client_without_repeated_conversion() {
    let mut stack = Stack::new(1, 1);
    for _ in 0..20 {
        let mut slots = Writer::new();
        slots.varint(1);
        slots.bool(true);
        Template::write(&stack, &mut slots);
        stack = Stack::new(1, 1);
        stack
            .added
            .push((component::CONTAINER, Component::Raw(slots.data)));
    }
    let (written, depth) = on_network_stack(move || {
        let ids = crate::adapter::ServerVersion::V1_21_8.ids().unwrap();
        let written = {
            let _down = ids::renumbering(ids, ids::Way::Down);
            let mut w = Writer::new();
            Slot::write(&Some(stack), &mut w);
            w.data
        };
        let _up = ids::renumbering(ids, ids::Way::Up);
        let mut r = Reader::new(&written);
        let mut stack = Slot::read(&mut r).unwrap().unwrap();
        assert_eq!(r.remaining(), 0);
        let mut depth = 0;
        while let Some(Component::Raw(slots)) = stack.component(component::CONTAINER) {
            let mut r = Reader::new(slots);
            assert_eq!(r.count(256).unwrap(), 1);
            assert!(r.bool().unwrap());
            let inner = {
                let _pinned = ids::unrenumbered();
                Template::read(&mut r).unwrap()
            };
            stack = inner;
            depth += 1;
        }
        (written.len(), depth)
    });
    assert!(written > 0);
    assert_eq!(depth, 20);
}

#[test]
fn deeply_nested_bundles_still_decode() {
    let bytes = nested_bundles(MAX_NESTING as usize);
    let mut stack = read_on_network_stack(bytes.clone()).unwrap().unwrap();
    let mut depth = 0;
    while let Some(Component::Stacks(inner)) = stack.component(component::BUNDLE_CONTENTS) {
        stack = inner[0].clone();
        depth += 1;
    }
    assert_eq!(depth, MAX_NESTING);
    // A refused stack leaves nothing counted behind on its thread.
    on_network_stack(move || {
        assert!(Slot::read(&mut Reader::new(&nested_bundles(MAX_NESTING as usize + 1))).is_err());
        assert!(Slot::read(&mut Reader::new(&bytes)).unwrap().is_some());
    });
}

#[test]
fn a_wire_patch_tells_what_it_adds() {
    // Two added components (damage 3, then can_break's bytes as read)
    // and one removed.
    let mut w = Writer::new();
    w.varint(2);
    w.varint(1);
    w.varint(component::DAMAGE);
    w.byte_array(&[3]);
    w.varint(component::CAN_BREAK);
    w.byte_array(&[1, 0, 0, 0, 0, 0]);
    w.varint(component::ENCHANTMENTS);
    assert!(WirePatch::adds(&w.data, component::DAMAGE));
    assert!(WirePatch::adds(&w.data, component::CAN_BREAK));
    assert!(!WirePatch::adds(&w.data, component::ENCHANTMENTS));
    assert!(!WirePatch::adds(&[], component::CAN_BREAK));
}

#[test]
fn a_wire_patch_mentions_what_decoding_it_would_change() {
    let mut w = Writer::new();
    w.varint(1);
    w.varint(1);
    w.varint(component::DAMAGE);
    w.byte_array(&[3]);
    w.varint(component::EQUIPPABLE);
    let (added, removed) = WirePatch::decode(&w.data).unwrap();
    assert_eq!(
        (added[0].0, removed[0]),
        (component::DAMAGE, component::EQUIPPABLE)
    );
    assert!(WirePatch::mentions(&w.data, &[component::DAMAGE]));
    assert!(WirePatch::mentions(
        &w.data,
        &[component::GLIDER, component::EQUIPPABLE]
    ));
    assert!(!WirePatch::mentions(&w.data, &[component::GLIDER]));
    // A patch that can't be read is left to `decode`.
    assert!(WirePatch::mentions(&[], &[component::GLIDER]));
}

#[test]
fn potion_contents_round_trip() {
    let mut arrow = Stack::new(7, 3);
    arrow.added.push((
        component::POTION_CONTENTS,
        Component::Potion {
            potion: Some(31),
            color: None,
            rest: Vec::new(),
        },
    ));
    round::<Option<Stack>, Slot>(Some(arrow));
    // A custom colour, one custom effect (speed II for 600 ticks, shown,
    // no hidden effect) and a custom name survive as they came.
    let mut w = Writer::new();
    w.bool(false);
    w.bool(true);
    w.i32(0x00FF_8800);
    w.varint(1);
    for v in [1, 1, 600] {
        w.varint(v);
    }
    for b in [false, true, true, false] {
        w.bool(b);
    }
    w.bool(true);
    w.string("Tea");
    let mut r = Reader::new(&w.data);
    let read = Component::read(component::POTION_CONTENTS, &mut r).unwrap();
    assert_eq!(r.remaining(), 0);
    let Component::Potion {
        potion,
        color,
        rest,
    } = &read
    else {
        panic!("{read:?}");
    };
    assert_eq!((*potion, *color), (None, Some(0x00FF_8800)));
    assert!(!rest.is_empty());
    let mut again = Writer::new();
    read.write(component::POTION_CONTENTS, &mut again);
    assert_eq!(again.data, w.data);
}

#[test]
fn tooltip_style_reads_as_an_identifier() {
    let mut w = Writer::new();
    w.string("sunfall:rare");
    let mut r = Reader::new(&w.data);
    let read = Component::read(component::TOOLTIP_STYLE, &mut r).unwrap();
    assert_eq!(read, Component::Ident("sunfall:rare".into()));
    assert_eq!(r.remaining(), 0);
    let mut again = Writer::new();
    read.write(component::TOOLTIP_STYLE, &mut again);
    assert_eq!(again.data, w.data);
}

#[test]
fn stacks_round_trip() {
    round::<Option<Stack>, Slot>(None);
    round::<Option<Stack>, Slot>(Some(Stack::new(42, 64)));
    let mut sword = Stack::new(900, 1);
    sword.added.push((component::DAMAGE, Component::Int(17)));
    sword.added.push((
        component::CUSTOM_NAME,
        Component::Text(literal("Excalibur")),
    ));
    sword.added.push((
        component::ENCHANTMENTS,
        Component::Enchantments(vec![(5, 3), (12, 1)]),
    ));
    sword
        .added
        .push((component::DYED_COLOR, Component::Int(-6265536)));
    sword.added.push((
        component::LORE,
        Component::Lore(vec![literal("a"), literal("b")]),
    ));
    sword.removed.push(component::REPAIR_COST);
    let mut book = Stack::new(1100, 1);
    book.added.push((
        component::WRITTEN_BOOK_CONTENT,
        Component::WrittenBook(WrittenBook {
            title: "Notes".into(),
            author: "Guest".into(),
            generation: 1,
            pages: vec![literal("one"), literal("two")],
            pages_filtered: vec![None, Some(literal("2"))],
            title_filtered: Some("N".into()),
            resolved: true,
        }),
    ));
    book.added
        .push((component::MAP_POST_PROCESSING, Component::Int(1)));
    round::<Option<Stack>, Slot>(Some(book));
    // OminousBottleAmplifier.STREAM_CODEC: a VarInt.
    let mut bottle = Stack::new(1200, 1);
    bottle
        .added
        .push((component::OMINOUS_BOTTLE_AMPLIFIER, Component::Int(3)));
    let mut w = Writer::new();
    Slot::write(&Some(bottle.clone()), &mut w);
    assert_eq!(
        w.data,
        [
            1,
            0xb0,
            0x09,
            1,
            0,
            component::OMINOUS_BOTTLE_AMPLIFIER as u8,
            3
        ]
    );
    round::<Option<Stack>, Slot>(Some(bottle));
    let mut quill = Stack::new(1099, 1);
    quill.added.push((
        component::WRITABLE_BOOK_CONTENT,
        Component::WritableBook {
            pages: vec!["a".into(), String::new()],
            filtered: vec![None, Some("b".into())],
        },
    ));
    round::<Option<Stack>, Slot>(Some(quill));
    assert_eq!(sword.damage(), 17);
    round::<Option<Stack>, Slot>(Some(sword.clone()));
    round::<Option<Hashed>, HashedSlot>(Some(Hashed::of(&sword)));
    round::<Option<Hashed>, HashedSlot>(None);
}

#[test]
fn fireworks_components_round_trip() {
    let mut rocket = Stack::new(42, 1);
    rocket.added.push((
        component::FIREWORKS,
        Component::Fireworks {
            flight: 3,
            explosions: vec![
                FireworkExplosion {
                    shape: 4,
                    colors: vec![0xff0000, 0x00ff00],
                    fade: vec![0x0000ff],
                    trail: true,
                    twinkle: false,
                },
                FireworkExplosion {
                    shape: 0,
                    colors: vec![],
                    fade: vec![],
                    trail: false,
                    twinkle: true,
                },
            ],
        },
    ));
    rocket.added.push((
        component::FIREWORK_EXPLOSION,
        Component::FireworkExplosion(FireworkExplosion {
            shape: 2,
            colors: vec![7],
            fade: vec![],
            trail: false,
            twinkle: false,
        }),
    ));
    round::<Option<Stack>, Slot>(Some(rocket));
}

#[test]
fn charged_projectiles_are_item_stack_templates() {
    // A crossbow (id 7) loaded with one arrow (id 9): ChargedProjectiles
    // is a list of ItemStackTemplate, the item before the count.
    let bytes = [
        1,
        7,
        1,
        0,
        component::CHARGED_PROJECTILES as u8,
        1,
        9,
        1,
        0,
        0,
    ];
    let stack = Slot::read(&mut Reader::new(&bytes)).unwrap().unwrap();
    assert_eq!(
        stack.component(component::CHARGED_PROJECTILES),
        Some(&Component::Stacks(vec![Stack::new(9, 1)]))
    );
    let mut w = Writer::new();
    Slot::write(&Some(stack), &mut w);
    assert_eq!(w.data, bytes);
}

#[test]
fn bundle_contents_are_item_stack_templates() {
    // A bundle (id 7) holding 32 of item 9: BundleContents is a list of
    // ItemStackTemplate, as ChargedProjectiles is.
    let bytes = [1, 7, 1, 0, component::BUNDLE_CONTENTS as u8, 1, 9, 32, 0, 0];
    let stack = Slot::read(&mut Reader::new(&bytes)).unwrap().unwrap();
    assert_eq!(
        stack.component(component::BUNDLE_CONTENTS),
        Some(&Component::Stacks(vec![Stack::new(9, 32)]))
    );
    let mut w = Writer::new();
    Slot::write(&Some(stack), &mut w);
    assert_eq!(w.data, bytes);
}

#[test]
fn filtered_book_pages_are_read_and_kept() {
    // A writable book with one page "hi" and its filtered "**".
    let bytes = [
        1,
        7,
        1,
        0,
        component::WRITABLE_BOOK_CONTENT as u8,
        1,
        2,
        b'h',
        b'i',
        1,
        2,
        b'*',
        b'*',
    ];
    let stack = Slot::read(&mut Reader::new(&bytes)).unwrap().unwrap();
    assert_eq!(
        stack.component(component::WRITABLE_BOOK_CONTENT),
        Some(&Component::WritableBook {
            pages: vec!["hi".into()],
            filtered: vec![Some("**".into())],
        })
    );
}

#[test]
fn empty_stack_is_a_zero_count() {
    let mut w = Writer::new();
    Slot::write(&None, &mut w);
    assert_eq!(w.data, [0]);
    let mut w = Writer::new();
    Slot::write(&Some(Stack::new(1, 2)), &mut w);
    assert_eq!(w.data, [2, 1, 0, 0]);
}

#[test]
fn unknown_components_are_errors() {
    // 123 is past DataComponents' last id (cushion/color, 122).
    let bytes = [1, 5, 1, 0, 123];
    assert!(Slot::read(&mut Reader::new(&bytes)).is_err());
}

#[test]
fn attack_range_and_profiles_round_trip() {
    let mut sword = Stack::new(900, 1);
    sword.added.push((
        component::ATTACK_RANGE,
        Component::AttackRange([0.0, 3.0, 0.0, 4.0, 0.1, 1.0]),
    ));
    sword.added.push((
        component::PROFILE,
        Component::Profile(Profile {
            name: Some("Player53470".into()),
            id: Some(0x7a5d_6a1a_30d7_4187_88c5_efe9_1201_8922),
            properties: vec![("textures".into(), "dGV4dHVyZXM=".into(), None)],
            skin: SkinPatch {
                body: Some("minecraft:entity/player/wide/steve".into()),
                cape: None,
                elytra: None,
                slim: Some(true),
            },
        }),
    ));
    round::<Option<Stack>, Slot>(Some(sword));
}

#[test]
fn a_partial_profile_decodes_from_the_wire() {
    // count 1, item 1, one added component of kind 73 (profile): a partial
    // profile with an empty name, a UUID, one unsigned texture property
    // and an empty skin patch.
    let uuid = [
        0x7a, 0x5d, 0x6a, 0x1a, 0x30, 0xd7, 0x41, 0x87, 0x88, 0xc5, 0xef, 0xe9, 0x12, 0x01, 0x89,
        0x22,
    ];
    let mut bytes = vec![1, 1, 1, 0, component::PROFILE as u8, 0, 1, 0, 1];
    bytes.extend_from_slice(&uuid);
    bytes.extend_from_slice(&[1, 8]);
    bytes.extend_from_slice(b"textures");
    bytes.extend_from_slice(&[1, b'x', 0, 0, 0, 0, 0]);
    let mut r = Reader::new(&bytes);
    let stack = Slot::read(&mut r).unwrap().unwrap();
    assert_eq!(r.remaining(), 0);
    let Some(Component::Profile(profile)) = stack.component(component::PROFILE) else {
        panic!("the profile component did not decode");
    };
    assert_eq!(profile.name.as_deref(), Some(""));
    assert_eq!(profile.id, Some(0x7a5d_6a1a_30d7_4187_88c5_efe9_1201_8922));
    assert_eq!(
        profile.properties,
        [("textures".to_owned(), "x".to_owned(), None)]
    );
}

#[test]
fn direct_trim_decodes_complete_official_inventory_stack_payload() {
    // Slot portion of a vanilla 26.4 ClientboundContainerSetSlotPacket.
    let hex = "01d4080200000a0300046b6565700000011c003b000e6d696e6563726166743a676f6c6408000f496e6c696e65206d6174657269616c000f6d696e6563726166743a636f61737408000e496e6c696e65207061747465726e00";
    let bytes: Vec<u8> = (0..hex.len())
        .step_by(2)
        .map(|i| u8::from_str_radix(&hex[i..i + 2], 16).unwrap())
        .collect();
    let mut reader = Reader::new(&bytes);
    let stack = Slot::read(&mut reader).unwrap();
    assert_eq!(reader.remaining(), 0);
    let component = stack.as_ref().unwrap().component(component::TRIM).unwrap();
    assert_eq!(
        component,
        &Component::TrimDirect {
            material: TrimHolder::Direct(TrimMaterial {
                palette_id: "minecraft:gold".into(),
                description: Tag::String("Inline material".into()),
            }),
            pattern: TrimHolder::Direct(TrimPattern {
                asset_id: "minecraft:coast".into(),
                description: Tag::String("Inline pattern".into()),
                decal: false,
            }),
        }
    );
    let mut writer = Writer::new();
    Slot::write(&stack, &mut writer);
    assert_eq!(writer.data, bytes);
    // Existing direct HashOps path is reused unchanged.
    let mut raw = Writer::new();
    component.write(component::TRIM, &mut raw);
    let code = component.code(component::TRIM, &NoNames);
    assert!(code.is_some());
    assert_eq!(
        code,
        Component::Raw(raw.data).code(component::TRIM, &NoNames)
    );
}

#[test]
fn direct_trim_material_before_26_3_is_an_asset_group() {
    // 1.21.6 TrimMaterial.STREAM_CODEC: MaterialAssetGroup (base suffix "gold", then the override map
    // with one entry keyed by minecraft:gold -> "gold_darker"), then the description as network NBT.
    let material = TrimMaterial {
        palette_id: "minecraft:gold".into(),
        description: Tag::String("Inline material".into()),
    };
    let mut writer = Writer::new();
    material.write_asset_group(&mut writer);
    assert_eq!(
        writer.data,
        &b"\x04gold\x01\x0eminecraft:gold\x0bgold_darker\x08\x00\x0fInline material"[..]
    );
}

#[test]
fn a_direct_provides_trim_material_is_an_asset_group_for_1_21_5_to_26_2() {
    let mut pinned = Writer::new();
    pinned.varint(0);
    TrimMaterial {
        palette_id: "minecraft:gold".into(),
        description: Tag::String("Inline material".into()),
    }
    .write(&mut pinned);
    let written = |version: ServerVersion| {
        let mut stack = Stack::new(1035, 1);
        stack.added = vec![(
            component::PROVIDES_TRIM_MATERIAL,
            Component::Raw(pinned.data.clone()),
        )];
        let mut w = Writer::new();
        let _down = ids::renumbering(version.ids().unwrap(), Way::Down);
        Slot::write(&Some(stack), &mut w);
        w.data
    };
    let contains =
        |bytes: &[u8], needle: &[u8]| bytes.windows(needle.len()).any(|window| window == needle);
    for version in [
        ServerVersion::V1_21_5,
        ServerVersion::V1_21_11,
        ServerVersion::V26_2,
    ] {
        let bytes = written(version);
        assert!(
            contains(
                &bytes,
                b"\x00\x04gold\x01\x0eminecraft:gold\x0bgold_darker\x08\x00\x0fInline material"
            ),
            "{version:?}"
        );
        assert!(!contains(
            &bytes,
            b"\x0eminecraft:gold\x08\x00\x0fInline material"
        ));
    }
    // 1.21.4 has no asset group (the quirk is off): the change leaves its bytes as they were, not pinned here.
    assert!(!contains(
        &written(ServerVersion::V1_21_4),
        b"\x04gold\x01\x0eminecraft:gold\x0bgold_darker"
    ));
    // A registry id stays an id.
    assert_eq!(direct_trim_material(&[7]), None);
}

#[test]
fn a_palette_id_without_a_namespace_gets_its_darker_variant() {
    let mut bare = Writer::new();
    TrimMaterial {
        palette_id: "gold".into(),
        description: Tag::String("Inline material".into()),
    }
    .write_asset_group(&mut bare);
    assert_eq!(
        bare.data,
        &b"\x04gold\x01\x0eminecraft:gold\x0bgold_darker\x08\x00\x0fInline material"[..]
    );
}

#[test]
fn direct_trim_material_is_dispatched_through_slot_write_per_version() {
    let written = |version: ServerVersion, palette_id: &str| {
        let mut stack = Stack::new(1035, 1);
        stack.added = vec![(
            component::TRIM,
            Component::TrimDirect {
                material: TrimHolder::Direct(TrimMaterial {
                    palette_id: palette_id.into(),
                    description: Tag::String("Inline material".into()),
                }),
                pattern: TrimHolder::Direct(TrimPattern {
                    asset_id: "minecraft:coast".into(),
                    description: Tag::String("Inline pattern".into()),
                    decal: false,
                }),
            },
        )];
        let mut w = Writer::new();
        let _down = ids::renumbering(version.ids().unwrap(), Way::Down);
        Slot::write(&Some(stack), &mut w);
        w.data
    };
    let contains =
        |bytes: &[u8], needle: &[u8]| bytes.windows(needle.len()).any(|window| window == needle);
    // Gold is an asset group through the version-aware writer, not the pinned palette form.
    let gold = written(ServerVersion::V1_21_5, "minecraft:gold");
    assert!(contains(
        &gold,
        b"\x04gold\x01\x0eminecraft:gold\x0bgold_darker"
    ));
    assert!(!contains(
        &gold,
        b"\x0eminecraft:gold\x08\x00\x0fInline material"
    ));
    // Copper has no darker override before 1.21.10, and does from 1.21.10 on.
    let copper_older = written(ServerVersion::V1_21_8, "minecraft:copper");
    assert!(contains(&copper_older, b"\x06copper\x00"));
    assert!(!contains(&copper_older, b"copper_darker"));
    let copper_newer = written(ServerVersion::V1_21_11, "minecraft:copper");
    assert!(contains(
        &copper_newer,
        b"\x06copper\x01\x10minecraft:copper\x0dcopper_darker"
    ));
    // A palette without a darker variant stays an empty override map.
    let resin = written(ServerVersion::V1_21_11, "minecraft:resin");
    assert!(contains(&resin, b"\x05resin\x00"));
    assert!(!contains(&resin, b"resin_darker"));
    // 1.21.4 keeps the pinned palette layout through the component writer.
    let mut palette = Writer::new();
    let _down = ids::renumbering(ServerVersion::V1_21_4.ids().unwrap(), Way::Down);
    Component::TrimDirect {
        material: TrimHolder::Direct(TrimMaterial {
            palette_id: "minecraft:gold".into(),
            description: Tag::String("Inline material".into()),
        }),
        pattern: TrimHolder::Direct(TrimPattern {
            asset_id: "minecraft:coast".into(),
            description: Tag::String("Inline pattern".into()),
            decal: false,
        }),
    }
    .write(component::TRIM, &mut palette);
    assert!(contains(
        &palette.data,
        b"\x00\x0eminecraft:gold\x08\x00\x0fInline material"
    ));
}

#[test]
fn components_read_past_keep_their_bytes() {
    // Vanilla 26.3's encoding (tools/test_item_wire_parity.py) of a chestplate's
    // armour trim (decoded: both holders are references), a banner's patterns
    // (one direct), a pot's sherds and a stew's effects: one server's
    // inventory, recipe book and advancements had them.
    for (hex, kind) in [
        ("01bd0801003a0502", 58),
        ("01890b01004a02200e000b6d696e6563726166743a7801790b", 74),
        ("01880301004c01f60801000001be0c0100000001d30c010000", 76),
        ("01a408010037020f6412a001", 55),
        // A goat horn's instrument by reference (InstrumentComponent's holder).
        ("01bd0801003f02", 63),
    ] {
        let bytes: Vec<u8> = (0..hex.len())
            .step_by(2)
            .map(|i| u8::from_str_radix(&hex[i..i + 2], 16).unwrap())
            .collect();
        let (stack, pinned_kind) = {
            let _up = ids::renumbering(ServerVersion::V26_3.ids().unwrap(), Way::Up);
            let mut r = Reader::new(&bytes);
            let stack = Slot::read(&mut r).unwrap();
            assert_eq!(r.remaining(), 0, "component {kind}");
            (stack, ids::component(kind))
        };
        let expected = |c: &Component| match pinned_kind {
            component::TRIM => {
                *c == Component::Trim {
                    material: 4,
                    pattern: 1,
                }
            }
            // night_vision for 100 ticks, poison for the default 160.
            component::SUSPICIOUS_STEW_EFFECTS => {
                *c == Component::StewEffects(vec![(15, 100), (18, 160)])
            }
            component::INSTRUMENT => *c == Component::Instrument(1),
            _ => matches!(c, Component::Raw(_)),
        };
        assert!(
            stack
                .as_ref()
                .and_then(|s| s.component(pinned_kind))
                .is_some_and(expected)
        );
        let mut w = Writer::new();
        {
            let _down = ids::renumbering(ServerVersion::V26_3.ids().unwrap(), Way::Down);
            Slot::write(&stack, &mut w);
        }
        assert_eq!(w.data, bytes, "component {kind}");
    }
}

#[test]
fn banner_layers_charge_the_packets_budget_not_a_fresh_one() {
    // 100 layers of (pattern reference 1, colour 0).
    let mut w = Writer::new();
    w.varint(100);
    for _ in 0..100 {
        w.varint(1);
        w.varint(0);
    }
    let read = |r: &mut Reader| Component::read(component::BANNER_PATTERNS, r).unwrap();
    let mut fresh = Reader::new(&w.data);
    assert!(matches!(read(&mut fresh), Component::BannerPatterns(layers) if layers.len() == 100));
    // With less than the layers' storage left in the packet's budget, the layers are
    // not decoded into a fresh allowance: the component keeps its raw bytes instead.
    let mut spent = Reader::new(&w.data);
    spent.charge(crate::buf::MAX_PACKET_HEAP - 100).unwrap();
    assert!(
        matches!(read(&mut spent), Component::Raw(_)),
        "banner layers decoded past the packet's remaining budget"
    );
}

#[test]
fn negative_holder_ids_and_holder_set_sizes_are_refused() {
    // Vanilla 26.3's ByteBufCodecs.holder looks a nonzero id up with
    // `byIdOrThrow(id - 1)`, and holderSet sizes its list with `new ArrayList(size)`:
    // neither takes a negative value. `1` is a valid value at the same place.
    let slot = |kind: i32, component: &[u8]| {
        // Count 1, item 1, one added component, none removed.
        let mut w = Writer::new();
        for v in [1, 1, 1, 0, kind] {
            w.varint(v);
        }
        w.data.extend_from_slice(component);
        let mut r = Reader::new(&w.data);
        Slot::read(&mut r).map(|stack| (stack, r.remaining()))
    };
    for (value, valid) in [(1, true), (-1, false), (i32::MIN, false)] {
        let mut v = Writer::new();
        v.varint(value);
        // kinetic_weapon: default fields, then a sound holder (`value`) and no hit sound.
        let mut kinetic = vec![10, 0, 0, 0, 0, 0, 0, 0, 0, 0x3f, 0x80, 0, 0, 1];
        kinetic.extend_from_slice(&v.data);
        kinetic.push(0);
        // can_break: one predicate whose blocks are a holder set (`value`, an empty
        // list when 1), with no properties, NBT or component matchers.
        let mut can_break = vec![1, 1];
        can_break.extend_from_slice(&v.data);
        can_break.extend([0, 0, 0, 0]);
        for (kind, bytes) in [(39, kinetic), (component::CAN_BREAK, can_break)] {
            let read = slot(kind, &bytes);
            if valid {
                assert!(
                    matches!(read, Ok((Some(_), 0))),
                    "component {kind}: {read:?}"
                );
            } else {
                assert!(read.is_err(), "component {kind} with {value}: {read:?}");
            }
        }
    }
}

#[test]
fn painting_variants_decode_by_reference() {
    // Holder<PaintingVariant>: a reference (its id plus one) is typed; a
    // direct variant (0, width, height, asset id, no title, no author)
    // is read past. Both encode back to the same bytes.
    let asset = b"minecraft:x";
    let mut direct = vec![
        1u8,
        7,
        1,
        0,
        component::PAINTING_VARIANT as u8,
        0,
        2,
        1,
        asset.len() as u8,
    ];
    direct.extend_from_slice(asset);
    direct.extend_from_slice(&[0, 0]);
    for (bytes, expected) in [
        (
            vec![1u8, 7, 1, 0, component::PAINTING_VARIANT as u8, 5],
            Some(Component::PaintingVariant(4)),
        ),
        (direct, None),
    ] {
        let mut r = Reader::new(&bytes);
        let stack = Slot::read(&mut r).unwrap();
        assert_eq!(r.remaining(), 0);
        let c = stack
            .as_ref()
            .and_then(|s| s.component(component::PAINTING_VARIANT))
            .unwrap();
        match &expected {
            Some(e) => assert_eq!(c, e),
            None => assert!(matches!(c, Component::Raw(_))),
        }
        let mut w = Writer::new();
        Slot::write(&stack, &mut w);
        assert_eq!(w.data, bytes);
    }
}

/// Until 26.1 damage_type, instrument (from 1.21.5), provides_trim_material, chicken/variant and
/// zombie_nautilus/variant are EitherHolders: a flag set for the holder goes before the pinned holder.
#[test]
fn either_holder_components_are_written_with_their_flag_for_older_clients() {
    let written = |version: ServerVersion, added: Vec<(i32, Component)>| {
        let mut stack = Stack::new(1035, 1); // minecraft:diamond
        stack.added = added;
        let mut w = Writer::new();
        let _down = ids::renumbering(version.ids().unwrap(), Way::Down);
        Slot::write(&Some(stack), &mut w);
        w.data
    };
    let raw = |v: u8| Component::Raw(vec![v]);
    // diamond is 898 in 1.21.11 (0x82 0x07); damage_type 8 and zombie_nautilus/variant 94.
    assert_eq!(
        written(
            ServerVersion::V1_21_11,
            vec![
                (component::DAMAGE_TYPE, raw(5)),
                (component::ZOMBIE_NAUTILUS_VARIANT, raw(4)),
            ]
        ),
        [1, 0x82, 0x07, 2, 0, 8, 1, 5, 94, 1, 4]
    );
    // 1.21.5: diamond 845 (0xcd 0x06); instrument 52, provides_trim_material 53, chicken/variant 86
    assert_eq!(
        written(
            ServerVersion::V1_21_5,
            vec![
                (component::INSTRUMENT, Component::Instrument(2)),
                (component::PROVIDES_TRIM_MATERIAL, raw(6)),
                (component::CHICKEN_VARIANT, raw(7)),
            ]
        ),
        [1, 0xcd, 0x06, 3, 0, 52, 1, 3, 53, 1, 6, 86, 1, 7]
    );
    // 1.21.4's instrument is a plain holder: diamond 836 (0xc4 0x06), instrument 50
    assert_eq!(
        written(
            ServerVersion::V1_21_4,
            vec![(component::INSTRUMENT, Component::Instrument(2))]
        ),
        [1, 0xc4, 0x06, 1, 0, 50, 3]
    );
    // 26.2 reads the pinned holders as they are: diamond 926 (0x9e 0x07), damage_type 8
    assert_eq!(
        written(ServerVersion::V26_2, vec![(component::DAMAGE_TYPE, raw(5))]),
        [1, 0x9e, 0x07, 1, 0, 8, 5]
    );
}

#[test]
fn bees_lose_the_entity_type_before_1_21_9() {
    // Two occupants, each: entity type, an empty compound, ticks in hive, minimum ticks.
    let pinned = Component::Raw(vec![2, 5, 0x0a, 0, 100, 10, 1, 0x0a, 0, 0, 0]);
    let mut w = Writer::new();
    pinned.write(component::BEES, &mut w);
    assert_eq!(w.data, [2, 5, 0x0a, 0, 100, 10, 1, 0x0a, 0, 0, 0]);
    // 1.21.8 holds CustomData: the entity type is not there, it is the compound's `id`.
    let mut w = Writer::new();
    {
        let _down = ids::renumbering(ServerVersion::V1_21_8.ids().unwrap(), Way::Down);
        pinned.write(component::BEES, &mut w);
    }
    let mut r = Reader::new(&w.data);
    assert_eq!(r.count(65536).unwrap(), 2);
    for (name, ticks) in [("armor_stand", (100, 10)), ("acacia_chest_boat", (0, 0))] {
        let occupant = r.nbt().unwrap();
        assert_eq!(
            occupant.get("id"),
            Some(&Tag::String(format!("minecraft:{name}").as_str().into()))
        );
        assert_eq!((r.varint().unwrap(), r.varint().unwrap()), ticks);
    }
    assert_eq!(r.remaining(), 0);
    // 1.21.10 holds TypedEntityData: the type stays.
    let mut w = Writer::new();
    {
        let _down = ids::renumbering(ServerVersion::V1_21_10.ids().unwrap(), Way::Down);
        pinned.write(component::BEES, &mut w);
    }
    assert_eq!(w.data, [2, 5, 0x0a, 0, 100, 10, 1, 0x0a, 0, 0, 0]);
}

/// A client before 1.21.9 writes bees without the entity type: reading its creative slot puts a bee's type back.
#[test]
fn bees_from_a_client_before_1_21_9_get_the_bee_type() {
    let older = [2, 0x0a, 0, 100, 10, 0x0a, 0, 0, 0];
    let read = |version: ServerVersion| {
        let _up = ids::renumbering(version.ids().unwrap(), Way::Up);
        Component::read(component::BEES, &mut Reader::new(&older)).unwrap()
    };
    // Pinned bee is 11; the two compounds, ticks in hive and minimum ticks stay.
    let expected = vec![2, 11, 0x0a, 0, 100, 10, 11, 0x0a, 0, 0, 0];
    assert!(matches!(read(ServerVersion::V1_21_8), Component::Raw(b) if b == expected));
    assert!(matches!(read(ServerVersion::V1_20_6), Component::Raw(b) if b == expected));
}

#[test]
fn entity_data_and_block_entity_data_follow_the_older_layout() {
    // The pinned pig and an empty compound; 1.21.10 numbers the pig differently.
    let pig = crate::adapter::pinned_ids::entity_type::PIG as u8;
    let pig_1_21_10 = {
        let _down = ids::renumbering(ServerVersion::V1_21_10.ids().unwrap(), Way::Down);
        ids::entity_type(i32::from(pig)) as u8
    };
    let pinned = Component::Raw(vec![pig, 0x0a, 0]);
    let mut w = Writer::new();
    pinned.write(component::ENTITY_DATA, &mut w);
    assert_eq!(w.data, [pig, 0x0a, 0]);
    // 1.21.8 holds CustomData: the type id is not there, it is the compound's `id`.
    let mut w = Writer::new();
    {
        let _down = ids::renumbering(ServerVersion::V1_21_8.ids().unwrap(), Way::Down);
        pinned.write(component::ENTITY_DATA, &mut w);
    }
    let tag = Reader::new(&w.data).nbt().unwrap();
    assert_eq!(tag.get("id"), Some(&Tag::String("minecraft:pig".into())));
    // A compound that names its own `id` keeps it, and a block entity's type is named from its own registry.
    let mut named = Writer::new();
    named.varint(i32::from(pig));
    named.nbt(&Tag::compound([(
        "id",
        Tag::String("minecraft:cow".into()),
    )]));
    let mut w = Writer::new();
    {
        let _down = ids::renumbering(ServerVersion::V1_21_8.ids().unwrap(), Way::Down);
        Component::Raw(named.data).write(component::ENTITY_DATA, &mut w);
    }
    let tag = Reader::new(&w.data).nbt().unwrap();
    assert_eq!(tag.get("id"), Some(&Tag::String("minecraft:cow".into())));
    let mut w = Writer::new();
    {
        let _down = ids::renumbering(ServerVersion::V1_21_8.ids().unwrap(), Way::Down);
        Component::Raw(vec![0x21, 0x0a, 0]).write(component::BLOCK_ENTITY_DATA, &mut w);
    }
    let tag = Reader::new(&w.data).nbt().unwrap();
    assert_eq!(
        tag.get("id"),
        Some(&Tag::String("minecraft:beehive".into()))
    );
    // 1.21.10 holds TypedEntityData: the pig has its own id there.
    let mut w = Writer::new();
    {
        let _down = ids::renumbering(ServerVersion::V1_21_10.ids().unwrap(), Way::Down);
        pinned.write(component::ENTITY_DATA, &mut w);
    }
    assert_eq!(w.data, [pig_1_21_10, 0x0a, 0]);
    // A beehive is block entity type 33 in 26.3 and 34 in 1.21.10.
    let hive = Component::Raw(vec![0x21, 0x0a, 0]);
    let mut w = Writer::new();
    {
        let _down = ids::renumbering(ServerVersion::V1_21_10.ids().unwrap(), Way::Down);
        hive.write(component::BLOCK_ENTITY_DATA, &mut w);
    }
    assert_eq!(w.data, [0x22, 0x0a, 0]);
    // Entity type 33 (a cushion) is not in 1.21.10: the value is kept as it is.
    let cushion = Component::Raw(vec![0x21, 0x0a, 0]);
    let mut w = Writer::new();
    {
        let _down = ids::renumbering(ServerVersion::V1_21_10.ids().unwrap(), Way::Down);
        cushion.write(component::ENTITY_DATA, &mut w);
    }
    assert_eq!(w.data, [0x21, 0x0a, 0]);
}

/// The slot path (`older_layout`) reads a pre-1.21.9 client's bare entity data and bees as bare compounds too,
/// not as a type VarInt followed by one: the bee gets its type back, a bare entity data is refused.
#[test]
fn older_layout_reads_bare_compounds_before_1_21_9() {
    let _up = ids::renumbering(ServerVersion::V1_21_8.ids().unwrap(), Way::Up);
    let bees = [1, 0x0a, 0, 100, 10];
    let Ok(Older::Rewritten(bytes)) = older_layout(component::BEES, &mut Reader::new(&bees)) else {
        panic!("bare bees are rewritten");
    };
    let bee = crate::adapter::pinned_ids::entity_type::BEE as u8;
    assert_eq!(bytes, [1, bee, 0x0a, 0, 100, 10]);
    assert!(older_layout(component::ENTITY_DATA, &mut Reader::new(&[0x0a, 0])).is_err());
}

/// The way back: a 1.21.10 client's pig (97) and beehive (34) are the pinned 101 and 33, once, not twice.
/// A client before 1.21.9 sends a bare compound, which is refused instead of read as a type id.
#[test]
fn entity_data_and_block_entity_data_from_a_client_are_renumbered_once() {
    let pig = crate::adapter::pinned_ids::entity_type::PIG as u8;
    let pig_1_21_10 = {
        let _down = ids::renumbering(ServerVersion::V1_21_10.ids().unwrap(), Way::Down);
        ids::entity_type(i32::from(pig)) as u8
    };
    let read = |version: ServerVersion, kind: i32, bytes: &[u8]| {
        let _up = ids::renumbering(version.ids().unwrap(), Way::Up);
        Component::read(kind, &mut Reader::new(bytes))
    };
    assert!(matches!(
        read(ServerVersion::V1_21_10, component::ENTITY_DATA, &[pig_1_21_10, 0x0a, 0]),
        Ok(Component::Raw(b)) if b == [pig, 0x0a, 0]
    ));
    assert!(matches!(
        read(ServerVersion::V1_21_10, component::BLOCK_ENTITY_DATA, &[0x22, 0x0a, 0]),
        Ok(Component::Raw(b)) if b == [0x21, 0x0a, 0]
    ));
    assert!(read(ServerVersion::V1_21_8, component::ENTITY_DATA, &[0x0a, 0]).is_err());
}

/// The pinned damage_resistant is a holder set: a 0, then the tag. A 1.21.11 client reads the bare tag.
#[test]
fn damage_resistant_tags_are_bare_for_1_21_11() {
    let _down = ids::renumbering(ServerVersion::V1_21_11.ids().unwrap(), Way::Down);
    let mut pinned: Vec<u8> = vec![0, 17];
    pinned.extend(b"minecraft:is_fire");
    // Pinned 1035 is diamond (898 = 0x82 0x07) in 1.21.11.
    let mut diamond = Stack::new(1035, 1);
    diamond.added = vec![(component::DAMAGE_RESISTANT, Component::Raw(pinned))];
    let mut w = Writer::new();
    Slot::write(&Some(diamond), &mut w);
    let resistant_id = ids::component(component::DAMAGE_RESISTANT) as u8;
    let mut bare = vec![1, 0x82, 0x07, 1, 0, resistant_id, 17];
    bare.extend(b"minecraft:is_fire");
    assert_eq!(w.data, bare);
}

/// For 1.21.2–1.21.11 bare-tag clients, tag-form `damage_resistant` strips the HolderSet 0
/// and round-trips, while direct-list HolderSets (and trailing-byte values) are dropped from
/// Slot, DelimitedSlot, Template, and merchant costs instead of emitting malformed bytes.
#[test]
fn damage_resistant_down_roundtrips_tags_and_drops_direct_holder_sets_before_26_1() {
    use crate::packets::play::{NetCost, NetOffer, Offers};

    let mut pinned_tag: Vec<u8> = vec![0, 17];
    pinned_tag.extend(b"minecraft:is_fire");
    let mut trailing_tag = pinned_tag.clone();
    trailing_tag.push(0x01);

    // Tag-form round-trips through Slot and DelimitedSlot across the whole 1.21.2–1.21.11 range.
    for version in [
        ServerVersion::V1_21_11,
        ServerVersion::V1_21_5,
        ServerVersion::V1_21_4,
        ServerVersion::V1_21_3,
    ] {
        let old = version.ids().unwrap();
        let mut stack = Stack::new(1, 1);
        stack.added = vec![
            (
                component::DAMAGE_RESISTANT,
                Component::Raw(pinned_tag.clone()),
            ),
            (component::DAMAGE, Component::Int(7)),
        ];
        let mut slot_wire = Writer::new();
        let mut delimited_wire = Writer::new();
        let resistant_id = {
            let _down = ids::renumbering(old, Way::Down);
            Slot::write(&Some(stack.clone()), &mut slot_wire);
            DelimitedSlot::write(&Some(stack.clone()), &mut delimited_wire);
            ids::component(component::DAMAGE_RESISTANT) as u8
        };
        // Exact bare tag bytes (no leading HolderSet 0) right after the component kind id.
        let mut expected_prefix = vec![1, 1, 2, 0, resistant_id, 17];
        expected_prefix.extend(b"minecraft:is_fire");
        assert!(
            slot_wire.data.starts_with(&expected_prefix),
            "{version:?}: slot wire did not write bare tag"
        );
        {
            let _up = ids::renumbering(old, Way::Up);
            let mut r = Reader::new(&slot_wire.data);
            let back = Slot::read(&mut r).unwrap().unwrap();
            assert_eq!(r.remaining(), 0, "{version:?}: slot trailing bytes");
            assert_eq!(back.added, stack.added, "{version:?}: slot round-trip");

            let mut r = Reader::new(&delimited_wire.data);
            let back = DelimitedSlot::read(&mut r).unwrap().unwrap();
            assert_eq!(r.remaining(), 0, "{version:?}: delimited trailing bytes");
            assert_eq!(back.added, stack.added, "{version:?}: delimited round-trip");
        }
    }

    // Direct-list HolderSets (e.g. [2, 5] for one damage type, [1] for empty direct set)
    // and malformed trailing bytes are dropped so sibling components stay synchronized.
    for bad in [vec![2, 5], vec![1], trailing_tag] {
        for version in [
            ServerVersion::V1_21_11,
            ServerVersion::V1_21_5,
            ServerVersion::V1_21_4,
            ServerVersion::V1_21_3,
        ] {
            let old = version.ids().unwrap();
            let mut stack = Stack::new(1, 1);
            stack.added = vec![
                (component::DAMAGE_RESISTANT, Component::Raw(bad.clone())),
                (component::DAMAGE, Component::Int(7)),
            ];
            let expected_added = vec![(component::DAMAGE, Component::Int(7))];

            let mut slot_wire = Writer::new();
            let mut delimited_wire = Writer::new();
            let mut template_wire = Writer::new();
            {
                let _down = ids::renumbering(old, Way::Down);
                Slot::write(&Some(stack.clone()), &mut slot_wire);
                DelimitedSlot::write(&Some(stack.clone()), &mut delimited_wire);
                Template::write(&stack, &mut template_wire);
            }
            let _up = ids::renumbering(old, Way::Up);
            let mut r = Reader::new(&slot_wire.data);
            let back = Slot::read(&mut r).unwrap().unwrap();
            assert_eq!(r.remaining(), 0, "{version:?} bad={bad:?}: slot desync");
            assert_eq!(back.added, expected_added);

            let mut r = Reader::new(&delimited_wire.data);
            let back = DelimitedSlot::read(&mut r).unwrap().unwrap();
            assert_eq!(
                r.remaining(),
                0,
                "{version:?} bad={bad:?}: delimited desync"
            );
            assert_eq!(back.added, expected_added);

            let mut r = Reader::new(&template_wire.data);
            let back = Template::read(&mut r).unwrap();
            assert_eq!(r.remaining(), 0, "{version:?} bad={bad:?}: template desync");
            assert_eq!(back.added, expected_added);
        }
    }

    // Merchant trade costs follow the same bare-tag / direct-set-drop rules.
    let v1_21_11 = ServerVersion::V1_21_11.ids().unwrap();
    let offer = NetOffer {
        cost_a: NetCost {
            item: 1,
            count: 1,
            components: vec![
                (component::DAMAGE_RESISTANT, Component::Raw(vec![2, 5])),
                (component::DAMAGE, Component::Int(3)),
            ],
        },
        result: Stack::new(1, 1),
        cost_b: Some(NetCost {
            item: 1,
            count: 1,
            components: vec![(
                component::DAMAGE_RESISTANT,
                Component::Raw(pinned_tag.clone()),
            )],
        }),
        out_of_stock: false,
        uses: 0,
        max_uses: 10,
        xp: 1,
        special_price: 0,
        price_multiplier: 0.0,
        demand: 0,
    };
    let mut offers_wire = Writer::new();
    let offers = vec![offer];
    {
        let _down = ids::renumbering(v1_21_11, Way::Down);
        Offers::write(&offers, &mut offers_wire);
    }
    {
        let _up = ids::renumbering(v1_21_11, Way::Up);
        let mut r = Reader::new(&offers_wire.data);
        let offers = Offers::read(&mut r).unwrap();
        assert_eq!(r.remaining(), 0);
        assert_eq!(
            offers[0].cost_a.components,
            vec![(component::DAMAGE, Component::Int(3))]
        );
        assert_eq!(
            offers[0].cost_b.as_ref().unwrap().components,
            vec![(component::DAMAGE_RESISTANT, Component::Raw(pinned_tag))]
        );
    }

    // 26.2 and pinned 26.3 keep direct-list HolderSets intact.
    let mut direct_stack = Stack::new(1, 1);
    direct_stack.added = vec![(component::DAMAGE_RESISTANT, Component::Raw(vec![2, 5]))];
    for ids_opt in [None, ServerVersion::V26_2.ids()] {
        let mut w = Writer::new();
        {
            let _down = ids_opt.map(|old| ids::renumbering(old, Way::Down));
            Slot::write(&Some(direct_stack.clone()), &mut w);
        }
        let _up = ids_opt.map(|old| ids::renumbering(old, Way::Up));
        let mut r = Reader::new(&w.data);
        let back = Slot::read(&mut r).unwrap().unwrap();
        assert_eq!(r.remaining(), 0);
        assert_eq!(back.added, direct_stack.added);
    }
}

/// A direct instrument's durability_damage VarInt is 26.3's alone: an older side gets the bytes without it.
#[test]
fn a_direct_instrument_has_no_durability_before_26_3() {
    // Holder 0, sound "minecraft:x" with no fixed range, use duration 1.0, range 16.0, durability 2
    // (26.3 only), an empty description.
    let sound = b"minecraft:x";
    let mut pinned = vec![0, 0, sound.len() as u8];
    pinned.extend_from_slice(sound);
    let mut old = pinned.clone();
    pinned.extend_from_slice(&[0, 0x3f, 0x80, 0, 0, 0x41, 0x80, 0, 0, 2, 8, 0, 0]);
    old.extend_from_slice(&[0, 0x3f, 0x80, 0, 0, 0x41, 0x80, 0, 0, 8, 0, 0]);
    let raw = Component::Raw(pinned.clone());
    let mut w = Writer::new();
    {
        let _down = ids::renumbering(ServerVersion::V26_2.ids().unwrap(), Way::Down);
        raw.write(component::INSTRUMENT, &mut w);
    }
    assert_eq!(w.data, old);
    // The pinned side keeps its bytes.
    let mut w = Writer::new();
    raw.write(component::INSTRUMENT, &mut w);
    assert_eq!(w.data, pinned);
}

/// Until 26.1 provides_banner_patterns is a bare TagKey, not a HolderSet with a 0 in front: a 1.21.5
/// client read the HolderSet form as a tag id. Diamond 845 (0xcd 0x06), the tag as raw id 56.
#[test]
fn banner_pattern_tags_are_bare_for_1_21_5() {
    let version = ServerVersion::V1_21_5;
    let tag = vec![0, 3, b'a', b':', b'b'];
    let mut stack = Stack::new(1035, 1);
    stack.added = vec![(
        component::PROVIDES_BANNER_PATTERNS,
        Component::Raw(tag.clone()),
    )];
    let mut w = Writer::new();
    {
        let _down = ids::renumbering(version.ids().unwrap(), Way::Down);
        Slot::write(&Some(stack), &mut w);
    }
    assert_eq!(w.data, [1, 0xcd, 0x06, 1, 0, 56, 3, b'a', b':', b'b']);
    let _up = ids::renumbering(version.ids().unwrap(), Way::Up);
    let read = Slot::read(&mut Reader::new(&w.data)).unwrap().unwrap();
    assert_eq!(
        read.component(component::PROVIDES_BANNER_PATTERNS),
        Some(&Component::Raw(tag))
    );
}

/// Until 26.1 every stack nested in a component is ItemStack.STREAM_CODEC, the count before the item
/// (a 1.21.11 client threw "Invalid tag id" on bundle_contents and container written item-first).
#[test]
fn stacks_nested_in_components_are_count_first_for_1_21_11() {
    let version = ServerVersion::V1_21_11;
    let _down = ids::renumbering(version.ids().unwrap(), Way::Down);
    // Pinned 1035 is diamond (898 = 0x82 0x07) in 1.21.11.
    let inner = Stack::new(1035, 32);
    let mut bundle = Stack::new(1035, 1);
    bundle.added = vec![(
        component::BUNDLE_CONTENTS,
        Component::Stacks(vec![inner.clone()]),
    )];
    let mut w = Writer::new();
    Slot::write(&Some(bundle), &mut w);
    let bundle_id = ids::component(component::BUNDLE_CONTENTS) as u8;
    assert_eq!(
        w.data,
        [1, 0x82, 0x07, 1, 0, bundle_id, 1, 32, 0x82, 0x07, 0, 0]
    );
    // A container: a count, then each slot an optional stack (0 for none).
    let mut chest = Stack::new(1035, 1);
    chest.added = vec![(
        component::CONTAINER,
        Component::Raw({
            let mut raw = Writer::new();
            let _pinned = ids::unrenumbered();
            raw.varint(2);
            raw.bool(false);
            raw.bool(true);
            Template::write(&inner, &mut raw);
            raw.data
        }),
    )];
    let mut w = Writer::new();
    Slot::write(&Some(chest), &mut w);
    let container_id = ids::component(component::CONTAINER) as u8;
    assert_eq!(
        w.data,
        [
            1,
            0x82,
            0x07,
            1,
            0,
            container_id,
            2,
            0,
            32,
            0x82,
            0x07,
            0,
            0
        ]
    );
}
