#[test]
fn encode_rounds_ties_toward_positive_infinity() {
    assert_eq!(encode(-2.5 / 4096.0), -2);
    assert_eq!(encode(2.5 / 4096.0), 3);
}

fn state(x: f64) -> EntityState {
    EntityState {
        id: 7,
        uuid: 1,
        kind: "minecraft:zombie".into(),
        position: [x, 64.0, 0.0],
        yaw: 0.0,
        pitch: 0.0,
        head_yaw: 0.0,
        on_ground: true,
        velocity: [0.0; 3],
        acceleration_power: None,
        minecart_steps: None,
        data: 0,
        meta: Vec::new(),
        forced_meta: [0; 4],
        defaults: Vec::new(),
        equipment: Vec::new(),
        attributes: Vec::new(),
        precise: false,
        vertical_collision: false,
        horizontal_collision: false,
        needs_sync: false,
        sync_position: false,
        stepped: false,
        idle: false,
        bare: false,
        leash: None,
        spectator: false,
        watching: false,
        hidden: None,
        tracking_range: None,
        general: false,
    }
}

/// The send pass on several threads gives every client the bytes and tracking events of the
/// pass in order: a crowd of players with mobs, arrows and items walking, crossing sections,
/// joining (some synced as they join), leaving, idling, going bare and changing their data.
#[test]
#[ignore = "daily"]
fn send_on_threads_matches_send_in_order() {
    let mut seed = 0x853c_49e6_748f_ea9b_u64;
    let mut next = move |n: u64| {
        seed ^= seed << 13;
        seed ^= seed >> 7;
        seed ^= seed << 17;
        seed % n
    };
    let kinds = [
        "minecraft:zombie",
        "minecraft:sheep",
        "minecraft:arrow",
        "minecraft:item",
    ];
    let chunks: crate::fast_hash::FxHashSet<(i32, i32)> =
        (-6..6).flat_map(|x| (-6..6).map(move |z| (x, z))).collect();
    let mut compared = 0;
    for level in 0..12 {
        let mut both = [Entities::default(), Entities::default()];
        both[0].send_apart_always = Some(false);
        both[1].send_apart_always = Some(true);
        let players = 2 + next(40) as i32;
        let mut trackers: [Vec<Tracker>; 2] =
            std::array::from_fn(|_| (0..players).map(|_| Tracker::default()).collect());
        let mut outs: [Vec<Vec<crate::lan::Body>>; 2] =
            std::array::from_fn(|_| vec![Vec::new(); players as usize]);
        let mut all: Vec<EntityState> = (0..players + 30 + next(200) as i32)
            .map(|i| {
                let mut e = state((next(1000) as f64 / 1000.0 - 0.5) * 120.0);
                e.id = 1 + i;
                e.uuid = 1 + i as u128;
                e.position[2] = (next(1000) as f64 / 1000.0 - 0.5) * 120.0;
                if i >= players {
                    e.kind = kinds[next(4) as usize].into();
                } else {
                    e.kind = "minecraft:player".into();
                }
                e
            })
            .collect();
        let mut next_id = all.len() as i32 + 1;
        for tick in 0..25 {
            let mut synced = Vec::new();
            if next(3) == 0 {
                let mut e = state((next(1000) as f64 / 1000.0 - 0.5) * 60.0);
                (e.id, e.uuid) = (next_id, next_id as u128);
                e.kind = kinds[next(4) as usize].into();
                synced.push((next_id - 1, next_id));
                next_id += 1;
                all.push(e);
            }
            if next(3) == 0 && all.len() > players as usize + 1 {
                let at = players as usize + next((all.len() - players as usize) as u64) as usize;
                all.remove(at);
            }
            for e in &mut all {
                if next(3) != 0 {
                    e.position[0] += (next(1000) as f64 / 1000.0 - 0.5) * 3.0;
                    e.position[2] += (next(1000) as f64 / 1000.0 - 0.5) * 3.0;
                    e.yaw = next(360) as f32;
                    e.head_yaw = next(360) as f32;
                }
                e.on_ground = next(4) != 0;
                e.idle = e.kind != "minecraft:player" && next(5) == 0;
                e.needs_sync = next(10) == 0;
                e.bare = e.idle && next(2) == 0;
                if next(6) == 0 {
                    e.meta = vec![(0, serializer::BYTE, Value::Byte(next(4) as i8))];
                }
                e.velocity = [next(3) as f64 * 0.1, 0.0, 0.0];
            }
            let refs: Vec<&EntityState> = all.iter().collect();
            let moved: Vec<bool> = (0..players).map(|_| tick == 0 || next(2) == 0).collect();
            for side in 0..2 {
                let level_side = &mut both[side];
                level_side.synced.clone_from(&synced);
                for out in &mut outs[side] {
                    out.clear();
                }
                let mut viewers: Vec<Viewer> = trackers[side]
                    .iter_mut()
                    .zip(outs[side].iter_mut())
                    .enumerate()
                    .map(|(k, (tracker, out))| Viewer {
                        entity_id: 1 + k as i32,
                        horizon: true,
                        head_sync: false,
                        general_entity: false,
                        sources: None,
                        spectator: false,
                        permission: 0,
                        moved: moved[k],
                        position: all[k].position,
                        view_distance: 2 + (k as i32 % 4),
                        chunks: &chunks,
                        tracker,
                        out,
                        gone: None,
                    })
                    .collect();
                level_side.tick(&refs, &Riding::default(), &mut viewers, |_| Some(5));
            }
            let events = |trackers: &mut Vec<Tracker>| -> Vec<Vec<(bool, i32)>> {
                trackers
                    .iter_mut()
                    .map(|t| {
                        t.take_events()
                            .iter()
                            .map(|e| (e.start, e.entity))
                            .collect()
                    })
                    .collect()
            };
            let [first, second] = &mut trackers;
            assert_eq!(events(first), events(second), "level {level}, tick {tick}");
            assert_eq!(outs[0], outs[1], "level {level}, tick {tick}");
            compared += outs[0].iter().map(Vec::len).sum::<usize>();
        }
    }
    assert!(
        compared > 20_000,
        "the clients were sent their entities ({compared})"
    );
}

#[test]
fn states_are_written_over_last_ticks_in_place() {
    let mut states = States::default();
    let e = states.add(1, 1, "minecraft:zombie");
    e.position = [1.0, 2.0, 3.0];
    e.meta.push((9, serializer::FLOAT, Value::Float(20.0)));
    e.equipment.push((0, None));
    let (kind, meta) = (e.kind.as_ptr(), e.meta.as_ptr());
    states.push(state(2.0));
    states.clear();
    let e = states.add(3, 3, "minecraft:husk");
    // Nothing of the last tick's state is left, but its allocations are.
    let fresh = EntityState {
        id: 3,
        uuid: 3,
        kind: "minecraft:husk".into(),
        ..EntityState::default()
    };
    assert_eq!(*e, fresh);
    assert_eq!((e.kind.as_ptr(), e.meta.as_ptr()), (kind, meta));
    assert_eq!(states.as_slice(), std::slice::from_ref(&fresh));
    states.extend([state(5.0), state(6.0)]);
    assert_eq!(states.as_slice(), [fresh, state(5.0), state(6.0)]);
}

/// The room a crowd took is given back once it has been gone a while, and the entities
/// that stayed are sent what they would have been sent had there been no crowd worth
/// giving back.
#[test]
fn a_crowds_room_goes_without_changing_what_the_rest_are_sent() {
    let chunks: crate::fast_hash::FxHashSet<(i32, i32)> = [(0, 0)].into_iter().collect();
    // One crowd past the room kept, one within it, so only the first is given back.
    let run = |crowd: i32| {
        let mut level = Entities::default();
        let mut states = States::default();
        let mut tracker = Tracker::default();
        let mut sent = Vec::new();
        for tick in 0..ROOM_WAIT as i32 + 20 {
            states.clear();
            let ids = (1..=3).chain(10..10 + if tick == 0 { crowd } else { 0 });
            states.extend(ids.map(|id| {
                let x = if id < 10 {
                    f64::from(tick % 7) + 0.5
                } else {
                    8.0
                };
                let mut e = state(x);
                (e.id, e.uuid) = (id, id as u128);
                e
            }));
            let refs: Vec<&EntityState> = states.as_slice().iter().collect();
            let mut out = Vec::new();
            let mut viewers = [Viewer {
                entity_id: 1_000_000,
                horizon: true,
                head_sync: false,
                general_entity: false,
                sources: None,
                spectator: false,
                permission: 0,
                moved: tick == 0,
                position: [0.0, 64.0, 0.0],
                view_distance: 4,
                chunks: &chunks,
                tracker: &mut tracker,
                out: &mut out,
                gone: None,
            }];
            level.tick(&refs, &Riding::default(), &mut viewers, |_| Some(5));
            // The first two ticks hold the crowd's own spawns and removals.
            if tick > 1 {
                sent.push(out);
            }
        }
        (sent, level.states.room(), states.list.len())
    };
    let (after_crowd, room, listed) = run(KEPT_ROOM as i32 + 100);
    let (after_few, few_room, _) = run(100);
    assert_eq!(after_crowd, after_few);
    assert!(after_crowd.iter().any(|out| !out.is_empty()));
    assert_eq!((room, listed), (3, 3));
    assert_eq!(few_room, 103);
}

#[test]
fn room_goes_only_after_an_unbroken_quiet_wait() {
    let mut slack = Slack::default();
    let room = KEPT_ROOM * 4;
    for _ in 1..ROOM_WAIT {
        assert!(!slack.due(3, room));
    }
    // One busy pass in place of the last quiet one starts the wait again.
    assert!(!slack.due(room / 2, room));
    for _ in 1..ROOM_WAIT {
        assert!(!slack.due(3, room));
    }
    assert!(slack.due(3, room));
}

#[test]
fn states_past_this_ticks_go_when_room_is_given_back() {
    let mut states = States::default();
    states.extend((0..100).map(|n| state(f64::from(n))));
    states.clear();
    states.extend([state(5.0), state(6.0)]);
    states.shrink_to_fit();
    assert_eq!(states.as_slice(), [state(5.0), state(6.0)]);
    assert_eq!((states.list.len(), states.resolved.len()), (2, 2));
    assert!(states.list.capacity() < 100);
    states.push(state(7.0));
    assert_eq!(states.as_slice(), [state(5.0), state(6.0), state(7.0)]);
}

/// The guest reset keeps equipment and attribute entries for an in-place rewrite.
/// The ordinary `States::add` clears them while keeping their allocations.
#[test]
fn reusing_reset_keeps_equipment_and_attributes_for_the_next_guest() {
    let mut states = States::default();
    let e = states.add(1, 1, "minecraft:player");
    e.equipment.push((0, None));
    e.attributes.push(AttributeSnapshot {
        attribute: 1,
        base: 20.0,
        modifiers: Vec::new(),
    });
    e.meta.push((9, serializer::FLOAT, Value::Float(20.0)));
    let (equipment, attributes) = (e.equipment.as_ptr(), e.attributes.as_ptr());
    e.reset_reusing_equipment_and_attributes(2, 7, "minecraft:player");
    assert_eq!((e.id, e.uuid, e.kind.as_str()), (2, 7, "minecraft:player"));
    assert_eq!(
        e.equipment,
        [(0, None)],
        "the entries the next fill rewrites in place"
    );
    assert_eq!(e.attributes.len(), 1);
    assert_eq!(e.attributes[0].attribute, 1);
    assert!(e.meta.is_empty(), "meta is still reset");
    assert_eq!(
        (e.equipment.as_ptr(), e.attributes.as_ptr()),
        (equipment, attributes),
        "their allocations are kept"
    );
    states.clear();
    let e = states.add(3, 3, "minecraft:zombie");
    assert!(
        e.equipment.is_empty() && e.attributes.is_empty(),
        "the plain reset clears them"
    );
    assert_eq!(
        e.equipment.as_ptr(),
        equipment,
        "clearing keeps the allocation"
    );
}

#[test]
fn resolve_uuids_reuses_a_slots_uuid_for_the_same_entity_id() {
    let mut states = States::default();
    let mut resolved = Vec::new();
    let mut resolve = |id: u32| {
        resolved.push(id);
        100 + u128::from(id)
    };
    for _ in 0..2 {
        states.clear();
        states.add(7, 0, "minecraft:zombie");
        states.add(9, 0, "minecraft:cow");
        states.resolve_uuids(&mut resolve);
        assert_eq!(states.as_slice()[0].uuid, 107);
        assert_eq!(states.as_slice()[1].uuid, 109);
    }
    // Same ids in the same slots resolve once; a new id in a slot resolves
    // again, a pushed state resolves even with its slot's id, and a bare
    // state is never resolved (its UUID is never read).
    states.clear();
    states.add(8, 0, "minecraft:pig");
    states.resolve_uuids(&mut resolve);
    assert_eq!(states.as_slice()[0].uuid, 108);
    states.clear();
    let mut pushed = state(0.0);
    pushed.id = 8;
    pushed.uuid = 0;
    states.push(pushed);
    states.resolve_uuids(&mut resolve);
    assert_eq!(states.as_slice()[0].uuid, 108);
    states.clear();
    states.add(10, 0, "minecraft:zombie").bare = true;
    states.resolve_uuids(&mut resolve);
    assert_eq!(states.as_slice()[0].uuid, 0);
    // `i32::MIN` is a valid entity id (u32 2^31), not an empty cache slot.
    states.clear();
    states.add(i32::MIN, 0, "minecraft:zombie");
    states.resolve_uuids(&mut resolve);
    assert_eq!(states.as_slice()[0].uuid, 100 + u128::from(1u32 << 31));
    drop(resolve);
    assert_eq!(resolved, [7, 9, 8, 8, 1 << 31]);
}

/// The entity as added this tick, then its updates (one a tick).
fn added(e: &EntityState) -> ServerEntity {
    ServerEntity::new(e, Some(100), &Riding::default())
}
fn changes(s: &mut ServerEntity, e: &EntityState) -> Vec<play::Clientbound> {
    let mut out = Vec::new();
    s.send_changes(e, &Riding::default(), &mut out);
    out
}

/// The exact head yaw goes where the byte-sized `RotateHead` goes, but only to a
/// client that negotiated the channel.
#[test]
fn exact_head_yaw_goes_only_to_a_client_that_negotiated_it() {
    use horizon_protocol::buf::Reader;
    let chunks = [(0, 0)].into_iter().collect();
    let mut all = vec![state(0.0)];
    let mut trackers = [Tracker::default(), Tracker::default()];
    let mut outs: [Vec<crate::lan::Body>; 2] = [Vec::new(), Vec::new()];
    let mut level = Entities::default();
    let mut viewers: Vec<Viewer> = trackers
        .iter_mut()
        .zip(outs.iter_mut())
        .enumerate()
        .map(|(k, (tracker, out))| Viewer {
            entity_id: 100 + k as i32,
            spectator: false,
            permission: 0,
            horizon: true,
            head_sync: k == 0,
            general_entity: false,
            moved: true,
            position: [0.0; 3],
            view_distance: 10,
            chunks: &chunks,
            sources: None,
            tracker,
            out,
            gone: None,
        })
        .collect();
    let tick = |all: &mut Vec<EntityState>, level: &mut Entities, viewers: &mut [Viewer<'_>]| {
        let refs: Vec<&EntityState> = all.iter().collect();
        level.tick(&refs, &Riding::default(), viewers, |_| Some(100));
    };
    // The first tick pairs both clients with the zombie.
    tick(&mut all, &mut level, &mut viewers);
    // A head turn no byte carries, sent at once rather than at its update interval.
    all[0].head_yaw = 12.34;
    all[0].needs_sync = true;
    tick(&mut all, &mut level, &mut viewers);
    drop(viewers);
    let heads = |out: &[crate::lan::Body]| -> Vec<f32> {
        let mut yaws = Vec::new();
        for packet in out.iter().flat_map(crate::lan::Body::packets) {
            let mut r = Reader::new(packet);
            let Ok(id) = r.varint() else { continue };
            if let Ok(play::Clientbound::CustomPayload(p)) = play::Clientbound::decode(id, r.rest())
                && p.channel == head_rotation_sync::CHANNEL
            {
                yaws.extend(
                    head_rotation_sync::decode(&p.data)
                        .unwrap()
                        .heads
                        .iter()
                        .map(|h| h.yaw),
                );
            }
        }
        yaws
    };
    // The pairing's exact yaw, then the turn; none for the client without the channel.
    assert_eq!(heads(&outs[0]), vec![0.0, 12.34]);
    assert!(heads(&outs[1]).is_empty());
    // Both got the vanilla byte-sized rotation.
    let rotates = |out: &[crate::lan::Body]| {
        out.iter()
            .flat_map(crate::lan::Body::packets)
            .any(|packet| {
                let mut r = Reader::new(packet);
                let Ok(id) = r.varint() else { return false };
                matches!(
                    play::Clientbound::decode(id, r.rest()),
                    Ok(play::Clientbound::RotateHead(_))
                )
            })
    };
    assert!(rotates(&outs[0]) && rotates(&outs[1]));
}

#[test]
fn forced_default_is_sent_on_each_write_but_equal_unforced_is_not() {
    let mut display = state(0.0);
    display.kind = "minecraft:block_display".into();
    display.defaults.push((8, serializer::INT, Value::Int(0)));
    let mut tracker = added(&display);
    for _ in 0..2 {
        display.forced_meta[0] = 1 << 8;
        let packets = changes(&mut tracker, &display);
        assert_eq!(packets.iter().filter(|p| matches!(p,
            play::Clientbound::SetEntityData(data) if data.values == [(8, serializer::INT, Value::Int(0))]
        )).count(), 1);
        display.forced_meta = [0; 4];
        assert!(
            !changes(&mut tracker, &display)
                .iter()
                .any(|p| matches!(p, play::Clientbound::SetEntityData(_)))
        );
    }
}

#[test]
fn a_falling_block_sends_gravity_restored_between_position_updates() {
    let mut sand = state(0.0);
    sand.kind = "minecraft:falling_block".into();
    sand.on_ground = false;
    sand.meta.push((5, serializer::BOOLEAN, Value::Bool(true)));
    let mut tracker = added(&sand);
    // Tick zero is a position update. The flag changes on the next tick.
    changes(&mut tracker, &sand);
    sand.meta.clear();
    let packets = changes(&mut tracker, &sand);
    assert!(packets.iter().any(|packet| matches!(packet,
        play::Clientbound::SetEntityData(data)
            if data.values == [(5, serializer::BOOLEAN, Value::Bool(false))]
    )));
}

#[test]
fn furnace_cart_sends_unpowered_metadata_when_fuel_runs_out() {
    let mut cart = state(0.0);
    cart.kind = "minecraft:furnace_minecart".into();
    cart.defaults
        .push((13, serializer::BOOLEAN, Value::Bool(false)));
    cart.meta.push((13, serializer::BOOLEAN, Value::Bool(true)));
    let mut tracker = added(&cart);
    cart.meta.clear();
    let mut packets = Vec::new();
    tracker.send_dirty(&cart, true, &mut packets);
    assert!(packets.iter().any(|packet| matches!(packet,
        play::Clientbound::SetEntityData(data)
            if data.values.contains(&(13, serializer::BOOLEAN, Value::Bool(false)))
    )));
}

#[test]
fn moves_go_out_every_update_interval() {
    let mut s = added(&state(0.0));
    let mut spawn = Vec::new();
    s.pairing(
        &state(0.0),
        s.last_sent(),
        100,
        &Riding::default(),
        &mut spawn,
    );
    assert!(matches!(spawn[..], [play::Clientbound::AddEntity(_)]));
    // Tick 0 is due and a multiple of 60: the position goes out unchanged.
    assert!(matches!(
        changes(&mut s, &state(0.0))[..],
        [play::Clientbound::MoveEntityPos(_)]
    ));
    // A zombie updates every third tick.
    assert!(changes(&mut s, &state(0.5)).is_empty());
    assert!(changes(&mut s, &state(0.5)).is_empty());
    assert!(matches!(
        changes(&mut s, &state(0.5))[..],
        [play::Clientbound::MoveEntityPos(_)]
    ));
    for _ in 0..2 {
        changes(&mut s, &state(40.0));
    }
    let jump = changes(&mut s, &state(40.0));
    assert!(matches!(jump[0], play::Clientbound::EntityPositionSync(_)));
}

#[test]
fn a_knocked_back_mob_is_sent_at_once() {
    let mut s = added(&state(0.0));
    changes(&mut s, &state(0.0));
    // Not due (tick 1 of 3), but LivingEntity.knockback set needsSync:
    // its move and its new motion go out now.
    let mut knocked = state(0.3);
    knocked.velocity = [0.2, 0.3, 0.0];
    knocked.needs_sync = true;
    let out = changes(&mut s, &knocked);
    assert!(
        matches!(
            out[..],
            [
                play::Clientbound::SetEntityMotion(_),
                play::Clientbound::MoveEntityPos(_)
            ]
        ),
        "{out:?}"
    );
    // Then every third tick again.
    assert!(changes(&mut s, &state(0.5)).is_empty());
    assert!(matches!(
        changes(&mut s, &state(0.6))[..],
        [
            play::Clientbound::SetEntityMotion(_),
            play::Clientbound::MoveEntityPos(_)
        ]
    ));
}

/// ServerEntity.sendChanges sends the motion of an entity that doesn't
/// track deltas (a player) while it glides: `entity.needsSync ||
/// trackDelta || entity instanceof LivingEntity l && l.isFallFlying()`,
/// on its update ticks (every 2nd for a player), when it moved away from
/// lastSentMovement by more than 1.0E-7 squared.
#[test]
fn a_gliding_player_sends_its_motion() {
    let motion = |out: &[play::Clientbound]| -> Vec<[f64; 3]> {
        out.iter()
            .filter_map(|p| match p {
                play::Clientbound::SetEntityMotion(m) if m.id == 7 => Some(m.velocity),
                _ => None,
            })
            .collect()
    };
    let mut e = state(0.0);
    e.kind = "minecraft:player".into();
    e.on_ground = false;
    let mut s = added(&e);
    // Falling without the elytra open: no motion, due or not.
    e.velocity = [0.5, -0.1, 0.0];
    assert!(motion(&changes(&mut s, &e)).is_empty());
    assert!(motion(&changes(&mut s, &e)).is_empty());
    // Gliding (DATA_SHARED_FLAGS_ID bit 7): tick 2 is due.
    e.meta = vec![(0, serializer::BYTE, Value::Byte(-0x80))];
    assert_eq!(motion(&changes(&mut s, &e)), [[0.5, -0.1, 0.0]]);
    // Tick 3 isn't due; tick 4 sends the new motion.
    e.velocity = [0.6, -0.05, 0.1];
    assert!(motion(&changes(&mut s, &e)).is_empty());
    assert_eq!(motion(&changes(&mut s, &e)), [[0.6, -0.05, 0.1]]);
    // Unchanged: nothing on tick 6.
    changes(&mut s, &e);
    assert!(motion(&changes(&mut s, &e)).is_empty());
}

/// `ServerEntity.getRequiresPrecisePosition` is false for an item, so a
/// drop whose data has to be sent again still moves by a delta; only the
/// collision case takes the exact-position packet.
#[test]
fn an_item_that_needs_its_data_sent_again_still_moves_by_a_delta() {
    let mut e = state(0.0);
    e.kind = "minecraft:item".into();
    e.position = [0.3, 64.0, 0.3];
    let mut s = added(&e);
    e.needs_sync = true;
    e.position = [0.7, 64.0, 0.3];
    assert!(matches!(
        changes(&mut s, &e)[..],
        [play::Clientbound::MoveEntityPos(_)]
    ));
}

#[test]
fn fireballs_bundle_their_motion_with_their_power() {
    let mut e = state(0.0);
    e.kind = "minecraft:fireball".into();
    e.on_ground = false;
    let mut s = added(&e);
    e.velocity = [0.0, 0.0, 0.5];
    let out = changes(&mut s, &e);
    assert!(matches!(
        out[..],
        [
            play::Clientbound::BundleDelimiter(_),
            play::Clientbound::SetEntityMotion(_),
            play::Clientbound::ProjectilePower(play::ProjectilePower { power, .. }),
            play::Clientbound::BundleDelimiter(_),
            play::Clientbound::MoveEntityPos(_),
        ] if power == 0.1
    ));
}

#[test]
fn a_deflected_fireballs_bundle_carries_its_halved_power() {
    // ServerEntity.sendChanges bundles the velocity with
    // `projectile.accelerationPower`. A breeze's deflection halves it and
    // sets needsSync, so the guest is told 0.05 in the same tick it turns.
    let mut e = state(0.0);
    e.kind = "minecraft:fireball".into();
    e.on_ground = false;
    e.acceleration_power = Some(0.1);
    let mut s = added(&e);
    e.acceleration_power = Some(0.05);
    e.velocity = [0.0, 0.0, -0.05];
    e.needs_sync = true;
    let out = changes(&mut s, &e);
    assert!(
        matches!(
            out[..],
            [
                play::Clientbound::BundleDelimiter(_),
                play::Clientbound::SetEntityMotion(_),
                play::Clientbound::ProjectilePower(play::ProjectilePower { power, .. }),
                play::Clientbound::BundleDelimiter(_),
                play::Clientbound::MoveEntityPos(_),
            ] if power == 0.05
        ),
        "{out:?}"
    );
}

#[test]
fn arrows_send_position_and_rotation_every_update() {
    let mut e = state(0.0);
    e.kind = "minecraft:arrow".into();
    let mut s = added(&e);
    assert!(matches!(
        changes(&mut s, &e)[..],
        [play::Clientbound::MoveEntityPosRot(_)]
    ));
}

/// `ServerEntity.isFullPrecisionEncodingRequired`: an item that came to
/// rest against a block gets its exact position, because a delta decodes
/// to the 1/4096 grid. Vanilla's axis pairs cross over, and another kind
/// of entity that collided is not an item.
#[test]
fn an_item_stopped_by_a_block_needs_full_precision() {
    let mut item = state(0.0);
    item.kind = "minecraft:item".into();
    item.position = [0.3, 64.0, 0.3];
    assert!(!full_precision_required(&item, [1, 0, 0]));
    item.vertical_collision = true;
    assert!(full_precision_required(&item, [1, 0, 0]));
    item.vertical_collision = false;
    item.horizontal_collision = true;
    // A horizontal stop pairs an x delta with z, exactly as vanilla does.
    assert!(full_precision_required(&item, [1, 0, 0]));
    item.position[2] = 0.5;
    assert!(!full_precision_required(&item, [1, 0, 0]));
    // A drop that only moved in y says nothing about x and z.
    item.position[2] = 0.3;
    assert!(!full_precision_required(&item, [0, 9, 0]));
    item.kind = "minecraft:zombie".into();
    assert!(!full_precision_required(&item, [1, 0, 0]));
}

/// The same through `send_changes`: a slow item stopped by a wall would
/// have its resting point rounded to the delta grid, so at its next update
/// (an item's is every 20 ticks) it goes out as a position sync carrying
/// the exact point; one that hit nothing keeps the quantised delta.
#[test]
fn a_slow_item_stopped_by_a_wall_syncs_its_exact_position() {
    let stop = |collision: bool| {
        let mut e = state(0.0);
        e.kind = "minecraft:item".into();
        let mut s = added(&e);
        changes(&mut s, &e);
        e.position = [0.3, 64.0, 0.3];
        e.horizontal_collision = collision;
        for _ in 0..19 {
            assert!(changes(&mut s, &e).is_empty());
        }
        changes(&mut s, &e)
    };
    let out = stop(true);
    assert!(
        matches!(&out[..], [play::Clientbound::EntityPositionSync(p)]
            if p.path.end() == [0.3, 64.0, 0.3]),
        "{out:?}"
    );
    let out = stop(false);
    assert!(matches!(&out[..], [play::Clientbound::MoveEntityPos(_)]));
}

#[test]
fn precise_entities_sync_their_position() {
    let mut e = state(0.0);
    e.kind = "minecraft:tnt".into();
    e.precise = true;
    let mut s = added(&e);
    assert!(matches!(
        changes(&mut s, &e)[..],
        [play::Clientbound::EntityPositionSync(_)]
    ));
}

#[test]
fn landing_sends_a_position_sync() {
    let mut e = state(0.0);
    let mut s = added(&e);
    changes(&mut s, &e);
    e.on_ground = false;
    changes(&mut s, &e);
    changes(&mut s, &e);
    assert!(matches!(
        changes(&mut s, &e)[..],
        [play::Clientbound::EntityPositionSync(_)]
    ));
}

#[test]
fn attributes_pair_whole_then_send_the_changed_instances_when_due() {
    let speed = |base| AttributeSnapshot {
        attribute: 26,
        base,
        modifiers: Vec::new(),
    };
    let armor = AttributeSnapshot {
        attribute: 1,
        base: 0.0,
        modifiers: Vec::new(),
    };
    let mut e = state(0.0);
    e.attributes = vec![speed(0.23), armor];
    let mut s = added(&e);
    let mut spawn = Vec::new();
    s.pairing(&e, s.last_sent(), 100, &Riding::default(), &mut spawn);
    let Some(play::Clientbound::UpdateAttributes(p)) = spawn.get(1) else {
        panic!("expected the attributes after the add");
    };
    assert_eq!(p.values, e.attributes);
    changes(&mut s, &e);
    e.attributes[0] = speed(0.3);
    // Not due (a zombie's interval is 3): sendDirtyEntityData waits for the update.
    assert!(changes(&mut s, &e).is_empty());
    assert!(changes(&mut s, &e).is_empty());
    let out = changes(&mut s, &e);
    let Some(play::Clientbound::UpdateAttributes(p)) = out
        .iter()
        .find(|p| matches!(p, play::Clientbound::UpdateAttributes(_)))
    else {
        panic!("expected the changed attribute");
    };
    assert_eq!(p.values, vec![speed(0.3)]);
}

#[test]
fn cleared_flags_and_pose_go_back_to_their_default() {
    let mut e = state(0.0);
    let mut s = added(&e);
    changes(&mut s, &e);
    // A crouching player: the crouch flag and the crouching pose.
    e.meta = vec![
        (0, serializer::BYTE, Value::Byte(2)),
        (6, serializer::POSE, Value::Id(5)),
    ];
    changes(&mut s, &e);
    e.meta.clear();
    let data = changes(&mut s, &e)
        .into_iter()
        .find_map(|p| match p {
            play::Clientbound::SetEntityData(d) => Some(d),
            _ => None,
        })
        .expect("standing up is sent");
    assert_eq!(
        data.values,
        vec![
            (0, serializer::BYTE, Value::Byte(0)),
            (6, serializer::POSE, Value::Id(0)),
        ]
    );
    assert!(changes(&mut s, &e).is_empty());
}

#[test]
fn an_emptied_item_frame_sends_its_empty_item_and_rotation() {
    let mut e = state(0.0);
    e.kind = "minecraft:item_frame".into();
    let mut s = added(&e);
    changes(&mut s, &e);
    e.meta = vec![
        (
            9,
            serializer::ITEM_STACK,
            Value::Item(Some(Stack::new(5, 1))),
        ),
        (10, serializer::INT, Value::Int(3)),
    ];
    changes(&mut s, &e);
    // Punched out (ItemFrame.removeFramedMap, setItem(EMPTY)): both back to the default.
    e.meta.clear();
    let data = changes(&mut s, &e)
        .into_iter()
        .find_map(|p| match p {
            play::Clientbound::SetEntityData(d) => Some(d),
            _ => None,
        })
        .expect("the empty frame is sent");
    assert_eq!(
        data.values,
        vec![
            (9, serializer::ITEM_STACK, Value::Item(None)),
            (10, serializer::INT, Value::Int(0)),
        ]
    );
}

#[test]
fn a_cleared_crystal_beam_is_sent() {
    let mut e = state(0.0);
    e.kind = "minecraft:end_crystal".into();
    e.defaults = vec![(8, serializer::OPTIONAL_BLOCK_POS, Value::OptPos(None))];
    e.meta = vec![(
        8,
        serializer::OPTIONAL_BLOCK_POS,
        Value::OptPos(Some([0, 128, 0])),
    )];
    let mut s = added(&e);
    e.meta.clear();
    let mut packets = Vec::new();
    s.send_dirty(&e, true, &mut packets);
    let sent: Vec<_> = packets
        .iter()
        .filter_map(|p| match p {
            play::Clientbound::SetEntityData(d) => Some(d.values.clone()),
            _ => None,
        })
        .flatten()
        .collect();
    assert_eq!(
        sent,
        vec![(8, serializer::OPTIONAL_BLOCK_POS, Value::OptPos(None))]
    );
}

/// `ServerEntity.handleMinecartPosRot`: the steps the server cart
/// recorded this tick (drained into the state by `lan_entities`) go out
/// as one `MoveMinecartAlongTrack` to every client tracking the cart —
/// the integrated host window is a tracking client like any guest, so
/// its rider camera plays the same curve a remote client's does.
#[test]
fn a_minecarts_recorded_steps_go_out_as_move_minecart_along_track() {
    let mut e = state(0.0);
    e.kind = "minecraft:minecart".into();
    let mut s = added(&e);
    let step = play::MinecartStep {
        position: [1.0, 64.0, 0.0],
        movement: [0.0; 3],
        yaw: 0,
        pitch: 0,
        weight: 1.0,
    };
    e.needs_sync = true;
    e.minecart_steps = Some(vec![step.clone(), step]);
    let out = changes(&mut s, &e);
    let sent = out.iter().find_map(|p| match p {
        play::Clientbound::MoveMinecartAlongTrack(m) => Some(m),
        _ => None,
    });
    let sent = sent.expect("the recorded steps are sent");
    assert_eq!(sent.id, 7);
    assert_eq!(sent.steps.len(), 2);
    assert_eq!(sent.steps[0].position, [1.0, 64.0, 0.0]);
    assert!(
        !out.iter().any(|p| matches!(
            p,
            play::Clientbound::MoveEntityPos(_)
                | play::Clientbound::MoveEntityPosRot(_)
                | play::Clientbound::EntityPositionSync(_)
        )),
        "a new-behavior cart moves by its steps alone: {out:?}"
    );
}

#[test]
fn a_minecart_wobble_reset_to_zero_is_sent() {
    let mut e = state(0.0);
    e.kind = "minecraft:minecart".into();
    e.defaults = vec![
        (8, serializer::INT, Value::Int(0)),
        (9, serializer::INT, Value::Int(1)),
        (10, serializer::FLOAT, Value::Float(0.0)),
    ];
    e.meta = vec![
        (8, serializer::INT, Value::Int(7)),
        (10, serializer::FLOAT, Value::Float(12.5)),
    ];
    let mut s = added(&e);
    changes(&mut s, &e);
    e.meta.clear();
    let data = changes(&mut s, &e)
        .into_iter()
        .find_map(|p| match p {
            play::Clientbound::SetEntityData(d) => Some(d),
            _ => None,
        })
        .expect("the reset is sent");
    assert_eq!(
        data.values,
        vec![
            (8, serializer::INT, Value::Int(0)),
            (10, serializer::FLOAT, Value::Float(0.0)),
        ]
    );
}

#[test]
fn a_dragon_back_at_its_defaults_is_sent() {
    let mut e = state(0.0);
    e.kind = "minecraft:ender_dragon".into();
    // `lan_dragon_state` lists these; the values leave `meta` at them.
    e.defaults = vec![
        (9, serializer::FLOAT, Value::Float(1.0)),
        (15, serializer::BYTE, Value::Byte(0)),
        (16, serializer::INT, Value::Int(10)),
    ];
    e.meta = vec![
        (9, serializer::FLOAT, Value::Float(150.0)),
        (15, serializer::BYTE, Value::Byte(4)),
        (16, serializer::INT, Value::Int(4)),
    ];
    let mut s = added(&e);
    changes(&mut s, &e);
    e.meta.clear();
    let sent: Vec<_> = changes(&mut s, &e)
        .into_iter()
        .filter_map(|p| match p {
            play::Clientbound::SetEntityData(d) => Some(d.values),
            _ => None,
        })
        .flatten()
        .collect();
    assert_eq!(
        sent,
        vec![
            (9, serializer::FLOAT, Value::Float(1.0)),
            (15, serializer::BYTE, Value::Byte(0)),
            (16, serializer::INT, Value::Int(10)),
        ]
    );
}

#[test]
fn a_value_back_at_a_listed_default_is_sent() {
    let mut e = state(0.0);
    e.defaults = vec![(16, serializer::BOOLEAN, Value::Bool(false))];
    // A calf: paired with its baby flag, then grown up.
    e.meta = vec![(16, serializer::BOOLEAN, Value::Bool(true))];
    let mut s = added(&e);
    changes(&mut s, &e);
    e.meta.clear();
    let data = changes(&mut s, &e)
        .into_iter()
        .find_map(|p| match p {
            play::Clientbound::SetEntityData(d) => Some(d),
            _ => None,
        })
        .expect("growing up is sent");
    assert_eq!(
        data.values,
        vec![(16, serializer::BOOLEAN, Value::Bool(false))]
    );
    assert!(changes(&mut s, &e).is_empty());
}

#[test]
fn metadata_and_equipment_send_only_the_changes() {
    let mut e = state(0.0);
    let mut s = added(&e);
    changes(&mut s, &e);
    e.meta.push((0, 0, Value::Byte(1)));
    e.equipment.push((0, Some(Stack::new(5, 1))));
    let out = changes(&mut s, &e);
    assert!(
        out.iter()
            .any(|p| matches!(p, play::Clientbound::SetEntityData(_)))
    );
    assert!(
        out.iter()
            .any(|p| matches!(p, play::Clientbound::SetEquipment(_)))
    );
    assert!(changes(&mut s, &e).is_empty());
    e.equipment.clear();
    let out = changes(&mut s, &e);
    let Some(play::Clientbound::SetEquipment(eq)) = out.first() else {
        panic!("expected equipment");
    };
    assert_eq!(eq.slots, vec![(0, None)]);
}

#[test]
fn a_lead_tied_and_untied_reaches_the_clients() {
    let link = |out: &[play::Clientbound]| {
        out.iter().find_map(|p| match p {
            play::Clientbound::SetEntityLink(l) => Some((l.source, l.dest)),
            _ => None,
        })
    };
    let mut e = state(0.0);
    let mut s = added(&e);
    changes(&mut s, &e);
    e.leash = Some(7);
    assert_eq!(link(&changes(&mut s, &e)), Some((e.id, 7)));
    assert_eq!(link(&changes(&mut s, &e)), None);
    e.leash = None;
    assert_eq!(link(&changes(&mut s, &e)), Some((e.id, 0)));
}

/// Two clients at the origin; the chunks they hold.
struct Clients {
    chunks: crate::fast_hash::FxHashSet<(i32, i32)>,
    trackers: [Tracker; 2],
    /// What the last tick sent each client, as it was sent.
    sent: [Vec<super::super::Body>; 2],
    /// Its bytes.
    out: [Vec<Vec<u8>>; 2],
    positions: [[f64; 3]; 2],
    moved: [bool; 2],
    spectators: [bool; 2],
    permissions: [u8; 2],
    /// The first client's entities gone, where they were last sent.
    gone: Vec<[f64; 3]>,
}

impl Clients {
    fn new() -> Self {
        Self {
            chunks: (-4..4).flat_map(|x| (-4..4).map(move |z| (x, z))).collect(),
            trackers: Default::default(),
            sent: Default::default(),
            out: Default::default(),
            positions: [[0.0, 64.0, 0.0]; 2],
            moved: [false; 2],
            spectators: [false; 2],
            permissions: [0; 2],
            gone: Vec::new(),
        }
    }
    fn tick(&mut self, level: &mut Entities, entities: &[&EntityState]) {
        self.tick_repairing(level, entities, &[]);
    }
    /// A tick that first sends the entities `repair` names to their trackers again.
    fn tick_repairing(&mut self, level: &mut Entities, entities: &[&EntityState], repair: &[u128]) {
        for sent in &mut self.sent {
            sent.clear();
        }
        let [t0, t1] = &mut self.trackers;
        let [o0, o1] = &mut self.sent;
        let mut viewers = [
            Viewer {
                entity_id: 1,
                spectator: self.spectators[0],
                permission: self.permissions[0],
                horizon: true,
                head_sync: false,
                general_entity: false,
                moved: self.moved[0],
                position: self.positions[0],
                view_distance: 10,
                chunks: &self.chunks,
                sources: None,
                tracker: t0,
                out: o0,
                gone: Some(&mut self.gone),
            },
            Viewer {
                entity_id: 2,
                spectator: self.spectators[1],
                permission: self.permissions[1],
                horizon: true,
                head_sync: false,
                general_entity: false,
                moved: self.moved[1],
                position: self.positions[1],
                view_distance: 10,
                chunks: &self.chunks,
                sources: None,
                tracker: t1,
                out: o1,
                gone: None,
            },
        ];
        if !repair.is_empty() {
            level.repair(repair, &mut viewers);
        }
        level.tick(entities, &Riding::default(), &mut viewers, |_| Some(100));
        for (out, sent) in self.out.iter_mut().zip(&self.sent) {
            *out = super::super::Body::flatten(sent);
        }
    }
}
