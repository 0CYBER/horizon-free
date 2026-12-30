/// A session of `version` in play, its `minecraft:enchantment` registry sent as aqua_affinity, lunge,
/// mending (pinned 0, 1, 2).
fn with_enchantments(version: ServerVersion) -> ClientSession {
    let s = ClientSession::new(version);
    s.writing
        .store(to_u8(State::Configuration), Ordering::Release);
    s.clientbound(&body(
        packet_ids::configuration::clientbound::REGISTRY_DATA,
        &enchantments(&[
            "minecraft:aqua_affinity",
            "minecraft:lunge",
            "minecraft:mending",
        ]),
    ))
    .unwrap()
    .unwrap();
    s.reading.store(to_u8(State::Play), Ordering::Release);
    s.writing.store(to_u8(State::Play), Ordering::Release);
    s
}

fn enchantments(names: &[&str]) -> Vec<u8> {
    let mut w = Writer::new();
    configuration::RegistryData::write(
        &configuration::RegistryData {
            registry: "minecraft:enchantment".into(),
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
    w.data
}

/// 1.21.1 has no lunge: its mending is 1, 26.3's 2.
#[test]
fn a_1_21_1_creative_stack_takes_the_pinned_enchantment_after_one_it_lacks() {
    use crate::item::Component;
    let s = with_enchantments(ServerVersion::V1_21_1);
    // set_creative_mode_slot (50 in 1.21.1): slot 36, one diamond_sword (838 in 1.21.1) with one
    // component, enchantments (9 in 1.21.1): mending (1) at level 3, shown in the tooltip.
    let mut w = Writer::new();
    w.i16(36);
    for v in [1, 838, 1, 0, 9, 1, 1, 3] {
        w.varint(v);
    }
    w.bool(true);
    let (id, payload) = s.serverbound(50, w.data).unwrap().unwrap();
    assert_eq!(id, 57);
    let play::Serverbound::SetCreativeModeSlot(p) =
        play::Serverbound::decode(id, &payload).unwrap()
    else {
        panic!("not a creative slot");
    };
    let stack = p.item.unwrap();
    // diamond_sword: 1073 in 26.4; enchantments: component 13.
    assert_eq!(stack.item, 1073);
    assert_eq!(
        stack.component(component::ENCHANTMENTS),
        Some(&Component::Enchantments(vec![(2, 3)]))
    );
}

/// A pig's saddle reaches a client through 1.21.4 as the boolean that release reads (17), after the set_equipment
/// whose only slot, the saddle, it has no slot for (so nothing else is sent). A 1.21.5 client gets the slot itself.
#[test]
fn a_saddle_reaches_a_client_through_1_21_4_as_the_boolean_it_reads() {
    let add = play::Clientbound::AddEntity(play::AddEntity {
        id: 42,
        uuid: 7,
        kind: entity::PIG,
        position: [0.0; 3],
        velocity: [0.0; 3],
        pitch: 0,
        yaw: 0,
        head_yaw: 0,
        data: 0,
    });
    let saddle = play::Clientbound::SetEquipment(play::SetEquipment {
        id: 42,
        slots: vec![(7, Some(Stack::new(1, 1)))],
    });
    let s = ClientSession::in_play(ServerVersion::V1_21_4);
    s.clientbound(&add.encode()).unwrap().unwrap();
    // Entity 42 as a VarInt, boolean 17 (serializer 8) set to true, the end of the list.
    let mapped = ServerVersion::V1_21_4
        .clientbound_id_down(State::Play, packet_ids::play::clientbound::SET_ENTITY_DATA)
        .unwrap();
    assert_eq!(
        s.clientbound_all(&saddle.encode()).unwrap(),
        [body(mapped, &[0x2a, 0x11, 0x08, 0x01, 0xff])]
    );
    let s = ClientSession::in_play(ServerVersion::V1_21_5);
    s.clientbound(&add.encode()).unwrap().unwrap();
    assert_eq!(s.clientbound_all(&saddle.encode()).unwrap().len(), 1);
}

/// A horse's saddle reaches a client through 1.21.4 as bit 4 of its flags byte (index 17), after the set_equipment
/// (which has no saddle slot for it), and stays through a later flags update; a new add_entity of the same id
/// (a level change) starts without it.
#[test]
fn a_horses_saddle_stays_a_flags_bit_for_a_client_through_1_21_4() {
    let add = play::Clientbound::AddEntity(play::AddEntity {
        id: 42,
        uuid: 7,
        kind: entity::HORSE,
        position: [0.0; 3],
        velocity: [0.0; 3],
        pitch: 0,
        yaw: 0,
        head_yaw: 0,
        data: 0,
    })
    .encode();
    let flags = |value: i8| {
        play::Clientbound::SetEntityData(play::SetEntityData {
            id: 42,
            // 26.3's index of the horse flags: 26.1 inserted a second AgeableMob boolean before it (17 in 1.21.4).
            values: vec![(18, serializer::BYTE, Value::Byte(value))],
        })
        .encode()
    };
    let saddle = |item: Option<Stack>| {
        play::Clientbound::SetEquipment(play::SetEquipment {
            id: 42,
            slots: vec![(7, item)],
        })
        .encode()
    };
    let s = ClientSession::in_play(ServerVersion::V1_21_4);
    s.clientbound(&add).unwrap().unwrap();
    // The byte before the list's end marker (0xff) is the flags.
    let flags_of = |sent: &[u8]| sent[sent.len() - 2];
    // Entity 42 as a VarInt, index 17 (0x11), the byte serializer (0), the saddle bit, the end.
    let mapped = ServerVersion::V1_21_4
        .clientbound_id_down(State::Play, packet_ids::play::clientbound::SET_ENTITY_DATA)
        .unwrap();
    assert_eq!(
        s.clientbound_all(&saddle(Some(Stack::new(1, 1)))).unwrap(),
        [body(mapped, &[0x2a, 0x11, 0x00, 0x04, 0xff])]
    );
    // A later update of the flags (tamed, 2) keeps the saddle bit.
    let sent = s.clientbound(&flags(2)).unwrap().unwrap();
    assert_eq!(flags_of(&sent), 2 | 4);
    // Taking the saddle off clears the bit and keeps the tamed one.
    assert_eq!(
        s.clientbound_all(&saddle(None)).unwrap(),
        [body(mapped, &[0x2a, 0x11, 0x00, 0x02, 0xff])]
    );
    // Saddled again, then the entity is added again (a level change): no saddle until the next equipment.
    s.clientbound_all(&saddle(Some(Stack::new(1, 1)))).unwrap();
    s.clientbound(&add).unwrap().unwrap();
    let sent = s.clientbound(&flags(2)).unwrap().unwrap();
    assert_eq!(flags_of(&sent), 2);
}

/// set_equipment with a saddle is read back and written again in the client's ids for clients through
/// 1.21.6 (they have no saddle slot): its enchantments are renumbered once, not twice.
#[test]
fn a_1_21_1_client_is_sent_its_own_enchantment_once() {
    use crate::item::Component;
    let s = with_enchantments(ServerVersion::V1_21_1);
    let mut sword = Stack::new(1073, 1);
    sword.added.push((
        component::ENCHANTMENTS,
        Component::Enchantments(vec![(2, 3)]),
    ));
    let p = play::Clientbound::SetEquipment(play::SetEquipment {
        id: 4,
        // Main hand, and the saddle slot (7) 1.21.6 lacks.
        slots: vec![(0, Some(sword)), (7, Some(Stack::new(1073, 1)))],
    });
    let sent = s.clientbound(&p.encode()).unwrap().unwrap();
    let mut r = Reader::new(&sent);
    // set_equipment: 91 in 1.21.1; entity 4, main hand (0, the last slot: the saddle is left out).
    assert_eq!(r.varint().unwrap(), 91);
    assert_eq!(r.varint().unwrap(), 4);
    assert_eq!(r.u8().unwrap(), 0);
    let stack = {
        let _up = ids::renumbering(ServerVersion::V1_21_1.ids().unwrap(), Way::Up);
        Slot::read(&mut r).unwrap().unwrap()
    };
    // Mending is 1 in the client's numbering (renumbered twice, it was left out).
    assert_eq!(
        stack.component(component::ENCHANTMENTS),
        Some(&Component::Enchantments(vec![(1, 3)]))
    );
}

#[test]
fn a_registry_sent_again_without_removed_entries_is_no_longer_renumbered() {
    use ids::SyncedIds;
    let s = with_enchantments(ServerVersion::V1_21_1);
    let down = |id| {
        let maps = s.synced.lock().unwrap().clone();
        maps.down("minecraft:enchantment", id)
    };
    assert_eq!(down(2), Some(1));
    // A second configuration: the registry comes without lunge, nothing is removed from it.
    s.writing
        .store(to_u8(State::Configuration), Ordering::Release);
    let again = enchantments(&["minecraft:aqua_affinity", "minecraft:mending"]);
    let sent = s
        .clientbound(&body(
            packet_ids::configuration::clientbound::REGISTRY_DATA,
            &again,
        ))
        .unwrap()
        .unwrap();
    // registry_data: 7 in 1.21.1, sent as it is.
    assert_eq!(sent, body(7, &again));
    assert_eq!(down(2), Some(2));
}

/// A session of `version` in play after the server sent each of `registries` (name, entries by pinned id).
fn with_registries(version: ServerVersion, registries: &[(&str, &[&str])]) -> ClientSession {
    let s = ClientSession::new(version);
    s.writing
        .store(to_u8(State::Configuration), Ordering::Release);
    for (name, entries) in registries {
        let mut w = Writer::new();
        configuration::RegistryData::write(
            &configuration::RegistryData {
                registry: (*name).into(),
                entries: entries
                    .iter()
                    .map(|n| configuration::RegistryEntry {
                        id: (*n).into(),
                        data: None,
                    })
                    .collect(),
            },
            &mut w,
        );
        s.clientbound(&body(
            packet_ids::configuration::clientbound::REGISTRY_DATA,
            &w.data,
        ))
        .unwrap();
    }
    s.reading.store(to_u8(State::Play), Ordering::Release);
    s.writing.store(to_u8(State::Play), Ordering::Release);
    s
}

#[test]
fn transformer_components_follow_the_filtered_26_3_registry() {
    use crate::item::Component;
    let s = with_registries(
        ServerVersion::V26_3,
        &[(
            "minecraft:block_transformer",
            &["minecraft:axe", "minecraft:honeycomb", "minecraft:shovel"],
        )],
    );
    let maps = s.synced.lock().unwrap().clone();
    let table = ServerVersion::V26_3.ids().unwrap();
    let send = |id| {
        let _down = ids::renumbering(table, Way::Down);
        let _maps = ids::synced(maps.clone());
        let mut stack = Stack::new(1, 1);
        stack
            .added
            .push((component::BLOCK_TRANSFORMER, Component::Raw(vec![id])));
        let mut w = Writer::new();
        Slot::write(&Some(stack), &mut w);
        w.data
    };
    assert_eq!(send(1), [1, 1, 0, 0]);
    let shovel = send(2);
    assert_eq!(shovel, [1, 1, 1, 0, 43, 1]);
    let _up = ids::renumbering(table, Way::Up);
    let _maps = ids::synced_reading(maps);
    let stack = Slot::read(&mut Reader::new(&shovel)).unwrap().unwrap();
    assert_eq!(
        stack.component(component::BLOCK_TRANSFORMER),
        Some(&Component::Raw(vec![2]))
    );
}

/// The cat and frog variants of 26.3's registries are numbered by file name. 1.20.5 to 1.21.4 have both
/// registries built in (no registry_data is sent, they are in the release's `ABSENT`) and number them in
/// `CatVariants` / `FrogVariants` order: the vanilla `registries.json` reports of 1.20.6, 1.21.1, 1.21.3 and 1.21.4
/// all list tabby, black, red, siamese, british_shorthair, calico, persian, ragdoll, white, jellie, all_black and
/// temperate, warm, cold. A warm frog (pinned 2) was read as cold and every cat as another coat.
#[test]
fn a_cat_or_frog_variant_takes_the_built_in_number_of_a_client_through_1_21_4() {
    const CATS: [&str; 11] = [
        "minecraft:all_black",
        "minecraft:black",
        "minecraft:british_shorthair",
        "minecraft:calico",
        "minecraft:jellie",
        "minecraft:persian",
        "minecraft:ragdoll",
        "minecraft:red",
        "minecraft:siamese",
        "minecraft:tabby",
        "minecraft:white",
    ];
    const FROGS: [&str; 3] = ["minecraft:cold", "minecraft:temperate", "minecraft:warm"];
    let registries: [(&str, &[&str]); 2] = [
        ("minecraft:cat_variant", &CATS),
        ("minecraft:frog_variant", &FROGS),
    ];
    let tail = |s: &ClientSession, kind, id| {
        let data = play::Clientbound::SetEntityData(play::SetEntityData {
            id: 9,
            values: vec![(22, kind, Value::Id(id))],
        })
        .encode();
        let sent = s.clientbound(&data).unwrap().unwrap();
        sent[sent.len() - 2..].to_vec()
    };
    for version in [
        ServerVersion::V1_20_6,
        ServerVersion::V1_21_1,
        ServerVersion::V1_21_3,
        ServerVersion::V1_21_4,
    ] {
        let s = with_registries(version, &registries);
        // cold, temperate, warm -> 2, 0, 1
        for (pinned, own) in [(0, 2), (1, 0), (2, 1)] {
            assert_eq!(
                tail(&s, serializer::FROG_VARIANT, pinned),
                [own, 0xff],
                "frog {pinned} {version:?}"
            );
        }
        // all_black, red, tabby, white -> 10, 2, 0, 8
        for (pinned, own) in [(0, 10), (7, 2), (9, 0), (10, 8)] {
            assert_eq!(
                tail(&s, serializer::CAT_VARIANT, pinned),
                [own, 0xff],
                "cat {pinned} {version:?}"
            );
        }
    }
    // 1.21.5 synchronises both registries: the server's numbering stands.
    let s = with_registries(ServerVersion::V1_21_5, &registries);
    assert_eq!(tail(&s, serializer::FROG_VARIANT, 2), [2, 0xff]);
    assert_eq!(tail(&s, serializer::CAT_VARIANT, 9), [9, 0xff]);
}

/// `LevelEvent` 1010 (`JUKEBOX_SONG`'s start) carries the song's id: the registry id of a 1.21 to 26.1 client's
/// `jukebox_song` registry, which lacks `bounce` (and for 1.21.1 to 1.21.6 `lava_chicken` and `tears`) and so
/// numbers the entries after it one lower; the record item's id for 1.20.5/1.20.6, whose `LevelEventHandler`
/// still reads `Item.byId(data)` (the registry came with 1.21). Item ids from the 1.20.6 `registries.json`.
#[test]
fn a_jukebox_song_event_names_the_song_or_record_the_client_numbers() {
    let songs: &[&str] = &[
        "minecraft:11",
        "minecraft:bounce",
        "minecraft:cat",
        "minecraft:creator",
        "minecraft:relic",
    ];
    let event = |s: &ClientSession, kind, data| {
        let packet = play::Clientbound::LevelEvent(play::LevelEvent {
            kind,
            pos: [1, 2, 3],
            data,
            global: false,
        })
        .encode();
        let sent = s.clientbound(&packet).unwrap().unwrap();
        let mut r = Reader::new(&sent);
        r.varint().unwrap();
        let _kind = r.i32().unwrap();
        let _pos = crate::buf::Pos::read(&mut r).unwrap();
        r.i32().unwrap()
    };
    for version in [ServerVersion::V1_21_1, ServerVersion::V1_21_8] {
        let s = with_registries(version, &[("minecraft:jukebox_song", songs)]);
        assert_eq!(event(&s, 1010, 0), 0, "{version:?}");
        assert_eq!(event(&s, 1010, 2), 1, "cat {version:?}");
        assert_eq!(event(&s, 1010, 4), 3, "relic {version:?}");
        // Other events keep their data.
        assert_eq!(event(&s, 1011, 4), 4, "{version:?}");
    }
    // 26.2 lacks nothing.
    let s = with_registries(ServerVersion::V26_2, &[("minecraft:jukebox_song", songs)]);
    assert_eq!(event(&s, 1010, 4), 4);
    let s = with_registries(ServerVersion::V1_20_6, &[("minecraft:jukebox_song", songs)]);
    assert_eq!(event(&s, 1010, 0), 1178, "music_disc_11");
    assert_eq!(event(&s, 1010, 2), 1169, "music_disc_cat");
    assert_eq!(event(&s, 1010, 4), 1181, "music_disc_relic");
    // creator is no disc of 1.20.6: it plays nothing (the first item, air).
    assert_eq!(event(&s, 1010, 3), 0);
    assert_eq!(event(&s, 1011, 4), 4);
}

/// 26.3 numbers `instrument` by file name (admire, call, dream, feel, ponder, seek, sing, yearn). 1.20.5 to 1.21.1
/// have the registry built in, in the order of their `registries.json` reports (ponder, sing, seek, feel, admire,
/// call, yearn, dream), and no registry_data is sent: a goat horn's `instrument` component named the wrong horn.
#[test]
fn a_goat_horn_names_the_instrument_a_client_through_1_21_1_numbers() {
    use crate::item::Component;
    const INSTRUMENTS: [&str; 8] = [
        "minecraft:admire_goat_horn",
        "minecraft:call_goat_horn",
        "minecraft:dream_goat_horn",
        "minecraft:feel_goat_horn",
        "minecraft:ponder_goat_horn",
        "minecraft:seek_goat_horn",
        "minecraft:sing_goat_horn",
        "minecraft:yearn_goat_horn",
    ];
    for version in [ServerVersion::V1_20_6, ServerVersion::V1_21_1] {
        let s = with_registries(version, &[("minecraft:instrument", &INSTRUMENTS)]);
        let mut horn = Stack::new(1050, 1);
        horn.added
            .push((component::INSTRUMENT, Component::Instrument(0)));
        let mut yearn = Stack::new(1050, 1);
        yearn
            .added
            .push((component::INSTRUMENT, Component::Instrument(7)));
        let p = play::Clientbound::SetEquipment(play::SetEquipment {
            id: 4,
            slots: vec![(1, Some(horn)), (0, Some(yearn))],
        });
        let sent = s.clientbound(&p.encode()).unwrap().unwrap();
        let mut r = Reader::new(&sent);
        r.varint().unwrap();
        assert_eq!(r.varint().unwrap(), 4);
        let _up = ids::renumbering(version.ids().unwrap(), Way::Up);
        assert_eq!(r.u8().unwrap(), 1 | 0x80);
        let admire = Slot::read(&mut r).unwrap().unwrap();
        assert_eq!(r.u8().unwrap(), 0);
        let yearn = Slot::read(&mut r).unwrap().unwrap();
        // admire is 4 and yearn 6 in the client's order (the component is the id plus one on the wire).
        assert_eq!(
            admire.component(component::INSTRUMENT),
            Some(&Component::Instrument(4)),
            "{version:?}"
        );
        assert_eq!(
            yearn.component(component::INSTRUMENT),
            Some(&Component::Instrument(6)),
            "{version:?}"
        );
    }
    // A client of 1.21.3 synchronises the registry: the server's numbering stands.
    let s = with_registries(
        ServerVersion::V1_21_3,
        &[("minecraft:instrument", &INSTRUMENTS)],
    );
    let mut horn = Stack::new(1050, 1);
    horn.added
        .push((component::INSTRUMENT, Component::Instrument(4)));
    let p = play::Clientbound::SetEquipment(play::SetEquipment {
        id: 4,
        slots: vec![(0, Some(horn))],
    });
    let sent = s.clientbound(&p.encode()).unwrap().unwrap();
    let mut r = Reader::new(&sent);
    r.varint().unwrap();
    r.varint().unwrap();
    r.u8().unwrap();
    let _up = ids::renumbering(ServerVersion::V1_21_3.ids().unwrap(), Way::Up);
    let horn = Slot::read(&mut r).unwrap().unwrap();
    assert_eq!(
        horn.component(component::INSTRUMENT),
        Some(&Component::Instrument(4))
    );
}

/// The enchanting table's data slots 4 to 6 hold the registry id of the enchantment each offer's clue shows
/// (`EnchantmentMenu.enchantClue`, -1 for none), 7 to 9 the levels: the ids are the client's own numbering.
#[test]
fn an_enchanting_table_clue_names_the_enchantment_the_client_numbers() {
    use packet_ids::play::clientbound as cb;
    let enchantments: &[&str] = &[
        "minecraft:aqua_affinity",
        "minecraft:lunge",
        "minecraft:mending",
    ];
    let data = |s: &ClientSession, container: i32, slot: i16, value: i16| {
        let mut w = Writer::new();
        w.varint(container);
        w.i16(slot);
        w.i16(value);
        let sent = s
            .clientbound(&body(cb::CONTAINER_SET_DATA, &w.data))
            .unwrap()
            .unwrap();
        let mut r = Reader::new(&sent[sent.len() - 4..]);
        (r.i16().unwrap(), r.i16().unwrap())
    };
    let open = |s: &ClientSession, container: i32, menu: i32| {
        let screen = play::Clientbound::OpenScreen(play::OpenScreen {
            container,
            menu,
            title: Tag::String("Enchant".into()),
        });
        s.clientbound(&screen.encode()).unwrap().unwrap();
    };
    for (version, mending, aqua) in [
        (ServerVersion::V1_21_1, 1, 0),
        (ServerVersion::V1_20_6, 40, 6),
    ] {
        let s = with_registries(version, &[("minecraft:enchantment", enchantments)]);
        open(&s, 3, ENCHANTMENT_MENU);
        assert_eq!(data(&s, 3, 4, 2), (4, mending), "{version:?}");
        assert_eq!(data(&s, 3, 6, 0), (6, aqua), "{version:?}");
        // lunge is no enchantment of these releases: no clue.
        assert_eq!(data(&s, 3, 5, 1), (5, -1), "{version:?}");
        // No offer, the cost and the level are not ids.
        assert_eq!(data(&s, 3, 4, -1), (4, -1), "{version:?}");
        assert_eq!(data(&s, 3, 0, 2), (0, 2), "{version:?}");
        assert_eq!(data(&s, 3, 7, 2), (7, 2), "{version:?}");
        // Another menu's data is its own.
        open(&s, 4, 15);
        assert_eq!(data(&s, 4, 4, 2), (4, 2), "{version:?}");
        assert_eq!(data(&s, 3, 4, 2), (4, 2), "{version:?} closed");
    }
}
