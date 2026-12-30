//! The tick's changes given as ranges of shared chunks (`Body::Run`) are the packets, in the
//! order, that a body for each packet gave every client, queued as far fewer bodies.
use super::*;

fn entity(id: i32, kind: &str, at: [f64; 2]) -> EntityState {
    EntityState {
        id,
        uuid: id as u128,
        kind: kind.into(),
        position: [at[0], 64.0, at[1]],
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
        general: false,
        leash: None,
        spectator: false,
        watching: false,
        hidden: None,
        tracking_range: None,
    }
}

/// Crowds of players standing close to herds that mostly stand still, with entities crossing
/// sections and cells, appearing, leaving, turning spectator or hidden, being synced as they
/// join, and clients that move, change their view distance, lose chunks and forget what they
/// track: for each client and tick the packets, in order, and the tracking events are the same
/// with ranges as with a body for each packet, whether the clients are given their packets on
/// one thread or on several (both strategies are run), some clients are of a vanilla release
/// (not Horizon's: they get the other chunks), and the ranges queue far fewer bodies than the
/// packets they hold.
///
/// Not exercised: clients viewing a level from another (`sources`, which keep a body for each
/// packet), riders, a client's entity changing id, and the connection's queue and framing (the
/// pool's own tests: `io_pool::tests::a_run_is_written_as_its_packets_are`).
#[test]
fn ranges_hold_the_packets_bodies_did() {
    let mut seed = 0x9e37_79b9_7f4a_7c15_u64;
    let mut next = move |n: u64| {
        seed ^= seed << 13;
        seed ^= seed >> 7;
        seed ^= seed << 17;
        seed % n
    };
    let kinds = ["minecraft:cow", "minecraft:sheep", "minecraft:item"];
    let full: crate::fast_hash::FxHashSet<(i32, i32)> =
        (-6..6).flat_map(|x| (-6..6).map(move |z| (x, z))).collect();
    let (mut compared, mut runs, mut long_runs, mut bodies) = (0, 0, 0, 0);
    for level in 0..16 {
        let apart = level % 2 == 0;
        let mut both = [Entities::default(), Entities::default()];
        both[1].runs_off = true;
        for side in &mut both {
            side.send_apart_always = Some(apart);
        }
        let players = 2 + next(12) as i32;
        let mut trackers: [Vec<Tracker>; 2] =
            std::array::from_fn(|_| (0..players).map(|_| Tracker::default()).collect());
        let mut outs: [Vec<Vec<crate::lan::Body>>; 2] =
            std::array::from_fn(|_| vec![Vec::new(); players as usize]);
        let mut held: Vec<crate::fast_hash::FxHashSet<(i32, i32)>> =
            (0..players).map(|_| full.clone()).collect();
        let at = |next: &mut dyn FnMut(u64) -> u64| {
            [
                (next(1000) as f64 / 1000.0 - 0.5) * 40.0,
                (next(1000) as f64 / 1000.0 - 0.5) * 40.0,
            ]
        };
        let mut all: Vec<EntityState> = (0..players + 40 + next(150) as i32)
            .map(|i| {
                let kind = if i < players {
                    "minecraft:player"
                } else {
                    kinds[next(3) as usize]
                };
                entity(1 + i, kind, at(&mut next))
            })
            .collect();
        let mut next_id = all.len() as i32 + 1;
        let mut view = vec![6; players as usize];
        for tick in 0..40 {
            let mut synced = Vec::new();
            if next(5) == 0 {
                all.push(entity(next_id, kinds[next(3) as usize], at(&mut next)));
                if next(2) == 0 {
                    synced.push((next_id - 1, next_id));
                }
                next_id += 1;
            }
            if next(6) == 0 && all.len() > players as usize + 1 {
                let gone = players as usize + next((all.len() - players as usize) as u64) as usize;
                all.remove(gone);
            }
            for e in &mut all {
                let player = e.kind == "minecraft:player";
                if (player && next(2) == 0) || next(40) == 0 {
                    let far = if next(8) == 0 { 40.0 } else { 1.5 };
                    e.position[0] += (next(1000) as f64 / 1000.0 - 0.5) * far;
                    e.position[2] += (next(1000) as f64 / 1000.0 - 0.5) * 1.5;
                }
                if next(60) == 0 {
                    e.spectator = player && !e.spectator;
                }
                if next(80) == 0 {
                    e.hidden = if e.hidden.is_some() {
                        None
                    } else {
                        Some(next(3) as u8)
                    };
                }
                if next(6) == 0 {
                    e.meta = vec![(0, serializer::BYTE, Value::Byte(next(3) as i8))];
                    // Data only Horizon's clients can read: the others are sent less.
                    if next(4) == 0 {
                        e.meta.push((
                            horizon_protocol::entity_data::HORIZON_VILLAGER_TYPE,
                            serializer::STRING,
                            Value::VillagerType(Some(format!("mod:outfit{tick}").into())),
                        ));
                    }
                }
                e.on_ground = next(4) != 0;
                e.yaw = next(360) as f32;
                e.head_yaw = next(360) as f32;
            }
            for k in 0..players as usize {
                if next(30) == 0 {
                    view[k] = 1 + next(8) as i32;
                }
                if next(25) == 0 {
                    let cell = (next(12) as i32 - 6, next(12) as i32 - 6);
                    if !held[k].remove(&cell) {
                        held[k].insert(cell);
                    }
                }
            }
            let refs: Vec<&EntityState> = all.iter().collect();
            let moved: Vec<bool> = (0..players).map(|_| tick == 0 || next(5) != 0).collect();
            let forget: Vec<Option<i32>> = (0..players)
                .map(|_| (next(40) == 0).then(|| 1 + next(60) as i32))
                .collect();
            for side in 0..2 {
                both[side].synced.clone_from(&synced);
                for out in &mut outs[side] {
                    out.clear();
                }
                for (tracker, forget) in trackers[side].iter_mut().zip(&forget) {
                    if let Some(id) = *forget {
                        tracker.forget(id);
                    }
                }
                let mut viewers: Vec<Viewer> = trackers[side]
                    .iter_mut()
                    .zip(outs[side].iter_mut())
                    .enumerate()
                    .map(|(k, (tracker, out))| Viewer {
                        entity_id: 1 + k as i32,
                        horizon: k % 3 != 2,
                        head_sync: k % 3 == 0,
                        general_entity: false,
                        sources: None,
                        spectator: all[k].spectator,
                        permission: (k % 3) as u8,
                        moved: moved[k],
                        position: all[k].position,
                        view_distance: view[k],
                        chunks: &held[k],
                        tracker,
                        out,
                        gone: None,
                    })
                    .collect();
                both[side].tick(&refs, &Riding::default(), &mut viewers, |_| Some(5));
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
            let flat = |outs: &Vec<Vec<crate::lan::Body>>| -> Vec<Vec<Vec<u8>>> {
                outs.iter().map(|o| crate::lan::Body::flatten(o)).collect()
            };
            assert_eq!(flat(&outs[0]), flat(&outs[1]), "level {level}, tick {tick}");
            compared += flat(&outs[0]).iter().map(Vec::len).sum::<usize>();
            bodies += outs[0].iter().map(Vec::len).sum::<usize>();
            for out in &outs[0] {
                for body in out {
                    if let crate::lan::Body::Run(run) = body {
                        runs += 1;
                        long_runs += usize::from(run.packet_count() > 1);
                    }
                }
            }
        }
    }
    assert!(
        compared > 5_000,
        "the clients were sent their entities ({compared})"
    );
    assert!(
        runs > 100 && long_runs > 50,
        "clients were given ranges ({runs}, {long_runs} of several packets)"
    );
    assert!(
        bodies * 2 < compared,
        "ranges queued far fewer bodies than packets ({bodies} bodies for {compared} packets)"
    );
}

/// A client tracking every other entity of a chunk is queued a run per tracked entity
/// (the untracked ones are another client's, interleaved in the chunk): its charges sum
/// to the chunk it keeps alive (plus its ranges, disjoint parts of it), not to the chunk
/// once per run, which at `MAX_PENDING` disconnects the client for memory it does not hold.
#[test]
fn scattered_runs_charge_their_chunk_once() {
    let chunks: crate::fast_hash::FxHashSet<(i32, i32)> =
        (-4..4).flat_map(|x| (-4..4).map(move |z| (x, z))).collect();
    let mut all: Vec<EntityState> = vec![
        entity(1, "minecraft:player", [0.0, 0.0]),
        entity(2, "minecraft:player", [0.0, 0.0]),
    ];
    for i in 0..40 {
        all.push(entity(
            3 + i,
            "minecraft:cow",
            [(i % 5) as f64 * 0.25, (i / 5) as f64 * 0.25],
        ));
    }
    let mut level = Entities::default();
    let mut trackers = [Tracker::default(), Tracker::default()];
    let mut outs: [Vec<crate::lan::Body>; 2] = [Vec::new(), Vec::new()];
    for tick in 0..2 {
        if tick == 1 {
            // Each client keeps every other cow; both turn so every cow changes.
            for e in &mut all[2..] {
                e.yaw = 90.0;
                e.head_yaw = 90.0;
                e.position[0] += 0.25;
            }
            for i in 0..40 {
                if i % 2 == 0 {
                    trackers[0].forget(3 + i);
                } else {
                    trackers[1].forget(3 + i);
                }
            }
        }
        for out in &mut outs {
            out.clear();
        }
        let refs: Vec<&EntityState> = all.iter().collect();
        let mut viewers: Vec<Viewer> = trackers
            .iter_mut()
            .zip(outs.iter_mut())
            .enumerate()
            .map(|(k, (tracker, out))| Viewer {
                entity_id: 1 + k as i32,
                horizon: true,
                head_sync: false,
                general_entity: false,
                sources: None,
                spectator: false,
                permission: 0,
                moved: tick == 0,
                position: all[k].position,
                view_distance: 10,
                chunks: &chunks,
                tracker,
                out,
                gone: None,
            })
            .collect();
        level.tick(&refs, &Riding::default(), &mut viewers, |_| Some(5));
        drop(viewers);
    }
    // One client, its runs into the one chunk all the cows' changes share.
    let mut buffers: Vec<&std::sync::Arc<crate::lan::body::RunBuf>> = Vec::new();
    let mut runs = 0;
    let mut charged = 0;
    for body in &outs[0] {
        if let crate::lan::Body::Run(run) = body {
            runs += 1;
            charged += body.retained();
            if !buffers
                .iter()
                .any(|b| std::sync::Arc::ptr_eq(b, run.parts().0))
            {
                buffers.push(run.parts().0);
            }
        }
    }
    assert_eq!(buffers.len(), 1, "the cows' changes share one chunk");
    let chunk = buffers[0].retained();
    assert!(
        runs >= 10,
        "scattered tracking queued a run per tracked cow ({runs})"
    );
    assert!(
        charged >= chunk,
        "the runs keep the chunk alive and are charged for it ({charged} < {chunk})"
    );
    assert!(
        charged <= chunk * 2,
        "the chunk is charged once, not per run ({charged} for {runs} runs of a {chunk} chunk)"
    );
}

#[test]
fn a_single_existing_viewer_receives_the_same_yaws_and_changed_fuses() {
    use crate::lan::Body;
    // Mix tracked and out-of-range rows. Some leave and return mid-flight.
    let chunks: crate::fast_hash::FxHashSet<_> =
        (-4..4).flat_map(|x| (-4..4).map(move |z| (x, z))).collect();
    for horizon in [false, true] {
        let mut all: Vec<_> = (1..=8249)
            .map(|id| {
                let mut e = entity(
                    id,
                    if id % 7 == 0 {
                        "minecraft:cow"
                    } else {
                        "minecraft:tnt"
                    },
                    [
                        f64::from(id % 17) / 4.0,
                        if id % 5 == 0 { 255. } else { 0. },
                    ],
                );
                if id % 7 != 0 {
                    e.meta.push((8, serializer::INT, Value::Int(83)));
                    e.meta.push((9, serializer::BLOCK_STATE, Value::Id(127)));
                }
                e
            })
            .collect();
        let riding = Riding::default();
        let mut levels: [Entities; 2] = std::array::from_fn(|_| Entities::default());
        levels[0].runs_off = true;
        let mut clients: [Tracker; 2] = Default::default();
        // Compare with the per-packet sender, including the transition from
        // a full set of new pairings to ticks with no new pairings.
        for step in 0..9 {
            for e in &mut all {
                e.position[0] += 0.0625;
                e.needs_sync = e.id % 3 == 0;
                e.velocity[1] += 0.04;
                e.yaw += 6.;
                e.head_yaw += 5.625;
                if let Some((_, _, Value::Int(fuse))) = e.meta.first_mut() {
                    *fuse -= 1;
                }
                if e.id % 17 == 0 {
                    if step == 3 {
                        e.position[2] += 256.;
                    }
                    if step == 5 {
                        e.position[2] -= 256.;
                    }
                }
            }
            let refs: Vec<_> = all.iter().collect();
            let mut each = None;
            for (level, tracker) in levels.iter_mut().zip(&mut clients) {
                let mut out = Vec::new();
                let mut viewer = Viewer {
                    entity_id: -1,
                    horizon,
                    head_sync: horizon,
                    general_entity: false,
                    sources: None,
                    spectator: false,
                    permission: 0,
                    moved: step % 3 == 0,
                    position: [0., 64., 0.],
                    view_distance: 10,
                    chunks: &chunks,
                    tracker,
                    out: &mut out,
                    gone: None,
                };
                level.tick(&refs, &riding, std::slice::from_mut(&mut viewer), |_| {
                    Some(5)
                });
                let ev = tracker
                    .take_events()
                    .iter()
                    .map(|e| (e.start, e.entity))
                    .collect::<Vec<_>>();
                let list = Body::flatten(&out);
                assert!(!list.is_empty());
                if !level.runs_off && step == 2 {
                    assert!(out.iter().any(|b| matches!(b, Body::Run(_))));
                }
                if let Some((bytes, events)) = each.take() {
                    assert!(
                        list == bytes,
                        "packet mismatch step {step} horizon {horizon}"
                    );
                    assert_eq!(ev, events);
                } else {
                    each = Some((list, ev));
                }
            }
        }
    }
}
