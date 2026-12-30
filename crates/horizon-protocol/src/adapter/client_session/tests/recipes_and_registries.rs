// Expected ids are read off the 26.2 and 26.4 packets and registries reports by hand, not from the
// generated tables.

/// 1.21.4 has no item 26.3 added (pinned 84 is one with a stand-in): update_recipes names only items
/// it has. Expected bytes by hand from 1.21.4's ClientboundUpdateRecipesPacket (a map of item lists, then
/// stonecutter entries of a HolderSet and a SlotDisplay).
#[test]
fn update_recipes_names_the_items_of_a_1_21_4_client() {
    use crate::packets::recipes::{HolderSet, SlotDisplay};
    let mut w = Writer::new();
    w.varint(1);
    w.string("minecraft:furnace_input");
    w.varint(2);
    w.varint(1035); // diamond; 836 in 1.21.4
    w.varint(84); // 1.21.4 lacks it
    w.varint(4);
    HolderSet::Items(vec![1035, 84]).write(&mut w);
    SlotDisplay::ItemStack(Stack::new(1035, 2)).write(&mut w);
    HolderSet::Tag("minecraft:planks".into()).write(&mut w);
    SlotDisplay::Item(84).write(&mut w);
    HolderSet::Items(vec![84]).write(&mut w); // nothing left to input
    SlotDisplay::Item(1035).write(&mut w);
    // a result the client has no item for: kept, shown empty, so the positions stay aligned
    HolderSet::Items(vec![1035]).write(&mut w);
    SlotDisplay::Item(5000).write(&mut w);
    let s = ClientSession::new(ServerVersion::V1_21_4);
    s.writing.store(to_u8(State::Play), Ordering::Release);
    let id = packet_ids::play::clientbound::UPDATE_RECIPES;
    let sent = s.clientbound(&body(id, &w.data)).unwrap().unwrap();
    let mut r = Reader::new(&sent);
    r.varint().unwrap();
    let mut expected = vec![1, 23];
    expected.extend(b"minecraft:furnace_input");
    expected.extend([1, 0xc4, 0x06]);
    expected.push(3); // stonecutter recipes (the input-less one is not sent)
    expected.extend([2, 0xc4, 0x06]); // input: the diamond
    expected.extend([3, 2, 0xc4, 0x06, 0, 0]); // item_stack display (1.21.4's type 3): two diamonds
    expected.push(0);
    expected.push(16);
    expected.extend(b"minecraft:planks");
    expected.extend([2, 38]); // item display (1.21.4's type 2): pinned 84's stand-in
    expected.extend([2, 0xc4, 0x06]); // input: the diamond again
    expected.push(0); // empty display: its result has no item here
    assert_eq!(r.rest(), &expected[..]);
}

/// A recipe book entry written for a client: the stonecutter recipe `input` -> `result` (pinned item ids),
/// no group, no requirements, and the flags `0`.
fn book_add(entries: &[(i32, i32, i32)]) -> Vec<u8> {
    let mut w = Writer::new();
    w.varint(entries.len() as i32);
    for &(id, input, result) in entries {
        w.varint(id);
        w.varint(3);
        w.varint(4);
        w.varint(input);
        w.varint(4);
        w.varint(result);
        w.varint(0);
        w.varint(0);
        w.varint(0);
        w.bool(false);
        w.i8(0);
    }
    w.bool(false);
    w.data
}

/// `book_add`'s one stonecutter entry (id 1, planks to planks) with the requirements `requirements` writes
/// (the list's length first).
fn book_add_with(requirements: impl FnOnce(&mut Writer)) -> Vec<u8> {
    let mut w = Writer::new();
    w.varint(1);
    w.varint(1);
    w.varint(3);
    w.varint(4);
    w.varint(75);
    w.varint(4);
    w.varint(75);
    w.varint(0);
    w.varint(0);
    w.varint(0);
    w.bool(true);
    requirements(&mut w);
    w.i8(0);
    w.bool(false);
    w.data
}

/// The same entry with requirements that are lists of items.
fn book_add_requirements(requirements: &[&[i32]]) -> Vec<u8> {
    book_add_with(|w| {
        w.varint(requirements.len() as i32);
        for items in requirements {
            w.varint(items.len() as i32 + 1);
            items.iter().for_each(|&i| w.varint(i));
        }
    })
}

fn book_down(version: ServerVersion, payload: &[u8]) -> Option<Vec<u8>> {
    match down(
        version,
        version.ids().unwrap(),
        State::Play,
        packet_ids::play::clientbound::RECIPE_BOOK_ADD,
        payload,
        7,
    )
    .unwrap()
    {
        Sent::Rewritten(b) => Some(b),
        Sent::Dropped => None,
        Sent::AsIs => panic!("untouched"),
    }
}

/// 1.21.8 (item display type 2): the recipe showing cinnabar (pinned 52, no counterpart and no stand-in) is
/// left out and the count follows; the planks recipe keeps its own number (pinned 75, 36 there).
#[test]
fn a_recipe_with_an_item_1_21_8_lacks_is_left_out_of_the_book() {
    let sent = book_down(ServerVersion::V1_21_8, &book_add(&[(1, 1, 52), (2, 1, 75)])).unwrap();
    // one entry: id 2, stonecutter, item 1, item 36, no group, category 0, no requirements, flags 0, no replace
    assert_eq!(sent, [1, 2, 3, 2, 1, 2, 36, 0, 0, 0, 0, 0, 0]);
    // Only entries with a missing item and no replacement: nothing to send.
    assert_eq!(
        book_down(ServerVersion::V1_21_8, &book_add(&[(1, 52, 1)])),
        None
    );
}

/// An ingredient of the "craftable" filter whose items the client all lacks (pinned 52, cinnabar) would be
/// written as an empty list, and 1.21.2 / 1.21.3 crash on it (tested on 1.21.8's ids): the entry is left out. One with an item left
/// keeps only that item.
#[test]
fn an_entry_with_an_ingredient_no_item_of_which_the_client_has_is_left_out() {
    let version = ServerVersion::V1_21_8;
    assert_eq!(
        book_down(version, &book_add_requirements(&[&[75], &[52]])),
        None
    );
    let sent = book_down(version, &book_add_requirements(&[&[52, 75]])).unwrap();
    // ... has requirements (1), one ingredient (1) of one item (2), its id, flags 0, no replace (0)
    let tail = &sent[sent.len() - 6..];
    assert_eq!(tail, [1, 1, 2, 36, 0, 0], "{sent:?}");
}

/// An explicit "craftable" ingredient names only the items the client has as they are. A stand-in (pinned
/// poplar planks, 84, shown as birch planks) would let the client count birch planks the server's recipe does
/// not take, and show the recipe as craftable.
#[test]
fn a_recipe_book_ingredient_names_no_stand_in() {
    let sent = book_down(ServerVersion::V1_21_8, &book_add_requirements(&[&[75, 84]])).unwrap();
    // ... has requirements (1), one ingredient (1) of one item (2), planks (36), flags 0, no replace (0)
    let tail = &sent[sent.len() - 6..];
    assert_eq!(tail, [1, 1, 2, 36, 0, 0], "{sent:?}");
}

/// 1.21.8 is shown pinned oak planks (75) as themselves and poplar planks (84) as a stand-in; the pinned
/// version is shown every item as itself.
#[test]
fn an_older_client_is_shown_an_item_as_itself_or_not() {
    assert!(ServerVersion::V1_21_8.shows_item(75));
    assert!(!ServerVersion::V1_21_8.shows_item(84));
    assert!(ServerVersion::Current.shows_item(84));
}

/// A 26.4 client names a game rule by identifier and its core pack as "26.4"; the pinned 26.4.1 reads the rule
/// by registry id (an unknown rule behind the escape id 59) and the pack as "26.4.1". Bytes built by hand.
#[test]
fn a_26_4_client_sends_the_rule_by_identifier_and_its_core_pack_by_its_release() {
    let s = ClientSession::new(ServerVersion::V26_4);
    s.reading.store(to_u8(State::Play), Ordering::Release);
    let sent = b"\x02\x18minecraft:keep_inventory\x04true\x0amymod:rule\x011".to_vec();
    let (id, body) = s
        .serverbound(packet_ids::play::serverbound::SET_GAME_RULE, sent)
        .unwrap()
        .unwrap();
    assert_eq!(id, packet_ids::play::serverbound::SET_GAME_RULE);
    assert_eq!(body, b"\x02\x12\x04true\x3b\x0amymod:rule\x011");

    s.reading
        .store(to_u8(State::Configuration), Ordering::Release);
    let (id, body) = s
        .serverbound(
            packet_ids::configuration::serverbound::SELECT_KNOWN_PACKS,
            b"\x01\x09minecraft\x04core\x0426.4".to_vec(),
        )
        .unwrap()
        .unwrap();
    assert_eq!(
        id,
        packet_ids::configuration::serverbound::SELECT_KNOWN_PACKS
    );
    assert_eq!(body, b"\x01\x09minecraft\x04core\x0626.4.1");
}

/// 26.4's water (1) and lava (2) reach 26.3 as water (2) and lava (4) with their flowing forms (1, 3), which
/// 26.3's `#water` and `#lava` hold; empty (0) stays alone.
#[test]
fn an_older_client_gets_the_flowing_fluids_in_the_water_and_lava_tags() {
    let s = ClientSession::new(ServerVersion::V26_3);
    s.writing
        .store(to_u8(State::Configuration), Ordering::Release);
    let tag = |name: &str, ids: Vec<i32>| configuration::TagEntry {
        name: name.into(),
        ids,
    };
    let tags = configuration::Clientbound::UpdateTags(configuration::UpdateTags {
        registries: vec![configuration::RegistryTags {
            registry: "minecraft:fluid".into(),
            tags: vec![
                tag("minecraft:water", vec![1]),
                tag("minecraft:lava", vec![2]),
                tag("horizon:test", vec![0, 1]),
            ],
        }],
    })
    .encode();
    let sent = s.clientbound(&tags).unwrap().unwrap();
    let mut r = Reader::new(&sent);
    r.varint().unwrap();
    let configuration::Clientbound::UpdateTags(t) = configuration::Clientbound::decode(
        packet_ids::configuration::clientbound::UPDATE_TAGS,
        r.rest(),
    )
    .unwrap() else {
        panic!("not update_tags");
    };
    let ids: Vec<Vec<i32>> = t.registries[0].tags.iter().map(|t| t.ids.clone()).collect();
    assert_eq!(ids, vec![vec![1, 2], vec![3, 4], vec![0, 1, 2]]);
}

/// A tag ingredient of the "craftable" filter that holds no item the client has (the session saw the item tags
/// of `update_tags`) is the same empty ingredient: the entry is left out; a tag with an item stays.
#[test]
fn an_entry_with_a_tag_ingredient_the_client_has_nothing_in_is_left_out() {
    let s = ClientSession::new(ServerVersion::V1_21_8);
    s.writing
        .store(to_u8(State::Configuration), Ordering::Release);
    let tags = configuration::Clientbound::UpdateTags(configuration::UpdateTags {
        registries: vec![configuration::RegistryTags {
            registry: "minecraft:item".into(),
            tags: vec![
                configuration::TagEntry {
                    name: "minecraft:poplar_logs".into(),
                    ids: vec![52],
                },
                configuration::TagEntry {
                    name: "minecraft:planks".into(),
                    ids: vec![75],
                },
            ],
        }],
    })
    .encode();
    s.clientbound(&tags).unwrap().unwrap();
    s.writing.store(to_u8(State::Play), Ordering::Release);
    let book = |name: &str| {
        let payload = book_add_with(|w| {
            w.varint(1);
            w.varint(0);
            w.string(name);
        });
        s.clientbound(&body(
            packet_ids::play::clientbound::RECIPE_BOOK_ADD,
            &payload,
        ))
        .unwrap()
    };
    assert_eq!(book("minecraft:poplar_logs"), None);
    assert!(book("minecraft:planks").is_some());
}

/// A tag-less list of items in a display reaches 1.21.2 to 26.1 as a composite of item displays; the
/// item it lacks (pinned 52, cinnabar) went out as the id -1, which the client refuses ("No value with id -1").
#[test]
fn an_item_list_display_leaves_out_the_items_an_older_client_lacks() {
    let list = |items: &[i32]| {
        let mut w = Writer::new();
        w.varint(1);
        w.varint(7);
        // stonecutter: the input is a list of items (type 6), the result planks, no station
        w.varint(3);
        w.varint(6);
        w.varint(items.len() as i32 + 1);
        items.iter().for_each(|&i| w.varint(i));
        w.varint(4);
        w.varint(75);
        w.varint(0);
        w.varint(0);
        w.varint(0);
        w.bool(false);
        w.i8(0);
        w.bool(false);
        w.data
    };
    // 1.21.8: composite 7 of one item display (2): planks 36 stays, the missing item is not listed
    let sent = book_down(ServerVersion::V1_21_8, &list(&[75, 52])).unwrap();
    assert_eq!(sent, [1, 7, 3, 7, 1, 2, 36, 2, 36, 0, 0, 0, 0, 0, 0]);
    // 26.1.2 (composite 9, item 4)
    let sent = book_down(ServerVersion::V26_1, &list(&[52, 75])).unwrap();
    assert_eq!(sent, [1, 7, 3, 10, 1, 4, 36, 4, 36, 0, 0, 0, 0, 0, 0]);
}

/// 26.1.2 (item display type 4) numbers items as in the registry report of 26.1.2: planks 36, cinnabar absent.
/// The ghost recipe of a missing item is not sent.
#[test]
fn a_recipe_with_an_item_26_1_lacks_is_left_out_of_book_and_ghost() {
    let sent = book_down(ServerVersion::V26_1, &book_add(&[(1, 52, 75), (2, 1, 75)])).unwrap();
    assert_eq!(sent, [1, 2, 3, 4, 1, 4, 36, 0, 0, 0, 0, 0, 0]);
    let ghost = |result: i32| {
        let mut w = Writer::new();
        w.varint(7);
        w.varint(3);
        w.varint(0);
        w.varint(4);
        w.varint(result);
        w.varint(0);
        down(
            ServerVersion::V26_1,
            ServerVersion::V26_1.ids().unwrap(),
            State::Play,
            packet_ids::play::clientbound::PLACE_GHOST_RECIPE,
            &w.data,
            7,
        )
        .unwrap()
    };
    assert!(matches!(ghost(52), Sent::Dropped));
    assert!(matches!(ghost(75), Sent::Rewritten(_)));
}

/// 1.21.2 to 1.21.11 know eight slot display types, numbered otherwise than the pinned eleven: the types
/// are renumbered, the three they lack show what they wrap, and the trim pattern is a display through 1.21.4.
/// Expected ids are read off the `slot_display` registry reports of 1.21.4 and 1.21.8.
#[test]
fn slot_displays_of_1_21_2_to_1_21_11_use_their_own_type_ids() {
    use crate::packets::recipes::{SlotDisplay as D, TrimPattern};
    let write = |version: ServerVersion, d: &D| {
        let mut w = Writer::new();
        let _down = ids::renumbering(version.ids().unwrap(), Way::Down);
        d.write(&mut w);
        w.data
    };
    let b = |d: D| Box::new(d);
    let v8 = |d: &D| write(ServerVersion::V1_21_8, d);
    assert_eq!(v8(&D::Empty), [0]);
    assert_eq!(v8(&D::AnyFuel), [1]);
    assert_eq!(v8(&D::Composite(vec![D::Empty, D::AnyFuel])), [7, 2, 0, 1]);
    let mut tag = vec![4, 16];
    tag.extend(b"minecraft:planks");
    assert_eq!(
        v8(&D::Tag(crate::packets::recipes::HolderSet::Tag(
            "minecraft:planks".into()
        ))),
        tag
    );
    // Without with_any_potion, only_with_component and dyed: what they wrap (the target of a dye).
    assert_eq!(v8(&D::WithAnyPotion(b(D::AnyFuel))), [1]);
    assert_eq!(v8(&D::OnlyWithComponent(b(D::Empty), 5)), [0]);
    assert_eq!(
        v8(&D::Dyed {
            dye: b(D::Empty),
            target: b(D::AnyFuel)
        }),
        [1]
    );
    assert_eq!(
        v8(&D::WithRemainder {
            input: b(D::Empty),
            remainder: b(D::AnyFuel)
        }),
        [6, 0, 1]
    );
    let trim = D::SmithingTrim {
        base: b(D::Empty),
        material: b(D::AnyFuel),
        pattern: TrimPattern::Direct {
            asset: "a:b".into(),
            description: Tag::String("T".into()),
            decal: true,
        },
    };
    // 1.21.5 and later: type 5, base, material, then a holder (0, then the direct pattern).
    let mut expected = vec![5, 0, 1, 0, 3];
    expected.extend(b"a:b");
    expected.extend([8, 0, 1, b'T', 1]);
    assert_eq!(v8(&trim), expected);
    // Through 1.21.4 a trim display names its template, not its pattern: the client is shown the base.
    assert_eq!(write(ServerVersion::V1_21_4, &trim), [0]);
    // 26.1 and 26.2 number them as the pinned version does.
    assert_eq!(
        write(ServerVersion::V26_2, &D::WithAnyPotion(b(D::AnyFuel))),
        [2, 1]
    );
}

/// #15138: a 26.2 client is offered `minecraft:core` 26.2 (so it loads its own registry data), its
/// answer reaches the server as the pinned pack, and its biome registry loses `dappled_forest`.
#[test]
fn a_26_2_client_knows_its_own_core_pack_and_gets_its_own_biomes() {
    use packet_ids::configuration::{clientbound as cfg_cb, serverbound as cfg_sb};
    let s = ClientSession::new(ServerVersion::V26_2);
    s.reading
        .store(to_u8(State::Configuration), Ordering::Release);
    s.writing
        .store(to_u8(State::Configuration), Ordering::Release);
    let pack = |version: &str| configuration::SelectKnownPacks {
        packs: vec![configuration::KnownPack {
            namespace: "minecraft".into(),
            id: "core".into(),
            version: version.into(),
        }],
    };
    let encode = |p: &configuration::SelectKnownPacks| {
        let mut w = Writer::new();
        configuration::SelectKnownPacks::write(p, &mut w);
        w.data
    };
    let sent = s
        .clientbound(&body(
            cfg_cb::SELECT_KNOWN_PACKS,
            &encode(&pack(crate::GAME_VERSION)),
        ))
        .unwrap()
        .unwrap();
    let mut r = Reader::new(&sent);
    r.varint().unwrap();
    let offered = configuration::SelectKnownPacks::read(&mut r).unwrap();
    assert_eq!(offered, pack("26.2"));
    let old_id = ServerVersion::V26_2
        .serverbound_id(State::Configuration, cfg_sb::SELECT_KNOWN_PACKS)
        .unwrap();
    let (pinned, reply) = s
        .serverbound(old_id, encode(&pack("26.2")))
        .unwrap()
        .unwrap();
    assert_eq!(pinned, cfg_sb::SELECT_KNOWN_PACKS);
    assert_eq!(
        configuration::SelectKnownPacks::read(&mut Reader::new(&reply)).unwrap(),
        pack(crate::GAME_VERSION)
    );
    let names = [
        "minecraft:badlands",
        "minecraft:dappled_forest",
        "minecraft:the_void",
    ];
    let mut w = Writer::new();
    configuration::RegistryData::write(
        &configuration::RegistryData {
            registry: "minecraft:worldgen/biome".into(),
            entries: names
                .iter()
                .map(|n| configuration::RegistryEntry {
                    id: (*n).into(),
                    data: None,
                })
                .collect(),
        },
        &mut w,
    );
    let sent = s
        .clientbound(&body(cfg_cb::REGISTRY_DATA, &w.data))
        .unwrap()
        .unwrap();
    let mut r = Reader::new(&sent);
    r.varint().unwrap();
    let biomes = configuration::RegistryData::read(&mut r).unwrap();
    assert_eq!(
        biomes
            .entries
            .iter()
            .map(|e| e.id.as_str())
            .collect::<Vec<_>>(),
        ["minecraft:badlands", "minecraft:the_void"]
    );
}

#[test]
fn clients_without_a_core_pack_get_legacy_dimension_fields() {
    use packet_ids::configuration::clientbound as cfg_cb;

    let mut w = Writer::new();
    configuration::RegistryData::write(
        &configuration::RegistryData {
            registry: "minecraft:dimension_type".into(),
            entries: vec![configuration::RegistryEntry {
                id: "minecraft:custom_nether".into(),
                data: Some(horizon_core::nbt::Tag::compound([
                    (
                        "attributes",
                        horizon_core::nbt::Tag::compound([(
                            "minecraft:gameplay/water_evaporates",
                            horizon_core::nbt::Tag::Byte(1),
                        )]),
                    ),
                    ("skybox", horizon_core::nbt::Tag::String("none".into())),
                ])),
            }],
        },
        &mut w,
    );
    for version in [ServerVersion::V1_20_2, ServerVersion::V1_20_3] {
        let s = ClientSession::new(version);
        s.writing
            .store(to_u8(State::Configuration), Ordering::Release);
        let sent = s
            .clientbound(&body(cfg_cb::REGISTRY_DATA, &w.data))
            .unwrap()
            .unwrap();
        let mut r = Reader::new(&sent);
        assert_eq!(
            r.varint().unwrap(),
            version
                .clientbound_id_down(State::Configuration, cfg_cb::REGISTRY_DATA)
                .unwrap()
        );
        let registry = configuration::RegistryData::read(&mut r).unwrap();
        let data = registry.entries[0].data.as_ref().unwrap();
        assert_eq!(
            data.get("ultrawarm"),
            Some(&horizon_core::nbt::Tag::Byte(1))
        );
        assert_eq!(data.get("natural"), Some(&horizon_core::nbt::Tag::Byte(0)));
        assert_eq!(
            data.get("piglin_safe"),
            Some(&horizon_core::nbt::Tag::Byte(0))
        );
        assert_eq!(
            data.get("has_raids"),
            Some(&horizon_core::nbt::Tag::Byte(1))
        );
        assert_eq!(
            data.get("bed_works"),
            Some(&horizon_core::nbt::Tag::Byte(1))
        );
        assert_eq!(
            data.get("respawn_anchor_works"),
            Some(&horizon_core::nbt::Tag::Byte(0))
        );
        assert_eq!(
            data.get("effects"),
            Some(&horizon_core::nbt::Tag::String(
                "minecraft:the_nether".into()
            ))
        );
    }
}

#[test]
fn the_current_client_keeps_its_core_pack() {
    use packet_ids::configuration::clientbound as cfg_cb;

    let mut w = Writer::new();
    configuration::SelectKnownPacks::write(
        &configuration::SelectKnownPacks {
            packs: vec![configuration::KnownPack {
                namespace: "minecraft".into(),
                id: "core".into(),
                version: crate::GAME_VERSION.into(),
            }],
        },
        &mut w,
    );
    let s = ClientSession::new(ServerVersion::Current);
    s.writing
        .store(to_u8(State::Configuration), Ordering::Release);
    let sent = s
        .clientbound(&body(cfg_cb::SELECT_KNOWN_PACKS, &w.data))
        .unwrap()
        .unwrap();
    let mut r = Reader::new(&sent);
    assert_eq!(r.varint().unwrap(), cfg_cb::SELECT_KNOWN_PACKS);
    assert_eq!(
        configuration::SelectKnownPacks::read(&mut r).unwrap(),
        configuration::SelectKnownPacks {
            packs: vec![configuration::KnownPack {
                namespace: "minecraft".into(),
                id: "core".into(),
                version: crate::GAME_VERSION.into(),
            }],
        }
    );
}

/// An old client's advancements reach the icon renumbering through the session, with the layout switch off.
#[test]
fn an_old_clients_advancement_icon_is_renumbered_through_the_session() {
    let s = ClientSession::new(ServerVersion::V1_21_1);
    s.writing.store(to_u8(State::Play), Ordering::Release);
    let mut w = Writer::new();
    w.bool(true);
    w.varint(1);
    w.string("minecraft:a");
    w.bool(false);
    w.bool(true);
    w.nbt(&Tag::String("T".into()));
    w.nbt(&Tag::String("D".into()));
    // Cinnabar (pinned 40) has no 1.21.1 counterpart: a barrier.
    Template::write(&Stack::new(40, 1), &mut w);
    w.varint(0);
    w.i32(0);
    w.varint(0);
    w.bool(false);
    w.f32(0.0);
    w.f32(0.0);
    w.varint(0);
    w.varint(0);
    w.bool(true);
    let out = s
        .clientbound(&body(
            packet_ids::play::clientbound::UPDATE_ADVANCEMENTS,
            &w.data,
        ))
        .unwrap()
        .unwrap();
    let mut r = Reader::new(&out);
    r.varint().unwrap();
    r.bool().unwrap();
    r.varint().unwrap();
    r.string(64).unwrap();
    r.bool().unwrap();
    r.bool().unwrap();
    r.nbt().unwrap();
    r.nbt().unwrap();
    let icon = [(); 2].map(|_| r.varint().unwrap());
    assert_eq!(icon, [1, 443]);
}

/// The pinned packet a 26.3 client is sent, read back in 26.3's own numbering.
fn read_as_26_3(packet: &play::Clientbound) -> Vec<u8> {
    let s = ClientSession::in_play(ServerVersion::V26_3);
    let sent = s.clientbound(&packet.encode()).unwrap().unwrap();
    strip_id(sent)
}

/// White banner is item 1442 and `banner_patterns` component 75 in 26.4, 1417 and 74 in 26.3 (both
/// releases' registries reports). An icon 26.3 has no item for is its stand-in under the item's name: calcite
/// pillar (12) is shown as quartz pillar (559 there), with the name and the custom data added.
#[test]
fn a_26_3_advancement_icon_takes_its_item_and_component_ids() {
    use crate::item::{Component, component::BANNER_PATTERNS};
    let mut banner = Stack::new(1442, 1);
    banner
        .added
        .push((BANNER_PATTERNS, Component::BannerPatterns(Vec::new())));
    let icon = |icon: Stack| {
        let mut w = Writer::new();
        w.bool(true);
        w.varint(1);
        w.string("minecraft:a");
        w.bool(false);
        w.bool(true);
        w.nbt(&Tag::String("T".into()));
        w.nbt(&Tag::String("D".into()));
        Template::write(&icon, &mut w);
        w.varint(0);
        w.i32(0);
        w.varint(0);
        w.bool(false);
        w.f32(1.0);
        w.f32(2.0);
        w.varint(0);
        w.varint(0);
        w.bool(true);
        let p = play::UpdateAdvancements::read(&mut Reader::new(&w.data)).unwrap();
        let sent = read_as_26_3(&play::Clientbound::UpdateAdvancements(p));
        let mut r = Reader::new(&sent);
        assert!(r.bool().unwrap());
        assert_eq!(r.varint().unwrap(), 1);
        assert_eq!(r.string(32767).unwrap(), "minecraft:a");
        assert!(!r.bool().unwrap() && r.bool().unwrap());
        r.nbt().unwrap();
        r.nbt().unwrap();
        // The item, its count, then how many components are added and removed.
        let head = [(); 4].map(|_| r.varint().unwrap());
        (head, r.rest().to_vec())
    };
    let (head, rest) = icon(banner);
    assert_eq!(head, [1417, 1, 1, 0]);
    assert_eq!(rest[0], 74);
    let (head, _) = icon(Stack::new(12, 1));
    assert_eq!(head, [559, 1, 2, 0]);
}

/// Every other packet that numbers items, blocks, entity types, particles or sounds for a 26.3 client.
#[test]
fn a_26_3_client_gets_recipes_stats_and_explosions_in_its_ids() {
    use crate::adapter::ids::{STAT_KILLED, STAT_MINED};
    use crate::adapter::pinned_ids::entity_type;
    let ids = ServerVersion::V26_3.ids().unwrap();

    // Items used (stat type 2) counts white banners; 26.3 has no frostbite to have killed.
    let sent = read_as_26_3(&play::Clientbound::AwardStats(play::AwardStats {
        stats: vec![
            (2, 1442, 3),
            (STAT_KILLED, entity_type::FROSTBITE, 1),
            (STAT_MINED, 332, 4),
        ],
    }));
    let stats = play::AwardStats::read(&mut Reader::new(&sent))
        .unwrap()
        .stats;
    assert_eq!(stats, [(2, 1417, 3), (STAT_MINED, 328, 4)]);

    let mut w = Writer::new();
    w.varint(1);
    w.string("minecraft:furnace_input");
    w.varint(1);
    w.varint(1442);
    w.varint(0);
    let recipes =
        play::Clientbound::decode(packet_ids::play::clientbound::UPDATE_RECIPES, &w.data).unwrap();
    let sent = read_as_26_3(&recipes);
    assert_eq!(sent[sent.len() - 4..], [1, 0x89, 0x0b, 0]);

    // The blast's own sound and the scattered particles.
    let sound = (400..2049)
        .find(|&id| ids.sound_event.down(id).is_some_and(|own| own != id))
        .unwrap();
    let scattered = |id| play::ExplosionParticle {
        particle: Particle { id, data: None },
        scaling: 1.0,
        speed: 0.5,
        weight: 1,
    };
    let sent = read_as_26_3(&play::Clientbound::Explode(play::Explode {
        center: [0.0; 3],
        radius: 4.0,
        block_count: 1,
        particle: Some(Particle {
            id: particle_type::EXPLOSION,
            data: None,
        }),
        sound: Some((sound, None)),
        // 26.3's 33 is 26.4's 34; it lacks 26.4's 31 (freezing), shown as snowflake (26.4's 104).
        block_particles: vec![scattered(34), scattered(31)],
    }));
    let mut r = Reader::new(&sent);
    for _ in 0..3 {
        r.f64().unwrap();
    }
    r.f32().unwrap();
    r.i32().unwrap();
    assert!(!r.bool().unwrap(), "no knockback");
    assert_eq!(r.varint().unwrap(), particle_type::EXPLOSION);
    assert_eq!(
        r.varint().unwrap() - 1,
        ids.sound_event.down(sound).unwrap()
    );
    assert_eq!(r.varint().unwrap(), 2, "both scattered particles are left");
    assert_eq!(r.varint().unwrap(), 33);
}

/// An item id no version has.
const NOBODYS: i32 = 5000;

/// 26.3 has 1658 items (its registries report), disconnects on any other id, and an item template
/// can't be empty: every 26.4 item goes through each packet that shows an item's crumbs.
#[test]
fn a_26_3_client_gets_no_unknown_item_in_a_particle_or_template() {
    use crate::entity_data::ParticleData;
    const ITEM_PARTICLE: i32 = 58;
    let ids = ServerVersion::V26_3.ids().unwrap();
    let own_particle = ids.particle_type.down(ITEM_PARTICLE).unwrap();
    let mut lacking = 0;
    // Every 26.4 item, and one no version has.
    for item in (0..1686).chain([NOBODYS]) {
        // The item itself, or what stands in for it.
        let own = down_or_substitute(ids.item, ids.substitutes.item, item);
        lacking += usize::from(item != NOBODYS && ids.item.down(item).is_none());
        // Where a template is written with nothing left out before: an item 26.3 knows.
        let mut w = Writer::new();
        {
            let _down = ids::renumbering(ids, ids::Way::Down);
            Template::write(&Stack::new(item, 1), &mut w);
        }
        let stack = w.data;
        let mut r = Reader::new(&stack);
        let written = r.varint().unwrap();
        assert!((0..1658).contains(&written), "item {written}");
        assert_eq!(Some(written), own.or(ids.item.down(BARRIER)));
        assert_eq!(r.varint().unwrap(), 1);
        let template = |r: &mut Reader| {
            assert_eq!(r.bytes(stack.len()).unwrap(), stack, "item {item}");
        };
        let crumbs = Particle {
            id: ITEM_PARTICLE,
            data: Some(ParticleData::Item(Stack::new(item, 1))),
        };

        let sent = read_as_26_3(&play::Clientbound::Explode(play::Explode {
            center: [0.0; 3],
            radius: 4.0,
            block_count: 1,
            particle: Some(crumbs.clone()),
            sound: None,
            block_particles: vec![play::ExplosionParticle {
                particle: crumbs.clone(),
                scaling: 1.0,
                speed: 0.5,
                weight: 1,
            }],
        }));
        // After the centre, the radius, the block count and the absent knockback.
        let mut r = Reader::new(&sent[33..]);
        let main = r.varint().unwrap();
        if own.is_some() {
            assert_eq!(main, own_particle);
            template(&mut r);
        } else {
            assert_eq!(main, particle_type::EXPLOSION);
        }
        assert_eq!(r.varint().unwrap(), 0, "a sound sent in full");
        assert_eq!(r.string(32767).unwrap(), "minecraft:intentionally_empty");
        assert!(!r.bool().unwrap());
        assert_eq!(r.varint().unwrap(), i32::from(own.is_some()), "scattered");
        if own.is_some() {
            assert_eq!(r.varint().unwrap(), own_particle);
            template(&mut r);
        }

        let level = play::Clientbound::LevelParticles(play::LevelParticles {
            particle: crumbs.clone(),
            override_limiter: false,
            always_show: false,
            pos: [0.0; 3],
            dist: [0.0; 3],
            max_speed: [0.0; 3],
            count: 1,
            randomization: 0,
        });
        let sent = ClientSession::in_play(ServerVersion::V26_3)
            .clientbound(&level.encode())
            .unwrap();
        assert_eq!(sent.is_some(), own.is_some(), "particles of item {item}");
        if let Some(sent) = sent {
            // The item particle's options end the packet.
            let mut w = Writer::new();
            w.varint(own_particle);
            w.bytes(&stack);
            assert!(sent.windows(w.data.len()).any(|part| part == w.data));
        }

        let mut value = Value::Particles(vec![crumbs]);
        entity_value(ids, 0, &mut value);
        let Value::Particles(kept) = value else {
            unreachable!()
        };
        assert_eq!(kept.len(), usize::from(own.is_some()));
    }
    assert_eq!(lacking, 28);
}

/// A decorated pot's sides: templates for 26.3, bare item ids for 26.2 and older, with a brick for a
/// bare side. The remainder of an eaten item is a stack that can't be empty.
#[test]
fn an_older_client_gets_no_unknown_item_in_a_pot_side_or_remainder() {
    use crate::item::{Component, write_value};
    const BRICK: i32 = 1166;
    let down = |version: ServerVersion, kind, pinned: &Writer| {
        let _down = ids::renumbering(version.ids().unwrap(), ids::Way::Down);
        let mut w = Writer::new();
        write_value(kind, &Component::Raw(pinned.data.clone()), &mut w);
        w.data
    };
    let bytes = |ids: &[i32]| {
        let mut w = Writer::new();
        ids.iter().for_each(|&id| w.varint(id));
        w.data
    };
    for item in 0..1686 {
        let mut stack = Writer::new();
        Template::write(&Stack::new(item, 1), &mut stack);
        // Back and right are bare.
        let mut pot = Writer::new();
        for side in [false, true, false, true] {
            pot.bool(side);
            if side {
                pot.bytes(&stack.data);
            }
        }
        let sent = down(ServerVersion::V26_3, component::POT_DECORATIONS, &pot);
        // 26.3 has, or is shown a stand-in for, every 26.4 item.
        let side = {
            let _down = ids::renumbering(ServerVersion::V26_3.ids().unwrap(), ids::Way::Down);
            let mut w = Writer::new();
            Template::write(&Stack::new(item, 1), &mut w);
            w.data
        };
        let expected = [&[0, 1][..], &side, &[0, 1], &side].concat();
        assert_eq!(sent, expected, "item {item} for 26.3");

        for version in [
            ServerVersion::V26_2,
            ServerVersion::V1_21_11,
            ServerVersion::V1_21_4,
        ] {
            let ids = version.ids().unwrap();
            let own = down_or_substitute(ids.item, ids.substitutes.item, item);
            let brick = ids.item.down(BRICK).unwrap();
            let side = own.unwrap_or(brick);
            assert_eq!(
                down(version, component::POT_DECORATIONS, &pot),
                bytes(&[4, brick, side, brick, side]),
                "item {item} for {version:?}"
            );
        }

        let ids = ServerVersion::V1_21_11.ids().unwrap();
        let own = down_or_substitute(ids.item, ids.substitutes.item, item)
            .or(ids.item.down(BARRIER))
            .unwrap();
        let sent = down(ServerVersion::V1_21_11, component::USE_REMAINDER, &stack);
        // The count, the item, then what a stand-in carries.
        assert!(sent.starts_with(&bytes(&[1, own])), "remainder {item}");
        let _down = ids::renumbering(ids, ids::Way::Down);
        let mut w = Writer::new();
        Slot::write(&Some(Stack::new(item, 1)), &mut w);
        if ids::item(item) >= 0 {
            assert_eq!(sent, w.data, "remainder {item}");
        }
    }
}

/// The client names a bundle's item by its place (`ServerboundSelectBundleItemPacket`), so one it lacks
/// is a barrier there, and an empty slot in a container; a crossbow leaves an unknown projectile out.
#[test]
fn an_older_client_keeps_the_places_in_a_bundle_and_container() {
    use crate::item::{Component, write_value};
    const APPLE: i32 = 900;
    // No stand-in either: every item 26.4 added has one.
    const LACKING: i32 = NOBODYS;
    for version in [
        ServerVersion::V26_3,
        ServerVersion::V26_2,
        ServerVersion::V1_21_11,
        ServerVersion::V1_21_4,
    ] {
        let ids = version.ids().unwrap();
        assert_eq!(ids.item.down(LACKING), None);
        let own = |item| ids.item.down(item).unwrap();
        let written = |kind, c: &Component| {
            let _down = ids::renumbering(ids, ids::Way::Down);
            let mut w = Writer::new();
            write_value(kind, c, &mut w);
            w.data
        };
        // The item first, or before 26.1 the count.
        let list = |stacks: &[(i32, i32)]| {
            let mut w = Writer::new();
            w.varint(stacks.len() as i32);
            for &(item, count) in stacks {
                let head = if ids.quirks.count_first_templates {
                    [count, item]
                } else {
                    [item, count]
                };
                head.iter().for_each(|&v| w.varint(v));
                w.bytes(&[0, 0]);
            }
            w.data
        };
        let stacks = Component::Stacks(vec![Stack::new(LACKING, 3), Stack::new(APPLE, 2)]);
        assert_eq!(
            written(component::BUNDLE_CONTENTS, &stacks),
            list(&[(own(BARRIER), 3), (own(APPLE), 2)]),
            "bundle for {version:?}"
        );
        assert_eq!(
            written(component::CHARGED_PROJECTILES, &stacks),
            list(&[(own(APPLE), 2)]),
            "crossbow for {version:?}"
        );

        // Container slots, pinned: each a flag, then its template.
        let mut slots = Writer::new();
        slots.varint(2);
        for item in [LACKING, APPLE] {
            slots.bool(true);
            Template::write(&Stack::new(item, 2), &mut slots);
        }
        let sent = written(component::CONTAINER, &Component::Raw(slots.data));
        let mut expected = Writer::new();
        expected.bytes(&[2, 0]);
        if !ids.quirks.stacks_in_components {
            expected.bool(true);
        }
        expected.bytes(&list(&[(own(APPLE), 2)])[1..]);
        assert_eq!(sent, expected.data, "container for {version:?}");
    }
}

#[test]
fn a_1_21_4_advancement_title_takes_the_old_spelling_through_the_session() {
    let s = ClientSession::new(ServerVersion::V1_21_4);
    s.writing.store(to_u8(State::Play), Ordering::Release);
    let styled = Tag::compound([
        ("text", Tag::String("goal".into())),
        (
            "click_event",
            Tag::compound([
                ("action", Tag::String("open_url".into())),
                ("url", Tag::String("https://example.com".into())),
            ]),
        ),
    ]);
    let mut w = Writer::new();
    w.bool(true);
    w.varint(1);
    w.string("minecraft:a");
    w.bool(false);
    w.bool(true);
    w.nbt(&styled);
    w.nbt(&Tag::String("D".into()));
    Template::write(&Stack::new(1, 1), &mut w);
    w.varint(0);
    w.i32(0);
    w.varint(0);
    w.bool(false);
    w.f32(0.0);
    w.f32(0.0);
    w.varint(0);
    w.varint(0);
    w.bool(true);
    let out = s
        .clientbound(&body(
            packet_ids::play::clientbound::UPDATE_ADVANCEMENTS,
            &w.data,
        ))
        .unwrap()
        .unwrap();
    let mut r = Reader::new(&out);
    r.varint().unwrap();
    r.bool().unwrap();
    r.varint().unwrap();
    r.string(64).unwrap();
    r.bool().unwrap();
    r.bool().unwrap();
    let title = r.nbt().unwrap();
    assert!(title.get("clickEvent").is_some(), "{title:?}");
    assert!(title.get("click_event").is_none(), "{title:?}");
    r.nbt().unwrap();
    // The icon template: count, item, added and removed component counts.
    for _ in 0..4 {
        r.varint().unwrap();
    }
    r.varint().unwrap();
    r.i32().unwrap();
    r.f32().unwrap();
    r.f32().unwrap();
    r.varint().unwrap();
    r.bool().unwrap();
    r.varint().unwrap();
    r.varint().unwrap();
    assert_eq!(r.remaining(), 0, "the show flag is stripped");
}
