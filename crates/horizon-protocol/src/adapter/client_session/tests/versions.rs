/// `ClientboundTransferPacket` gained its properties map in 26.4: a 26.3 client gets the host
/// and port alone, and a 26.3 server's packet reads as one with no properties.
#[test]
fn a_transfer_has_properties_from_26_4_on() {
    use crate::packets::configuration::Transfer;
    let transfer = Transfer {
        host: "a.example".into(),
        port: 25566,
        properties: vec![("_id".into(), "x".into())],
    };
    let mut old = Writer::new();
    old.string("a.example");
    old.varint(25566);
    for (state, id, body) in [
        (
            State::Configuration,
            packet_ids::configuration::clientbound::TRANSFER,
            configuration::Clientbound::Transfer(transfer.clone()).encode(),
        ),
        (
            State::Play,
            packet_ids::play::clientbound::TRANSFER,
            play::Clientbound::Transfer(transfer.clone()).encode(),
        ),
    ] {
        let older = ServerVersion::V26_3.clientbound_id_down(state, id).unwrap();
        let s = ClientSession::new(ServerVersion::V26_3);
        s.writing.store(to_u8(state), Ordering::Release);
        let sent = s.clientbound(&body).unwrap().unwrap();
        let mut r = Reader::new(&sent);
        assert_eq!(r.varint().unwrap(), older);
        assert_eq!(r.rest(), old.data);

        let session = crate::adapter::session::Session::new(ServerVersion::V26_3);
        let (up, payload) = crate::adapter::translate::clientbound(&session, state, id, &old.data)
            .unwrap()
            .unwrap();
        assert_eq!(up, id);
        let payload = payload.expect("rewritten");
        let mut r = Reader::new(&payload);
        assert_eq!(r.string(32767).unwrap(), "a.example");
        assert_eq!(r.varint().unwrap(), 25566);
        assert_eq!(r.rest(), [0]);
    }
}

#[test]
fn registry_entry_text_takes_the_1_21_4_compound_form() {
    let styled = Tag::compound([
        ("text", Tag::String("x".into())),
        (
            "click_event",
            Tag::compound([
                ("action", Tag::String("run_command".into())),
                ("command", Tag::String("/a".into())),
            ]),
        ),
    ]);
    let send = |version: ServerVersion, packet: configuration::RegistryData| {
        let s = ClientSession::new(version);
        s.writing
            .store(to_u8(State::Configuration), Ordering::Release);
        let body = configuration::Clientbound::RegistryData(packet).encode();
        let out = s.clientbound(&body).unwrap().unwrap();
        let mut r = Reader::new(&out);
        r.varint().unwrap();
        configuration::RegistryData::read(&mut r).unwrap()
    };
    // 1.21.4 spells the event `clickEvent` with a `value`; the text stays a compound.
    let is_json_click = |value: &Tag| {
        matches!(value, Tag::Compound(_))
            && value.get("clickEvent").is_some()
            && value.get("click_event").is_none()
    };
    // trim_material: description takes 1.21.4's event spelling, stays for 1.21.5.
    let trim = |description: Tag| configuration::RegistryData {
        registry: "minecraft:trim_material".into(),
        entries: vec![configuration::RegistryEntry {
            data: Some(Tag::compound([("description", description)])),
            id: "minecraft:iron".into(),
        }],
    };
    let down = send(ServerVersion::V1_21_4, trim(styled.clone()));
    assert!(is_json_click(
        down.entries[0]
            .data
            .as_ref()
            .unwrap()
            .get("description")
            .unwrap()
    ));
    let stays = send(ServerVersion::V1_21_5, trim(styled.clone()));
    assert_eq!(
        stays.entries[0].data.as_ref().unwrap().get("description"),
        Some(&styled)
    );
    // painting_variant: title and author both convert.
    let painting = configuration::RegistryData {
        registry: "minecraft:painting_variant".into(),
        entries: vec![configuration::RegistryEntry {
            data: Some(Tag::compound([
                ("title", styled.clone()),
                ("author", styled.clone()),
            ])),
            id: "minecraft:kebab".into(),
        }],
    };
    let down = send(ServerVersion::V1_21_4, painting);
    let data = down.entries[0].data.as_ref().unwrap();
    assert!(is_json_click(data.get("title").unwrap()));
    assert!(is_json_click(data.get("author").unwrap()));
    // chat_type: both decoration styles convert.
    let deco = Tag::compound([("style", styled.clone())]);
    let chat_type = configuration::RegistryData {
        registry: "minecraft:chat_type".into(),
        entries: vec![configuration::RegistryEntry {
            data: Some(Tag::compound([("chat", deco.clone()), ("narration", deco)])),
            id: "minecraft:chat".into(),
        }],
    };
    let down = send(ServerVersion::V1_21_4, chat_type);
    let data = down.entries[0].data.as_ref().unwrap();
    assert!(is_json_click(
        data.get("chat").unwrap().get("style").unwrap()
    ));
    assert!(is_json_click(
        data.get("narration").unwrap().get("style").unwrap()
    ));
}

#[test]
fn a_1_20_2_set_jigsaw_block_gains_its_priorities() {
    use packet_ids::play::serverbound as sb;
    let s = ClientSession::new(ServerVersion::V1_20_2);
    s.reading.store(to_u8(State::Play), Ordering::Release);
    let old_id = (0..512)
        .find(|&id| {
            ServerVersion::V1_20_2.serverbound_id_up(State::Play, id) == Some(sb::SET_JIGSAW_BLOCK)
        })
        .unwrap();
    let mut w = Writer::new();
    w.i64(123456789);
    for name in [
        "minecraft:jigsaw",
        "minecraft:target",
        "minecraft:pool",
        "minecraft:air",
        "aligned",
    ] {
        w.string(name);
    }
    let (id, body) = s.serverbound(old_id, w.data.clone()).unwrap().unwrap();
    assert_eq!(id, sb::SET_JIGSAW_BLOCK);
    let p = play::SetJigsawBlock::read(&mut Reader::new(&body)).unwrap();
    assert_eq!(p.name, "minecraft:jigsaw");
    assert_eq!(p.joint, "aligned");
    assert_eq!((p.selection_priority, p.placement_priority), (0, 0));
    // Down again through the existing arm: the original legacy bytes.
    let legacy_session = crate::adapter::session::Session::new(ServerVersion::V1_20_2);
    let (_, back) = crate::adapter::translate::serverbound(
        &legacy_session,
        State::Play,
        sb::SET_JIGSAW_BLOCK,
        &body,
    )
    .unwrap()
    .unwrap();
    assert_eq!(back, w.data);
}

#[test]
fn a_minecarts_display_block_takes_the_clients_state_id() {
    let s = ClientSession::new(ServerVersion::V1_21_4);
    s.writing.store(to_u8(State::Play), Ordering::Release);
    let add = play::Clientbound::AddEntity(play::AddEntity {
        id: 42,
        uuid: 7,
        kind: crate::adapter::pinned_ids::entity_type::MINECART,
        position: [0.0; 3],
        velocity: [0.0; 3],
        pitch: 0,
        yaw: 0,
        head_yaw: 0,
        data: 0,
    });
    s.clientbound(&add.encode()).unwrap();
    let packet = play::Clientbound::SetEntityData(play::SetEntityData {
        id: 42,
        values: vec![(11, serializer::OPTIONAL_BLOCK_STATE, Value::Id(100))],
    });
    let sent = s.clientbound(&packet.encode()).unwrap().unwrap();
    let mut r = Reader::new(&sent);
    r.varint().unwrap();
    let out = play::SetEntityData::read(&mut r).unwrap();
    assert!(
        out.values.contains(&(8, serializer::INT, Value::Int(97))),
        "{:?}",
        out.values
    );
    assert!(
        out.values
            .contains(&(10, serializer::BOOLEAN, Value::Bool(true)))
    );
}

#[test]
fn a_cow_variant_id_is_the_identity_until_a_map_exists_then_renumbered() {
    let ids = ServerVersion::V1_21_4.ids().unwrap();
    let mut value = Value::Id(5);
    assert!(entity_value(ids, serializer::COW_VARIANT, &mut value));
    assert_eq!(value, Value::Id(5), "no map: the server's order stands");
    struct Cows;
    impl ids::SyncedIds for Cows {
        fn down(&self, registry: &str, id: i32) -> Option<i32> {
            match (registry, id) {
                ("minecraft:cow_variant", 5) => Some(7),
                _ => Some(id),
            }
        }
        fn up(&self, _registry: &str, id: i32) -> i32 {
            id
        }
    }
    let synced: Arc<dyn ids::SyncedIds> = Arc::new(Cows);
    let mut value = Value::Id(5);
    {
        let _writing = ids::synced(synced);
        assert!(entity_value(ids, serializer::COW_VARIANT, &mut value));
    }
    assert_eq!(value, Value::Id(7));
}

#[test]
fn a_1_21_1_container_close_window_id_200_reaches_the_pinned_server() {
    use packet_ids::play::serverbound as sb;
    let s = ClientSession::new(ServerVersion::V1_21_1);
    s.reading.store(to_u8(State::Play), Ordering::Release);
    let old_id = (0..512)
        .find(|&id| {
            ServerVersion::V1_21_1.serverbound_id_up(State::Play, id) == Some(sb::CONTAINER_CLOSE)
        })
        .unwrap();
    let (id, body) = s.serverbound(old_id, vec![200]).unwrap().unwrap();
    assert_eq!(id, sb::CONTAINER_CLOSE);
    assert_eq!(body, vec![0xc8, 0x01]);
}

#[test]
fn a_1_20_2_resource_pack_answer_gains_the_legacy_pack_id() {
    use packet_ids::{configuration::serverbound as cfg_sb, play::serverbound as sb};
    let find = |state, pinned| {
        (0..512)
            .find(|&id| ServerVersion::V1_20_2.serverbound_id_up(state, id) == Some(pinned))
            .unwrap()
    };
    for (state, pinned) in [
        (State::Configuration, cfg_sb::RESOURCE_PACK),
        (State::Play, sb::RESOURCE_PACK),
    ] {
        let s = ClientSession::new(ServerVersion::V1_20_2);
        s.reading.store(to_u8(state), Ordering::Release);
        let (id, body) = s
            .serverbound(find(state, pinned), vec![3])
            .unwrap()
            .unwrap();
        assert_eq!(id, pinned, "{state:?}");
        let p = crate::packets::configuration::ResourcePackResponse::read(&mut Reader::new(&body))
            .unwrap();
        assert_eq!((p.id, p.action), (0, 3), "{state:?}");
        assert!(
            s.serverbound(find(state, pinned), vec![9]).is_err(),
            "an action a 1.20.2 client cannot send refuses: {state:?}"
        );
    }
}

#[test]
fn a_1_20_3_container_button_click_ids_widen_to_varints() {
    use packet_ids::play::serverbound as sb;
    let s = ClientSession::new(ServerVersion::V1_20_3);
    s.reading.store(to_u8(State::Play), Ordering::Release);
    let old_id = (0..512)
        .find(|&id| {
            ServerVersion::V1_20_3.serverbound_id_up(State::Play, id)
                == Some(sb::CONTAINER_BUTTON_CLICK)
        })
        .unwrap();
    // Container byte 0xC8 is i8 -56, button 100: as VarInts the first id would
    // swallow the second byte as a continuation.
    let (id, body) = s.serverbound(old_id, vec![0xc8, 100]).unwrap().unwrap();
    assert_eq!(id, sb::CONTAINER_BUTTON_CLICK);
    let p = play::ContainerButtonClick::read(&mut Reader::new(&body)).unwrap();
    assert_eq!((p.container, p.button), (-56, 100));
    assert!(s.serverbound(old_id, vec![1, 2, 3]).is_err());
}
#[test]
fn an_older_clients_sign_update_reaches_26_3_with_the_side_after_the_lines() {
    let mut w = Writer::new();
    w.i64(0x1234);
    w.bool(false); // back side
    for line in ["a", "bb", "", "dddd"] {
        w.string(line);
    }
    let up = sign_update_up(&w.data).unwrap();
    let mut r = Reader::new(&up);
    assert_eq!(r.i64().unwrap(), 0x1234);
    for line in ["a", "bb", "", "dddd"] {
        assert_eq!(r.string(384).unwrap(), line);
    }
    assert_eq!(r.varint().unwrap(), 0);
    assert!(r.rest().is_empty());
    let packet = play::Serverbound::decode(packet_ids::play::serverbound::SIGN_UPDATE, &up);
    assert!(packet.is_ok(), "{packet:?}");
}

#[test]
fn a_1_21_4_clients_sign_update_goes_through_the_session_into_26_3s_layout() {
    let s = ClientSession::new(ServerVersion::V1_21_4);
    s.reading.store(to_u8(State::Play), Ordering::Release);
    let old_id = ServerVersion::V1_21_4
        .serverbound_id(State::Play, packet_ids::play::serverbound::SIGN_UPDATE)
        .unwrap();
    let mut w = Writer::new();
    w.i64(0x1234);
    w.bool(false); // back side
    for line in ["a", "bb", "", "dddd"] {
        w.string(line);
    }
    let (id, payload) = s.serverbound(old_id, w.data.clone()).unwrap().unwrap();
    assert_eq!(id, packet_ids::play::serverbound::SIGN_UPDATE);
    let play::Serverbound::SignUpdate(sign) = play::Serverbound::decode(id, &payload).unwrap()
    else {
        panic!("not a sign_update");
    };
    assert_eq!(sign.lines, ["a", "bb", "", "dddd"].map(String::from));
    assert!(!sign.front);
    // 26.3 refuses bytes after the lines, so the session refuses them too.
    w.data.push(0);
    assert!(s.serverbound(old_id, w.data).is_err());
}

/// `ClientboundExplodePacket` through 26.3: centre, radius, block count, then the optional knockback, which
/// 26.4 sends ahead as `add_entity_motion`.
#[test]
fn an_older_client_is_pushed_by_the_explosion() {
    use packet_ids::play::clientbound as cb;
    for version in [ServerVersion::V26_3, ServerVersion::V26_2] {
        let s = ClientSession::in_play(version);
        let push = [0.25, 1.5, -2.0];
        let motion = play::Clientbound::AddEntityMotion(play::AddEntityMotion {
            id: 1,
            impulse: push,
        });
        s.player.store(1, Ordering::Release);
        assert_eq!(s.clientbound(&motion.encode()).unwrap(), None);
        let blast = play::Clientbound::Explode(play::Explode {
            center: [1.0, 2.0, 3.0],
            radius: 4.0,
            block_count: 5,
            particle: Some(Particle {
                id: particle_type::EXPLOSION,
                data: None,
            }),
            sound: None,
            block_particles: Vec::new(),
        });
        let knockback = |body: Vec<u8>| {
            let mut r = Reader::new(&body);
            assert_eq!(
                r.varint().unwrap(),
                version
                    .clientbound_id_down(State::Play, cb::EXPLODE)
                    .unwrap()
            );
            r.bytes(32).unwrap();
            r.bool()
                .unwrap()
                .then(|| [(); 3].map(|()| r.f64().unwrap()))
        };
        let sent = s.clientbound(&blast.encode()).unwrap().unwrap();
        // `add_entity_motion` carries its vector as an LpVec3, which rounds it.
        let got = knockback(sent).expect("no knockback");
        assert!(
            got.iter().zip(push).all(|(a, b)| (a - b).abs() < 1e-3),
            "{version:?}: {got:?}"
        );
        // The next blast doesn't push again.
        let sent = s.clientbound(&blast.encode()).unwrap().unwrap();
        assert_eq!(knockback(sent), None, "{version:?}");
    }
}

/// A push that no explosion follows goes on as `set_entity_motion`, ahead of what came instead,
/// and no later explosion takes it.
#[test]
fn a_push_without_its_explosion_goes_out_as_motion() {
    use packet_ids::play::clientbound as cb;
    let s = ClientSession::in_play(ServerVersion::V26_3);
    s.player.store(1, Ordering::Release);
    assert_eq!(
        s.clientbound_all(&push(1, 0.5)).unwrap(),
        Vec::<Vec<u8>>::new()
    );
    let other = play::Clientbound::SetHeldSlot(play::SetHeldSlot { slot: 3 }).encode();
    let sent = s.clientbound_all(&other).unwrap();
    assert_eq!(sent.len(), 2);
    assert_eq!(motion_of(&sent[0]), (1, 0.5));
    assert_eq!(packet_of(&sent[1]), id_26_3(cb::SET_HELD_SLOT));
    let sent = s.clientbound_all(&blast()).unwrap();
    assert_eq!(sent.len(), 1);
    assert_eq!(blast_push(&sent[0]), None);
}

/// Neither of two pushes is lost: the first goes on as motion, the explosion takes the second.
/// Another entity's is never held.
#[test]
fn a_second_push_does_not_overwrite_the_first() {
    let s = ClientSession::in_play(ServerVersion::V26_3);
    s.player.store(1, Ordering::Release);
    assert_eq!(
        s.clientbound_all(&push(1, 0.5)).unwrap(),
        Vec::<Vec<u8>>::new()
    );
    let sent = s.clientbound_all(&push(1, 1.5)).unwrap();
    assert_eq!(sent.len(), 1);
    assert_eq!(motion_of(&sent[0]), (1, 0.5));
    let sent = s.clientbound_all(&blast()).unwrap();
    assert_eq!(sent.len(), 1);
    assert_eq!(blast_push(&sent[0]), Some(1.5));
    let sent = s.clientbound_all(&push(9, 2.0)).unwrap();
    assert_eq!(sent.len(), 1);
    assert_eq!(motion_of(&sent[0]), (9, 2.0));
}

fn push(id: i32, y: f64) -> Vec<u8> {
    play::Clientbound::AddEntityMotion(play::AddEntityMotion {
        id,
        impulse: [0.0, y, 0.0],
    })
    .encode()
}

fn blast() -> Vec<u8> {
    play::Clientbound::Explode(play::Explode {
        center: [1.0, 2.0, 3.0],
        radius: 4.0,
        block_count: 5,
        particle: Some(Particle {
            id: particle_type::EXPLOSION,
            data: None,
        }),
        sound: None,
        block_particles: Vec::new(),
    })
    .encode()
}

fn packet_of(body: &[u8]) -> i32 {
    Reader::new(body).varint().unwrap()
}

fn id_26_3(id: i32) -> i32 {
    ServerVersion::V26_3
        .clientbound_id_down(State::Play, id)
        .unwrap()
}

/// A 26.3 client's `set_entity_motion`: the entity and its upward speed, to the LpVec3's rounding.
fn motion_of(body: &[u8]) -> (i32, f64) {
    let mut r = Reader::new(body);
    let id = r.varint().unwrap();
    assert_eq!(
        id,
        id_26_3(packet_ids::play::clientbound::SET_ENTITY_MOTION)
    );
    let m = play::SetEntityMotion::read(&mut r).unwrap();
    (m.id, (m.velocity[1] * 100.0).round() / 100.0)
}

fn blast_push(body: &[u8]) -> Option<f64> {
    let mut r = Reader::new(body);
    let id = r.varint().unwrap();
    assert_eq!(id, id_26_3(packet_ids::play::clientbound::EXPLODE));
    r.bytes(32).unwrap();
    r.bool().unwrap().then(|| {
        let v = [(); 3].map(|()| r.f64().unwrap());
        (v[1] * 100.0).round() / 100.0
    })
}

/// ServerboundSignUpdatePacket is the position, the four lines and the side in 26.3 and 26.4 alike, at id 62
/// of both packets reports (#27941).
#[test]
fn a_26_3_clients_sign_update_reaches_the_server_as_sent() {
    let s = ClientSession::in_play(ServerVersion::V26_3);
    for (side, front) in [(0, false), (1, true)] {
        let mut w = Writer::new();
        w.i64(0x1234);
        for line in ["a", "bb", "", "dddd"] {
            w.string(line);
        }
        w.varint(side);
        let (id, payload) = s.serverbound(62, w.data).unwrap().unwrap();
        let play::Serverbound::SignUpdate(sign) = play::Serverbound::decode(id, &payload).unwrap()
        else {
            panic!("not a sign_update");
        };
        assert_eq!(sign.lines, ["a", "bb", "", "dddd"].map(String::from));
        assert_eq!(sign.front, front);
    }
}

/// 26.3's `spectator_action` is its id 63, which 26.2 has as `swing`: neither a click on an entity (its
/// network id plus one) nor one on nothing (0) is read as an arm swing.
#[test]
fn a_26_3_client_spectating_an_entity_is_not_read_as_a_swing() {
    let s = ClientSession::in_play(ServerVersion::V26_3);
    for (payload, target) in [(vec![8], Some(7)), (vec![0], None)] {
        let (id, payload) = s.serverbound(63, payload).unwrap().unwrap();
        let play::Serverbound::SpectatorAction(action) =
            play::Serverbound::decode(id, &payload).unwrap()
        else {
            panic!("not a spectator_action");
        };
        assert_eq!(action.target, target);
    }
}

/// Every server-only/data-pack resource command argument rewrites to a server-completed string
/// for clients through 26.3, while built-in/synced arguments stay intact.
#[test]
fn server_only_command_registries_rewrite_to_strings_for_older_clients() {
    let resource_id = play::ARGUMENT_TYPES
        .iter()
        .position(|&n| n == "minecraft:resource")
        .unwrap() as i32;
    let resource_or_tag_id = play::ARGUMENT_TYPES
        .iter()
        .position(|&n| n == "minecraft:resource_or_tag")
        .unwrap() as i32;
    let str_bytes = |s: &str| {
        let mut w = Writer::new();
        w.string(s);
        w.data
    };
    // (parser, registry, has_child, expected fallback parser or None when kept native)
    let cases = [
        (
            resource_id,
            "minecraft:advancement",
            false,
            Some("minecraft:greedy_string"),
        ),
        (
            resource_id,
            "minecraft:advancement",
            true,
            Some("minecraft:resource_location"),
        ),
        (
            resource_id,
            "minecraft:recipe",
            false,
            Some("minecraft:greedy_string"),
        ),
        (
            resource_id,
            "minecraft:loot_table",
            false,
            Some("minecraft:greedy_string"),
        ),
        (
            resource_id,
            "minecraft:predicate",
            false,
            Some("minecraft:greedy_string"),
        ),
        (
            resource_id,
            "minecraft:item_modifier",
            false,
            Some("minecraft:greedy_string"),
        ),
        (
            resource_or_tag_id,
            "minecraft:worldgen/structure",
            false,
            Some("minecraft:greedy_string"),
        ),
        (
            resource_or_tag_id,
            "minecraft:worldgen/structure",
            true,
            Some("minecraft:function"),
        ),
        (
            resource_id,
            "minecraft:worldgen/template_pool",
            false,
            Some("minecraft:greedy_string"),
        ),
        (
            resource_id,
            "minecraft:worldgen/feature",
            false,
            Some("minecraft:greedy_string"),
        ),
        (
            resource_id,
            "minecraft:dispense_behavior",
            false,
            Some("minecraft:greedy_string"),
        ),
        (resource_or_tag_id, "minecraft:mob_effect", false, None),
        (resource_or_tag_id, "minecraft:worldgen/biome", false, None),
    ];
    let child_idx = (cases.len() + 1) as i32;
    let mut nodes = vec![play::CommandNode {
        kind: 0,
        executable: false,
        restricted: false,
        children: (1..=cases.len() as i32).collect(),
        redirect: None,
        name: String::new(),
        parser: None,
        suggestions: None,
    }];
    for (i, &(parser, registry, has_child, _)) in cases.iter().enumerate() {
        nodes.push(play::CommandNode {
            kind: 2,
            executable: !has_child,
            restricted: false,
            children: if has_child {
                vec![child_idx]
            } else {
                Vec::new()
            },
            redirect: None,
            name: format!("arg{i}"),
            parser: Some((parser, str_bytes(registry))),
            suggestions: None,
        });
    }
    nodes.push(play::CommandNode {
        kind: 1,
        executable: true,
        restricted: false,
        children: Vec::new(),
        redirect: None,
        name: "criterion".into(),
        parser: None,
        suggestions: None,
    });
    let mut w = Writer::new();
    play::Commands::write(&play::Commands { nodes, root: 0 }, &mut w);
    for version in [
        ServerVersion::V26_3,
        ServerVersion::V26_2,
        ServerVersion::V1_21_11,
        ServerVersion::V1_20_6,
    ] {
        let s = ClientSession::new(version);
        s.writing.store(to_u8(State::Play), Ordering::Release);
        let out = s
            .clientbound(&body(packet_ids::play::clientbound::COMMANDS, &w.data))
            .unwrap()
            .expect("commands rewritten");
        let mut r = Reader::new(&out);
        r.varint().unwrap();
        let _up = ids::renumbering(version.ids().unwrap(), Way::Up);
        let decoded = play::Commands::read(&mut r).unwrap();
        assert_eq!(r.remaining(), 0, "{}", version.name());
        for (i, &(_, registry, has_child, expected)) in cases.iter().enumerate() {
            let node = &decoded.nodes[i + 1];
            if let Some(expected_parser) = expected {
                assert_eq!(
                    node.suggestions,
                    Some(play::NodeSuggestions::ask_server()),
                    "{} {registry} (child={has_child})",
                    version.name()
                );
                let (parser, props) = node.parser.as_ref().unwrap();
                assert_eq!(
                    play::ARGUMENT_TYPES[*parser as usize],
                    expected_parser,
                    "{} {registry} (child={has_child})",
                    version.name()
                );
                if has_child {
                    assert!(
                        props.is_empty(),
                        "{} {registry} fallback should carry no properties",
                        version.name()
                    );
                }
            } else {
                assert!(
                    node.suggestions.is_none(),
                    "{} {registry} should stay native",
                    version.name()
                );
            }
        }
    }
}

/// Every older client (26.3 down to 1.20.6) reads a 26.4 chunk with two biomes per section,
/// a renumbered block state, light masks, and a chunk-biome update without double conversion or
/// bypassing block-state/light translation.
#[test]
fn every_older_client_reads_a_26_4_chunk_and_biome_update_once() {
    use crate::chunk::{self, Paletted, Section, Strategy};
    let values: Vec<i32> = (0..chunk::BLOCKS)
        .map(|i| if (i >> 6) & 1 == 0 { 1 } else { 2 })
        .collect();
    let pinned_chest = 5543;
    let sections = vec![Section {
        non_empty: 4096,
        fluids: 0,
        states: Paletted::from_values(&vec![pinned_chest; chunk::BLOCKS], Strategy::Blocks, 16),
        biomes: Paletted::from_values(&values, Strategy::BlockBiomes, 7),
    }];
    let column = chunk::ChunkData {
        heightmaps: vec![(1, vec![0x0101; 37])],
        buffer: chunk::ChunkData::from_sections(&sections),
        block_entities: Vec::new(),
    };
    let mut w = Writer::new();
    w.i32(3);
    w.i32(-7);
    chunk::ChunkData::write(&column, &mut w);
    (0..4).for_each(|_| w.varint(0));
    let none: Vec<Vec<u8>> = Vec::new();
    chunk::Layers::write(&none, &mut w);
    chunk::Layers::write(&none, &mut w);

    let mut bw = Writer::new();
    let biome_pkt = play::ChunksBiomes {
        chunks: vec![play::ChunkBiomeData::from_biomes(
            [3, -7],
            &[Paletted::from_values(&values, Strategy::BlockBiomes, 7)],
        )],
    };
    play::ChunksBiomes::write(&biome_pkt, &mut bw);

    for version in [
        ServerVersion::V26_3,
        ServerVersion::V26_2,
        ServerVersion::V26_1,
        ServerVersion::V1_21_11,
        ServerVersion::V1_21_8,
        ServerVersion::V1_21_4,
        ServerVersion::V1_21_1,
        ServerVersion::V1_20_6,
    ] {
        let ids = version.ids().unwrap();
        let s = ClientSession::in_play(version);

        let id = packet_ids::play::clientbound::LEVEL_CHUNK_WITH_LIGHT;
        let sent = s
            .clientbound(&body(id, &w.data))
            .unwrap_or_else(|e| panic!("{}: {e}", version.name()))
            .expect("chunk packet");
        let mut r = Reader::new(&sent);
        assert_eq!(
            r.varint().unwrap(),
            version.clientbound_id_down(State::Play, id).unwrap()
        );
        assert_eq!((r.i32().unwrap(), r.i32().unwrap()), (3, -7));
        if version.at_most(ServerVersion::V1_21_4) {
            // 1.21.4 and older use NBT heightmaps.
            let _ = r.nbt().unwrap();
        } else {
            chunk::Heightmaps::read(&mut r).unwrap();
        }
        let buf = r.byte_array(r.remaining()).unwrap();
        let mut sr = Reader::new(&buf);
        assert_eq!(sr.i16().unwrap(), 4096);
        if !version.at_most(ServerVersion::V1_21_11) {
            assert_eq!(sr.i16().unwrap(), 0); // fluid count
        }
        let block_bits = if version.at_most(ServerVersion::V1_21_4) {
            ids.state_bits().0
        } else {
            0
        };
        let blocks = if version.at_most(ServerVersion::V1_21_4) {
            Paletted::read_prefixed(&mut sr, Strategy::Blocks, block_bits).unwrap()
        } else {
            Paletted::read(&mut sr, Strategy::Blocks, 0).unwrap()
        };
        let biomes = if version.at_most(ServerVersion::V1_21_4) {
            Paletted::read_prefixed(&mut sr, Strategy::Biomes, 0).unwrap()
        } else {
            Paletted::read(&mut sr, Strategy::Biomes, 0).unwrap()
        };
        assert_eq!(sr.remaining(), 0, "{}", version.name());
        let want_state = ids.block_state.down(pinned_chest).unwrap();
        assert_eq!(blocks.palette, vec![want_state], "{}", version.name());
        assert_eq!(biomes.bits, 1, "{}", version.name());
        assert_eq!(biomes.palette, vec![1, 2], "{}", version.name());
        assert_eq!(biomes.data.len(), 1, "{}", version.name());
        // Block entities count (0), then light data: 26.3 keeps byte arrays; <=26.2 uses long arrays.
        assert_eq!(r.varint().unwrap(), 0, "{}", version.name());
        for _ in 0..4 {
            assert_eq!(r.varint().unwrap(), 0, "{}", version.name());
        }
        assert_eq!(r.varint().unwrap(), 0, "{}", version.name());
        assert_eq!(r.varint().unwrap(), 0, "{}", version.name());
        assert_eq!(r.remaining(), 0, "{}", version.name());

        // Also verify CHUNKS_BIOMES is converted exactly once.
        let bid = packet_ids::play::clientbound::CHUNKS_BIOMES;
        let bsent = s
            .clientbound(&body(bid, &bw.data))
            .unwrap_or_else(|e| panic!("chunks_biomes {}: {e}", version.name()))
            .expect("chunks_biomes packet");
        let mut br = Reader::new(&bsent);
        assert_eq!(
            br.varint().unwrap(),
            version.clientbound_id_down(State::Play, bid).unwrap()
        );
        assert_eq!(br.varint().unwrap(), 1, "{}", version.name());
        let _pos = br.i64().unwrap();
        let bbuf = br.byte_array(br.remaining()).unwrap();
        let mut bsr = Reader::new(&bbuf);
        let bb = if version.at_most(ServerVersion::V1_21_4) {
            Paletted::read_prefixed(&mut bsr, Strategy::Biomes, 0).unwrap()
        } else {
            Paletted::read(&mut bsr, Strategy::Biomes, 0).unwrap()
        };
        assert_eq!(bsr.remaining(), 0, "{}", version.name());
        assert_eq!(bb.palette, vec![1, 2], "{}", version.name());
        assert_eq!(bb.data.len(), 1, "{}", version.name());
        assert_eq!(br.remaining(), 0, "{}", version.name());
    }
}
