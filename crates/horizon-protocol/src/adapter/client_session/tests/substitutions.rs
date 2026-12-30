#[test]
fn block_states_the_client_lacks_get_a_stand_in() {
    let s = in_play();
    let update = |state: i32| {
        let p = play::Clientbound::BlockUpdate(play::BlockUpdate {
            pos: [1, 2, 3],
            state,
        });
        let sent = s.clientbound(&p.encode()).unwrap().unwrap();
        let mut r = Reader::new(&sent);
        // block_update: 9 in 26.4, 8 in 26.2.
        assert_eq!(r.varint().unwrap(), 8);
        match play::Clientbound::decode(9, r.rest()).unwrap() {
            play::Clientbound::BlockUpdate(b) => b.state,
            other => panic!("{other:?}"),
        }
    };
    // chest's first state: 5543 in 26.4, 3987 in 26.2; grass_block 8 in both.
    assert_eq!(update(5543), 3987);
    assert_eq!(update(8), 8);
    // poplar_log axis=y (167, new in 26.3) shows as birch_log axis=y (146 in 26.4, 143 in 26.2).
    assert_eq!(update(167), 143);
    // shelf_mushroom (11640, new in 26.3) is solid: it shows as a brown_mushroom_block (9913 in 26.4, 7766 in
    // 26.2), not as the brown mushroom players would fall through.
    assert_eq!(update(11640), 7766);
}

#[test]
fn items_take_the_clients_ids_and_stand_ins() {
    let s = in_play();
    let slot = |item: i32| {
        let p = play::Clientbound::SetCursorItem(play::SetCursorItem {
            item: Some(Stack::new(item, 3)),
        });
        let sent = s.clientbound(&p.encode()).unwrap().unwrap();
        let mut r = Reader::new(&sent);
        r.varint().unwrap();
        let mut payload = Reader::new(r.rest());
        Slot::read(&mut payload).unwrap().unwrap().item
    };
    // diamond: 1035 in 26.4, 926 in 26.2.
    assert_eq!(slot(1035), 926);
    // poplar_planks (84, new in 26.3) shows as birch_planks (77 in 26.4, 65 in 26.2).
    assert_eq!(slot(84), 65);
    // ocean_monument_map (1263, new in 26.3) is a filled map: filled_map (1262 in 26.4, 1133 in 26.2).
    assert_eq!(slot(1263), 1133);
}

/// Every client through 1.21.6 was disconnected by the first equipment with a component ("NBT at byte 1"):
/// 1.21.6's step read the stacks, already in the client's ids, as pinned ones.
#[test]
fn equipment_with_components_reaches_every_older_client() {
    use crate::item::Component;
    let mut hat = Stack::new(1035, 1);
    hat.added.push((
        component::CUSTOM_NAME,
        Component::Text(Tag::String("Santa Hat".into())),
    ));
    hat.added
        .push((component::ENCHANTMENT_GLINT_OVERRIDE, Component::Bool(true)));
    let p = play::Clientbound::SetEquipment(play::SetEquipment {
        id: 4,
        slots: vec![(0, Some(hat.clone())), (5, Some(hat))],
    });
    for v in ServerVersion::ALL {
        if v == ServerVersion::Current || v.at_most(ServerVersion::V1_20_3) {
            continue;
        }
        let s = ClientSession::in_play(v);
        let sent = s.clientbound(&p.encode());
        assert!(matches!(sent, Ok(Some(_))), "{v:?}: {sent:?}");
    }
}

#[test]
fn an_entity_the_client_lacks_is_not_spawned() {
    let s = in_play();
    let add = |kind: i32| {
        play::Clientbound::AddEntity(play::AddEntity {
            id: 5,
            uuid: 1,
            kind,
            position: [0.0; 3],
            velocity: [0.0; 3],
            pitch: 0,
            yaw: 0,
            head_yaw: 0,
            data: 0,
        })
        .encode()
    };
    // cushion (33, new in 26.3) has no stand-in; poplar_boat (108) sails as birch_boat (12).
    assert_eq!(s.clientbound(&add(33)).unwrap(), None);
    let sent = s.clientbound(&add(108)).unwrap().unwrap();
    let mut r = Reader::new(&sent);
    // add_entity: 1 in both.
    assert_eq!(r.varint().unwrap(), 1);
    match play::Clientbound::decode(1, r.rest()).unwrap() {
        play::Clientbound::AddEntity(e) => assert_eq!(e.kind, 12),
        other => panic!("{other:?}"),
    }
}

#[test]
fn a_creative_slot_from_the_client_takes_the_pinned_item() {
    let s = in_play();
    // set_creative_mode_slot: 26.2's 56 is 26.4's 57. Slot 36, three diamonds (926 in 26.2), no components.
    let mut w = Writer::new();
    w.i16(36);
    crate::item::DelimitedSlot::write(&Some(Stack::new(926, 3)), &mut w);
    let (id, payload) = s.serverbound(56, w.data).unwrap().unwrap();
    assert_eq!(id, packet_ids::play::serverbound::SET_CREATIVE_MODE_SLOT);
    match play::Serverbound::decode(id, &payload).unwrap() {
        play::Serverbound::SetCreativeModeSlot(p) => {
            assert_eq!(p.item.map(|i| (i.item, i.count)), Some((1035, 3)));
        }
        other => panic!("{other:?}"),
    }
}

/// A client through 1.21.5 has no synchronised direction on hanging entities (1.21.6 added it at index 8):
/// an item frame's rotation (26.3's field 10) is its field 9 again and the direction is not sent. A real
/// 1.21.5 client left with "Invalid entity data item type for field 8" at the first item frame with an item.
#[test]
fn a_hanging_entitys_direction_is_not_sent_to_a_client_through_1_21_5() {
    let add = play::Clientbound::AddEntity(play::AddEntity {
        id: 469,
        uuid: 99,
        kind: entity::ITEM_FRAME,
        position: [85.5, 45.0, 69.5],
        velocity: [0.0; 3],
        pitch: 0,
        yaw: 0,
        head_yaw: 0,
        data: 1,
    });
    let data = play::Clientbound::SetEntityData(play::SetEntityData {
        id: 469,
        values: vec![
            (8, serializer::DIRECTION, Value::Id(1)),
            (10, serializer::INT, Value::Int(3)),
        ],
    });
    for (version, tail) in [
        // 1.21.6 has the direction: the rotation stays at 10.
        (ServerVersion::V1_21_6, &[10, 1, 3, 0xff][..]),
        // Entity id 469 as a VarInt, the rotation at 9 (an int, serializer 1), the end marker: nothing else.
        (ServerVersion::V1_21_5, &[0xd5, 0x03, 9, 1, 3, 0xff][..]),
        (ServerVersion::V1_21_4, &[0xd5, 0x03, 9, 1, 3, 0xff][..]),
        (ServerVersion::V1_21_1, &[0xd5, 0x03, 9, 1, 3, 0xff][..]),
        (ServerVersion::V1_20_6, &[0xd5, 0x03, 9, 1, 3, 0xff][..]),
    ] {
        let s = ClientSession::in_play(version);
        s.clientbound(&add.encode()).unwrap().unwrap();
        let sent = s.clientbound(&data.encode()).unwrap().unwrap();
        assert!(sent.ends_with(tail), "{version:?}: {sent:?}");
    }
}

/// 26.1's `spectate_entity` is its id 62 (the packets report: sign_update 61, spectate_entity 62, swing 63);
/// 26.3 has it as `spectator_action` at 63 (by network id, sign_update at 62).
#[test]
fn a_26_1_client_spectating_an_entity_reaches_the_server_by_network_id() {
    let s = ClientSession::in_play(ServerVersion::V26_1);
    s.entities.lock().unwrap().insert(7, (0, 0x42));
    let mut w = Writer::new();
    w.uuid(0x42);
    let (id, payload) = s.serverbound(62, w.data).unwrap().unwrap();
    assert_eq!(id, 63);
    // OptVarInt: the network id plus one.
    assert_eq!(payload, [8]);
    // An entity the client was never told of is dropped.
    let mut w = Writer::new();
    w.uuid(0x43);
    assert_eq!(s.serverbound(62, w.data).unwrap(), None);
    // The ids around it keep their numbers: 26.1's sign_update (61) is the pinned 62.
    assert_eq!(
        ServerVersion::V26_1.serverbound_id_up(State::Play, 61),
        Some(62)
    );
}

/// A real 1.20.6, 1.21.4 or 1.21.8 client given an absorption effect left with "Invalid entity data item type
/// for field 17 ... old=0(Byte), new=4.0(Float)": 26.3's Avatar has the main hand (15) and the skin parts (16),
/// its Player the absorption (17), the score (18) and the shoulders (19, 20); through 1.21.8 the Player has the
/// absorption (15), the score (16), the skin parts (17), the main hand (18) and the shoulders (19, 20, NBTs).
/// The local player is never sent an add_entity, so it is told apart by the login's entity id.
#[test]
fn a_player_s_own_fields_move_back_for_clients_through_1_21_8() {
    let login = play::Clientbound::Login(play::Login {
        player_id: 7,
        hardcore: false,
        levels: vec!["minecraft:overworld".into()],
        max_players: 20,
        chunk_radius: 10,
        simulation_distance: 8,
        reduced_debug_info: false,
        show_death_screen: true,
        limited_crafting: false,
        spawn: play::SpawnInfo {
            dimension_type: 0,
            dimension: "minecraft:overworld".into(),
            game_type: 1,
            previous_game_type: None,
            flat: true,
            last_death: None,
            portal_cooldown: 0,
            sea_level: 63,
        },
        online_mode: true,
        enforces_secure_chat: false,
    });
    let add = play::Clientbound::AddEntity(play::AddEntity {
        id: 9,
        uuid: 1,
        kind: entity::PLAYER,
        position: [0.0; 3],
        velocity: [0.0; 3],
        pitch: 0,
        yaw: 0,
        head_yaw: 0,
        data: 0,
    });
    let data = |id| {
        play::Clientbound::SetEntityData(play::SetEntityData {
            id,
            values: vec![
                (15, serializer::HUMANOID_ARM, Value::Id(1)),
                (16, serializer::BYTE, Value::Byte(0x7f)),
                (17, serializer::FLOAT, Value::Float(4.0)),
                (18, serializer::INT, Value::Int(5)),
                (19, serializer::OPTIONAL_UNSIGNED_INT, Value::Id(0)),
                (20, serializer::OPTIONAL_UNSIGNED_INT, Value::Id(0)),
            ],
        })
    };
    for version in [
        ServerVersion::V1_21_8,
        ServerVersion::V1_21_4,
        ServerVersion::V1_20_6,
    ] {
        let s = ClientSession::in_play(version);
        s.clientbound(&login.encode()).unwrap();
        s.clientbound(&add.encode()).unwrap();
        // main hand 18 (byte), skin parts 17 (byte), absorption 15 (float 4.0), score 16 (VarInt); then the
        // shoulders (19, 20), which carry no parrot: serializer 16 and an empty compound (0x0a, its end 0).
        let tail = [
            18, 0, 1, 17, 0, 0x7f, 15, 3, 0x40, 0x80, 0, 0, 16, 1, 5, 19, 16, 0x0a, 0, 20, 16,
            0x0a, 0, 0xff,
        ];
        for id in [7u8, 9] {
            let sent = s
                .clientbound(&data(i32::from(id)).encode())
                .unwrap()
                .unwrap();
            assert!(
                sent.ends_with(&[&[id][..], &tail[..]].concat()),
                "{version:?} {id}: {sent:?}"
            );
        }
    }
}

/// 1.21.10, 1.21.11 and 26.1 clients lack what 26.3 added: a new item or entity shows as its nearest older
/// equivalent (the way 26.2's and 1.21.8's tables do), not as nothing.
#[test]
fn a_1_21_10_to_26_1_client_is_shown_stand_ins_for_what_26_3_added() {
    for (version, planks, map) in [
        (ServerVersion::V1_21_10, 38, 1104),
        (ServerVersion::V1_21_11, 38, 1104),
        (ServerVersion::V26_1, 38, 1105),
    ] {
        let s = ClientSession::in_play(version);
        let slot = |item: i32| {
            let p = play::Clientbound::SetCursorItem(play::SetCursorItem {
                item: Some(Stack::new(item, 1)),
            });
            let sent = s.clientbound(&p.encode()).unwrap().unwrap();
            let mut r = Reader::new(&sent);
            r.varint().unwrap();
            let mut payload = Reader::new(r.rest());
            Slot::read(&mut payload).unwrap().unwrap().item
        };
        // poplar_planks (84) is birch_planks, ocean_monument_map (1263) a filled_map
        assert_eq!(slot(84), planks, "{version:?}");
        assert_eq!(slot(1263), map, "{version:?}");
        let add = |kind: i32| {
            play::Clientbound::AddEntity(play::AddEntity {
                id: 5,
                uuid: 1,
                kind,
                position: [0.0; 3],
                velocity: [0.0; 3],
                pitch: 0,
                yaw: 0,
                head_yaw: 0,
                data: 0,
            })
            .encode()
        };
        // poplar_boat (108) sails as birch_boat (12); cushion (33) has no stand-in.
        let sent = s.clientbound(&add(108)).unwrap().unwrap();
        let mut r = Reader::new(&sent);
        r.varint().unwrap();
        assert_eq!(play::AddEntity::read(&mut r).unwrap().kind, 12);
        assert_eq!(s.clientbound(&add(33)).unwrap(), None);
    }
}

/// `SoundSource.UI` (ordinal 10) first exists in 1.21.6: `FriendlyByteBuf.readEnum(SoundSource.class)` of
/// `ClientboundSoundPacket`, `ClientboundSoundEntityPacket` and `ClientboundStopSoundPacket` indexes
/// `getEnumConstants()` and throws for it on 1.21.5 and older, so those clients get `master` (0) instead.
#[test]
fn the_ui_sound_source_is_master_for_a_client_before_1_21_6() {
    let sound = |source| {
        play::Clientbound::Sound(play::Sound {
            sound: (-1, Some(("minecraft:ui.button.click".into(), None))),
            source,
            x: 1,
            y: 2,
            z: 3,
            volume: 1.0,
            pitch: 1.0,
            seed: 7,
        })
        .encode()
    };
    let entity = |source| {
        play::Clientbound::SoundEntity(play::SoundEntity {
            sound: (-1, Some(("minecraft:ui.button.click".into(), None))),
            source,
            id: 4,
            volume: 1.0,
            pitch: 1.0,
            seed: 7,
        })
        .encode()
    };
    let stop = |source| {
        play::Clientbound::StopSound(play::StopSound {
            source: Some(source),
            sound: None,
        })
        .encode()
    };
    for (version, expected) in [
        (ServerVersion::V1_20_2, 0),
        (ServerVersion::V1_20_3, 0),
        (ServerVersion::V1_20_6, 0),
        (ServerVersion::V1_21_1, 0),
        (ServerVersion::V1_21_3, 0),
        (ServerVersion::V1_21_4, 0),
        (ServerVersion::V1_21_5, 0),
        (ServerVersion::V1_21_6, 10),
        (ServerVersion::V1_21_11, 10),
    ] {
        let s = ClientSession::in_play(version);
        let read = |packet: Vec<u8>| {
            let sent = s.clientbound(&packet).unwrap().unwrap();
            let mut r = Reader::new(&sent);
            r.varint().unwrap();
            Reader::new(r.rest()).rest().to_vec()
        };
        let body = read(sound(10));
        let mut r = Reader::new(&body);
        let _holder = r.varint().unwrap();
        let _location = r.string(32767).unwrap();
        let _range = r.bool().unwrap();
        assert_eq!(r.varint().unwrap(), expected, "sound {version:?}");
        let body = read(entity(10));
        let mut r = Reader::new(&body);
        let _holder = r.varint().unwrap();
        let _location = r.string(32767).unwrap();
        let _range = r.bool().unwrap();
        assert_eq!(r.varint().unwrap(), expected, "sound_entity {version:?}");
        let body = read(stop(10));
        assert_eq!(body, [1, expected as u8], "stop_sound {version:?}");
        // A source the client has stays as it is.
        let body = read(stop(7));
        assert_eq!(body, [1, 7], "stop_sound {version:?}");
    }
}

/// A wolf variant is a registry-or-inline holder (the id plus one) for 1.21 to 1.21.4 and the id for the
/// rest: variant 2 ends the entity data as 3 or as 2.
#[test]
fn a_wolf_variant_is_a_holder_for_a_client_through_1_21_4() {
    let data = play::Clientbound::SetEntityData(play::SetEntityData {
        id: 9,
        values: vec![(22, serializer::WOLF_VARIANT, Value::Id(2))],
    })
    .encode();
    for (version, tail) in [
        (ServerVersion::V1_21_4, &[3, 0xff][..]),
        (ServerVersion::V1_21_3, &[3, 0xff][..]),
        (ServerVersion::V1_21_1, &[3, 0xff][..]),
        (ServerVersion::V1_21_5, &[2, 0xff][..]),
        (ServerVersion::V1_20_6, &[2, 0xff][..]),
    ] {
        let s = ClientSession::in_play(version);
        let sent = s.clientbound(&data).unwrap().unwrap();
        assert!(sent.ends_with(tail), "{version:?}: {sent:?}");
    }
}

/// An explosion's particle goes through the explode step, which reads it back in the client's layout and writes
/// it again: for a client through 1.21.8 `dragon_breath`, `effect`, `instant_effect` and `flash` carry no options
/// there either, so the sound after the particle stays where the client reads it.
#[test]
fn an_explosion_particle_keeps_no_options_for_a_client_through_1_21_8() {
    use crate::entity_data::ParticleData as D;
    let send = |version, particle| {
        let packet = play::Clientbound::Explode(play::Explode {
            center: [1.0, 2.0, 3.0],
            radius: 3.0,
            block_count: 0,
            particle: Some(particle),
            sound: Some((-1, Some(("minecraft:entity.generic.explode".into(), None)))),
            block_particles: Vec::new(),
        })
        .encode();
        let s = ClientSession::in_play(version);
        s.clientbound(&packet).unwrap().unwrap()
    };
    for version in [ServerVersion::V1_21_5, ServerVersion::V1_21_8] {
        // A particle without options, as the reference: a one-byte id between the knockback flag and the sound.
        let reference = send(
            version,
            Particle {
                id: particle_type::EXPLOSION,
                data: None,
            },
        );
        for (id, data) in [
            (particle_type::DRAGON_BREATH, D::Scalar(1.0)),
            (particle_type::EFFECT, D::ColorPower(0x1122_3344, 1.0)),
            (
                particle_type::INSTANT_EFFECT,
                D::ColorPower(0x1122_3344, 1.0),
            ),
            (particle_type::FLASH, D::Color(0x1122_3344)),
        ] {
            let sent = send(
                version,
                Particle {
                    id,
                    data: Some(data),
                },
            );
            assert_eq!(sent.len(), reference.len(), "{version:?} {id}: {sent:?}");
            // everything after the particle id is the sound, which must come out whole
            let sound = &reference[27..];
            assert!(sent.ends_with(sound), "{version:?} {id}: {sent:?}");
        }
    }
}

/// Every particle with options, written for the clients before 1.21.2 (1.20.5 to 1.21.1 read the same bytes)
/// as their `ParticleTypes` read them, checked against the 1.20.6 and 1.21.1 client jars: the particle follows the
/// count, dust colours are three floats, `entity_effect` is one ARGB int, and `effect`, `instant_effect`,
/// `dragon_breath` and `flash` carry nothing. A particle they lack (`block_crumble`, `tinted_leaves`, `trail`)
/// is not sent. Each tail is the count (1), the particle's id and its options.
#[test]
fn an_explode_for_a_1_21_11_client_takes_its_particle_and_sound_ids() {
    use crate::adapter::ids::{self, Way};
    use crate::entity_data::ParticleData as D;
    let packet = play::Clientbound::Explode(play::Explode {
        center: [1.0, 2.0, 3.0],
        radius: 3.0,
        block_count: 0,
        // 26.4's falling_dust (37) and entity.generic.explode (501).
        particle: Some(crate::entity_data::Particle {
            id: 37,
            data: Some(D::State(1000)),
        }),
        sound: Some((501, None)),
        block_particles: Vec::new(),
    })
    .encode();
    let s = ClientSession::in_play(ServerVersion::V1_21_11);
    let sent = s.clientbound(&packet).unwrap().unwrap();
    let mut r = Reader::new(&sent);
    r.varint().unwrap(); // the packet id
    r.f64().unwrap();
    r.f64().unwrap();
    r.f64().unwrap();
    r.f32().unwrap(); // the radius
    r.i32().unwrap(); // the block count
    assert!(!r.bool().unwrap()); // no knockback
    // Back up through 1.21.11's numbering: the ids written must be its own.
    let _up = ids::renumbering(ServerVersion::V1_21_11.ids().unwrap(), Way::Up);
    let particle = Particle::read(&mut r).unwrap();
    assert_eq!(particle.id, 37);
    assert_eq!(particle.data, Some(D::State(1000)));
    let sound = play::SoundHolder::read(&mut r).unwrap();
    assert_eq!(sound, (501, None));
}

#[test]
fn an_explode_for_a_1_21_1_client_takes_its_particle_and_sound_ids() {
    let packet = play::Clientbound::Explode(play::Explode {
        center: [1.0, 2.0, 3.0],
        radius: 2.0,
        block_count: 0,
        particle: Some(Particle { id: 30, data: None }),
        sound: Some((501, None)),
        block_particles: Vec::new(),
    })
    .encode();
    let s = ClientSession::in_play(ServerVersion::V1_21_1);
    let sent = s.clientbound(&packet).unwrap().unwrap();
    let mut r = Reader::new(&sent);
    r.varint().unwrap(); // the packet id, in 1.21.1's numbering
    r.f64().unwrap();
    r.f64().unwrap();
    r.f64().unwrap();
    r.f32().unwrap(); // strength
    assert_eq!(r.varint().unwrap(), 0); // no block records
    r.f32().unwrap();
    r.f32().unwrap();
    r.f32().unwrap(); // no motion
    assert_eq!(r.varint().unwrap(), 0); // block interaction
    // 1.21.1 numbers: explosion 22 (30 pinned), generic.explode 576 (501 pinned).
    assert_eq!((r.varint().unwrap(), r.varint().unwrap()), (22, 22));
    assert_eq!(r.varint().unwrap(), 577); // the sound, by id + 1
}

#[test]
fn particles_with_options_are_written_as_1_20_6_and_1_21_1_read_them() {
    use crate::entity_data::ParticleData as D;
    let cases: [(i32, D, Option<&str>); 16] = [
        (1, D::State(1), Some(concat!("00000001", "01", "01"))),
        (2, D::State(1), Some(concat!("00000001", "02", "01"))),
        (37, D::State(1), Some(concat!("00000001", "1c", "01"))),
        (121, D::State(1), Some(concat!("00000001", "69", "01"))),
        (125, D::State(1), None),
        (
            28,
            D::Color(0x1122_3344),
            Some(concat!("00000001", "14", "11223344")),
        ),
        (47, D::Color(0x1122_3344), None),
        (53, D::Color(0x1122_3344), Some(concat!("00000001", "27"))),
        (
            21,
            D::ColorScale(0x0011_2233, 1.0),
            Some(concat!(
                "00000001", "0d", "3d888889", "3e088889", "3e4ccccd", "3f800000"
            )),
        ),
        (
            22,
            D::ColorScale2(0x0011_2233, 0x0044_5566, 1.0),
            Some(concat!(
                "00000001", "0e", "3d888889", "3e088889", "3e4ccccd", "3e888889", "3eaaaaab",
                "3ecccccd", "3f800000"
            )),
        ),
        (
            23,
            D::ColorPower(0x1122_3344, 1.0),
            Some(concat!("00000001", "0f")),
        ),
        (
            57,
            D::ColorPower(0x1122_3344, 1.0),
            Some(concat!("00000001", "2b")),
        ),
        (15, D::Scalar(1.0), Some(concat!("00000001", "07"))),
        (
            49,
            D::Scalar(0.5),
            Some(concat!("00000001", "23", "3f000000")),
        ),
        (115, D::Delay(3), Some(concat!("00000001", "63", "03"))),
        (60, D::Trail([1.0, 2.0, 3.0], 0x1122_3344, 20), None),
    ];
    for version in [ServerVersion::V1_20_6, ServerVersion::V1_21_1] {
        for (id, data, tail) in &cases {
            let packet = play::Clientbound::LevelParticles(play::LevelParticles {
                particle: Particle {
                    id: *id,
                    data: Some(data.clone()),
                },
                override_limiter: false,
                always_show: false,
                pos: [0.0; 3],
                dist: [0.0; 3],
                max_speed: [0.0; 3],
                count: 1,
                randomization: 0,
            })
            .encode();
            let s = ClientSession::in_play(version);
            let sent = s.clientbound(&packet).unwrap();
            let hex = sent.map(|b| b.iter().map(|x| format!("{x:02x}")).collect::<String>());
            match (tail, hex) {
                (Some(tail), Some(hex)) => {
                    // packet id, long distance flag, 3 doubles, 4 floats: 1 + 1 + 24 + 16 bytes of 2 digits
                    assert!(hex.starts_with("2900"), "{version:?} {id}: {hex}");
                    assert_eq!(&hex[(1 + 1 + 24 + 16) * 2..], *tail, "{version:?} {id}");
                }
                (None, None) => {}
                (tail, hex) => panic!("{version:?} {id}: {hex:?}, expected {tail:?}"),
            }
        }
    }
}

/// 1.21.9 gave `effect`, `instant_effect` and `dragon_breath` their options and `flash` its colour; 1.21.8 and
/// older read none (1.21.5 and 1.21.8 shown, as numbered there).
#[test]
fn effect_and_flash_options_start_with_1_21_9() {
    use crate::entity_data::ParticleData as D;
    let send = |version, id, data| {
        let packet = play::Clientbound::LevelParticles(play::LevelParticles {
            particle: Particle {
                id,
                data: Some(data),
            },
            override_limiter: false,
            always_show: false,
            pos: [0.0; 3],
            dist: [0.0; 3],
            max_speed: [0.0; 3],
            count: 1,
            randomization: 0,
        })
        .encode();
        let s = ClientSession::in_play(version);
        let sent = s.clientbound(&packet).unwrap().unwrap();
        sent[sent.len() - 4..].to_vec()
    };
    let power = D::ColorPower(0x1122_3344, 1.0);
    let tail = |version, id, data| {
        let t = send(version, id, data);
        t.iter().map(|x| format!("{x:02x}")).collect::<String>()
    };
    // plain: the count and the particle id are the last bytes; with options the colour and power follow
    assert_eq!(tail(ServerVersion::V1_21_5, 23, power.clone()), "0000010f");
    assert_eq!(tail(ServerVersion::V1_21_8, 15, D::Scalar(1.0)), "00000107");
    assert_eq!(tail(ServerVersion::V1_21_8, 53, D::Color(7)), "00000129");
    assert_eq!(tail(ServerVersion::V1_21_10, 23, power), "3f800000");
    assert_eq!(tail(ServerVersion::V1_21_10, 53, D::Color(7)), "00000007");
}

/// 26.2 and older read a decorated pot's `sherds` as a list of the four item ids (26.3: a compound of
/// stack templates).
#[test]
fn a_decorated_pot_update_has_its_sherds_as_a_list_for_26_2_and_older() {
    use horizon_core::nbt::{Compound, JavaString};
    let text = |s: &str| Tag::String(JavaString::from(s));
    let mut front = Compound::new();
    front.insert(
        JavaString::from("id"),
        text("minecraft:angler_pottery_sherd"),
    );
    let mut sides = Compound::new();
    sides.insert(JavaString::from("front"), Tag::Compound(front));
    let mut root = Compound::new();
    root.insert(JavaString::from("sherds"), Tag::Compound(sides));
    let update = play::Clientbound::BlockEntityData(play::BlockEntityData {
        pos: [1, 64, 2],
        kind: 41,
        tag: Tag::Compound(root),
    })
    .encode();
    let list = Tag::List(vec![
        text("minecraft:brick"),
        text("minecraft:brick"),
        text("minecraft:brick"),
        text("minecraft:angler_pottery_sherd"),
    ]);
    for version in [
        ServerVersion::V26_2,
        ServerVersion::V26_1,
        ServerVersion::V1_21_11,
        ServerVersion::V1_21_5,
        ServerVersion::V1_20_6,
    ] {
        let s = ClientSession::in_play(version);
        let sent = s.clientbound(&update).unwrap().unwrap();
        let mut r = Reader::new(&sent);
        r.varint().unwrap();
        let tag = play::BlockEntityData::read(&mut r).unwrap().tag;
        let Tag::Compound(root) = tag else {
            panic!("{version:?}")
        };
        assert_eq!(
            root.get(&JavaString::from("sherds")),
            Some(&list),
            "{version:?}"
        );
    }
    // a 26.3 client reads the compound
    let s = ClientSession::in_play(ServerVersion::Current);
    assert_eq!(s.clientbound(&update).unwrap().unwrap(), update);
}

/// 1.21.4 added the duration to the trail particle's options (TargetColorParticleOption, 1.21.2 and
/// 1.21.3: a target and a colour only).
#[test]
fn a_trail_particle_has_no_duration_for_a_1_21_3_client() {
    use crate::entity_data::ParticleData;
    let trail = play::Clientbound::LevelParticles(play::LevelParticles {
        particle: Particle {
            id: 60,
            data: Some(ParticleData::Trail([1.5, 2.0, 3.0], 9, 40)),
        },
        override_limiter: false,
        always_show: false,
        pos: [0.0; 3],
        dist: [0.0; 3],
        max_speed: [0.0; 3],
        count: 1,
        randomization: 0,
    })
    .encode();
    for (version, tail) in [
        (ServerVersion::V1_21_3, &[0, 0, 0, 9][..]),
        (ServerVersion::V1_21_4, &[0, 0, 0, 9, 40][..]),
    ] {
        let s = ClientSession::in_play(version);
        let sent = s.clientbound(&trail).unwrap().unwrap();
        assert!(sent.ends_with(tail), "{version:?}: {sent:?}");
    }
}

/// Before 26.3, even a cushion that was never spawned can receive metadata. Those clients
/// disconnect on serializer 43, while newer clients need it to show the cushion's colour.
#[test]
fn dye_colour_reaches_clients_from_26_3_onward() {
    let data = play::Clientbound::SetEntityData(play::SetEntityData {
        id: 5,
        values: vec![
            (8, serializer::DYE_COLOR, Value::Id(14)),
            (0, serializer::BYTE, Value::Byte(0)),
        ],
    })
    .encode();
    let red = &[5, 8, 43, 14, 0, 0, 0, 0xff][..];
    let flags_only = &[5, 0, 0, 0, 0xff][..];
    for (version, expected) in [
        (ServerVersion::Current, red),
        (ServerVersion::V26_4, red),
        (ServerVersion::V26_3, red),
        (ServerVersion::V26_2, flags_only),
        (ServerVersion::V1_21_11, flags_only),
        (ServerVersion::V1_21_5, flags_only),
        (ServerVersion::V1_20_6, flags_only),
    ] {
        let sent = ClientSession::in_play(version)
            .clientbound(&data)
            .unwrap()
            .unwrap();
        let mut r = Reader::new(&sent);
        r.varint().unwrap(); // packet id
        assert_eq!(r.rest(), expected, "{version:?}");
    }
}

/// 1.21.2 split `boat` and `chest_boat` into one type per wood; a client through 1.21.1 knows the two
/// types (10 and 17) and takes the wood from entity data index 11 (Boat.Type's ordinal), where the
/// paddles and the bubble time move up by one.
#[test]
fn a_boat_of_any_wood_is_the_plain_boat_with_its_wood_for_a_client_through_1_21_1() {
    use packet_ids::play::clientbound as cb;
    let add = |kind: i32| {
        play::Clientbound::AddEntity(play::AddEntity {
            id: 5,
            uuid: 1,
            kind,
            position: [0.0; 3],
            velocity: [0.0; 3],
            pitch: 0,
            yaw: 0,
            head_yaw: 0,
            data: 0,
        })
        .encode()
    };
    // (pinned type, the client's type, the wood)
    let cases = [
        (entity::ACACIA_BOAT, 10, 4),
        (entity::BAMBOO_RAFT, 10, 8),
        (entity::OAK_BOAT, 10, 0),
        (97, 10, 2),  // pale_oak_boat, a birch to this client
        (98, 17, 2),  // pale_oak_chest_boat
        (108, 10, 2), // poplar_boat
        (109, 17, 2), // poplar_chest_boat
        (entity::ACACIA_CHEST_BOAT, 17, 4),
        (entity::BAMBOO_CHEST_RAFT, 17, 8),
        (entity::OAK_CHEST_BOAT, 17, 0),
    ];
    for version in [ServerVersion::V1_21_1, ServerVersion::V1_20_6] {
        let data_id = version
            .clientbound_id_down(State::Play, cb::SET_ENTITY_DATA)
            .unwrap() as u8;
        for (pinned, old, wood) in cases {
            let s = ClientSession::in_play(version);
            let all = s.clientbound_all(&add(pinned)).unwrap();
            assert_eq!(all.len(), 2, "{version:?} {pinned}");
            let (main, extra) = (&all[0], &all[1]);
            let mut r = Reader::new(main);
            r.varint().unwrap();
            let spawned = play::AddEntity::read(&mut r).unwrap();
            assert_eq!(spawned.kind, old, "{version:?} {pinned}");
            // entity 5; index 11, serializer 1 (int), the wood, the end marker
            assert_eq!(*extra, [data_id, 5, 11, 1, wood as u8, 0xff]);
            // the paddles (11, 12) and the bubble time (13) take 1.21.1's indexes 12 to 14
            let paddles = play::Clientbound::SetEntityData(play::SetEntityData {
                id: 5,
                values: vec![
                    (11, serializer::BOOLEAN, Value::Bool(true)),
                    (13, serializer::INT, Value::Int(7)),
                ],
            })
            .encode();
            let sent = s.clientbound_all(&paddles).unwrap();
            assert_eq!(sent, [[data_id, 5, 12, 8, 1, 14, 1, 7, 0xff]]);
        }
    }
    // a 1.21.2 client has every wood as it is
    let s = ClientSession::in_play(ServerVersion::V1_21_3);
    assert_eq!(
        s.clientbound_all(&add(entity::ACACIA_BOAT)).unwrap().len(),
        1
    );
}

/// A client through 1.21.4 takes an orb's value from `add_experience_orb` (id 2), not from entity data:
/// the add waits for the data that follows it.
#[test]
fn an_experience_orb_is_added_with_its_value_for_a_client_through_1_21_4() {
    let add = play::Clientbound::AddEntity(play::AddEntity {
        id: 41,
        uuid: 7,
        kind: EXPERIENCE_ORB,
        position: [1.0, 2.0, -3.0],
        velocity: [0.0; 3],
        pitch: 0,
        yaw: 0,
        head_yaw: 0,
        data: 0,
    })
    .encode();
    let data = play::Clientbound::SetEntityData(play::SetEntityData {
        id: 41,
        values: vec![(8, serializer::INT, Value::Int(7))],
    })
    .encode();
    let orb = |value: u8| {
        let mut w = Writer::new();
        w.varint(2);
        w.varint(41);
        for v in [1.0, 2.0, -3.0] {
            w.f64(v);
        }
        w.bytes(&[0, value]);
        w.data
    };
    for version in [
        ServerVersion::V1_21_4,
        ServerVersion::V1_21_1,
        ServerVersion::V1_20_6,
    ] {
        let s = ClientSession::in_play(version);
        assert!(s.clientbound_all(&add).unwrap().is_empty());
        assert_eq!(s.clientbound_all(&data).unwrap(), [orb(7)], "{version:?}");
        // with no data after it, another packet shows it with the value 0 first
        assert!(s.clientbound_all(&add).unwrap().is_empty());
        let gone = play::Clientbound::RemoveEntities(play::RemoveEntities { ids: vec![41] });
        let sent = s.clientbound_all(&gone.encode()).unwrap();
        assert_eq!(sent.len(), 2, "{version:?}");
        assert_eq!(sent[0], orb(0));
        // the data of another entity passes, and the orb still waits for its own
        let other = play::Clientbound::SetEntityData(play::SetEntityData {
            id: 99,
            values: vec![(8, serializer::INT, Value::Int(1))],
        })
        .encode();
        assert!(s.clientbound_all(&add).unwrap().is_empty());
        assert_eq!(s.clientbound_all(&other).unwrap().len(), 1, "{version:?}");
        assert_eq!(s.clientbound_all(&data).unwrap(), [orb(7)], "{version:?}");
    }
    // 1.21.5 and later have it as entity data: nothing waits
    let s = ClientSession::in_play(ServerVersion::V1_21_5);
    assert!(s.clientbound(&add).unwrap().is_some());
}

/// Other entities' data does not keep an orb waiting for long: past eight of them, the next shows the orb
/// with the value 0 first, so a burst of entity data alone cannot hide it.
#[test]
fn an_orb_waits_past_a_bounded_number_of_other_entities_data() {
    let add = play::Clientbound::AddEntity(play::AddEntity {
        id: 41,
        uuid: 7,
        kind: EXPERIENCE_ORB,
        position: [1.0, 2.0, -3.0],
        velocity: [0.0; 3],
        pitch: 0,
        yaw: 0,
        head_yaw: 0,
        data: 0,
    })
    .encode();
    let data = |id: i32, value: i32| {
        play::Clientbound::SetEntityData(play::SetEntityData {
            id,
            values: vec![(8, serializer::INT, Value::Int(value))],
        })
        .encode()
    };
    let orb = |value: u8| {
        let mut w = Writer::new();
        w.varint(2);
        w.varint(41);
        for v in [1.0, 2.0, -3.0] {
            w.f64(v);
        }
        w.bytes(&[0, value]);
        w.data
    };
    let s = ClientSession::in_play(ServerVersion::V1_21_4);
    assert!(s.clientbound_all(&add).unwrap().is_empty());
    for _ in 0..8 {
        assert_eq!(s.clientbound_all(&data(99, 1)).unwrap().len(), 1);
    }
    let sent = s.clientbound_all(&data(99, 1)).unwrap();
    assert_eq!(sent.len(), 2, "{sent:?}");
    assert_eq!(sent[0], orb(0));
    // a new orb waits afresh
    assert!(s.clientbound_all(&add).unwrap().is_empty());
    assert_eq!(s.clientbound_all(&data(99, 1)).unwrap().len(), 1);
    assert_eq!(s.clientbound_all(&data(41, 7)).unwrap(), [orb(7)]);
}

/// `ClientboundCooldownPacket` is `ByteBufCodecs.registry(Registries.ITEM)` and a VarInt in 1.20.5 to
/// 1.21.1 (an `Item`), and a `ResourceLocation` only from 1.21.2: the pinned group (the item's name) reaches
/// the client as that release's own item id.
#[test]
fn a_cooldown_group_reaches_a_1_21_1_client_as_its_item_id() {
    use crate::adapter::{v1_20_6_ids, v1_21_1_ids};
    for (version, names) in [
        (ServerVersion::V1_21_1, v1_21_1_ids::ITEM_NAMES),
        (ServerVersion::V1_20_6, v1_20_6_ids::ITEM_NAMES),
    ] {
        let s = ClientSession::in_play(version);
        let sent = s
            .clientbound(
                &play::Clientbound::Cooldown(play::Cooldown {
                    group: "minecraft:ender_pearl".into(),
                    duration: 20,
                })
                .encode(),
            )
            .unwrap()
            .unwrap();
        let mut r = Reader::new(&sent);
        let id = version
            .clientbound_id_down(State::Play, packet_ids::play::clientbound::COOLDOWN)
            .unwrap();
        assert_eq!(r.varint().unwrap(), id, "{version:?}");
        let item = names.iter().position(|n| *n == "minecraft:ender_pearl");
        assert_eq!(Some(r.varint().unwrap() as usize), item, "{version:?}");
        assert_eq!(r.varint().unwrap(), 20, "{version:?}");
        assert_eq!(r.remaining(), 0, "{version:?}");
    }
}

/// A cooldown group that names no item (a `use_cooldown` group of a data pack) has no id a 1.21.1 client
/// could read: it is not sent, rather than the client dropping the connection over a string.
#[test]
fn a_cooldown_group_that_is_no_item_is_not_sent_to_a_1_21_1_client() {
    for version in [ServerVersion::V1_21_1, ServerVersion::V1_20_6] {
        let s = ClientSession::in_play(version);
        let sent = s
            .clientbound(
                &play::Clientbound::Cooldown(play::Cooldown {
                    group: "mypack:grapple".into(),
                    duration: 20,
                })
                .encode(),
            )
            .unwrap();
        assert_eq!(sent, None, "{version:?}");
    }
}

/// 1.21.1's `ServerPlayer` synchroniser sent the carried stack as `ClientboundContainerSetSlotPacket(-1,
/// stateId, -1, stack)` (the client's `containerMenu.setCarried`); 1.21.2's set_cursor_item replaced it.
#[test]
fn the_cursor_reaches_a_1_21_1_client_as_container_set_slot_minus_one() {
    for version in [ServerVersion::V1_21_1, ServerVersion::V1_20_6] {
        let s = ClientSession::in_play(version);
        let table = crate::adapter::pinned_ids::item::CRAFTING_TABLE;
        let old_item = version.ids().unwrap().item.down(table).unwrap();
        let sent = s
            .clientbound(
                &play::Clientbound::SetCursorItem(play::SetCursorItem {
                    item: Some(Stack::new(table, 3)),
                })
                .encode(),
            )
            .unwrap()
            .unwrap();
        let mut r = Reader::new(&sent);
        let id = version
            .clientbound_id_down(
                State::Play,
                packet_ids::play::clientbound::CONTAINER_SET_SLOT,
            )
            .unwrap();
        assert_eq!(r.varint().unwrap(), id, "{version:?}");
        assert_eq!(r.i8().unwrap(), -1, "{version:?}");
        let _state = r.varint().unwrap();
        assert_eq!(r.i16().unwrap(), -1, "{version:?}");
        assert_eq!(r.varint().unwrap(), 3, "{version:?}");
        assert_eq!(r.varint().unwrap(), old_item, "{version:?}");
        // An empty cursor is sent too: the client's cursor is cleared by it.
        let empty = s
            .clientbound(
                &play::Clientbound::SetCursorItem(play::SetCursorItem { item: None }).encode(),
            )
            .unwrap()
            .unwrap();
        let mut r = Reader::new(&empty);
        assert_eq!(r.varint().unwrap(), id, "{version:?}");
        assert_eq!(r.i8().unwrap(), -1, "{version:?}");
        r.varint().unwrap();
        assert_eq!(r.i16().unwrap(), -1, "{version:?}");
        assert_eq!(r.varint().unwrap(), 0, "{version:?}");
        assert_eq!(r.remaining(), 0, "{version:?}");
    }
}

/// 1.21.1's `Inventory` sent a changed slot as `ClientboundContainerSetSlotPacket(-2, 0, slot, stack)`, which
/// the client puts into its own inventory by index (the same index as 1.21.2's set_player_inventory).
#[test]
fn an_inventory_slot_reaches_a_1_21_1_client_as_container_set_slot_minus_two() {
    for version in [ServerVersion::V1_21_1, ServerVersion::V1_20_6] {
        let s = ClientSession::in_play(version);
        let table = crate::adapter::pinned_ids::item::CRAFTING_TABLE;
        let old_item = version.ids().unwrap().item.down(table).unwrap();
        let sent = s
            .clientbound(
                &play::Clientbound::SetPlayerInventory(play::SetPlayerInventory {
                    slot: 40,
                    item: Some(Stack::new(table, 2)),
                })
                .encode(),
            )
            .unwrap()
            .unwrap();
        let mut r = Reader::new(&sent);
        let id = version
            .clientbound_id_down(
                State::Play,
                packet_ids::play::clientbound::CONTAINER_SET_SLOT,
            )
            .unwrap();
        assert_eq!(r.varint().unwrap(), id, "{version:?}");
        assert_eq!(r.i8().unwrap(), -2, "{version:?}");
        assert_eq!(r.varint().unwrap(), 0, "{version:?}");
        assert_eq!(r.i16().unwrap(), 40, "{version:?}");
        assert_eq!(r.varint().unwrap(), 2, "{version:?}");
        assert_eq!(r.varint().unwrap(), old_item, "{version:?}");
    }
}

/// A freezing splash potion (46) in an inventory slot reaches both clients with no base potion, and with its
/// colour and custom effect. 26.3 also gets the custom name, which 1.21.1 has no field for.
#[test]
fn a_freezing_potion_in_a_slot_keeps_its_colour_effect_and_name() {
    use crate::item::{Component, component::POTION_CONTENTS};
    const SPLASH_POTION: i32 = 1467;
    let contents = |potion: Option<i32>, name: Option<&str>| {
        let mut rest = Writer::new();
        // One effect (5), level 1 for 100 ticks: not ambient, with particles and an icon, hiding none.
        for v in [1, 5, 0, 100] {
            rest.varint(v);
        }
        for v in [false, true, true, false] {
            rest.bool(v);
        }
        rest.bool(name.is_some());
        if let Some(name) = name {
            rest.string(name);
        }
        Component::Potion {
            potion,
            color: Some(0x0011_2233),
            rest: rest.data,
        }
    };
    for (version, name) in [
        (ServerVersion::V26_3, Some("Frost")),
        (ServerVersion::V1_21_1, None),
    ] {
        let mut potion = Stack::new(SPLASH_POTION, 1);
        potion
            .added
            .push((POTION_CONTENTS, contents(Some(46), Some("Frost"))));
        let packet = play::Clientbound::SetPlayerInventory(play::SetPlayerInventory {
            slot: 0,
            item: Some(potion),
        });
        let sent = ClientSession::in_play(version)
            .clientbound(&packet.encode())
            .unwrap()
            .unwrap();
        let mut r = Reader::new(&sent);
        r.varint().unwrap();
        if version == ServerVersion::V1_21_1 {
            // container_set_slot: the window, the state and the slot.
            r.i8().unwrap();
            r.varint().unwrap();
            r.i16().unwrap();
        } else {
            r.varint().unwrap();
        }
        let stack = {
            let _up = ids::renumbering(version.ids().unwrap(), Way::Up);
            Slot::read(&mut r).unwrap().unwrap()
        };
        assert_eq!((stack.item, stack.count), (SPLASH_POTION, 1), "{version:?}");
        assert_eq!(
            stack.component(POTION_CONTENTS),
            Some(&contents(None, name)),
            "{version:?}"
        );
        assert_eq!(r.remaining(), 0, "{version:?}");
    }
}

/// An enchanted stack sent as the cursor or an inventory slot reaches a 1.21.1 client with its enchantments
/// renumbered once: `slot_sync` copies the stack bytes and `down` renumbers them, so mending (the client's 1,
/// 26.3's 2) is neither dropped as the pinned 1 nor sent as another enchantment.
#[test]
fn an_enchanted_cursor_and_inventory_slot_keep_their_enchantments() {
    use crate::item::Component;
    let s = with_enchantments(ServerVersion::V1_21_1);
    let sword = || {
        let mut sword = Stack::new(1050, 1);
        sword.added.push((
            component::ENCHANTMENTS,
            Component::Enchantments(vec![(2, 3)]),
        ));
        sword
    };
    let sent = [
        s.clientbound(
            &play::Clientbound::SetCursorItem(play::SetCursorItem {
                item: Some(sword()),
            })
            .encode(),
        )
        .unwrap()
        .unwrap(),
        s.clientbound(
            &play::Clientbound::SetPlayerInventory(play::SetPlayerInventory {
                slot: 40,
                item: Some(sword()),
            })
            .encode(),
        )
        .unwrap()
        .unwrap(),
    ];
    for (sent, container) in sent.iter().zip([-1, -2]) {
        let mut r = Reader::new(sent);
        let id = ServerVersion::V1_21_1
            .clientbound_id_down(
                State::Play,
                packet_ids::play::clientbound::CONTAINER_SET_SLOT,
            )
            .unwrap();
        assert_eq!(r.varint().unwrap(), id);
        assert_eq!(r.i8().unwrap(), container);
        r.varint().unwrap();
        r.i16().unwrap();
        let stack = {
            let _up = ids::renumbering(ServerVersion::V1_21_1.ids().unwrap(), Way::Up);
            Slot::read(&mut r).unwrap().unwrap()
        };
        assert_eq!(
            stack.component(component::ENCHANTMENTS),
            Some(&Component::Enchantments(vec![(1, 3)])),
            "window {container}"
        );
    }
}
