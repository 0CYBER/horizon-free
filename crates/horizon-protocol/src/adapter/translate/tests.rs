use super::*;

#[test]
fn a_26_3_advancement_packet_keeps_its_trailing_positions_and_updates_icon_components() {
    use crate::item::{Component, component};

    // Vanilla 26.3's actual ClientboundUpdateAdvancementsPacket after granting voluntary_exile,
    // captured from protocol 777. The wire packet id (133) is omitted. Its white-banner icon uses
    // 26.3's item 1417 and component 74 (banner_patterns); 26.4 uses item 1442 and component 75.
    const VANILLA_26_3: &str = concat!(
        "0002236d696e6563726166743a616476656e747572652f766f6c756e746172795f6578696c6501186d696e6563726166",
        "743a616476656e747572652f726f6f74010a0800097472616e736c617465002c616476616e63656d656e74732e616476",
        "656e747572652e766f6c756e746172795f6578696c652e7469746c65000a0800097472616e736c617465003261647661",
        "6e63656d656e74732e616476656e747572652e766f6c756e746172795f6578696c652e6465736372697074696f6e0089",
        "0b0104004a081809200821070208250f12080408020f090a0800097472616e736c617465001e626c6f636b2e6d696e65",
        "63726166742e6f6d696e6f75735f62616e6e6572000c011200014a000000000601010f766f6c756e746172795f657869",
        "6c65013f80000041000000186d696e6563726166743a616476656e747572652f726f6f7400010a0800097472616e736c",
        "6174650021616476616e63656d656e74732e616476656e747572652e726f6f742e7469746c65000a0800097472616e73",
        "6c6174650027616476616e63656d656e74732e616476656e747572652e726f6f742e6465736372697074696f6e00e60a",
        "0100000000000001306d696e6563726166743a6775692f616476616e63656d656e74732f6261636b67726f756e64732f",
        "616476656e747572650102106b696c6c65645f736f6d657468696e67136b696c6c65645f62795f736f6d657468696e67",
        "0100000000415c00000002236d696e6563726166743a616476656e747572652f766f6c756e746172795f6578696c6501",
        "0f766f6c756e746172795f6578696c6501000001a21989b308186d696e6563726166743a616476656e747572652f726f",
        "6f7402136b696c6c65645f62795f736f6d657468696e6700106b696c6c65645f736f6d657468696e670001",
    );
    let bytes: Vec<u8> = VANILLA_26_3
        .as_bytes()
        .as_chunks::<2>()
        .0
        .iter()
        .map(|pair| u8::from_str_radix(std::str::from_utf8(pair).unwrap(), 16).unwrap())
        .collect();
    let session = Session::new(ServerVersion::V26_3);
    let (id, body) = clientbound(
        &session,
        State::Play,
        packet_ids::play::clientbound::UPDATE_ADVANCEMENTS,
        &bytes,
    )
    .unwrap()
    .unwrap();
    assert_eq!(id, packet_ids::play::clientbound::UPDATE_ADVANCEMENTS);
    let body = body.unwrap();
    let play::Clientbound::UpdateAdvancements(packet) =
        play::Clientbound::decode(id, &body).unwrap()
    else {
        panic!("not an advancement update");
    };
    assert_eq!(packet.added.len(), 2);
    let voluntary = &packet.added[0];
    assert_eq!(voluntary.id, "minecraft:adventure/voluntary_exile");
    assert_eq!((voluntary.x, voluntary.y), (1.0, 8.0));
    let display = voluntary.display.as_ref().unwrap();
    assert_eq!(display.icon.item, 1442); // minecraft:white_banner in 26.4
    assert!(matches!(
        display.icon.component(component::BANNER_PATTERNS),
        Some(Component::BannerPatterns(patterns)) if patterns.len() == 8
    ));
    assert!(display.icon.component(component::ITEM_NAME).is_some());
    assert!(display.icon.component(component::RARITY).is_some());
    let Some(Component::TooltipDisplay {
        split,
        hide,
        hidden,
    }) = display.icon.component(component::TOOLTIP_DISPLAY)
    else {
        panic!("the banner's tooltip display was not decoded");
    };
    assert!(split); // 26.4 added this flag; 26.3 always split lines
    assert!(!hide);
    assert_eq!(hidden, &[component::BANNER_PATTERNS]);
    assert_eq!((packet.added[1].x, packet.added[1].y), (0.0, 13.75));
}

#[test]
fn game_event_reasons_pass_through_translate_unchanged() {
    let session = Session::new(ServerVersion::V1_21_11);
    // The packet's event byte is a reason enum id (10 elder guardian, 11 immediate
    // respawn), not a `minecraft:game_event` registry id: it passes through as-is.
    for event in [9u8, 10, 11] {
        let packet = play::Clientbound::GameEvent(play::GameEvent { event, param: 1.5 });
        let body = strip_id(packet.encode());
        let (id, out) = clientbound(
            &session,
            State::Play,
            packet_ids::play::clientbound::GAME_EVENT,
            &body,
        )
        .unwrap()
        .unwrap();
        let p = play::Clientbound::decode(id, out.as_deref().unwrap_or(&body)).unwrap();
        let play::Clientbound::GameEvent(e) = p else {
            panic!("{p:?}");
        };
        assert_eq!(e.event, event);
        assert_eq!(e.param, 1.5);
    }
}

#[test]
fn legacy_registries_synthesize_builtin_cats_and_frogs_until_1_21_4() {
    let names = |version: ServerVersion, registry: &str| {
        legacy_registries(&Session::new(version))
            .iter()
            .filter_map(|body| configuration::RegistryData::read(&mut Reader::new(body)).ok())
            .find(|data| data.registry == registry)
            .map(|data| {
                data.entries
                    .iter()
                    .map(|e| e.id.clone())
                    .collect::<Vec<_>>()
            })
    };
    for version in [
        ServerVersion::V1_20_2,
        ServerVersion::V1_20_6,
        ServerVersion::V1_21_1,
        ServerVersion::V1_21_4,
    ] {
        let cats = names(version, "minecraft:cat_variant").expect("cats synthesized");
        assert_eq!(cats.len(), 11, "{version:?}");
        assert_eq!(cats[0], "minecraft:tabby", "{version:?}");
        assert_eq!(cats[1], "minecraft:black", "{version:?}");
        let frogs = names(version, "minecraft:frog_variant").expect("frogs synthesized");
        assert_eq!(
            frogs,
            ["minecraft:temperate", "minecraft:warm", "minecraft:cold"],
            "{version:?}"
        );
    }
    // From 1.21.5 the server syncs these registries itself.
    assert!(names(ServerVersion::V1_21_5, "minecraft:cat_variant").is_none());
}

#[test]
fn award_stats_take_the_pinned_ids_through_translate() {
    let session = Session::new(ServerVersion::V1_21_11);
    // 1.21.11 numbers: crafted emerald 899 (1036 pinned), custom bell_ring 70 (71).
    let mut w = Writer::new();
    w.varint(2);
    for (kind, value, count) in [(1, 899, 3), (8, 70, 5)] {
        w.varint(kind);
        w.varint(value);
        w.varint(count);
    }
    let (id, body) = clientbound(
        &session,
        State::Play,
        packet_ids::play::clientbound::AWARD_STATS,
        &w.data,
    )
    .unwrap()
    .unwrap();
    assert_eq!(id, packet_ids::play::clientbound::AWARD_STATS);
    let stats = play::StatList::read(&mut Reader::new(&body.unwrap())).unwrap();
    assert_eq!(stats, vec![(1, 1036, 3), (8, 71, 5)]);
}

#[test]
fn a_block_event_takes_the_pinned_block_id_through_translate() {
    let session = Session::new(ServerVersion::V1_21_8);
    // 1.21.8 numbers bamboo_planks 23 (24 pinned).
    let packet = play::Clientbound::BlockEvent(play::BlockEvent {
        pos: [1, 2, 3],
        b0: 4,
        b1: 5,
        block: 23,
    });
    let body = strip_id(packet.encode());
    let (id, body) = clientbound(
        &session,
        State::Play,
        packet_ids::play::clientbound::BLOCK_EVENT,
        &body,
    )
    .unwrap()
    .unwrap();
    let p = play::Clientbound::decode(id, &body.unwrap()).unwrap();
    let play::Clientbound::BlockEvent(e) = p else {
        panic!("{p:?}");
    };
    assert_eq!(e.block, 24);
    assert_eq!((e.pos, e.b0, e.b1), ([1, 2, 3], 4, 5));
}

#[test]
fn a_1_21_11_unknown_entity_is_dropped_and_vanilla_entities_are_remapped() {
    let session = Session::new(ServerVersion::V1_21_11);
    for (kind, data, expected) in [
        (157, 0, None),
        (0, 0, Some((0, 0))),
        (51, 27, Some((52, 28))), // falling block, with a state whose id changed
    ] {
        let packet = play::Clientbound::AddEntity(play::AddEntity {
            id: 7,
            uuid: 1,
            kind,
            position: [0.0; 3],
            velocity: [0.0; 3],
            pitch: 0,
            yaw: 0,
            head_yaw: 0,
            data,
        });
        let body = strip_id(packet.encode());
        let translated = clientbound(
            &session,
            State::Play,
            packet_ids::play::clientbound::ADD_ENTITY,
            &body,
        )
        .unwrap();
        match expected {
            None => assert!(translated.is_none()),
            Some(expected) => {
                let (id, body) = translated.unwrap();
                assert_eq!(id, packet_ids::play::clientbound::ADD_ENTITY);
                let p = play::Clientbound::decode(id, &body.unwrap()).unwrap();
                let play::Clientbound::AddEntity(e) = p else {
                    panic!("{p:?}");
                };
                assert_eq!((e.kind, e.data), expected);
                assert_eq!(e.id, 7);
            }
        }
    }
}

#[test]
fn a_1_21_11_unknown_block_entity_update_is_dropped() {
    let session = Session::new(ServerVersion::V1_21_11);
    for (kind, expected) in [(49, None), (1, Some(1))] {
        let packet = play::Clientbound::BlockEntityData(play::BlockEntityData {
            pos: [1, 2, 3],
            kind,
            tag: horizon_core::nbt::Tag::Compound(Default::default()),
        });
        let body = strip_id(packet.encode());
        let translated = clientbound(
            &session,
            State::Play,
            packet_ids::play::clientbound::BLOCK_ENTITY_DATA,
            &body,
        )
        .unwrap();
        match expected {
            None => assert!(translated.is_none()),
            Some(expected) => {
                let (id, body) = translated.unwrap();
                assert_eq!(id, packet_ids::play::clientbound::BLOCK_ENTITY_DATA);
                let p = play::Clientbound::decode(id, &body.unwrap()).unwrap();
                let play::Clientbound::BlockEntityData(b) = p else {
                    panic!("{p:?}");
                };
                assert_eq!(b.kind, expected);
                assert_eq!(b.pos, [1, 2, 3]);
            }
        }
    }
}

#[test]
fn punches_cross_both_adapters_with_each_releases_swing_id() {
    // Packet IDs are the releases' vanilla serverbound reports, independent of the shared helper.
    for (version, swing) in [
        (ServerVersion::V1_20_2, 50),
        (ServerVersion::V1_20_3, 51),
        (ServerVersion::V1_20_6, 54),
        (ServerVersion::V1_21_1, 54),
        (ServerVersion::V1_21_3, 56),
        (ServerVersion::V1_21_4, 58),
        (ServerVersion::V1_21_5, 59),
        (ServerVersion::V1_21_6, 60),
        (ServerVersion::V1_21_8, 60),
        (ServerVersion::V1_21_10, 60),
        (ServerVersion::V1_21_11, 60),
        (ServerVersion::V26_1, 63),
        (ServerVersion::V26_2, 63),
    ] {
        let session = Session::new(version);
        let punch = packet_ids::play::serverbound::PUNCH;
        assert_eq!(
            serverbound(&session, State::Play, punch, &[]).unwrap(),
            Some((swing, vec![0].into())),
            "{version:?}",
        );
        // The reverse server adapter deliberately stops at protocol 766.
        if version.at_most(ServerVersion::V1_20_3) {
            continue;
        }
        let reverse = super::super::client_session::ClientSession::new(version);
        for (state, id) in [
            (
                State::Login,
                packet_ids::login::serverbound::LOGIN_ACKNOWLEDGED,
            ),
            (
                State::Configuration,
                packet_ids::configuration::serverbound::FINISH_CONFIGURATION,
            ),
        ] {
            reverse
                .serverbound(version.serverbound_id(state, id).unwrap(), Vec::new())
                .unwrap();
        }
        assert_eq!(reverse.reading(), State::Play);
        assert_eq!(
            reverse.serverbound(swing, vec![0]).unwrap(),
            Some((punch, vec![])),
            "{version:?}"
        );
        assert_eq!(
            reverse.serverbound(swing, vec![1]).unwrap(),
            None,
            "{version:?}"
        );
    }
}

fn ids() -> &'static Ids {
    super::super::ServerVersion::V26_2.ids().unwrap()
}

#[test]
fn a_26_2_chunk_section_on_the_global_palette_is_repacked_wider() {
    let ids = ids();
    // Every block a different state from 0..4096: past 8 bits, so the global palette at 15 bits.
    let values: Vec<i32> = (0..4096).map(|i| 13000 + i).collect();
    let old = Paletted::from_values(&values, Strategy::Blocks, 15);
    assert_eq!(old.bits, 15);
    let new = renumber_states(ids, &old, 16);
    assert_eq!(new.bits, 16);
    // oak_slab's first state, 13330 in 26.2, is 16002 in 26.4.
    assert_eq!(new.get(330), 16002);
    assert_eq!(new.get(0), ids.block_state.up(13000).unwrap());
}

/// A 26.3 server's stepped move and stepped position sync (VecDelta.read and PositionPath.Stepped's codec
/// with no `startImmediately`, the sync with no head yaw) read as 26.4's, the steps queued as 26.3 did.
#[test]
fn a_26_3_stepped_move_and_sync_read_as_26_4s() {
    use packet_ids::play::clientbound as cb;
    let mut w = Writer::new();
    w.varint(7);
    w.varint(1 | 2 << 1);
    for (ticks, d) in [(1, [4096i16, 0, -2048]), (3, [0, 512, 0])] {
        w.varint(ticks);
        d.iter().for_each(|v| w.i16(*v));
    }
    w.i8(10);
    w.i8(-20);
    let body = stepped_move_from_26_3(&w.data).unwrap();
    assert_eq!(
        play::Clientbound::decode(cb::MOVE_ENTITY_POS_ROT, &body).unwrap(),
        play::Clientbound::MoveEntityPosRot(play::MoveEntityPosRot(play::MoveEntity {
            id: 7,
            delta: Some(play::VecDelta::Stepped(
                vec![([4096, 0, -2048], 1), ([0, 512, 0], 3)],
                false
            )),
            rotation: Some((10, -20)),
            on_ground: true,
        }))
    );
    // A linear move has no flag in 26.4 either.
    let mut w = Writer::new();
    w.varint(7);
    w.varint(0);
    [1i16, 2, 3].iter().for_each(|v| w.i16(*v));
    assert_eq!(stepped_move_from_26_3(&w.data).unwrap(), w.data);

    let mut w = Writer::new();
    w.varint(9);
    w.varint(1);
    w.varint(2);
    for (p, ticks) in [([1.0, 64.0, -3.5], 0), ([1.5, 64.0, -3.5], 2)] {
        p.iter().for_each(|v| w.f64(*v));
        w.varint(ticks);
    }
    w.f32(90.0);
    w.f32(-10.0);
    w.bool(true);
    let body = position_sync_from_26_3(&w.data).unwrap();
    assert_eq!(
        play::Clientbound::decode(cb::ENTITY_POSITION_SYNC, &body).unwrap(),
        play::Clientbound::EntityPositionSync(play::EntityPositionSync {
            id: 9,
            path: play::PositionPath::Stepped(
                vec![([1.0, 64.0, -3.5], 0), ([1.5, 64.0, -3.5], 2)],
                false
            ),
            yaw: 90.0,
            pitch: -10.0,
            head_yaw: 90.0,
            on_ground: true,
        })
    );
}

#[test]
fn a_26_2_move_reads_as_26_3s() {
    let mut w = Writer::new();
    w.varint(7);
    w.i16(4096);
    w.i16(0);
    w.i16(-2048);
    w.bool(true);
    let body = move_entity(&w.data, true, false).unwrap();
    let p =
        play::Clientbound::decode(packet_ids::play::clientbound::MOVE_ENTITY_POS, &body).unwrap();
    assert_eq!(
        p,
        play::Clientbound::MoveEntityPos(play::MoveEntityPos(play::MoveEntity {
            id: 7,
            delta: Some(play::VecDelta::Linear([4096, 0, -2048])),
            rotation: None,
            on_ground: true,
        }))
    );
    let mut w = Writer::new();
    w.varint(7);
    w.i8(10);
    w.i8(-20);
    w.bool(false);
    let body = move_entity(&w.data, false, true).unwrap();
    let p =
        play::Clientbound::decode(packet_ids::play::clientbound::MOVE_ENTITY_ROT, &body).unwrap();
    assert_eq!(
        p,
        play::Clientbound::MoveEntityRot(play::MoveEntityRot(play::MoveEntity {
            id: 7,
            delta: None,
            rotation: Some((10, -20)),
            on_ground: false,
        }))
    );
}

#[test]
fn a_26_2_swing_becomes_a_swing_animation() {
    let (id, body) = animate(&[5, 3]).unwrap();
    assert_eq!(id, packet_ids::play::clientbound::SWING_ANIMATION);
    let p = play::Clientbound::decode(id, &body).unwrap();
    assert_eq!(
        p,
        play::Clientbound::SwingAnimation(play::SwingAnimation {
            id: 5,
            hand: 1,
            kind: 1,
            duration: 6
        })
    );
    assert_eq!(
        animate(&[5, 4]).unwrap(),
        (packet_ids::play::clientbound::ANIMATE, vec![5, 1])
    );
}

#[test]
fn falling_blocks_are_known_in_both_numberings() {
    let ids = ids();
    assert_eq!(
        ids.entity_type
            .down(packet_ids_entity::FALLING_BLOCK)
            .and_then(|o| ids.entity_type.up(o)),
        Some(packet_ids_entity::FALLING_BLOCK)
    );
}

#[test]
fn a_26_2_light_mask_of_longs_becomes_26_3s_bytes() {
    let mut w = Writer::new();
    w.varint(3);
    w.varint(-2);
    // Sky mask: sections 0 and 2 (one long, 0b101); block mask: section 9 (bit 9); both empty masks none.
    for mask in [&[0b101_i64][..], &[1 << 9], &[], &[]] {
        w.varint(mask.len() as i32);
        mask.iter().for_each(|&l| w.i64(l));
    }
    w.varint(0);
    w.varint(0);
    let body = light_update(&Session::new(super::super::ServerVersion::V26_2), &w.data).unwrap();
    let p = play::Clientbound::decode(packet_ids::play::clientbound::LIGHT_UPDATE, &body).unwrap();
    let play::Clientbound::LightUpdate(l) = p else {
        panic!("{p:?}");
    };
    assert_eq!((l.x, l.z), (3, -2));
    assert_eq!(l.light.sky_mask, vec![0b101]);
    assert_eq!(l.light.block_mask, vec![0, 0b10]);
    assert!(l.light.empty_sky_mask.is_empty());
}

fn sent_action(version: super::super::ServerVersion, n: i32) -> Option<u8> {
    let session = Session::new(version);
    let mut w = Writer::new();
    w.varint(n);
    w.i64(0);
    w.u8(1);
    serverbound(
        &session,
        State::Play,
        packet_ids::play::serverbound::PLAYER_ACTION,
        &w.data,
    )
    .unwrap()
    .map(|(_, payload)| payload[0])
}

#[test]
fn a_26_4_use_cancel_is_not_sent_to_26_3_and_later_actions_are_one_down() {
    let action = |n| sent_action(super::super::ServerVersion::V26_3, n);
    assert_eq!(action(1), Some(1)); // change_destroy_direction, same in both
    assert_eq!(action(5), Some(5)); // release_use_item, same in both
    assert_eq!(action(7), None); // cancel_use_item, new in 26.4
    assert_eq!(action(8), Some(7)); // swap held items: 8 in 26.4, 7 in 26.3
    assert_eq!(action(9), Some(8)); // stab: 9 in 26.4, 8 in 26.3
}

#[test]
fn a_26_3_destroy_direction_change_is_not_sent_to_26_2() {
    let session = Session::new(super::super::ServerVersion::V26_2);
    let action = |n: i32| {
        let mut w = Writer::new();
        w.varint(n);
        w.i64(0);
        w.u8(1);
        serverbound(
            &session,
            State::Play,
            packet_ids::play::serverbound::PLAYER_ACTION,
            &w.data,
        )
        .unwrap()
        .map(|(_, payload)| payload[0])
    };
    assert_eq!(action(0), Some(0)); // start destroying
    assert_eq!(action(1), None); // change_destroy_direction, new in 26.3
    assert_eq!(action(3), Some(2)); // stop destroying: 3 in 26.3, 2 in 26.2
    assert_eq!(action(7), None); // cancel_use_item, new in 26.4
    assert_eq!(action(8), Some(6)); // swap held items: 8 in 26.4, 6 in 26.2
    assert_eq!(action(9), None); // stab, new in 26.3
}

#[test]
fn outgoing_translation_preserves_payload_bytes_and_validates_before_dropping() {
    // Handshake, login acknowledgement, then configuration custom payload (2 -> 1 in 1.20.2).
    let session = Session::new(ServerVersion::V1_20_2);
    session
        .serverbound(&[0, 0x8b, 6, 1, b'x', 0x63, 0xdd, 2])
        .unwrap();
    session.serverbound(&[3]).unwrap();
    let packet = [0x82, 0, 1, b'x', 0xff, 0x80, 0];
    let payload = &packet[2..];
    let (_, translated) = serverbound(
        &session,
        State::Configuration,
        packet_ids::configuration::serverbound::CUSTOM_PAYLOAD,
        payload,
    )
    .unwrap()
    .unwrap();
    // Renumbering alone must reuse the input slice.
    assert!(std::ptr::eq(translated.as_ref(), payload));
    // Only the id is canonicalized, even with VarInt-like bytes in the payload.
    assert_eq!(
        session.serverbound(&packet).unwrap(),
        Some(vec![1, 1, b'x', 0xff, 0x80, 0])
    );
    assert_eq!(session.serverbound(&[0xff, 1, 42]).unwrap(), None);
    session.serverbound(&[3]).unwrap();
    // SET_GAME_RULE has no 1.20.2 id. A truncated entry must still fail before the drop.
    assert_eq!(session.serverbound(&[58, 0]).unwrap(), None);
    assert!(session.serverbound(&[58, 1]).is_err());
}
