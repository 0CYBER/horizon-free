#[test]
fn an_effect_an_older_client_lacks_is_not_sent() {
    let s = ClientSession::new(ServerVersion::V1_21_1);
    s.writing.store(to_u8(State::Play), Ordering::Release);
    let effect = |effect| {
        play::Clientbound::UpdateMobEffect(play::UpdateMobEffect {
            id: 1,
            effect,
            amplifier: 0,
            duration: 100,
            flags: 0,
        })
        .encode()
    };
    // Speed (0) is known to 1.21.1; pinned 39 was added after it (1.21.1 has 39 effects).
    assert!(s.clientbound(&effect(0)).unwrap().is_some());
    assert_eq!(s.clientbound(&effect(39)).unwrap(), None);
    let removed =
        play::Clientbound::RemoveMobEffect(play::RemoveMobEffect { id: 1, effect: 39 }).encode();
    assert_eq!(s.clientbound(&removed).unwrap(), None);
}

/// A 1.21.3 client's move_vehicle is three doubles and two floats (vanilla's ServerboundMoveVehiclePacket,
/// read by hand): no on_ground byte, which 26.3's layout ends with.
#[test]
fn a_1_21_3_clients_move_vehicle_gets_the_on_ground_byte() {
    let s = ClientSession::new(ServerVersion::V1_21_3);
    s.reading.store(to_u8(State::Play), Ordering::Release);
    let old_id = ServerVersion::V1_21_3
        .serverbound_id(State::Play, packet_ids::play::serverbound::MOVE_VEHICLE)
        .unwrap();
    let mut w = Writer::new();
    for x in [1.5, -3.0, 4.5] {
        w.f64(x);
    }
    w.f32(90.0);
    w.f32(-10.0);
    let (id, payload) = s.serverbound(old_id, w.data).unwrap().unwrap();
    assert_eq!(id, packet_ids::play::serverbound::MOVE_VEHICLE);
    match play::Serverbound::decode(id, &payload).unwrap() {
        play::Serverbound::MoveVehicle(p) => {
            assert_eq!(p.position, [1.5, -3.0, 4.5]);
            assert_eq!((p.yaw, p.pitch, p.on_ground), (90.0, -10.0, true));
        }
        other => panic!("{other:?}"),
    }
}

#[test]
fn a_1_21_3_pick_item_swaps_the_slot_into_the_held_hotbar_slot() {
    let s = ClientSession::in_play(ServerVersion::V1_21_3);
    // The server put the hand on hotbar slot 2.
    let mut w = Writer::new();
    w.varint(2);
    s.clientbound(&body(packet_ids::play::clientbound::SET_HELD_SLOT, &w.data))
        .unwrap();
    // pick_item (34 in 1.21.3) of inventory index 20.
    let mut w = Writer::new();
    w.varint(20);
    let (id, payload) = s.serverbound(34, w.data).unwrap().unwrap();
    assert_eq!(id, packet_ids::play::serverbound::CONTAINER_CLICK);
    let click = play::Serverbound::decode(id, &payload).unwrap();
    let play::Serverbound::ContainerClick(c) = click else {
        panic!("{click:?}");
    };
    assert_eq!((c.container, c.slot, c.button, c.input), (0, 20, 2, 2));
    // A hotbar index is the menu's 36 + index; the held one itself is nothing to swap.
    let mut w = Writer::new();
    w.varint(2);
    assert_eq!(s.serverbound(34, w.data).unwrap(), None);
    // 1.21.4 clients send no pick_item: 34 is not taken over for them.
    assert_eq!(old_pick_item_id(ServerVersion::V1_21_4), None);
    assert_eq!(old_pick_item_id(ServerVersion::V1_20_6), Some(32));
}

#[test]
fn a_1_21_1_client_is_sent_the_real_explosion_radius() {
    let s = ClientSession::in_play(ServerVersion::V1_21_1);
    let body = play::Clientbound::Explode(play::Explode {
        center: [1.0, 2.0, 3.0],
        radius: 6.5,
        block_count: 12,
        particle: Some(Particle { id: 29, data: None }),
        sound: Some((-1, Some(("minecraft:entity.generic.explode".into(), None)))),
        block_particles: Vec::new(),
    })
    .encode();
    // Every older client is sent it (1.21.8 and older used to fail on reading it back).
    for v in ServerVersion::ALL {
        let t = ClientSession::new(v);
        t.writing.store(to_u8(State::Play), Ordering::Release);
        assert!(t.clientbound(&body).unwrap().is_some(), "{v:?}");
    }
    let sent = s.clientbound(&body).unwrap().unwrap();
    let mut r = Reader::new(&sent);
    r.varint().unwrap();
    assert_eq!(
        [r.f64().unwrap(), r.f64().unwrap(), r.f64().unwrap()],
        [1.0, 2.0, 3.0]
    );
    // 1.21.1's strength, after the centre: 26.3's radius, not a guess.
    assert_eq!(r.f32().unwrap(), 6.5);
}

#[test]
fn each_direction_follows_its_own_switches() {
    let s = ClientSession::new(ServerVersion::V26_2);
    assert_eq!((s.reading(), s.writing()), (State::Login, State::Login));
    // The server finishes the login: it speaks configuration, the client still login.
    s.clientbound(&body(packet_ids::login::clientbound::LOGIN_FINISHED, &[]))
        .unwrap();
    assert_eq!(
        (s.reading(), s.writing()),
        (State::Login, State::Configuration)
    );
    s.serverbound(
        packet_ids::login::serverbound::LOGIN_ACKNOWLEDGED,
        Vec::new(),
    )
    .unwrap();
    assert_eq!(s.reading(), State::Configuration);
    // finish_configuration is 3 both ways in 26.2 as in 26.3.
    s.clientbound(&body(3, &[])).unwrap();
    s.serverbound(3, Vec::new()).unwrap();
    assert_eq!((s.reading(), s.writing()), (State::Play, State::Play));
}

/// 26.3's login_finished is the profile and the session id; 26.4's options byte isn't sent.
#[test]
fn an_older_clients_login_finished_has_no_options() {
    let profile = crate::packets::login::GameProfile {
        uuid: 7,
        name: "Old".into(),
        properties: vec![],
    };
    let finished =
        crate::packets::login::Clientbound::LoginFinished(crate::packets::login::LoginFinished {
            profile,
            session: 9,
            options: crate::crypto::OPTION_COMPRESSION,
        })
        .encode();
    let s = ClientSession::new(ServerVersion::V26_3);
    let sent = s.clientbound(&finished).unwrap().unwrap();
    // id 2, uuid 7, "Old", no properties, session 9.
    let mut want = vec![2];
    want.extend(7u128.to_be_bytes());
    want.extend([3, b'O', b'l', b'd', 0]);
    want.extend(9u128.to_be_bytes());
    assert_eq!(sent, want);
}

/// A 26.3 client reads a stepped move and position sync in its own layout (VecDelta.read and
/// PositionPath.Stepped's codec without `startImmediately`, the sync without the head yaw).
#[test]
fn a_26_3_client_gets_stepped_moves_in_its_layout() {
    let s = ClientSession::in_play(ServerVersion::V26_3);
    let moved = play::Clientbound::MoveEntityPos(play::MoveEntityPos(play::MoveEntity {
        id: 7,
        delta: Some(play::VecDelta::Stepped(vec![([4096, 0, -2048], 1)], true)),
        rotation: None,
        on_ground: true,
    }));
    let sent = s.clientbound(&moved.encode()).unwrap().unwrap();
    let mut want = Writer::new();
    want.varint(
        ServerVersion::V26_3
            .clientbound_id_down(State::Play, packet_ids::play::clientbound::MOVE_ENTITY_POS)
            .unwrap(),
    );
    want.varint(7);
    want.varint(1 | 1 << 1);
    want.varint(1);
    [4096i16, 0, -2048].iter().for_each(|v| want.i16(*v));
    assert_eq!(sent, want.data, "move");
    let sync = play::Clientbound::EntityPositionSync(play::EntityPositionSync {
        id: 9,
        path: play::PositionPath::Stepped(vec![([1.0, 64.0, -3.5], 2)], true),
        yaw: 90.0,
        pitch: -10.0,
        head_yaw: 45.0,
        on_ground: true,
    });
    let sent = s.clientbound(&sync.encode()).unwrap().unwrap();
    let mut want = Writer::new();
    want.varint(
        ServerVersion::V26_3
            .clientbound_id_down(
                State::Play,
                packet_ids::play::clientbound::ENTITY_POSITION_SYNC,
            )
            .unwrap(),
    );
    want.varint(9);
    want.varint(1);
    want.varint(1);
    [1.0, 64.0, -3.5].iter().for_each(|v| want.f64(*v));
    want.varint(2);
    want.f32(90.0);
    want.f32(-10.0);
    want.bool(true);
    assert_eq!(sent, want.data, "sync");
    // 26.3 has swing_animation itself (26.2 swings through animate).
    let swing = play::Clientbound::SwingAnimation(play::SwingAnimation {
        id: 7,
        hand: 1,
        kind: 2,
        duration: 8,
    });
    let sent = s.clientbound(&swing.encode()).unwrap().unwrap();
    let mut want = Writer::new();
    want.varint(
        ServerVersion::V26_3
            .clientbound_id_down(State::Play, packet_ids::play::clientbound::SWING_ANIMATION)
            .unwrap(),
    );
    [7, 1, 2, 8].into_iter().for_each(|v| want.varint(v));
    assert_eq!(sent, want.data, "swing");
}

/// A falling block that landed (`FallingBlockEntity.tick`) is shown in the state `block_update` names:
/// an anvil is 13375 in 26.4.1 and 12962 in 26.3, deepslate 35891 and 33774. 26.3 has no icicle (35650, a
/// hanging tip) and shows pointed dripstone.
#[test]
fn a_26_3_client_gets_a_transient_block_in_its_own_states() {
    let pos = [1, -60, 3];
    for (state, own) in [(13375, 12962), (35891, 33774), (35650, 33573)] {
        let block = play::AddTransientBlock { pos, state };
        let sent = read_as_26_3(&play::Clientbound::AddTransientBlock(block));
        let shown = play::AddTransientBlock::read(&mut Reader::new(&sent)).unwrap();
        assert_eq!((shown.pos, shown.state), (pos, own), "state {state}");
    }
}

#[test]
fn a_1_21_11_client_gets_pinned_game_event_reasons() {
    let s = ClientSession::in_play(ServerVersion::V1_21_11);
    // Reasons 9, 10 (elder guardian) and 11 (immediate respawn) are enum ids, not
    // registry ids: they reach the older client unchanged.
    for event in [9u8, 10, 11] {
        let packet = play::Clientbound::GameEvent(play::GameEvent { event, param: 1.5 });
        let sent = s.clientbound(&packet.encode()).unwrap().unwrap();
        let mut r = Reader::new(&sent);
        r.varint().unwrap(); // the packet id, in 1.21.11's numbering
        let e = play::GameEvent::read(&mut r).unwrap();
        assert_eq!(e.event, event);
        assert_eq!(e.param, 1.5);
    }
}

#[test]
fn a_cooldown_for_a_1_21_1_client_takes_its_item_id_or_is_omitted() {
    let s = ClientSession::in_play(ServerVersion::V1_21_1);
    let send = |group: &str| {
        let packet = play::Clientbound::Cooldown(play::Cooldown {
            group: group.into(),
            duration: 20,
        });
        s.clientbound(&packet.encode()).unwrap()
    };
    let sent = send("minecraft:ender_pearl").unwrap();
    let mut r = Reader::new(&sent);
    r.varint().unwrap(); // the packet id, in 1.21.1's numbering
    assert_eq!(r.varint().unwrap(), 993);
    assert_eq!(r.varint().unwrap(), 20);
    assert_eq!(r.remaining(), 0);
    // A group the client has no item for is omitted, not sent in the wrong layout.
    assert!(send("minecraft:no_such_item").is_none());
}

/// The jukebox menu, new in 26.4: a `ChestMenu` of three rows before it, which fails on a data slot.
#[test]
fn an_older_client_gets_a_chest_for_the_jukebox_menu() {
    for version in [ServerVersion::V1_20_2, ServerVersion::V26_3] {
        let s = ClientSession::in_play(version);
        let send = |packet: play::Clientbound| s.clientbound(&packet.encode()).unwrap();
        let data = |container| {
            play::Clientbound::ContainerSetData(play::ContainerSetData {
                container,
                id: 0,
                value: 3,
            })
        };
        for (container, menu) in [(1, JUKEBOX_MENU), (2, CHEST_MENU)] {
            let sent = send(play::Clientbound::OpenScreen(play::OpenScreen {
                container,
                menu,
                title: Tag::String("Chest".into()),
            }))
            .unwrap();
            let mut r = Reader::new(&sent);
            r.varint().unwrap(); // the packet id, in the client's numbering
            let open = play::OpenScreen::read(&mut r).unwrap();
            assert_eq!((open.container, open.menu), (container, CHEST_MENU));
            let kept = send(data(container)).is_some();
            assert_eq!(kept, menu == CHEST_MENU, "{version:?} menu {menu}");
        }
    }
}

#[test]
fn a_1_20_2_client_gets_its_own_menu_ids_in_open_screen() {
    let s = ClientSession::in_play(ServerVersion::V1_20_2);
    for (pinned, older) in [(12, 10), (5, 5)] {
        let packet = play::Clientbound::OpenScreen(play::OpenScreen {
            container: 1,
            menu: pinned,
            title: Tag::String("Brewing Stand".into()),
        });
        let sent = s.clientbound(&packet.encode()).unwrap().unwrap();
        let mut r = Reader::new(&sent);
        r.varint().unwrap(); // the packet id, in 1.20.2's numbering
        let open = play::OpenScreen::read(&mut r).unwrap();
        assert_eq!(open.menu, older, "pinned menu {pinned}");
        assert_eq!(open.container, 1);
    }
}

#[test]
fn an_older_client_gets_only_the_brewing_stands_first_two_data_slots() {
    use packet_ids::play::clientbound as cb;
    let open = |s: &ClientSession, container: i32, menu: i32| {
        let screen = play::Clientbound::OpenScreen(play::OpenScreen {
            container,
            menu,
            title: Tag::String("Brewing Stand".into()),
        });
        s.clientbound(&screen.encode()).unwrap()
    };
    let data = |s: &ClientSession, container: i32, slot: i16| {
        let mut w = Writer::new();
        w.varint(container);
        w.i16(slot);
        w.i16(400);
        s.clientbound(&body(cb::CONTAINER_SET_DATA, &w.data))
            .unwrap()
    };
    let s = in_play();
    assert!(open(&s, 3, BREWING_STAND_MENU).is_some());
    // Brew time and fuel go; 26.3's total brew time and total fuel are left out.
    assert!(data(&s, 3, 0).is_some());
    assert!(data(&s, 3, 1).is_some());
    assert_eq!(data(&s, 3, 2), None);
    assert_eq!(data(&s, 3, 3), None);
    // A furnace (15) has four slots in every release: all of them go.
    assert!(open(&s, 4, 15).is_some());
    assert!(data(&s, 4, 3).is_some());
    // So do those of a container that is no longer the brewing stand.
    assert!(data(&s, 3, 2).is_some());
    // A 1.21.1 client (a byte window id) is cut the same way.
    let old = ClientSession::new(ServerVersion::V1_21_1);
    old.writing.store(to_u8(State::Play), Ordering::Release);
    assert!(open(&old, 5, BREWING_STAND_MENU).is_some());
    assert!(data(&old, 5, 1).is_some());
    assert_eq!(data(&old, 5, 3), None);
    // A 26.3 client has all four slots: the totals go to it.
    let new = ClientSession::new(ServerVersion::V26_3);
    new.writing.store(to_u8(State::Play), Ordering::Release);
    assert!(open(&new, 6, BREWING_STAND_MENU).is_some());
    assert!(data(&new, 6, 3).is_some());
}

#[test]
fn packets_are_renumbered_both_ways_and_unknown_ones_dropped() {
    let s = in_play();
    // keep_alive: 26.3's clientbound 45 is 26.2's 44; serverbound 28 in both.
    let sent = s
        .clientbound(&body(packet_ids::play::clientbound::KEEP_ALIVE, &[0; 8]))
        .unwrap()
        .unwrap();
    assert_eq!(sent[0], 44);
    assert_eq!(
        s.serverbound(28, vec![0; 8]).unwrap(),
        Some((packet_ids::play::serverbound::KEEP_ALIVE, vec![0; 8]))
    );
    // add_transient_block (37) is new in 26.3: not sent.
    let transient = packet_ids::play::clientbound::ADD_TRANSIENT_BLOCK;
    assert_eq!(s.clientbound(&body(transient, &[0; 9])).unwrap(), None);
    // 26.2's resource_pack (49) is 26.3's 50.
    assert_eq!(
        s.serverbound(49, vec![7]).unwrap(),
        Some((packet_ids::play::serverbound::RESOURCE_PACK, vec![7]))
    );
}

#[test]
fn a_26_2_main_hand_swing_is_a_punch_and_an_off_hand_one_nothing() {
    let s = in_play();
    // swing: 63 in 26.2, its hand a VarInt (0 main, 1 off); 26.3's punch has no payload.
    assert_eq!(
        s.serverbound(63, vec![0]).unwrap(),
        Some((packet_ids::play::serverbound::PUNCH, Vec::new()))
    );
    assert_eq!(s.serverbound(63, vec![1]).unwrap(), None);
}

#[test]
fn a_26_2_clients_respawn_has_its_game_types_as_bytes() {
    let s = in_play();
    let mut w = Writer::new();
    w.varint(0);
    w.string("minecraft:overworld");
    // 26.4: the game type a VarInt, the previous one as id + 1 (0 for none).
    w.varint(1);
    w.varint(0);
    w.bool(true);
    w.bool(false);
    w.varint(0);
    w.varint(63);
    w.i8(3);
    let sent = s
        .clientbound(&body(packet_ids::play::clientbound::RESPAWN, &w.data))
        .unwrap()
        .unwrap();
    let mut r = Reader::new(&sent);
    r.varint().unwrap();
    let mut e = Writer::new();
    e.varint(0);
    e.string("minecraft:overworld");
    e.i64(0);
    e.u8(1);
    e.u8(0xff);
    e.bool(false);
    e.bool(true);
    e.bool(false);
    e.varint(0);
    e.varint(63);
    e.i8(3);
    assert_eq!(r.rest(), &e.data[..]);
}

#[test]
fn a_26_2_clients_stats_and_map_decorations_take_its_registry_ids() {
    let s = in_play();
    // custom stat bell_ring: 71 pinned, 70 in 26.2.
    let sent = s
        .clientbound(&body(
            packet_ids::play::clientbound::AWARD_STATS,
            &[1, 8, 71, 5],
        ))
        .unwrap()
        .unwrap();
    assert_eq!(&sent[1..], &[1, 8, 70, 5]);
    // A decoration 26.2 lacks (abandoned_camp, 35 pinned) is not drawn; banner_black (25) keeps its id.
    let map = |kind: i32| {
        play::Clientbound::MapItemData(play::MapItemData {
            map_id: 1,
            scale: 0,
            locked: false,
            decorations: Some(vec![play::MapDecoration {
                kind,
                x: 1,
                y: 2,
                rot: 3,
                name: None,
            }]),
            patch: None,
        })
        .encode()
    };
    let sent = s.clientbound(&map(25)).unwrap().unwrap();
    let mut r = Reader::new(&sent);
    r.varint().unwrap();
    match play::MapItemData::read(&mut r) {
        Ok(m) => assert_eq!(m.decorations.unwrap().len(), 1),
        Err(e) => panic!("{e}"),
    }
    let sent = s.clientbound(&map(35)).unwrap().unwrap();
    let mut r = Reader::new(&sent);
    r.varint().unwrap();
    assert_eq!(
        play::MapItemData::read(&mut r)
            .unwrap()
            .decorations
            .unwrap()
            .len(),
        0
    );
}

#[test]
fn the_recipe_packets_of_a_1_21_1_client_are_not_passed_on() {
    let s = ClientSession::in_play(ServerVersion::V1_21_1);
    let key = |id: i32| {
        let mut w = Writer::new();
        if id == 34 {
            w.varint(2);
        }
        w.string("minecraft:oak_planks");
        if id == 34 {
            w.bool(false);
        }
        w.data
    };
    // place_recipe is 34 and recipe_book_seen_recipe 41 in 1.21.1 (packets report); both name the recipe by key.
    assert_eq!(s.serverbound(34, key(34)).unwrap(), None);
    assert_eq!(s.serverbound(41, key(41)).unwrap(), None);
    // The settings packet is laid out alike and goes on (40 in 1.21.1, 47 pinned).
    assert_eq!(
        s.serverbound(40, vec![0, 1, 0]).unwrap(),
        Some((
            packet_ids::play::serverbound::RECIPE_BOOK_CHANGE_SETTINGS,
            vec![0, 1, 0]
        ))
    );
}

#[test]
fn a_26_2_digging_action_past_0_is_one_up() {
    let s = in_play();
    let action = |n: i32| {
        let mut w = Writer::new();
        w.varint(n);
        w.i64(crate::buf::pack_block_pos([1, 2, 3]));
        w.u8(1);
        w.varint(9);
        // player_action: 41 in both.
        let (id, payload) = s.serverbound(41, w.data).unwrap().unwrap();
        assert_eq!(id, packet_ids::play::serverbound::PLAYER_ACTION);
        match play::Serverbound::decode(id, &payload).unwrap() {
            play::Serverbound::PlayerAction(p) => {
                assert_eq!((p.pos, p.direction, p.sequence), ([1, 2, 3], 1, 9));
                p.action
            }
            other => panic!("{other:?}"),
        }
    };
    assert_eq!(action(0), 0); // start destroying
    assert_eq!(action(1), 2); // abort: 1 in 26.2, 2 in 26.3
    assert_eq!(action(2), 3); // stop destroying
    assert_eq!(action(6), 8); // swap held items: 6 in 26.2, 8 in 26.4
}

#[test]
fn a_26_3_swap_and_stab_are_one_up() {
    let s = ClientSession::in_play(ServerVersion::V26_3);
    let action = |n: i32| {
        let mut w = Writer::new();
        w.varint(n);
        w.i64(crate::buf::pack_block_pos([1, 2, 3]));
        w.u8(1);
        w.varint(9);
        let sent = ServerVersion::V26_3
            .serverbound_id(State::Play, packet_ids::play::serverbound::PLAYER_ACTION)
            .unwrap();
        let (id, payload) = s.serverbound(sent, w.data).unwrap().unwrap();
        match play::Serverbound::decode(id, &payload).unwrap() {
            play::Serverbound::PlayerAction(p) => p.action,
            other => panic!("{other:?}"),
        }
    };
    assert_eq!(action(1), 1); // change_destroy_direction, same in both
    assert_eq!(action(5), 5); // release_use_item, same in both
    assert_eq!(action(7), 8); // swap held items: 7 in 26.3, 8 in 26.4
    assert_eq!(action(8), 9); // stab: 8 in 26.3, 9 in 26.4
}

#[test]
fn a_26_3_clients_teleport_acceptance_keeps_its_position_and_rotation() {
    let s = ClientSession::in_play(ServerVersion::V26_3);
    let mut w = Writer::new();
    w.varint(1);
    for v in [100.5, 46.0, 100.5] {
        w.f64(v);
    }
    w.f32(180.0);
    w.f32(5.0);
    let (id, payload) = s.serverbound(0, w.data.clone()).unwrap().unwrap();
    assert_eq!(id, packet_ids::play::serverbound::ACCEPT_TELEPORTATION);
    assert_eq!(payload, w.data);
}

/// An older client follows each accepted teleport with a move to the same place; 26.3 doesn't (its
/// accept carries the place), and two moves in one client tick are kicked as invalid movement.
#[test]
fn the_move_an_older_client_sends_after_accepting_a_teleport_is_not_passed_on() {
    let s = accepted_teleport();
    // move_player_pos_rot: 31 in both. The echo of the accepted place is not sent on...
    assert!(s.serverbound(31, pos_rot(100.5)).unwrap().is_none());
    // ...but the client's next real move is.
    assert!(s.serverbound(31, pos_rot(100.5)).unwrap().is_some());
    assert!(s.serverbound(31, pos_rot(101.0)).unwrap().is_some());
}

/// A pearl's teleport leaves the look relative: the echo carries wherever the player looks by then.
#[test]
fn the_echo_of_a_teleport_with_a_relative_look_is_dropped_however_the_player_turned() {
    use play::relative::{X_ROT, Y_ROT};
    for version in [ServerVersion::V1_21_3, ServerVersion::V26_2] {
        let s = ClientSession::in_play(version);
        send_teleport(&s, 1, [100.5, 46.0, 100.5], 0.0, 0.0, Y_ROT | X_ROT);
        // The client's yaw is 180 and pitch 0, which it never reported.
        let moved = if version == ServerVersion::V1_21_3 {
            29
        } else {
            s.serverbound(0, vec![1]).unwrap().unwrap();
            31
        };
        assert!(s.serverbound(moved, pos_rot(100.5)).unwrap().is_none());
        if version == ServerVersion::V1_21_3 {
            s.serverbound(0, vec![1]).unwrap().unwrap();
        }
        assert!(s.serverbound(moved, pos_rot(100.5)).unwrap().is_some());
    }
}

/// Only the axis the teleport left relative may differ; the other one still tells a real move apart.
#[test]
fn the_echo_compares_the_rotation_axis_the_teleport_set() {
    use play::relative::{X_ROT, Y_ROT};
    // `pos_rot` looks at yaw 180, pitch 0.
    for (relatives, relative_differs, absolute_differs) in [
        (Y_ROT, [0.0, 0.0], [180.0, 30.0]),
        (X_ROT, [180.0, 30.0], [0.0, 0.0]),
    ] {
        for (look, dropped) in [(relative_differs, true), (absolute_differs, false)] {
            let s = ClientSession::in_play(ServerVersion::V26_2);
            let [yaw, pitch] = look;
            send_teleport(&s, 1, [100.5, 46.0, 100.5], yaw, pitch, relatives);
            s.serverbound(0, vec![1]).unwrap().unwrap();
            let echo = s.serverbound(31, pos_rot(100.5)).unwrap();
            assert_eq!(echo.is_none(), dropped, "flags {relatives:#x}, {look:?}");
        }
    }
}

/// 1.21.3's echo comes before its accept: the accept states the look the dropped echo carried.
#[test]
fn a_1_21_3_accept_keeps_the_look_of_the_echo_it_followed() {
    use play::relative::{X_ROT, Y_ROT};
    let s = ClientSession::in_play(ServerVersion::V1_21_3);
    send_teleport(&s, 1, [100.5, 46.0, 100.5], 0.0, 0.0, Y_ROT | X_ROT);
    assert!(s.serverbound(29, pos_rot(100.5)).unwrap().is_none());
    let (_, accept) = s.serverbound(0, vec![1]).unwrap().unwrap();
    // The id, three coordinates, then yaw and pitch.
    let look = &accept[1 + 24..];
    assert_eq!(look, [180f32.to_be_bytes(), 0f32.to_be_bytes()].concat());
}

fn send_teleport(
    s: &ClientSession,
    id: i32,
    position: [f64; 3],
    yaw: f32,
    pitch: f32,
    relatives: i32,
) {
    let p = play::Clientbound::PlayerPosition(play::PlayerPosition {
        teleport: id,
        position,
        delta: [0.0; 3],
        yaw,
        pitch,
        relatives,
    });
    s.clientbound(&p.encode()).unwrap().unwrap();
}

/// A session sent teleport 1 to (100.5, 46, 100.5), yaw 180, pitch 0.
fn teleported(version: ServerVersion) -> ClientSession {
    let s = ClientSession::in_play(version);
    send_teleport(&s, 1, [100.5, 46.0, 100.5], 180.0, 0.0, 0);
    s
}

/// A 26.2 session that sent teleport 1 to (100.5, 46, 100.5), yaw 180, and read the client's accept.
fn accepted_teleport() -> ClientSession {
    let s = teleported(ServerVersion::V26_2);
    // accept_teleportation: 0 in both.
    s.serverbound(0, vec![1]).unwrap().unwrap();
    s
}

/// move_player_pos_rot (31 in both) to (x, 46, 100.5), yaw 180, pitch 0, on the ground.
fn pos_rot(x: f64) -> Vec<u8> {
    let mut w = Writer::new();
    for v in [x, 46.0, 100.5] {
        w.f64(v);
    }
    w.f32(180.0);
    w.f32(0.0);
    w.u8(1);
    w.data
}

#[test]
fn the_echo_move_is_dropped_with_other_packets_between_it_and_the_accept() {
    let s = accepted_teleport();
    // keep_alive (28 in both) and a main-hand swing (63 in 26.2, 26.3's punch 46) come first.
    assert_eq!(
        s.serverbound(28, vec![0; 8]).unwrap(),
        Some((28, vec![0; 8]))
    );
    assert_eq!(s.serverbound(63, vec![0]).unwrap(), Some((46, Vec::new())));
    assert_eq!(s.serverbound(31, pos_rot(100.5)).unwrap(), None);
    // The echo came: the same place again is a move of its own.
    assert!(s.serverbound(31, pos_rot(100.5)).unwrap().is_some());
}

#[test]
fn a_move_other_than_the_echo_goes_on_and_ends_the_wait_for_it() {
    let s = accepted_teleport();
    assert_eq!(
        s.serverbound(31, pos_rot(101.0)).unwrap(),
        Some((31, pos_rot(101.0)))
    );
    // Back at the accepted place a tick later: a real move, passed on.
    assert_eq!(
        s.serverbound(31, pos_rot(100.5)).unwrap(),
        Some((31, pos_rot(100.5)))
    );
    // A turn (move_player_rot: 32 in both) ends the wait too.
    let s = accepted_teleport();
    let mut w = Writer::new();
    w.f32(90.0);
    w.f32(0.0);
    w.u8(1);
    assert!(s.serverbound(32, w.data).unwrap().is_some());
    assert!(s.serverbound(31, pos_rot(100.5)).unwrap().is_some());
}

/// 1.21.2 and 1.21.3 send the echo before the accept: move_player_pos_rot (29 in 1.21.3, 31 in 26.3),
/// accept_teleportation (0), then the tick's own move.
#[test]
fn a_1_21_3_echo_before_its_accept_is_dropped() {
    let s = teleported(ServerVersion::V1_21_3);
    assert_eq!(s.serverbound(29, pos_rot(100.5)).unwrap(), None);
    let (id, _) = s.serverbound(0, vec![1]).unwrap().unwrap();
    assert_eq!(id, 0);
    // The tick's move at the same place goes on: nothing waits after the accept.
    assert_eq!(
        s.serverbound(29, pos_rot(100.5)).unwrap(),
        Some((31, pos_rot(100.5)))
    );
}

#[test]
fn a_1_21_3_move_elsewhere_or_a_second_echo_before_the_accept_goes_on() {
    let s = teleported(ServerVersion::V1_21_3);
    // A move from before the client took the teleport.
    assert_eq!(
        s.serverbound(29, pos_rot(90.0)).unwrap(),
        Some((31, pos_rot(90.0)))
    );
    assert_eq!(s.serverbound(29, pos_rot(100.5)).unwrap(), None);
    // One echo per teleport.
    assert_eq!(
        s.serverbound(29, pos_rot(100.5)).unwrap(),
        Some((31, pos_rot(100.5)))
    );
}

/// 1.21.1 has no client_tick_end: one follows each of its moves. 26.3's client_tick_end is 13.
#[test]
fn a_1_21_1_move_is_followed_by_one_client_tick_end() {
    let s = ClientSession::new(ServerVersion::V1_21_1);
    s.reading.store(to_u8(State::Play), Ordering::Release);
    // move_player_pos: 26 in 1.21.1, 30 in 26.3; x, y, z and the on-ground boolean.
    let mut w = Writer::new();
    for v in [1.0, 64.0, 2.0] {
        w.f64(v);
    }
    w.bool(true);
    let (id, _) = s.serverbound(26, w.data).unwrap().unwrap();
    assert_eq!(id, 30);
    assert_eq!(s.next_serverbound(), Some((13, Vec::new())));
    assert_eq!(s.next_serverbound(), None);
    // A keep-alive (24 in 1.21.1) is no move: nothing follows it.
    s.serverbound(24, vec![0; 8]).unwrap().unwrap();
    assert_eq!(s.next_serverbound(), None);
}

#[test]
fn a_1_21_4_move_is_followed_by_nothing() {
    let s = ClientSession::new(ServerVersion::V1_21_4);
    s.reading.store(to_u8(State::Play), Ordering::Release);
    // move_player_pos: 28 in 1.21.4; x, y, z and the flags byte (on the ground).
    let mut w = Writer::new();
    for v in [1.0, 64.0, 2.0] {
        w.f64(v);
    }
    w.u8(1);
    let (id, _) = s.serverbound(28, w.data).unwrap().unwrap();
    assert_eq!(id, 30);
    assert_eq!(s.next_serverbound(), None);
}

#[test]
fn a_26_2_teleport_confirmation_states_where_the_teleport_put_the_client() {
    use play::relative as rel;
    let s = in_play();
    let accept = |id: i32| {
        let mut w = Writer::new();
        w.varint(id);
        // accept_teleportation: 0 in both.
        let (pinned, payload) = s.serverbound(0, w.data).unwrap().unwrap();
        assert_eq!(pinned, packet_ids::play::serverbound::ACCEPT_TELEPORTATION);
        match play::Serverbound::decode(pinned, &payload).unwrap() {
            play::Serverbound::AcceptTeleportation(p) => {
                assert_eq!(p.id, id);
                ([p.x, p.y, p.z], p.yaw, p.pitch)
            }
            other => panic!("{other:?}"),
        }
    };
    send_teleport(&s, 1, [8.5, -60.0, 8.5], 90.0, 30.0, 0);
    assert_eq!(accept(1), ([8.5, -60.0, 8.5], 90.0, 30.0));
    // The client walks (move_player_pos: 30 in both), then is moved by (1, 2, 3) and turned by 10.
    let mut w = Writer::new();
    for v in [10.0, -60.0, 10.0] {
        w.f64(v);
    }
    w.u8(1);
    s.serverbound(30, w.data).unwrap().unwrap();
    send_teleport(
        &s,
        2,
        [1.0, 2.0, 3.0],
        10.0,
        30.0,
        rel::X | rel::Y | rel::Z | rel::Y_ROT,
    );
    assert_eq!(accept(2), ([11.0, -58.0, 13.0], 100.0, 30.0));
    // An unknown id: where the client last was.
    assert_eq!(accept(7), ([11.0, -58.0, 13.0], 100.0, 30.0));
}

/// A client that never accepts gets only its last 64 teleports remembered, but accepting the last
/// one still lands where all of them, applied in order, put it (an old client applies each).
#[test]
fn a_teleport_let_go_of_still_counts_for_the_relative_ones_after_it() {
    use play::relative as rel;
    let s = in_play();
    send_teleport(&s, 1, [100.0, 64.0, 200.0], 10.0, 0.0, 0);
    // 64 more, each one block east and turned by 2: with the first, 65 are sent.
    for id in 2..=65 {
        send_teleport(
            &s,
            id,
            [1.0, 0.0, 0.0],
            2.0,
            0.0,
            rel::X | rel::Y | rel::Z | rel::Y_ROT,
        );
    }
    let mut w = Writer::new();
    w.varint(65);
    let (pinned, payload) = s.serverbound(0, w.data).unwrap().unwrap();
    match play::Serverbound::decode(pinned, &payload).unwrap() {
        play::Serverbound::AcceptTeleportation(p) => {
            assert_eq!(p.id, 65);
            assert_eq!([p.x, p.y, p.z], [164.0, 64.0, 200.0]);
            assert_eq!(p.yaw, 10.0 + 64.0 * 2.0);
        }
        other => panic!("{other:?}"),
    }
}

#[test]
fn teleports_never_accepted_stay_capped_and_still_count_toward_the_place() {
    use play::relative as rel;
    let s = in_play();
    for id in 1..=200 {
        send_teleport(
            &s,
            id,
            [1.0, 0.0, 0.0],
            0.0,
            0.0,
            rel::X | rel::Y | rel::Z | rel::Y_ROT | rel::X_ROT,
        );
    }
    assert_eq!(s.teleports.lock().unwrap().len(), MAX_PENDING_TELEPORTS);
    // Accepting the last one applies all 200 moves of one block, the dropped ones included.
    let mut w = Writer::new();
    w.varint(200);
    let (pinned, payload) = s.serverbound(0, w.data).unwrap().unwrap();
    match play::Serverbound::decode(pinned, &payload).unwrap() {
        play::Serverbound::AcceptTeleportation(p) => assert_eq!(p.x, 200.0),
        other => panic!("{other:?}"),
    }
}
