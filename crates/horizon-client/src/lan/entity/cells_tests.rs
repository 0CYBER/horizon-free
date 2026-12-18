//! The sweep's cell test (`cells`) gives every client the bytes and tracking events of the
//! sweep that looks at each entity.
use super::*;
use std::sync::atomic::Ordering::Relaxed;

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
        leash: None,
        spectator: false,
        watching: false,
        hidden: None,
        tracking_range: None,
        general: false,
    }
}

/// Crowds of players standing close to herds that mostly stand still, with entities crossing
/// sections and cells, appearing, leaving, turning spectator or hidden, and clients that move,
/// change their view distance, lose chunks and forget what they track: the same bytes and events
/// for each client, tick by tick, with the cells met whole or one entity at a time, and some
/// cells met whole (so the comparison is not of the full sweep with itself).
///
/// Not exercised: clients viewing a level from another (`sources`, never skipped), riders, a
/// client's entity changing id, the send pass on several threads (the cells only decide the
/// flags it reads).
#[test]
fn cells_met_whole_match_every_entity_looked_at() {
    cells_against_every_entity_looked_at(false);
}

/// The same, while a mod hides entities from single clients and shows them again
/// (`Tracker::set_entity_hidden`, which has the hub check that client's pairs again: `moved`): cells are met whole
/// for clients with hidden entities too, and they still get the bytes and events of the full sweep.
#[test]
fn cells_met_whole_with_hidden_entities_match_every_entity_looked_at() {
    cells_against_every_entity_looked_at(true);
}

fn cells_against_every_entity_looked_at(hiding: bool) {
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
    let skipped_before = cells::SKIPPED.load(Relaxed);
    let hiding_before = cells::SKIPPED_HIDING.load(Relaxed);
    let mut compared = 0;
    for level in 0..16 {
        let mut both = [Entities::default(), Entities::default()];
        both[1].cells.off = true;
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
            if next(5) == 0 {
                all.push(entity(next_id, kinds[next(3) as usize], at(&mut next)));
                next_id += 1;
            }
            if next(6) == 0 && all.len() > players as usize + 1 {
                let gone = players as usize + next((all.len() - players as usize) as u64) as usize;
                all.remove(gone);
            }
            for e in &mut all {
                let player = e.kind == "minecraft:player";
                // Herds stand, players walk, and now and then one is moved across a cell.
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
                if next(15) == 0 {
                    e.meta = vec![(0, serializer::BYTE, Value::Byte(next(3) as i8))];
                }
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
            let mut moved: Vec<bool> = (0..players).map(|_| tick == 0 || next(5) != 0).collect();
            // Now and then a client has one of every seventh entity hidden from it, or shown again.
            let hides: Vec<Option<(u128, bool)>> = (0..players)
                .map(|_| {
                    (hiding && next(4) == 0).then(|| (7 * (1 + next(30)) as u128, next(2) == 0))
                })
                .collect();
            let forget: Vec<Option<i32>> = (0..players)
                .map(|_| (next(40) == 0).then(|| 1 + next(60) as i32))
                .collect();
            for side in 0..2 {
                for out in &mut outs[side] {
                    out.clear();
                }
                for (k, (tracker, forget)) in trackers[side].iter_mut().zip(&forget).enumerate() {
                    if let Some(id) = *forget {
                        tracker.forget(id);
                    }
                    if let Some((uuid, hidden)) = hides[k] {
                        // As `Hub::set_entity_hidden_from`: a change has that client's pairs checked again.
                        let changed = tracker.set_entity_hidden(uuid, hidden);
                        if side == 0 {
                            moved[k] |= changed;
                        }
                    }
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
            assert_eq!(outs[0], outs[1], "level {level}, tick {tick}");
            compared += outs[0].iter().map(Vec::len).sum::<usize>();
        }
    }
    assert!(
        compared > 5_000,
        "the clients were sent their entities ({compared})"
    );
    let skipped = cells::SKIPPED.load(Relaxed) - skipped_before;
    assert!(skipped > 500, "the sweep met cells whole ({skipped})");
    if hiding {
        let hiding = cells::SKIPPED_HIDING.load(Relaxed) - hiding_before;
        assert!(
            hiding > 10,
            "the sweep met cells whole for clients with hidden entities ({hiding})"
        );
    }
}

/// One client (entity 1, at the origin) with cows 2..=5 in its own cell and cow 6 two
/// cells away, walking (`moved`) every tick; before tick `t` the entities `hides[t]` are hidden from it or shown
/// again. Each tick's bytes and tracking events, with the cells on or off.
fn hiding_run(
    hides: &[&[(i32, bool)]],
    cells_off: bool,
) -> Vec<(Vec<crate::lan::Body>, Vec<(bool, i32)>)> {
    let mut level = Entities::default();
    level.cells.off = cells_off;
    let mut tracker = Tracker::default();
    let held: crate::fast_hash::FxHashSet<(i32, i32)> =
        (-6..6).flat_map(|x| (-6..6).map(move |z| (x, z))).collect();
    let mut all = vec![entity(1, "minecraft:player", [0.5, 0.5])];
    all.extend((2..=5).map(|id| entity(id, "minecraft:cow", [f64::from(id) * 3.0, 4.0])));
    all.push(entity(6, "minecraft:cow", [40.0, 4.0]));
    let refs: Vec<&EntityState> = all.iter().collect();
    let mut ticks = Vec::new();
    for changes in hides {
        for &(id, hidden) in *changes {
            tracker.set_entity_hidden(id as u128, hidden);
        }
        let mut out = Vec::new();
        let mut viewers = vec![Viewer {
            entity_id: 1,
            horizon: true,
            head_sync: false,
            general_entity: false,
            sources: None,
            spectator: false,
            permission: 0,
            moved: true,
            position: all[0].position,
            view_distance: 6,
            chunks: &held,
            tracker: &mut tracker,
            out: &mut out,
            gone: None,
        }];
        level.tick(&refs, &Riding::default(), &mut viewers, |_| Some(5));
        drop(viewers);
        let events = tracker
            .take_events()
            .iter()
            .map(|e| (e.start, e.entity))
            .collect();
        ticks.push((out, events));
    }
    ticks
}

/// A client with an entity hidden from it far away has its own cell met whole; an
/// entity of that cell hidden from it then is removed from its client at once (its cell is dropped before the
/// sweep, not met whole), and paired again once shown: the bytes and events of the full sweep.
#[test]
fn an_entity_hidden_from_a_client_leaves_its_cell_met_whole() {
    let hides: [&[(i32, bool)]; 8] = [
        &[(6, true)],
        &[],
        &[],
        &[(3, true)],
        &[],
        &[(3, false)],
        &[],
        &[],
    ];
    let before = cells::SKIPPED_HIDING.load(Relaxed);
    let on = hiding_run(&hides, false);
    assert!(
        cells::SKIPPED_HIDING.load(Relaxed) > before,
        "the client's own cell is met whole though cow 6 is hidden from it"
    );
    assert_eq!(on, hiding_run(&hides, true), "the full sweep");
    let removed = play::Clientbound::RemoveEntities(play::RemoveEntities { ids: vec![3] }).encode();
    assert!(on[3].0.iter().any(|body| *body == removed), "{:?}", on[3].0);
    assert_eq!(on[3].1, [(false, 3)]);
    assert!(on[5].1.contains(&(true, 3)), "{:?}", on[5].1);
    // Cow 6 is never paired, cows 2..=5 are from the first tick.
    assert!(on.iter().flat_map(|t| &t.1).all(|&(_, id)| id != 6));
    let first: Vec<i32> = on[0].1.iter().map(|&(_, id)| id).collect();
    assert_eq!(first, [2, 3, 4, 5]);
}
