fn body(p: play::Clientbound) -> Vec<u8> {
    p.encode()
}

/// ChunkMap checks a pair again only when one side moves: a zombie
/// walking into range within its section isn't paired with a client
/// standing still until the client moves, and one walking out stays
/// tracked until it changes section.
#[test]
fn pairs_are_checked_again_when_a_side_moves() {
    let mut level = Entities::default();
    let mut clients = Clients::new();
    clients.positions[0] = [-108.0, 64.0, 0.0];
    let mut me = state(-108.0);
    (me.id, me.kind) = (1, "minecraft:player".into());
    // 128.5 blocks away: past a zombie's 8 chunks.
    let tracks = |clients: &Clients| clients.trackers[0].is_tracking(7);
    clients.tick(&mut level, &[&me, &state(20.5)]);
    assert!(!tracks(&clients));
    // 127.5 blocks away, in the same section: not checked again.
    clients.tick(&mut level, &[&me, &state(19.5)]);
    assert!(!tracks(&clients));
    // The client's move checks every pair of it.
    clients.moved[0] = true;
    clients.tick(&mut level, &[&me, &state(19.5)]);
    assert!(tracks(&clients));
    clients.moved[0] = false;
    clients.tick(&mut level, &[&me, &state(20.5)]);
    assert!(tracks(&clients));
    // Into the next section, out of range: no longer tracked.
    clients.tick(&mut level, &[&me, &state(40.0)]);
    assert!(!tracks(&clients));
    // The other client (at the origin, its entity not in the level)
    // checks every pair each tick.
    assert!(clients.trackers[1].is_tracking(7));
}

#[test]
fn every_client_gets_the_same_changes_and_late_ones_are_paired() {
    let mut level = Entities::default();
    let mut c = Clients::new();
    // The second client is out of range at first.
    c.positions[1] = [500.0, 64.0, 0.0];
    let mut e = state(0.0);
    c.tick(&mut level, &[&e]);
    assert!(c.trackers[0].is_tracking(7) && !c.trackers[1].is_tracking(7));
    assert!(c.out[1].is_empty());
    // Tick 0's forced position goes to the client tracking it.
    c.tick(&mut level, &[&e]);
    assert_eq!(c.out[0].len(), 1);
    // The second client comes in range: paired with the entity as it is,
    // then sent the same changes as the first.
    c.positions[1] = [0.0, 64.0, 0.0];
    e.position[0] = 1.0;
    c.tick(&mut level, &[&e]);
    assert!(c.trackers[1].is_tracking(7));
    assert!(c.out[0].is_empty());
    assert_eq!(c.out[1].len(), 1);
    c.tick(&mut level, &[&e]);
    e.position[0] = 2.0;
    c.tick(&mut level, &[&e]);
    assert!(!c.out[0].is_empty());
    assert_eq!(c.out[0], c.out[1]);
}

/// ServerEntity.sendPairingData introduces an entity where its other clients have it
/// (getPositionBase, getLastSentYRot, getLastSentMovement), not where it is: a client
/// that starts tracking it between two updates adds the next relative move to that, so
/// introducing it where it is now would move it twice.
#[test]
fn a_client_pairing_between_updates_ends_where_the_others_do() {
    let decode = |bytes: &[u8]| {
        let mut r = horizon_protocol::buf::Reader::new(bytes);
        let id = r.varint().unwrap();
        play::Clientbound::decode(id, r.rest()).unwrap()
    };
    let mut level = Entities::default();
    let mut c = Clients::new();
    c.positions[1] = [500.0, 64.0, 0.0];
    let mut e = state(0.0);
    c.tick(&mut level, &[&e]);
    // Its first update; the next one is three ticks later.
    c.tick(&mut level, &[&e]);
    // It falls and turns, and the second client comes into range before that is sent.
    e.position[1] = 63.5625;
    (e.yaw, e.head_yaw) = (90.0, 90.0);
    e.velocity = [0.0, -0.5, 0.0];
    c.positions[1] = [0.0, 64.0, 0.0];
    c.tick(&mut level, &[&e]);
    assert!(c.out[0].is_empty());
    let play::Clientbound::AddEntity(add) = decode(&c.out[1][0]) else {
        panic!("expected the entity's introduction");
    };
    assert_eq!(add.position, [0.0, 64.0, 0.0]);
    assert_eq!((add.yaw, add.head_yaw), (0, 0));
    c.tick(&mut level, &[&e]);
    c.tick(&mut level, &[&e]);
    // The same relative move for both: down 0.4375 once (in 1/4096 blocks).
    assert_eq!(c.out[0], c.out[1]);
    let moves: Vec<_> = c.out[1]
        .iter()
        .filter_map(|b| match decode(b) {
            play::Clientbound::MoveEntityPosRot(MoveEntityPosRot(m)) => m.delta,
            _ => None,
        })
        .collect();
    assert_eq!(moves, [VecDelta::Linear([0, -1792, 0])]);
}

/// ChunkMap.tick runs sendChanges only for an entity in entity-ticking
/// range, one that changed section or one that needs sync. An idle
/// zombie sends nothing, not even the position every 60 ticks (its
/// update clock stands still); a data change waits until it is back in
/// range, and then goes out as vanilla sends it. A lead goes out at once
/// (Leashable), needsSync and a section change send its changes now.
#[test]
fn an_idle_entity_sends_only_what_chunk_map_sends() {
    let mut level = Entities::default();
    let mut c = Clients::new();
    let mut e = state(15.5);
    c.tick(&mut level, &[&e]);
    assert!(c.trackers.iter().all(|t| t.is_tracking(7)));
    // Its first update: tick 0's position.
    c.tick(&mut level, &[&e]);
    assert_eq!(c.out[0].len(), 1);
    e.idle = true;
    for _ in 0..100 {
        c.tick(&mut level, &[&e]);
        assert!(c.out.iter().all(Vec::is_empty));
    }
    let health = |h: f32| {
        body(play::Clientbound::SetEntityData(SetEntityData {
            id: 7,
            values: vec![(9, serializer::FLOAT, Value::Float(h))],
        }))
    };
    e.meta.push((9, serializer::FLOAT, Value::Float(5.0)));
    c.tick(&mut level, &[&e]);
    assert!(c.out.iter().all(Vec::is_empty));
    // Back in range: the change alone (update tick 1 is not a position one).
    e.idle = false;
    c.tick(&mut level, &[&e]);
    assert_eq!(c.out, [vec![health(5.0)], vec![health(5.0)]]);
    e.idle = true;
    e.meta[0].2 = Value::Float(4.0);
    e.needs_sync = true;
    c.tick(&mut level, &[&e]);
    assert_eq!(c.out[0], [health(4.0)]);
    e.needs_sync = false;
    e.leash = Some(3);
    c.tick(&mut level, &[&e]);
    let link = body(play::Clientbound::SetEntityLink(SetEntityLink {
        source: 7,
        dest: 3,
    }));
    assert_eq!(c.out[0], [link]);
    // Into the next section: a move.
    e.position[0] = 16.5;
    c.tick(&mut level, &[&e]);
    let moved = MoveEntityPos(MoveEntity {
        id: 7,
        delta: Some(VecDelta::Linear([4096, 0, 0])),
        rotation: None,
        on_ground: true,
    });
    assert_eq!(c.out[0], [body(play::Clientbound::MoveEntityPos(moved))]);
    c.tick(&mut level, &[&e]);
    assert!(c.out.iter().all(Vec::is_empty));
}

/// The clients pairing with an entity in the same pass, then tracking its changes, are
/// each sent the bodies vanilla encodes for them, in order, and share one copy of each.
#[test]
fn clients_share_the_bytes_of_what_they_are_both_sent() {
    let shared = |c: &Clients| {
        assert_eq!(c.sent[0].len(), c.sent[1].len());
        // One copy: the same allocation (a body for a packet), or ranges of the same
        // chunk, the same packets of it (`Body::Run`).
        c.sent[0].iter().zip(&c.sent[1]).all(|pair| match pair {
            (super::super::Body::Shared(a), super::super::Body::Shared(b)) => Arc::ptr_eq(a, b),
            (super::super::Body::Run(a), super::super::Body::Run(b)) => {
                let ((x, from, to), (y, from2, to2)) = (a.parts(), b.parts());
                Arc::ptr_eq(x, y) && (from, to) == (from2, to2)
            }
            _ => false,
        })
    };
    let mut level = Entities::default();
    let mut c = Clients::new();
    let mut e = state(15.5);
    // Paired in the same pass: the bodies of ServerEntity.sendPairingData.
    c.tick(&mut level, &[&e]);
    let mut pairing = Vec::new();
    let paired = added(&e);
    paired.pairing(
        &e,
        paired.last_sent(),
        100,
        &Riding::default(),
        &mut pairing,
    );
    let pairing: Vec<_> = pairing.into_iter().map(body).collect();
    assert!(!pairing.is_empty());
    assert_eq!(c.out, [pairing.clone(), pairing]);
    assert!(shared(&c));
    // Its first update (tick 0's position), then a data change, to both.
    c.tick(&mut level, &[&e]);
    assert_eq!(c.out[0].len(), 1);
    assert!(shared(&c));
    e.meta.push((9, serializer::FLOAT, Value::Float(5.0)));
    c.tick(&mut level, &[&e]);
    let health = body(play::Clientbound::SetEntityData(SetEntityData {
        id: 7,
        values: vec![(9, serializer::FLOAT, Value::Float(5.0))],
    }));
    assert_eq!(c.out, [vec![health.clone()], vec![health]]);
    assert!(shared(&c));
}

/// A bare state carries none of the entity's data, so it is never paired:
/// a client that could pair is sent the entity once it is described in full.
#[test]
fn a_bare_state_is_never_paired() {
    let mut level = Entities::default();
    let mut c = Clients::new();
    c.positions[1] = [500.0, 64.0, 0.0];
    let mut e = state(0.0);
    e.meta.push((9, serializer::FLOAT, Value::Float(5.0)));
    c.tick(&mut level, &[&e]);
    e.idle = true;
    let bare = EntityState {
        meta: Vec::new(),
        bare: true,
        ..e.clone()
    };
    c.positions[1] = [0.0, 64.0, 0.0];
    c.tick(&mut level, &[&bare]);
    assert!(!c.trackers[1].is_tracking(7) && c.out[1].is_empty());
    c.tick(&mut level, &[&e]);
    assert!(c.trackers[1].is_tracking(7));
    let data = body(play::Clientbound::SetEntityData(SetEntityData {
        id: 7,
        values: e.meta.clone(),
    }));
    assert!(c.out[1].contains(&data));
}

/// ChunkMap.addEntity pairs an entity as it joined the level: one the
/// game added after the last tick's pass (an item a landing falling
/// block drops) is paired from where it joined, not from where its first
/// tick took it, and its first update moves it from there; what its
/// first tick alone carries (needs_sync) is kept. Once tracked, its own
/// state is used again.
#[test]
fn an_entity_added_after_the_pass_is_paired_as_it_joined() {
    let mut level = Entities::default();
    let mut c = Clients::new();
    let mut joined = state(1.0);
    joined.velocity = [0.0, 0.2, 0.0];
    let mut first = state(1.5);
    first.needs_sync = true;
    let entities = vec![&first];
    let joins = level.joined_states(&entities, vec![joined.clone()]);
    assert!(joins[&7].needs_sync);
    level.joined = joins;
    assert_eq!(entities[0].position, [1.5, 64.0, 0.0]);
    c.tick(&mut level, &entities);
    let add = body(play::Clientbound::AddEntity(AddEntity {
        id: 7,
        uuid: 1,
        kind: 100,
        position: [1.0, 64.0, 0.0],
        velocity: [0.0, 0.2, 0.0],
        pitch: 0,
        yaw: 0,
        head_yaw: 0,
        data: 0,
    }));
    assert_eq!(c.out[0], [add]);
    let later = state(2.0);
    let entities = vec![&later];
    assert!(level.joined_states(&entities, vec![joined]).is_empty());
    c.tick(&mut level, &entities);
    let moved = body(play::Clientbound::MoveEntityPos(MoveEntityPos(
        MoveEntity {
            id: 7,
            delta: Some(VecDelta::Linear([4096, 0, 0])),
            rotation: None,
            on_ground: true,
        },
    )));
    assert!(c.out[0].contains(&moved), "{:?}", c.out[0]);
}

/// An entity that joined before the tick's entity pass (a
/// falling block from a block tick, a naturally spawned mob) has its
/// first update in the pass that pairs it: tick 0 of its interval,
/// after that tick's own move, which the client just paired with gets
/// too (`tickCount % 60 == 0`). A falling block that has not moved yet
/// at pairing (it ticks in the late pass, after this pass) waits for
/// the next pass, whose state is after that first tick; a falling
/// block that lands within 20 ticks is never sent another move. One
/// added by the entities' ticks has its first update in the next pass.
#[test]
fn an_entity_joined_before_the_chunk_map_tick_is_updated_as_it_is_paired() {
    let mut sand = state(0.5);
    sand.kind = "minecraft:falling_block".into();
    let move_by = |dy: i16| {
        body(play::Clientbound::MoveEntityPos(MoveEntityPos(
            MoveEntity {
                id: 7,
                delta: Some(VecDelta::Linear([0, dy, 0])),
                rotation: None,
                on_ground: true,
            },
        )))
    };
    let motion = body(play::Clientbound::SetEntityMotion(SetEntityMotion {
        id: 7,
        velocity: [0.0, -0.04, 0.0],
    }));
    let passes = |synced: Vec<(i32, i32)>| {
        let mut level = Entities {
            synced,
            ..Entities::default()
        };
        let mut c = Clients::new();
        c.tick(&mut level, &[&sand]);
        let paired = c.out[0][1..].to_vec();
        let mut fallen = sand.clone();
        fallen.position[1] -= 0.04;
        fallen.velocity = [0.0, -0.04, 0.0];
        c.tick(&mut level, &[&fallen]);
        (paired, c.out[0].clone())
    };
    // Not yet fallen at pairing: its first update is the next pass's,
    // with its first tick's move and motion; then tick 20 waits.
    for synced in [vec![(i32::MIN, 7)], vec![(i32::MIN, 3), (5, 9)]] {
        assert_eq!(
            passes(synced),
            (vec![], vec![motion.clone(), move_by(-164)])
        );
    }
    // Its first update is the next pass's, after it fell.
    for synced in [vec![], vec![(i32::MIN, 6)], vec![(7, 9)]] {
        assert_eq!(
            passes(synced),
            (vec![], vec![motion.clone(), move_by(-164)])
        );
    }
}

/// ChunkMap.addEntity (#7461): a fresh arrow (shot point-blank into a wall)
/// is paired with IN_GROUND=false, and its first update is deferred to the
/// next tick's send_changes so that IN_GROUND=true arrives after the client's
/// first tick has completed, satisfying AbstractArrow.onSyncedDataUpdated's
/// !this.firstTick guard and triggering the shake animation.
#[test]
fn fresh_arrow_pairs_as_joined_and_defers_in_ground_update_to_next_tick() {
    let mut level = Entities {
        synced: vec![(i32::MIN, 7)],
        ..Entities::default()
    };
    let mut c = Clients::new();
    let mut joined = state(0.0);
    joined.kind = "minecraft:arrow".into();
    joined.meta = vec![(8, serializer::BYTE, Value::Byte(0))];

    let mut stuck = joined.clone();
    stuck.meta = vec![(8, serializer::BYTE, Value::Byte(1))];

    let entities = vec![&stuck];
    let joins = level.joined_states(&entities, vec![joined.clone()]);
    level.joined = joins;
    assert_eq!(
        level.joined[&7].meta,
        vec![(8, serializer::BYTE, Value::Byte(0))]
    );

    // Tick 0: arrow is paired. Because it's an arrow, send_changes does not run on tick 0
    // even though level.synced contains its id.
    c.tick(&mut level, &entities);
    let in_ground_true = body(play::Clientbound::SetEntityData(SetEntityData {
        id: 7,
        values: vec![(8, serializer::BYTE, Value::Byte(1))],
    }));
    assert!(!c.out[0].contains(&in_ground_true));

    // Tick 1: arrow is in the wall (IN_GROUND = true).
    let next_entities = vec![&stuck];
    c.tick(&mut level, &next_entities);

    // Tick 1 sends SetEntityData with IN_GROUND=true.
    assert!(c.out[0].contains(&in_ground_true), "{:?}", c.out[0]);
}

#[test]
fn clients_lose_what_leaves_range_or_the_level_and_never_track_themselves() {
    let mut level = Entities::default();
    let mut c = Clients::new();
    let mut me = state(0.0);
    me.id = 1;
    me.kind = "minecraft:player".into();
    let mut e = state(0.0);
    c.tick(&mut level, &[&me, &e]);
    assert!(!c.trackers[0].is_tracking(1) && c.trackers[1].is_tracking(1));
    assert!(c.trackers[0].is_tracking(7));
    // Out of the zombie's 8 chunks: the client last had it where it started.
    let start = e.position;
    e.position[0] = 200.0;
    c.tick(&mut level, &[&me, &e]);
    assert!(!c.trackers[0].is_tracking(7));
    assert_eq!(c.gone, [start]);
    let removed = body(play::Clientbound::RemoveEntities(play::RemoveEntities {
        ids: vec![7],
    }));
    assert_eq!(c.out[0].first(), Some(&removed));
    // Gone from the level: the other client loses it too, and so does
    // the level.
    e.position[0] = 0.0;
    c.tick(&mut level, &[&me, &e]);
    assert!(c.trackers[0].is_tracking(7));
    c.tick(&mut level, &[&me]);
    assert!(!c.trackers[0].is_tracking(7) && !c.trackers[1].is_tracking(7));
    assert_eq!(c.out[0].first(), Some(&removed));
    assert_eq!(level.len(), 1);
}

#[test]
fn moving_viewers_track_in_the_same_order_with_distant_occupied_chunks() {
    let first = state(36.0);
    let mut second = state(-20.0);
    (second.id, second.uuid) = (8, 8);
    let near = [&first, &second];
    // A spread-out level with many more occupied chunks than either view.
    let far: Vec<_> = (100..7100)
        .map(|chunk| {
            let mut entity = state(f64::from(chunk * 16));
            (entity.id, entity.uuid) = (chunk, chunk as u128);
            entity
        })
        .collect();
    let spread: Vec<_> = near.into_iter().chain(&far).collect();
    let mut small = Entities::default();
    let mut large = Entities::default();
    let mut a = Clients::new();
    let mut b = Clients::new();

    let both_cells = [(-2, 0), (2, 0)];
    for (x, tracking, verified) in [
        (0.0, true, &[][..]),
        (0.0, true, &both_cells[..]),
        (240.0, false, &[][..]),
        (0.0, true, &[][..]),
    ] {
        a.positions[0][0] = x;
        b.positions[0][0] = x;
        a.moved[0] = true;
        b.moved[0] = true;
        a.tick(&mut small, &near);
        b.tick(&mut large, &spread);
        assert_eq!(b.out, a.out);
        for clients in [&a, &b] {
            let mut cells: Vec<_> = clients.trackers[0].verified.keys().copied().collect();
            cells.sort_unstable();
            assert_eq!(cells, verified, "verified cells at x={x}");
        }
        for entity in near {
            assert_eq!(b.trackers[0].is_tracking(entity.id), tracking);
        }
    }
}

/// With a chunk alias a zombie 1024 blocks on (the same place at the next alias, X repeating
/// every 64 chunks) is in range: clients at two aliases of a place see the same mobs.
#[test]
fn with_a_chunk_alias_an_entity_is_tracked_at_its_nearest_alias() {
    let mut level = Entities::default();
    let mut c = Clients::new();
    let mut e = state(1024.0 + 3.0);
    c.tick(&mut level, &[&e]);
    assert!(
        !c.trackers[0].is_tracking(7),
        "no alias: 1024 blocks away is out of range"
    );
    level.alias = horizon_core::chunk_alias::LevelAlias::new(Some(std::sync::Arc::new(
        horizon_core::chunk_alias::RepeatX(64),
    )));
    e.position[0] -= 1.0;
    c.tick(&mut level, &[&e]);
    assert!(c.trackers[0].is_tracking(7) && c.trackers[1].is_tracking(7));
    e.position[0] = 512.0;
    c.tick(&mut level, &[&e]);
    assert!(
        !c.trackers[0].is_tracking(7),
        "512 blocks is far at every alias"
    );
}

/// A tracking range a mod gave an entity (`EntityState::tracking_range`, in blocks) replaces
/// its type's 8 chunks, and a change is met on the next tick though nothing moved: a zombie
/// 50 blocks away is lost at 20, tracked again at 60 and at the type's own range.
#[test]
fn a_range_a_mod_gave_replaces_the_types_and_a_change_is_met_at_once() {
    let mut level = Entities::default();
    let mut c = Clients::new();
    let mut me = state(0.0);
    me.id = 1;
    me.kind = "minecraft:player".into();
    let mut e = state(50.0);
    c.tick(&mut level, &[&me, &e]);
    assert!(c.trackers[0].is_tracking(7), "the type's range");
    e.tracking_range = Some(20.0);
    c.tick(&mut level, &[&me, &e]);
    assert!(!c.trackers[0].is_tracking(7) && !c.trackers[1].is_tracking(7));
    e.tracking_range = Some(60.0);
    c.tick(&mut level, &[&me, &e]);
    assert!(c.trackers[0].is_tracking(7) && c.trackers[1].is_tracking(7));
    e.tracking_range = Some(f64::NAN);
    c.tick(&mut level, &[&me, &e]);
    assert!(
        c.trackers[0].is_tracking(7),
        "a range that is no number counts as none"
    );
    e.tracking_range = Some(20.0);
    c.tick(&mut level, &[&me, &e]);
    assert!(!c.trackers[0].is_tracking(7));
    e.tracking_range = None;
    c.tick(&mut level, &[&me, &e]);
    assert!(c.trackers[0].is_tracking(7), "the type's range again");
}

/// `ChunkMap.addEntity` registers only range-bearing types: a marker
/// (tracking range 0) is never paired, even by a client standing exactly
/// on it, where a 0-range distance test would pass. Its passengers are
/// tracked on their own ranges, as before.
#[test]
fn a_marker_is_never_paired_even_under_the_client() {
    let mut level = Entities::default();
    let mut c = Clients::new();
    let mut marker = state(0.0);
    marker.kind = "minecraft:marker".into();
    c.tick(&mut level, &[&marker]);
    assert!(!c.trackers[0].is_tracking(7) && !c.trackers[1].is_tracking(7));
    assert!(c.out[0].is_empty() && c.out[1].is_empty(), "{:?}", c.out);
    // Not paired on a later tick either.
    c.tick(&mut level, &[&marker]);
    assert!(!c.trackers[0].is_tracking(7) && !c.trackers[1].is_tracking(7));
}

/// The blocks a range rounds to: up, none for a range that cannot be used, capped.
#[test]
fn a_tracking_range_rounds_up_and_a_bad_one_is_none() {
    assert_eq!(override_blocks(None), None);
    assert_eq!(override_blocks(Some(0.0)), Some(0));
    assert_eq!(override_blocks(Some(20.2)), Some(21));
    assert_eq!(override_blocks(Some(-1.0)), None);
    assert_eq!(override_blocks(Some(f64::NAN)), None);
    assert_eq!(override_blocks(Some(f64::INFINITY)), None);
    assert_eq!(override_blocks(Some(1e30)), Some(1_000_000));
}

#[test]
fn entities_in_chunks_a_client_lacks_wait_for_them() {
    let mut level = Entities::default();
    let mut c = Clients::new();
    // Two zombies in range in chunk (4, 0), which the clients don't have
    // yet, and one in chunk (0, 0).
    let mut far = state(70.0);
    let mut near = state(66.0);
    near.id = 8;
    let mut home = state(1.0);
    home.id = 9;
    c.tick(&mut level, &[&far, &near, &home]);
    for t in &c.trackers {
        assert!(!t.is_tracking(7) && !t.is_tracking(8) && t.is_tracking(9));
    }
    // The chunk arrives: both are paired, in order.
    c.chunks.insert((4, 0));
    c.tick(&mut level, &[&far, &near, &home]);
    for t in &c.trackers {
        assert!(t.is_tracking(7) && t.is_tracking(8) && t.is_tracking(9));
    }
    // One walks back into chunk (3, 0) and the other out of range.
    far.position[0] = 200.0;
    near.position[0] = 60.0;
    c.tick(&mut level, &[&far, &near, &home]);
    for t in &c.trackers {
        assert!(!t.is_tracking(7) && t.is_tracking(8) && t.is_tracking(9));
    }
}

/// ServerPlayer.broadcastToPlayer: a spectator is shown only to other
/// spectators, who see everyone. Going in or out of spectator mode checks
/// its pairs again, though nobody moved.
#[test]
fn spectators_are_tracked_only_by_spectators() {
    let mut level = Entities::default();
    let mut c = Clients::new();
    let player = |id: i32| {
        let mut p = state(0.0);
        (p.id, p.uuid, p.kind) = (id, id as u128, "minecraft:player".into());
        p
    };
    let (mut one, mut two) = (player(1), player(2));
    // A third player, already spectating, that neither client plays.
    let mut three = player(3);
    three.spectator = true;
    c.tick(&mut level, &[&one, &two, &three]);
    c.tick(&mut level, &[&one, &two, &three]);
    assert!(c.trackers[0].is_tracking(2) && c.trackers[1].is_tracking(1));
    assert!(!c.trackers[0].is_tracking(3) && !c.trackers[1].is_tracking(3));
    // The second player starts spectating: the first client loses it,
    // and it sees the first player and the other spectator.
    (two.spectator, c.spectators[1]) = (true, true);
    c.tick(&mut level, &[&one, &two, &three]);
    assert!(!c.trackers[0].is_tracking(2));
    let removed = body(play::Clientbound::RemoveEntities(play::RemoveEntities {
        ids: vec![2],
    }));
    assert_eq!(c.out[0].first(), Some(&removed));
    assert!(c.trackers[1].is_tracking(1) && c.trackers[1].is_tracking(3));
    // Its armour changes go to nobody who doesn't track it.
    two.equipment.push((5, Some(Stack::new(5, 1))));
    c.tick(&mut level, &[&one, &two, &three]);
    assert!(c.out[0].is_empty());
    // The first player starts spectating too: both spectators show up.
    (one.spectator, c.spectators[0]) = (true, true);
    c.tick(&mut level, &[&one, &two, &three]);
    assert!(c.trackers[0].is_tracking(2) && c.trackers[0].is_tracking(3));
    // Both back in survival: they still see each other, and lose the
    // third player.
    (one.spectator, c.spectators[0]) = (false, false);
    (two.spectator, c.spectators[1]) = (false, false);
    c.tick(&mut level, &[&one, &two, &three]);
    assert!(c.trackers[0].is_tracking(2) && c.trackers[1].is_tracking(1));
    assert!(!c.trackers[0].is_tracking(3) && !c.trackers[1].is_tracking(3));
}

/// ServerPlayer.broadcastToPlayer for a spectator: a spectator watching
/// through a camera is hidden from the other spectators too.
#[test]
fn a_spectator_with_a_camera_is_hidden_from_spectators() {
    let mut level = Entities::default();
    let mut c = Clients::new();
    let player = |id: i32| {
        let mut p = state(0.0);
        (p.id, p.uuid, p.kind) = (id, id as u128, "minecraft:player".into());
        p
    };
    let (mut one, mut two) = (player(1), player(2));
    (one.spectator, two.spectator) = (true, true);
    c.spectators = [true, true];
    c.tick(&mut level, &[&one, &two]);
    c.tick(&mut level, &[&one, &two]);
    assert!(c.trackers[0].is_tracking(2) && c.trackers[1].is_tracking(1));
    // The second spectator takes a camera: the first loses sight of it.
    two.watching = true;
    c.tick(&mut level, &[&one, &two]);
    assert!(!c.trackers[0].is_tracking(2) && c.trackers[1].is_tracking(1));
    // Back to its own view: it shows up again.
    two.watching = false;
    c.tick(&mut level, &[&one, &two]);
    assert!(c.trackers[0].is_tracking(2));
}

/// A player a native mod hid is tracked only by clients whose player has
/// at least its level, and by everyone again once shown.
#[test]
fn a_hidden_player_is_tracked_only_from_its_level_up() {
    let mut level = Entities::default();
    let mut c = Clients::new();
    c.permissions = [0, 3];
    let mut op = state(0.0);
    (op.id, op.uuid, op.kind) = (9, 9, "minecraft:player".into());
    op.hidden = Some(3);
    c.tick(&mut level, &[&op]);
    c.tick(&mut level, &[&op]);
    assert!(
        !c.trackers[0].is_tracking(9),
        "a player of level 0 doesn't see it"
    );
    assert!(c.trackers[1].is_tracking(9), "an operator of level 3 does");
    // Hidden after it was seen: the client below the level loses it.
    op.hidden = None;
    c.tick(&mut level, &[&op]);
    assert!(c.trackers[0].is_tracking(9));
    op.hidden = Some(4);
    c.tick(&mut level, &[&op]);
    assert!(!c.trackers[0].is_tracking(9) && !c.trackers[1].is_tracking(9));
    // A client whose player was made an operator (its pairs checked again).
    c.permissions = [4, 3];
    c.moved = [true, false];
    c.tick(&mut level, &[&op]);
    assert!(c.trackers[0].is_tracking(9) && !c.trackers[1].is_tracking(9));
}

/// A player hidden by a permission node (the hub's level `u8::MAX - 1`) is tracked by a viewer
/// the node grants; a profile refresh (`u8::MAX`, `Hub::tracker_hidden`) takes it out of that
/// viewer's world too, so the viewer gets it again with the new profile.
#[test]
fn a_profile_refresh_unpairs_a_node_granted_viewer_too() {
    let mut level = Entities::default();
    let mut c = Clients::new();
    let mut hidden = state(0.0);
    (hidden.id, hidden.uuid, hidden.kind) = (9, 9, "minecraft:player".into());
    hidden.hidden = Some(u8::MAX - 1);
    c.trackers[1].set_sees_hidden([9].into_iter().collect());
    c.tick(&mut level, &[&hidden]);
    c.tick(&mut level, &[&hidden]);
    assert!(!c.trackers[0].is_tracking(9) && c.trackers[1].is_tracking(9));
    hidden.hidden = Some(u8::MAX);
    c.tick(&mut level, &[&hidden]);
    assert!(
        !c.trackers[1].is_tracking(9),
        "the refresh unpairs the granted viewer"
    );
    hidden.hidden = Some(u8::MAX - 1);
    c.tick(&mut level, &[&hidden]);
    assert!(c.trackers[1].is_tracking(9), "and pairs it again after");
}

/// `entity_set_visible_to`: an entity hidden from one client is tracked by the other and
/// by that client again once shown, whether it was hidden before or after being paired, and
/// whether the sweep skips whole cells or not.
#[test]
fn an_entity_hidden_from_one_client_is_tracked_by_the_others() {
    for cells in [false, true] {
        let mut level = Entities::default();
        let mut c = Clients::new();
        level.cells.off = !cells;
        let zombie = state(0.0);
        // Hidden before the first pass: only the second client is paired with it.
        assert!(c.trackers[0].set_entity_hidden(1, true));
        assert!(!c.trackers[0].set_entity_hidden(1, true), "already hidden");
        c.moved = [true, true];
        c.tick(&mut level, &[&zombie]);
        c.tick(&mut level, &[&zombie]);
        assert!(!c.trackers[0].is_tracking(7), "cells: {cells}");
        assert!(c.trackers[1].is_tracking(7));
        // Shown: the first client pairs with it on its next check.
        assert!(c.trackers[0].set_entity_hidden(1, false));
        c.moved = [true, false];
        c.tick(&mut level, &[&zombie]);
        assert!(c.trackers[0].is_tracking(7) && c.trackers[1].is_tracking(7));
        // Hidden while tracked: removed from that client alone.
        assert!(c.trackers[1].set_entity_hidden(1, true));
        c.moved = [false, true];
        c.tick(&mut level, &[&zombie]);
        assert!(c.trackers[0].is_tracking(7) && !c.trackers[1].is_tracking(7));
        assert!(c.trackers[1].entity_hidden(1) && !c.trackers[0].entity_hidden(1));
        // Another entity is not affected.
        let mut pig = state(0.0);
        (pig.id, pig.uuid) = (8, 2);
        c.tick(&mut level, &[&zombie, &pig]);
        assert!(c.trackers[1].is_tracking(8));
    }
}

/// `player_watch_entity_data`: the data kept for one client is put over what the game sends
/// that client (its pairing, which sent no data, and a later change), while the other
/// client gets the real values; letting go gives them back at the next change.
#[test]
fn data_kept_for_one_client_is_put_over_the_games_own() {
    let data = |out: &[Vec<u8>]| -> Vec<Vec<(u8, i32, Value)>> {
        out.iter()
            .filter_map(|b| {
                let mut r = horizon_protocol::buf::Reader::new(b);
                let id = r.varint().ok()?;
                match play::Clientbound::decode(id, &b[r.position()..]).ok()? {
                    play::Clientbound::SetEntityData(d) => Some(d.values),
                    _ => None,
                }
            })
            .collect()
    };
    let kept = (0, serializer::BYTE, Value::Byte(0x40));
    let mut level = Entities::default();
    let mut c = Clients::new();
    let mut zombie = state(0.0);
    assert!(!c.trackers[0].watch_entity_data(1, Some(vec![kept.clone()])));
    c.moved = [true, true];
    c.tick(&mut level, &[&zombie]);
    assert_eq!(data(&c.out[0]), vec![vec![kept.clone()]], "pairing");
    assert!(data(&c.out[1]).is_empty());
    c.moved = [false; 2];
    c.tick(&mut level, &[&zombie]);
    // A change of the flags byte and another entry: the kept byte stays, the rest is real.
    zombie.meta = vec![
        (0, serializer::BYTE, Value::Byte(2)),
        (9, serializer::FLOAT, Value::Float(3.0)),
    ];
    c.tick(&mut level, &[&zombie]);
    assert_eq!(
        data(&c.out[0]),
        vec![vec![
            kept.clone(),
            (9, serializer::FLOAT, Value::Float(3.0))
        ]]
    );
    assert_eq!(
        data(&c.out[1]),
        vec![vec![
            (0, serializer::BYTE, Value::Byte(2)),
            (9, serializer::FLOAT, Value::Float(3.0))
        ]]
    );
    // Let go: the next change is the real one again.
    assert!(c.trackers[0].watch_entity_data(1, None));
    assert!(!c.trackers[0].watch_entity_data(1, None));
    zombie.meta[0].2 = Value::Byte(0);
    c.tick(&mut level, &[&zombie]);
    assert_eq!(
        data(&c.out[0]),
        vec![vec![(0, serializer::BYTE, Value::Byte(0))]]
    );
}

/// A client's fake entity ids are far above the level's, each one is its own, the client
/// holds a limited number, and a dropped one can be told apart from one never held.
#[test]
fn fake_entity_ids_are_apart_and_limited() {
    let mut t = Tracker::default();
    let first = t.client_entity_add().unwrap();
    let second = t.client_entity_add().unwrap();
    assert!(first >= CLIENT_ENTITY_BASE && second != first);
    assert!(t.client_entity_held(first) && !t.client_entity_held(first + 100));
    assert!(t.client_entity_drop(first) && !t.client_entity_drop(first));
    while t.client_entity_add().is_some() {}
    assert_eq!(t.client_entities.len(), CLIENT_ENTITY_MAX);
    assert!(t.client_entity_drop(second));
    assert!(t.client_entity_add().is_some());
}

#[test]
fn pairing_and_unpairing_are_kept_for_the_game() {
    let mut level = Entities::default();
    let mut c = Clients::new();
    let zombie = state(0.0);
    c.tick(&mut level, &[&zombie]);
    c.tick(&mut level, &[&zombie]);
    // Both clients were paired with it, once.
    for t in &mut c.trackers {
        let events = t.take_events();
        assert_eq!(events.len(), 1, "{events:?}");
        assert!(events[0].start && events[0].entity == 7);
        assert_eq!(&*events[0].tracked.kind, "minecraft:zombie");
        assert_eq!(events[0].tracked.uuid, 1);
        assert!(t.take_events().is_empty());
    }
    // It leaves the level: both clients lose it.
    c.tick(&mut level, &[]);
    for t in &mut c.trackers {
        let events = t.take_events();
        assert!(
            matches!(&events[..], [e] if !e.start && e.entity == 7),
            "{events:?}"
        );
    }
    // Back, then forgotten and cleared without a tick.
    c.tick(&mut level, &[&zombie]);
    c.tick(&mut level, &[&zombie]);
    c.trackers[0].take_events();
    c.trackers[1].take_events();
    assert!(c.trackers[0].forget(7));
    c.trackers[1].clear();
    for t in &mut c.trackers {
        let events = t.take_events();
        assert!(
            matches!(&events[..], [e] if !e.start && e.entity == 7),
            "{events:?}"
        );
    }
}

#[test]
fn a_forgotten_entity_is_paired_again_at_the_next_tick() {
    // A respawned player: the hub removes it from the other clients and
    // forgets it, and the next tick pairs it again as a new entity.
    let mut level = Entities::default();
    let mut c = Clients::new();
    let mut player = state(0.0);
    player.id = 1;
    player.kind = "minecraft:player".into();
    c.tick(&mut level, &[&player]);
    c.tick(&mut level, &[&player]);
    assert!(c.trackers[1].forget(1));
    assert!(!c.trackers[1].forget(1));
    c.tick(&mut level, &[&player]);
    assert!(c.trackers[1].is_tracking(1));
    let paired = c.out[1]
        .first()
        .and_then(|p| play::Clientbound::decode(i32::from(p[0]), &p[1..]).ok());
    assert!(
        matches!(paired, Some(play::Clientbound::AddEntity(ref a)) if a.id == 1),
        "{paired:?}"
    );
}
/// `entity_set_disguise`: the clients tracking an entity lose it and are paired with it again,
/// their tracking stopping and starting, and another entity is left alone.
#[test]
fn a_changed_disguise_sends_the_entity_to_its_trackers_again() {
    let mut level = Entities::default();
    let mut c = Clients::new();
    let zombie = state(0.0);
    let mut pig = state(0.0);
    (pig.id, pig.uuid) = (8, 2);
    c.tick(&mut level, &[&zombie, &pig]);
    c.tick(&mut level, &[&zombie, &pig]);
    for t in &mut c.trackers {
        t.take_events();
    }
    c.tick_repairing(&mut level, &[&zombie, &pig], &[1]);
    let decoded = |bytes: &Vec<u8>| play::Clientbound::decode(i32::from(bytes[0]), &bytes[1..]);
    for (i, t) in c.trackers.iter_mut().enumerate() {
        assert!(t.is_tracking(7) && t.is_tracking(8));
        let events: Vec<_> = t
            .take_events()
            .iter()
            .map(|e| (e.start, e.entity))
            .collect();
        assert_eq!(events, [(false, 7), (true, 7)], "client {i}");
        let packets: Vec<_> = c.out[i].iter().map(decoded).collect();
        assert!(
            matches!(&packets[0], Ok(play::Clientbound::RemoveEntities(r)) if r.ids == [7]),
            "{packets:?}"
        );
        assert!(
            packets
                .iter()
                .any(|p| matches!(p, Ok(play::Clientbound::AddEntity(a)) if a.id == 7)),
            "{packets:?}"
        );
        assert!(
            !packets
                .iter()
                .any(|p| matches!(p, Ok(play::Clientbound::AddEntity(a)) if a.id == 8)),
            "the pig was not touched"
        );
    }
}

#[test]
fn sparse_held_reset_prevents_chunk_leakage_across_viewers_in_same_worker_chunk() {
    // 8 viewers all processed in a single 16-viewer `par_chunks_mut` worker chunk:
    // overlapping, disjoint, and empty chunk sets so any leaked `1` (not held) or
    // `2` (held) from viewer `i` to viewer `i + 1` causes an immediate mismatch.
    let entity_chunks = [(0, 0), (1, 0), (-1, 0), (0, 1), (0, -1), (2, 0)];
    let mut all: Vec<EntityState> = entity_chunks
        .iter()
        .enumerate()
        .flat_map(|(ci, &(cx, cz))| {
            (0..3).map(move |j| {
                let id = 100 + (ci as i32) * 10 + j;
                let mut e = state(f64::from(cx * 16 + 4 + j * 2));
                e.id = id;
                e.uuid = id as u128;
                e.position[2] = f64::from(cz * 16 + 8);
                e
            })
        })
        .collect();

    // Include each viewer's own stationary entity in `all` so after tick 0 `states`
    // finds `v.entity_id` with `!is_moved[s.index]`, making `all == false` on tick 2 and
    // exercising both incremental branches (dense `seen.len() * 4 > probes.len()` and sparse
    // `seen.len() * 4 <= probes.len()`) with `Some(&mut touched)`.
    for k in 0..8 {
        let id = 1 + k;
        let mut e = state(8.0);
        e.id = id;
        e.uuid = id as u128;
        e.position[2] = 8.0;
        all.push(e);
    }

    let viewer_chunk_sets: Vec<crate::fast_hash::FxHashSet<(i32, i32)>> = vec![
        [(0, 0), (1, 0)].into_iter().collect(),
        [(-1, 0), (0, 1)].into_iter().collect(), // disjoint from viewer 0
        [(0, 0), (-1, 0), (2, 0)].into_iter().collect(), // overlaps 0 and 1
        crate::fast_hash::FxHashSet::default(),  // empty
        [(0, 0), (1, 0), (-1, 0), (0, 1), (0, -1), (2, 0)]
            .into_iter()
            .collect(), // all chunks (dense incremental branch)
        [(0, -1)].into_iter().collect(), // single chunk after full-set viewer (sparse incremental branch)
        [(1, 0), (2, 0)].into_iter().collect(),
        [(0, 0)].into_iter().collect(),
    ];

    let mut level = Entities::default();
    let mut trackers: Vec<Tracker> = (0..viewer_chunk_sets.len())
        .map(|_| Tracker::default())
        .collect();
    let mut outs: Vec<Vec<crate::lan::Body>> = vec![Vec::new(); viewer_chunk_sets.len()];

    for tick in 0..4 {
        // Move one entity into a different chunk on tick 2 to exercise both incremental paths.
        if tick == 2 {
            all[0].position[0] = 36.0; // moves from (0, 0) to (2, 0)
        }
        let refs: Vec<&EntityState> = all.iter().collect();
        for out in &mut outs {
            out.clear();
        }
        let mut viewers: Vec<Viewer> = trackers
            .iter_mut()
            .zip(outs.iter_mut())
            .zip(&viewer_chunk_sets)
            .enumerate()
            .map(|(k, ((tracker, out), chunks))| Viewer {
                entity_id: 1 + k as i32,
                horizon: true,
                head_sync: false,
                general_entity: false,
                sources: None,
                spectator: false,
                permission: 0,
                moved: tick == 0 || (tick == 1 && k % 2 == 0),
                position: [8.0, 64.0, 8.0],
                view_distance: 8,
                chunks,
                tracker,
                out,
                gone: None,
            })
            .collect();
        level.tick(&refs, &Riding::default(), &mut viewers, |_| Some(5));

        // Compare each viewer's tracked set against the fresh-per-viewer oracle.
        for (k, (tracker, chunks)) in trackers.iter().zip(&viewer_chunk_sets).enumerate() {
            let viewer_id = 1 + k as i32;
            let mut expected: Vec<i32> = all
                .iter()
                .filter(|e| {
                    if e.id == viewer_id {
                        return false;
                    }
                    let c = (
                        (e.position[0].floor() as i32) >> 4,
                        (e.position[2].floor() as i32) >> 4,
                    );
                    chunks.contains(&c)
                })
                .map(|e| e.id)
                .collect();
            expected.sort_unstable();
            let mut actual: Vec<i32> = tracker.seen.keys().copied().collect();
            actual.sort_unstable();
            assert_eq!(actual, expected, "tick {tick}, viewer {k}");
        }
    }
}

#[test]
fn starts_scratch_does_not_leak_when_viewer_is_removed_between_ticks() {
    let chunks_a: crate::fast_hash::FxHashSet<(i32, i32)> = [(0, 0)].into_iter().collect();
    let chunks_b: crate::fast_hash::FxHashSet<(i32, i32)> = [(2, 0)].into_iter().collect();
    let mut level = Entities::default();
    let mut trackers = [Tracker::default(), Tracker::default()];
    let mut outs: [Vec<crate::lan::Body>; 2] = [Vec::new(), Vec::new()];

    let mut entities: Vec<EntityState> = (0..4)
        .map(|i| {
            let mut e = state(4.0 + f64::from(i));
            e.id = 10 + i;
            e.uuid = (10 + i) as u128;
            e
        })
        .collect();
    let mut far = state(36.0);
    far.id = 50;
    far.uuid = 50;
    entities.push(far);

    // Tick 1: viewer 0 sees chunk (0, 0) (ids 10..=13); viewer 1 sees chunk (2, 0) (id 50).
    {
        let refs: Vec<&EntityState> = entities.iter().collect();
        let (t0, t1) = trackers.split_at_mut(1);
        let (o0, o1) = outs.split_at_mut(1);
        let mut viewers = vec![
            Viewer {
                entity_id: 1,
                horizon: true,
                head_sync: false,
                general_entity: false,
                sources: None,
                spectator: false,
                permission: 0,
                moved: true,
                position: [8.0, 64.0, 8.0],
                view_distance: 4,
                chunks: &chunks_a,
                tracker: &mut t0[0],
                out: &mut o0[0],
                gone: None,
            },
            Viewer {
                entity_id: 2,
                horizon: true,
                head_sync: false,
                general_entity: false,
                sources: None,
                spectator: false,
                permission: 0,
                moved: true,
                position: [36.0, 64.0, 8.0],
                view_distance: 4,
                chunks: &chunks_b,
                tracker: &mut t1[0],
                out: &mut o1[0],
                gone: None,
            },
        ];
        level.tick(&refs, &Riding::default(), &mut viewers, |_| Some(5));
    }
    assert_eq!(trackers[0].seen.len(), 4);
    assert_eq!(
        trackers[1].seen.keys().copied().collect::<Vec<_>>(),
        vec![50]
    );

    // Tick 2: remove viewer 0 so viewer 1 shifts into slot 0 of `starts_scratch`, and add a
    // new entity in chunk (2, 0). Viewer 1 must track only (2, 0) entities (50 and 99), with
    // no stale starts leaked from viewer 0's previous slot-0 entries.
    let mut extra = state(38.0);
    extra.id = 99;
    extra.uuid = 99;
    entities.push(extra);
    outs[1].clear();
    {
        let refs: Vec<&EntityState> = entities.iter().collect();
        let mut viewers = vec![Viewer {
            entity_id: 2,
            horizon: true,
            head_sync: false,
            general_entity: false,
            sources: None,
            spectator: false,
            permission: 0,
            moved: true,
            position: [36.0, 64.0, 8.0],
            view_distance: 4,
            chunks: &chunks_b,
            tracker: &mut trackers[1],
            out: &mut outs[1],
            gone: None,
        }];
        level.tick(&refs, &Riding::default(), &mut viewers, |_| Some(5));
    }
    let mut actual: Vec<i32> = trackers[1].seen.keys().copied().collect();
    actual.sort_unstable();
    assert_eq!(actual, vec![50, 99]);
}
