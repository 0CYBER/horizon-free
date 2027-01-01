use super::*;
use horizon_world::registry::BlockStateId;

/// A save while a light view holds a written proto chunk leaves that chunk out and keeps its
/// mark, so the save after the chunk is back has it; marks of chunks that are gone go.
#[test]
fn a_save_keeps_the_mark_of_a_proto_chunk_a_job_holds() {
    let proto = || Some(Box::new(()) as Proto);
    let mut protos: FxHashMap<(i32, i32), Option<Proto>> =
        FxHashMap::from_iter([((0, 0), proto()), ((1, 0), None)]);
    let mut written = FxHashSet::from_iter([(0, 0), (1, 0), (9, 9)]);
    let mut views = FxHashMap::default();
    let mut save = |written: &mut _, protos: &mut _| -> Vec<(i32, i32)> {
        let free = take_free(written, protos);
        let saved = checkout_protos(protos, &mut views, free);
        saved.into_iter().map(|save| save.pos).collect()
    };
    assert_eq!(save(&mut written, &mut protos), [(0, 0)]);
    assert_eq!(written, FxHashSet::from_iter([(1, 0)]));
    // The light view's chunk is back as it was (`receive_light_view`).
    protos.insert((1, 0), proto());
    assert_eq!(save(&mut written, &mut protos), [(1, 0)]);
    assert!(written.is_empty());
}

/// The queue hands out the wanted chunks in the order the full sort did
/// (every chunk measured, sorted by distance, the new ones ranked in that
/// order, then all sorted by rank), and ranks the new ones the same way,
/// whatever order the chunks are listed in.
#[test]
fn retain_drops_out_of_range_generating_ranks_before_pregen() {
    let forced = HashSet::new();
    let empty_protos: FxHashMap<(i32, i32), Option<Proto>> = Default::default();
    let mut order = DecorationOrder::default();
    // Speculative or pre-teleport ranks around (0, 0).
    order.reassign((0, 0), 4, &LevelAlias::NONE, |_, _| false);

    // Centre moves far away to (-33, 4); (0, 0) jobs still in flight are
    // dropped on arrival, so retain must not preserve their stale ranks.
    order.reassign((-33, 4), 4, &LevelAlias::NONE, |_, _| false);
    let spawn_ranges = Ranges {
        center: (-33, 4),
        radius: 4,
        extra: &[],
        forced: &forced,
        cover: None,
        forced_cover: None,
        band: None,
        alias: &NO_ALIAS,
    };
    retain_decoration_order(&mut order, &spawn_ranges, &empty_protos);
    for (x, z) in [(0, 0), (-1, 0), (0, -1), (1, 0)] {
        assert_eq!(order.rank(x, z), None, "stale rank leaked for ({x}, {z})");
    }

    // A subsequent `/pregen start 1 square 16 0` ranks [-3..=5, -4..=4] row
    // by row; its 5x5 decoration neighbourhood must pop strictly row by row.
    let band = Band {
        x0: 1,
        x1: 1,
        z0: 0,
        z1: 0,
        circle: None,
    };
    const REACH: i32 = 4;
    for z in band.z0 - REACH..=band.z1 + REACH {
        for x in band.x0 - REACH..=band.x1 + REACH {
            order.rank_or_append(x, z);
        }
    }
    let expected: Vec<(i32, i32)> = (-2..=2)
        .flat_map(|z| (-1..=3).map(move |x| (x, z)))
        .collect();
    let mut q = decoration_queue(&mut order, expected.iter().copied(), |_, _| 0);
    let popped: Vec<(i32, i32)> = std::iter::from_fn(|| q.pop())
        .map(|std::cmp::Reverse((_, x, z))| (x, z))
        .collect();
    assert_eq!(popped, expected);
}

#[test]
fn waits_for_blocks_overlapping_neighbours_beside_final_chunks_without_deadlock() {
    let mut world = World::new(BlockStateId(0), 0);
    // Existing final chunks along a seam (e.g. spawn border or prior pregen strip).
    for x in -35..=-31 {
        world.chunks.insert((x, -2), Arc::new(Chunk::empty(x, -2)));
    }
    let forced = HashSet::new();
    let band = Band {
        x0: -35,
        x1: -31,
        z0: -5,
        z1: -3,
        circle: None,
    };
    let ranges = Ranges {
        center: (-33, 4),
        radius: 4,
        extra: &[],
        forced: &forced,
        cover: None,
        forced_cover: None,
        band: Some(&band),
        alias: &NO_ALIAS,
    };
    let mut order = DecorationOrder::default();
    for z in band.z0 - 4..=band.z1 + 4 {
        for x in band.x0 - 4..=band.x1 + 4 {
            order.rank_or_append(x, z);
        }
    }

    // Everything ranked before (-33, -3) is already decorated.
    let pivot = order.rank(-33, -3).unwrap();
    let mut decorated: FxHashSet<(i32, i32)> = order
        .ordered()
        .into_iter()
        .filter(|&(x, z)| order.rank(x, z).unwrap() < pivot)
        .collect();
    let protos: FxHashMap<(i32, i32), Option<Proto>> = Default::default();
    let generating: FxHashSet<(i32, i32)> = Default::default();
    let failed: FxHashSet<(i32, i32)> = Default::default();

    // With saves_beside_final = false, a chunk beside a final chunk is skipped
    // and must not block higher-ranked neighbours.
    let wait_without = DecorationWait {
        ranges: &ranges,
        world: &world,
        decorated: &decorated,
        protos: &protos,
        generating: &generating,
        failed: &failed,
        saves_beside_final: false,
    };
    assert!(!wait_without.waits_for(-33, -3));
    assert!(!order.blocked(-32, -3, |nx, nz| wait_without.waits_for(nx, nz)));

    // With saves_beside_final = true (VanillaGen), (-33, -3) WILL decorate beside
    // final chunk (-33, -2), so it must hold back overlapping (-32, -3).
    let wait_with = DecorationWait {
        ranges: &ranges,
        world: &world,
        decorated: &decorated,
        protos: &protos,
        generating: &generating,
        failed: &failed,
        saves_beside_final: true,
    };
    assert!(wait_with.waits_for(-33, -3));
    assert!(order.blocked(-32, -3, |nx, nz| wait_with.waits_for(nx, nz)));

    // A failed neighbour cannot arrive until the next sweep. A failed
    // column that has since become resident no longer blocks decoration.
    let failures = FxHashSet::from_iter([(-32, -3), (-33, -2)]);
    let wait_failed = DecorationWait {
        failed: &failures,
        ..wait_with
    };
    assert!(!wait_failed.waits_for(-33, -3));
    assert!(wait_failed.waits_for(-33, -1));

    // One that failed to decorate has its terrain: (-33, -3) decorates over it, before (-32, -3)
    // and the others after it.
    let terrain = FxHashMap::from_iter([((-32, -3), None)]);
    let wait_undecorated = DecorationWait {
        protos: &terrain,
        ..wait_failed
    };
    assert!(wait_undecorated.waits_for(-33, -3));

    // Deadlock-freedom: every remaining wanted chunk (including all chunks beside
    // the final seam) makes progress to completion in strictly non-decreasing rank order.
    let mut remaining: Vec<(i32, i32)> = (-7..=-1)
        .flat_map(|z| (-37..=-29).map(move |x| (x, z)))
        .filter(|&(x, z)| !decorated.contains(&(x, z)) && !world.chunks.contains_key(&(x, z)))
        .collect();
    let mut completed = Vec::new();
    while !remaining.is_empty() {
        let wait = DecorationWait {
            ranges: &ranges,
            world: &world,
            decorated: &decorated,
            protos: &protos,
            generating: &generating,
            failed: &failed,
            saves_beside_final: true,
        };
        let next = remaining
            .iter()
            .copied()
            .filter(|&(x, z)| !order.blocked(x, z, |nx, nz| wait.waits_for(nx, nz)))
            .min_by_key(|&(x, z)| order.rank(x, z).unwrap())
            .expect("at least one unblocked chunk must exist (no deadlock)");
        decorated.insert(next);
        completed.push(next);
        remaining.retain(|&c| c != next);
    }
    // Every adjacent pair along the seam decorated in rank order.
    let pos_a = completed.iter().position(|&c| c == (-33, -3)).unwrap();
    let pos_b = completed.iter().position(|&c| c == (-32, -3)).unwrap();
    assert!(pos_a < pos_b);
}

#[test]
fn decoration_queue_pops_in_the_order_a_full_sort_gives() {
    // Distinct for every chunk, so the full sort has one answer.
    let distance = |x: i32, z: i32| i64::from(x) * 100_000 + i64::from(z);
    let full_sort = |order: &mut DecorationOrder, wanted: &[(i32, i32)]| {
        let mut w: Vec<(u64, i64, i32, i32)> = wanted
            .iter()
            .map(|&(x, z)| (0, distance(x, z), x, z))
            .collect();
        w.sort_unstable_by_key(|w| w.1);
        for w in &mut w {
            w.0 = order.rank_or_append(w.2, w.3);
        }
        w.sort_unstable();
        w.into_iter().map(|w| (w.2, w.3)).collect::<Vec<_>>()
    };
    let ranked = |order: &mut DecorationOrder| {
        order.reassign((0, 0), 6, &LevelAlias::NONE, |x, z| {
            (x + z).rem_euclid(5) == 0
        });
    };
    let (mut fast, mut full) = (DecorationOrder::default(), DecorationOrder::default());
    ranked(&mut fast);
    ranked(&mut full);
    let mut seed = 0x9E37_79B9_7F4A_7C15u64;
    let mut shuffled = |mut keys: Vec<(i32, i32)>| {
        for i in (1..keys.len()).rev() {
            seed ^= seed << 13;
            seed ^= seed >> 7;
            seed ^= seed << 17;
            keys.swap(i, (seed % (i as u64 + 1)) as usize);
        }
        keys
    };
    // Some of the player's ranked chunks, and an extra area's that no
    // ticket reached; the second time, more of the area, the first part
    // ranked by then.
    let mut wanted: Vec<(i32, i32)> = (-6i32..=6)
        .flat_map(|x| (-6..=6).map(move |z| (x, z)))
        .filter(|&(x, z)| (x * 7 + z).rem_euclid(3) != 0)
        .collect();
    wanted.extend((20..=24).flat_map(|x| (-3..=3).map(move |z| (x, z))));
    for round in 0..2 {
        if round == 1 {
            wanted.extend((25..=27).flat_map(|x| (-3..=3).map(move |z| (x, z))));
        }
        let wanted = shuffled(wanted.clone());
        let mut queue = decoration_queue(&mut fast, wanted.iter().copied(), distance);
        let popped: Vec<(i32, i32)> = std::iter::from_fn(|| queue.pop())
            .map(|std::cmp::Reverse((_, x, z))| (x, z))
            .collect();
        assert_eq!(popped, full_sort(&mut full, &wanted), "round {round}");
        assert_eq!(fast.ordered(), full.ordered(), "round {round}");
    }
}

#[test]
fn taking_remote_columns_keeps_their_data_until_cleanup() {
    let mut world = World::new(BlockStateId(0), 0);
    world.chunks.insert((0, 0), Arc::new(Chunk::empty(0, 0)));
    world.chunks.insert((1, 0), Arc::new(Chunk::empty(1, 0)));
    world
        .block_entities
        .insert((0, 64, 0), crate::containers::BlockEntity::Chest(vec![]));
    let gone = [(0, 0), (2, 0)].into_iter().collect();
    let chunks = Streaming::take_remote_columns(&mut world, &gone);
    assert_eq!(chunks.len(), 1);
    assert_eq!((chunks[0].x, chunks[0].z), (0, 0));
    assert!(!world.chunks.contains_key(&(0, 0)));
    assert!(world.chunks.contains_key(&(1, 0)));
    assert!(world.block_entities.contains_key(&(0, 64, 0)));
    assert!(Streaming::take_remote_columns(&mut world, &gone).is_empty());
}

#[test]
#[ignore = "daily"]
fn late_generated_saves_yield_before_writing_in_all_receive_loops() {
    use crate::{assets::Assets, biome::Biomes, models};
    use horizon_items::blocks::BlockFacts;
    use std::path::PathBuf;

    #[derive(Default)]
    struct Generator(std::sync::Mutex<Vec<(i32, i32)>>);
    impl ChunkGenerator for Generator {
        type Worker = ();
        fn worker(&self) {}
        fn proto(&self, _: &mut (), _: i32, _: i32) -> Proto {
            Box::new(())
        }
        fn finish(&self, _: Proto) -> Chunk {
            Chunk::empty(0, 0)
        }
        fn save_finished(&self, chunk: Chunk) {
            self.0.lock().unwrap().push((chunk.x, chunk.z));
        }
    }
    let root = PathBuf::from(std::env::var_os("HORIZON_TEST_RESOURCES").unwrap());
    let assets = Arc::new(Assets::load(&root).unwrap());
    let render = Arc::new(
        assets
            .reload(&horizon_assets::resource_source::ResourceRoot::directory(
                root.to_path_buf(),
            ))
            .unwrap(),
    );
    let facts = BlockFacts::load(&root, &assets.registry).unwrap();
    let visibility = models::load_visibility(&root, &assets.registry).unwrap();
    let context = Arc::new(WorkerContext {
        tables: Arc::new(MeshTables::new(&assets, &render, &facts, visibility, None).unwrap()),
        light: Arc::new(LightTables::load(&root, &assets.registry, &facts).unwrap()),
        biomes: Arc::new(
            Biomes::load(&horizon_assets::resource_source::ResourceRoot::directory(
                root.to_path_buf(),
            ))
            .unwrap(),
        ),
        assets,
        render,
        hidden_states: Arc::from([]),
        part_tables: Default::default(),
    });
    let generator = Arc::new(Generator::default());
    let mut streaming = Streaming::new(generator.clone(), context, 1);
    streaming.radius = 0;
    let mut world = World::new(BlockStateId(0), 0);
    let late = |x| {
        let mut chunk = Chunk::empty(x, 0);
        chunk.fresh = true;
        Done::Generated(chunk, Some(u64::MAX))
    };
    streaming.finishing.extend([(100, 0), (101, 0)]);
    streaming.shared.done.send(late(100));
    streaming.shared.done.send(late(101));
    let PlanStep::Save { chunk, resume } = streaming.begin_plan_update(&mut world) else {
        panic!("first plan yield")
    };
    assert!(generator.0.lock().unwrap().is_empty());
    streaming.save_finished(chunk);
    let PlanStep::Save { chunk, resume } = streaming.resume_plan_update(&mut world, resume) else {
        panic!("second plan yield")
    };
    assert_eq!(*generator.0.lock().unwrap(), [(100, 0)]);
    streaming.save_finished(chunk);
    assert!(matches!(
        streaming.resume_plan_update(&mut world, resume),
        PlanStep::Ready(_)
    ));
    streaming.finishing.extend([(102, 0), (104, 0)]);
    streaming.shared.done.send(late(102));
    streaming.shared.done.send(late(104));
    let before = std::time::Instant::now();
    let poll_deadline = before + std::time::Duration::from_millis(2);
    let SaveStep::Full(chunk) =
        streaming.prepare_poll_save_with_clock(&mut world, poll_deadline, || before)
    else {
        panic!("poll yield")
    };
    assert_eq!(*generator.0.lock().unwrap(), [(100, 0), (101, 0)]);
    streaming.save_finished(chunk);
    assert!(matches!(
        streaming.prepare_poll_save_with_clock(&mut world, poll_deadline, || poll_deadline),
        SaveStep::Pending
    ));
    let next_deadline = poll_deadline + std::time::Duration::from_millis(2);
    let SaveStep::Full(chunk) =
        streaming.prepare_poll_save_with_clock(&mut world, next_deadline, || poll_deadline)
    else {
        panic!("next tick yield")
    };
    assert_eq!(*generator.0.lock().unwrap(), [(100, 0), (101, 0), (102, 0)]);
    streaming.save_finished(chunk);
    streaming.finishing.insert((103, 0));
    streaming.shared.done.send(late(103));
    let deadline = std::time::Instant::now() + std::time::Duration::from_secs(1);
    let SaveStep::Full(chunk) = streaming.prepare_save(&mut world, true, deadline) else {
        panic!("blocking yield")
    };
    assert_eq!(
        *generator.0.lock().unwrap(),
        [(100, 0), (101, 0), (102, 0), (104, 0)]
    );
    streaming.save_finished(chunk);
    assert!(matches!(
        streaming.prepare_save(&mut world, true, deadline),
        SaveStep::Protos(_)
    ));
    assert_eq!(
        *generator.0.lock().unwrap(),
        [(100, 0), (101, 0), (102, 0), (104, 0), (103, 0)]
    );
}

/// The tables a streamer's workers need, from the prepared game files.
fn resources_context() -> Arc<WorkerContext> {
    use crate::{assets::Assets, biome::Biomes, models};
    use horizon_items::blocks::BlockFacts;
    use std::path::PathBuf;
    let root = PathBuf::from(std::env::var_os("HORIZON_TEST_RESOURCES").unwrap());
    let assets = Arc::new(Assets::load(&root).unwrap());
    let render = Arc::new(
        assets
            .reload(&horizon_assets::resource_source::ResourceRoot::directory(
                root.to_path_buf(),
            ))
            .unwrap(),
    );
    let facts = BlockFacts::load(&root, &assets.registry).unwrap();
    let visibility = models::load_visibility(&root, &assets.registry).unwrap();
    Arc::new(WorkerContext {
        tables: Arc::new(MeshTables::new(&assets, &render, &facts, visibility, None).unwrap()),
        light: Arc::new(LightTables::load(&root, &assets.registry, &facts).unwrap()),
        biomes: Arc::new(
            Biomes::load(&horizon_assets::resource_source::ResourceRoot::directory(
                root.to_path_buf(),
            ))
            .unwrap(),
        ),
        assets,
        render,
        hidden_states: Arc::from([]),
        part_tables: Default::default(),
    })
}

#[test]
#[ignore = "daily"]
fn a_streamer_reads_a_saved_column_it_does_not_own_once() {
    /// Every column is saved; how often each was read.
    #[derive(Default)]
    struct Saved(std::sync::Mutex<FxHashMap<(i32, i32), u32>>);
    impl ChunkGenerator for Saved {
        type Worker = ();
        fn worker(&self) {}
        fn proto(&self, _: &mut (), _: i32, _: i32) -> Proto {
            Box::new(())
        }
        fn finish(&self, _: Proto) -> Chunk {
            Chunk::empty(0, 0)
        }
        fn load(&self, x: i32, z: i32) -> Option<Chunk> {
            *self.0.lock().unwrap().entry((x, z)).or_default() += 1;
            Some(Chunk::empty(x, z))
        }
    }
    // A region's streamer: it owns the columns west of x = 1, and its player's area reaches past them, as a
    // view at the edge of a region's ground does.
    let generator = Arc::new(Saved::default());
    let mut streaming = Streaming::new(generator.clone(), resources_context(), 2);
    streaming.radius = 2;
    streaming.set_own(Some(Arc::new(|x, _| {
        (x <= 0).then_some(Tenure {
            since: 1,
            open: true,
        })
    })));
    let mut world = World::new(BlockStateId(0), 0);
    let end = std::time::Instant::now() + std::time::Duration::from_secs(2);
    while std::time::Instant::now() < end {
        let _ = streaming.update(&mut world);
        std::thread::sleep(std::time::Duration::from_millis(5));
    }
    // Its own columns are read and kept, and only those.
    assert!(world.chunks.contains_key(&(0, 0)) && world.chunks.contains_key(&(-2, 2)));
    assert!(world.chunks.keys().all(|&(x, _)| x <= 0));
    // The others were read once each and let go: not again and again, which kept the workers every region
    // shares busy with them (#16273).
    let reads = generator.0.lock().unwrap();
    let foreign: Vec<_> = reads.iter().filter(|(k, _)| k.0 > 0).collect();
    assert!(!foreign.is_empty());
    assert!(foreign.iter().all(|(_, n)| **n == 1), "{foreign:?}");
}

#[test]
#[ignore = "daily"]
fn a_region_lights_the_chunks_at_its_edge() {
    struct Saved;
    impl ChunkGenerator for Saved {
        type Worker = ();
        fn worker(&self) {}
        fn proto(&self, _: &mut (), _: i32, _: i32) -> Proto {
            Box::new(())
        }
        fn finish(&self, _: Proto) -> Chunk {
            Chunk::empty(0, 0)
        }
        fn load(&self, x: i32, z: i32) -> Option<Chunk> {
            Some(Chunk::empty(x, z))
        }
    }
    // Lit columns after a streamer has run for a while around (0, 0): with `own` limiting it to x <= 0
    // (a region whose ground ends there) and without.
    let run = |own: bool| {
        let mut streaming = Streaming::new(Arc::new(Saved), resources_context(), 2);
        streaming.radius = 3;
        if own {
            streaming.set_own(Some(Arc::new(|x, _| {
                (x <= 0).then_some(Tenure {
                    since: 1,
                    open: true,
                })
            })));
        }
        let mut world = World::new(BlockStateId(0), 0);
        let end = std::time::Instant::now() + std::time::Duration::from_secs(3);
        while std::time::Instant::now() < end {
            let _ = streaming.update(&mut world);
            std::thread::sleep(std::time::Duration::from_millis(5));
        }
        let mut lit: Vec<_> = world
            .chunks
            .keys()
            .filter(|&&(x, z)| streaming.is_lit(x, z))
            .copied()
            .collect();
        lit.sort();
        let mut held: Vec<_> = world.chunks.keys().copied().collect();
        held.sort();
        (held, lit)
    };
    let (_, all_lit) = run(false);
    let (held, lit) = run(true);
    // The region lights what a streamer with the whole level lights on its ground.
    let want: Vec<_> = all_lit.iter().filter(|k| k.0 <= 0).copied().collect();
    assert!(held.iter().all(|k| k.0 <= 0));
    assert_eq!(lit, want, "held {held:?}");
}

#[test]
#[ignore = "daily"]
fn passes_between_ticks_do_not_bring_the_unload_sweep_forward() {
    struct Unused;
    impl ChunkGenerator for Unused {
        type Worker = ();
        fn worker(&self) {}
        fn proto(&self, _: &mut (), _: i32, _: i32) -> Proto {
            Box::new(())
        }
        fn finish(&self, _: Proto) -> Chunk {
            Chunk::empty(0, 0)
        }
    }
    let mut streaming = Streaming::new(Arc::new(Unused), resources_context(), 1);
    streaming.radius = -1;
    let mut world = World::new(BlockStateId(0), 0);
    let _ = streaming.update(&mut world);
    world
        .chunks
        .insert((100, 0), Arc::new(Chunk::empty(100, 0)));
    streaming.between_ticks = true;
    for _ in 0..40 {
        let _ = streaming.update(&mut world);
    }
    assert!(world.chunks.contains_key(&(100, 0)));
    streaming.between_ticks = false;
    for _ in 0..9 {
        let _ = streaming.update(&mut world);
    }
    assert!(!world.chunks.contains_key(&(100, 0)));
}

#[test]
fn checked_out_proto_is_the_read_only_state_given_to_the_save_job() {
    struct Access;
    impl ProtoAccess for Access {
        fn status(&self, _: &Proto) -> Option<horizon_world::chunk_status::ChunkStatus> {
            Some(horizon_world::chunk_status::ChunkStatus::Features)
        }
        fn block(&self, proto: &Proto, _: [i32; 3]) -> Option<u32> {
            proto.downcast_ref::<u32>().copied()
        }
    }
    let mut protos = FxHashMap::default();
    protos.insert((2, -1), Some(Box::new(73_u32) as Proto));
    protos.insert((3, -1), None);
    let mut views = FxHashMap::default();
    views.insert((2, -1), Arc::new(Chunk::empty(2, -1)));
    let saves = checkout_protos(&mut protos, &mut views, [(2, -1), (3, -1), (4, -1)]);
    assert_eq!(saves.len(), 1);
    assert!(protos[&(2, -1)].is_none());
    assert!(!views.contains_key(&(2, -1)));
    let snapshot = ProtoSnapshot {
        dimension: "minecraft:overworld",
        pos: [saves[0].pos.0, saves[0].pos.1],
        proto: &saves[0].proto,
        access: &Access,
        status: Access.status(&saves[0].proto).unwrap(),
    };
    assert_eq!(
        snapshot.status,
        horizon_world::chunk_status::ChunkStatus::Features
    );
    assert_eq!(snapshot.block([32, 0, -16]), Some(73));
    let Job::Save(saved) = Job::Save(saves) else {
        unreachable!()
    };
    assert_eq!(saved[0].proto.downcast_ref::<u32>(), Some(&73));
}

#[test]
fn unload_plan_keeps_dirty_chunks_live_until_the_snapshot() {
    let mut world = World::new(BlockStateId(0), 0);
    world.chunks.insert((10, 0), Arc::new(Chunk::empty(10, 0)));
    world.chunks.insert((11, 0), Arc::new(Chunk::empty(11, 0)));
    world.chunks.insert((0, 0), Arc::new(Chunk::empty(0, 0)));
    world.modified.insert((10, 0));
    let plan = plan_unloads(&world, |x, _| x > 5);
    assert!(world.chunks.contains_key(&(10, 0)));
    let saved = world.chunks.get(&(10, 0)).unwrap().clone();
    let unloaded = commit_unloads(&mut world, &plan);
    assert_eq!((saved.x, saved.z), (10, 0));
    assert_eq!(unloaded.len(), 2);
    assert!(!world.chunks.contains_key(&(10, 0)));
    assert!(!world.chunks.contains_key(&(11, 0)));
    assert!(world.chunks.contains_key(&(0, 0)));
}

#[test]
fn a_resent_column_keeps_its_sections_but_takes_new_biomes() {
    let mut old = Chunk::empty(2, -3);
    old.set(1, 10, 1, 1);
    old.set(1, 40, 1, 1);
    old.set_biome_cell(0, 0, 0, 1);
    let mut new = old.clone();
    // a new biome under the same blocks (section 0), and a block changed (section 6)
    new.set_biome_cell(0, 0, 0, 3);
    new.set(1, 40, 1, 2);
    let mut cells = crate::light::LightChanges::default();
    cells.keyed(crate::chunk::ColumnLayout::VANILLA);
    let kept = keep_unchanged_sections(&old, &mut new, &mut cells);
    assert_eq!(
        kept,
        Resent {
            blocks: true,
            biomes: vec![0],
            light: vec![],
        }
    );
    assert_eq!(new.biome(0, -64, 0), 3);
    assert_eq!(new.block(1, -54, 1).0, 0);
    assert_eq!(new.block(1, 40, 1).0, 2);
    // the sections alike are shared with the old column
    assert!(Arc::ptr_eq(&new.sections[1], &old.sections[1]));
    assert!(!Arc::ptr_eq(&new.sections[0], &old.sections[0]));
    // nothing changed: nothing to do
    let mut same = old.clone();
    let kept = keep_unchanged_sections(&old, &mut same, &mut cells);
    assert_eq!(kept, Resent::default());
    assert!(Arc::ptr_eq(&same.sections[0], &old.sections[0]));
    // the same blocks under new light: the packet's light, as vanilla applies it
    let mut lit = old.clone();
    Arc::make_mut(&mut lit.sections[2]).light = crate::chunk::Light::Uniform(0xF0);
    Arc::make_mut(&mut old.sections[2]).light = crate::chunk::Light::Uniform(0x50);
    let kept = keep_unchanged_sections(&old, &mut lit, &mut cells);
    assert_eq!(
        kept,
        Resent {
            light: vec![2],
            ..Resent::default()
        }
    );
    assert_eq!(lit.sections[2].light.get(0), 0xF0);
    assert!(Arc::ptr_eq(&lit.sections[1], &old.sections[1]));
}

#[test]
fn a_resent_column_with_block_biomes_takes_a_changed_block_biome() {
    // A 26.4 server's column: a biome per block. It sends a resident column again (after a
    // respawn) with the same blocks and one block's biome changed in section 0.
    let block_biomes = |chunk: &mut Chunk| {
        for section in &mut chunk.sections {
            Arc::make_mut(section).biomes = horizon_core::paletted::PalettedContainer::new(
                crate::chunk::BLOCK_BIOME_STRATEGY,
                1,
            );
        }
    };
    let mut old = Chunk::empty(2, -3);
    old.set(1, 10, 1, 1);
    block_biomes(&mut old);
    let mut new = old.clone();
    let mut cells = vec![1u32; 4096];
    cells[5 << 8 | 3 << 4 | 2] = 3;
    Arc::make_mut(&mut new.sections[0]).biomes =
        horizon_core::paletted::PalettedContainer::from_values(
            crate::chunk::BLOCK_BIOME_STRATEGY,
            &cells,
        );
    let mut changes = crate::light::LightChanges::default();
    changes.keyed(crate::chunk::ColumnLayout::VANILLA);
    let kept = keep_unchanged_sections(&old, &mut new, &mut changes);
    assert_eq!(
        kept,
        Resent {
            biomes: vec![0],
            ..Resent::default()
        }
    );
    assert_eq!(new.biome(2, -64 + 5, 3), 3);
    assert_eq!(new.biome(3, -64 + 5, 3), 1);
}

#[test]
fn a_resent_column_with_re_encoded_block_biomes_keeps_them_unchanged() {
    // What a vanilla 26.4 server sent after a respawn: the same biome per block, but with the
    // palette in another order, so the containers' storage differs and their values do not.
    let one_block = 5 << 8 | 3 << 4 | 2;
    let mut cells = vec![1u32; 4096];
    cells[one_block] = 3;
    let palette_1_3 = horizon_core::paletted::PalettedContainer::from_values(
        crate::chunk::BLOCK_BIOME_STRATEGY,
        &cells,
    );
    // One bit per cell, index 1 (biome 1) everywhere but at that block.
    let mut words = vec![u64::MAX; 64];
    words[one_block / 64] &= !(1 << (one_block % 64));
    let palette_3_1 = horizon_core::paletted::PalettedContainer::from_wire(
        crate::chunk::BLOCK_BIOME_STRATEGY,
        1,
        vec![3, 1],
        words,
    )
    .unwrap();
    assert!(!palette_1_3.same_storage(&palette_3_1));

    let mut old = Chunk::empty(2, -3);
    old.set(1, 10, 1, 1);
    Arc::make_mut(&mut old.sections[0]).biomes = palette_1_3;
    let mut new = old.clone();
    Arc::make_mut(&mut new.sections[0]).biomes = palette_3_1;
    let mut changes = crate::light::LightChanges::default();
    changes.keyed(crate::chunk::ColumnLayout::VANILLA);
    let kept = keep_unchanged_sections(&old, &mut new, &mut changes);
    assert_eq!(kept, Resent::default());
    assert_eq!(new.biome(2, -64 + 5, 3), 3);
    assert_eq!(new.biome(3, -64 + 5, 3), 1);
}

#[test]
fn a_resent_column_with_re_encoded_quart_biomes_keeps_them_unchanged() {
    // 26.3's 64 quart cells: biome 1 everywhere but cell 0 (biome 3), stored in one bit
    // against two bits with the palette the other way round.
    let mut cells = vec![1u32; 64];
    cells[0] = 3;
    let one_bit = horizon_core::paletted::PalettedContainer::from_values(
        crate::chunk::BIOME_STRATEGY,
        &cells,
    );
    // Two bits per cell, index 1 (biome 1) everywhere but at cell 0, index 0 (biome 3).
    let two_bits = horizon_core::paletted::PalettedContainer::from_wire(
        crate::chunk::BIOME_STRATEGY,
        2,
        vec![3, 1],
        vec![0x5555_5555_5555_5554, 0x5555_5555_5555_5555],
    )
    .unwrap();
    assert!(!one_bit.same_storage(&two_bits));
    let mut old = Chunk::empty(2, -3);
    old.set(1, 10, 1, 1);
    Arc::make_mut(&mut old.sections[0]).biomes = one_bit;
    let mut new = old.clone();
    Arc::make_mut(&mut new.sections[0]).biomes = two_bits;
    let mut changes = crate::light::LightChanges::default();
    changes.keyed(crate::chunk::ColumnLayout::VANILLA);
    let kept = keep_unchanged_sections(&old, &mut new, &mut changes);
    assert_eq!(kept, Resent::default());
    assert_eq!(new.biome(0, -64, 0), 3);
    assert_eq!(new.biome(4, -64, 0), 1);
}

#[test]
fn a_resent_section_switching_biome_resolution_takes_the_new_biomes() {
    // The same biome everywhere, once per quart cell and once per block: the values agree,
    // but the container the packet carries replaces the resident one, either way round.
    let quart = || horizon_core::paletted::PalettedContainer::new(crate::chunk::BIOME_STRATEGY, 1);
    let block =
        || horizon_core::paletted::PalettedContainer::new(crate::chunk::BLOCK_BIOME_STRATEGY, 1);
    for (from, to, kind) in [
        (quart(), block(), horizon_core::paletted::Kind::BlockBiomes),
        (block(), quart(), horizon_core::paletted::Kind::Biomes),
    ] {
        let mut old = Chunk::empty(2, -3);
        old.set(1, 10, 1, 1);
        Arc::make_mut(&mut old.sections[0]).biomes = from;
        let mut new = old.clone();
        Arc::make_mut(&mut new.sections[0]).biomes = to;
        let mut changes = crate::light::LightChanges::default();
        changes.keyed(crate::chunk::ColumnLayout::VANILLA);
        let kept = keep_unchanged_sections(&old, &mut new, &mut changes);
        assert_eq!(
            kept,
            Resent {
                biomes: vec![0],
                ..Resent::default()
            }
        );
        assert_eq!(new.sections[0].biomes.strategy().kind, kind);
        assert_eq!(new.biome(2, -64 + 5, 3), 1);
    }
}

#[test]
fn mesh_pool_reuses_capacity_with_clean_geometry_state() {
    let mut mesh = SectionMesh::default();
    mesh.solid.resize(64, bytemuck::Zeroable::zeroed());
    mesh.translucent.resize(16, bytemuck::Zeroable::zeroed());
    mesh.block_entities.push(([1, 2, 3], 7));
    mesh.lights.push(([1, 2, 3], 7));
    mesh.visibility = 0;
    mesh.sides = crate::mesher::Sides::unsorted(16);
    let capacities = mesh.capacity_bytes();
    let pointers = (mesh.solid.as_ptr(), mesh.translucent.as_ptr());
    let mut pool = MeshPool::default();
    assert!(pool.put(mesh).is_none());
    assert_eq!(pool.bytes, capacities);
    let reused = pool.take();
    assert_eq!(reused.capacity_bytes(), capacities);
    assert_eq!(
        pointers,
        (reused.solid.as_ptr(), reused.translucent.as_ptr())
    );
    assert!(reused.solid.is_empty());
    assert!(reused.translucent.is_empty());
    assert!(reused.block_entities.is_empty());
    assert!(reused.lights.is_empty());
    assert_eq!(reused.visibility, crate::mesher::ALL_VISIBLE);
    assert_eq!(reused.sides, crate::mesher::Sides::default());
    assert_eq!(pool.bytes, 0);
}

#[test]
fn mesh_pool_caps_retained_count_and_bytes() {
    let mut pool = MeshPool::default();
    for _ in 0..MeshPool::COUNT {
        let mut mesh = SectionMesh::default();
        mesh.solid.reserve_exact(1);
        assert!(pool.put(mesh).is_none());
    }
    let mut extra = SectionMesh::default();
    extra.solid.reserve_exact(1);
    assert!(pool.put(extra).is_some());
    for _ in 0..MeshPool::COUNT {
        pool.take();
    }
    assert_eq!(pool.bytes, 0);
    for i in 0..2 {
        let mut mesh = SectionMesh::default();
        mesh.solid.reserve_exact(
            MeshPool::BYTES / std::mem::size_of::<crate::mesher::TerrainVertex>() / 2 + 1,
        );
        assert_eq!(pool.put(mesh).is_some(), i == 1);
        assert!(pool.bytes <= MeshPool::BYTES);
        assert_eq!(pool.meshes.len(), 1);
    }
    pool.take();
    assert_eq!(pool.bytes, 0);
    let mut huge = SectionMesh::default();
    huge.solid
        .reserve_exact(MeshPool::BYTES / std::mem::size_of::<crate::mesher::TerrainVertex>() + 1);
    assert!(pool.put(huge).is_some());
    assert!(pool.meshes.is_empty());
    assert_eq!(pool.bytes, 0);
}

#[test]
fn batched_free_meshes_recycles_within_caps_and_skips_overflow() {
    let pool = Mutex::new(MeshPool::default());
    // Empty batch is a no-op.
    free_meshes(&pool, Vec::new());
    assert!(pool.lock().unwrap().meshes.is_empty());

    // An empty mesh and an oversized mesh in the same batch must not block
    // later valid meshes from being recycled.
    let mut oversized = SectionMesh::default();
    oversized
        .solid
        .reserve_exact(MeshPool::BYTES / std::mem::size_of::<crate::mesher::TerrainVertex>() + 1);
    let mut valid_a = SectionMesh::default();
    valid_a.solid.reserve_exact(32);
    let mut valid_b = SectionMesh::default();
    valid_b.solid.reserve_exact(64);
    let expected_bytes = valid_a.capacity_bytes() + valid_b.capacity_bytes();
    free_meshes(
        &pool,
        vec![
            ((0, 0, 0), SectionMesh::default()),
            ((1, 0, 0), oversized),
            ((2, 0, 0), valid_a),
            ((3, 0, 0), valid_b),
        ],
    );
    {
        let guard = pool.lock().unwrap();
        assert_eq!(guard.meshes.len(), 2);
        assert_eq!(guard.bytes, expected_bytes);
    }

    // Batch exceeding MeshPool::COUNT fills exactly to COUNT and drops the rest.
    let overflow: Vec<_> = (0..MeshPool::COUNT + 20)
        .map(|i| {
            let mut mesh = SectionMesh::default();
            mesh.solid.reserve_exact(4);
            ((i as i32, 0, 0), mesh)
        })
        .collect();
    free_meshes(&pool, overflow);
    {
        let guard = pool.lock().unwrap();
        assert_eq!(guard.meshes.len(), MeshPool::COUNT);
        assert!(guard.bytes <= MeshPool::BYTES);
    }

    // Already-full pool rejects an incoming batch without changing caps.
    let bytes_before = pool.lock().unwrap().bytes;
    let mut extra = SectionMesh::default();
    extra.solid.reserve_exact(8);
    free_meshes(&pool, vec![((99, 0, 0), extra)]);
    {
        let guard = pool.lock().unwrap();
        assert_eq!(guard.meshes.len(), MeshPool::COUNT);
        assert_eq!(guard.bytes, bytes_before);
    }
}

fn tagged_mesh(tag: u64) -> SectionMesh {
    SectionMesh {
        visibility: tag,
        ..SectionMesh::default()
    }
}

#[test]
fn pending_uploads_matches_reference_distance_order_and_extreme_coords() {
    let mut pending = PendingUploads::new();
    let origin = ((3, -2), 5);
    let mut uploads = Vec::new();
    for x in -2..=8 {
        for sy in 2..=8 {
            for z in -6..=3 {
                let key = (x, sy, z);
                let tag = ((x + 100) as u64) << 16 | ((sy + 100) as u64) << 8 | (z + 100) as u64;
                uploads.push((key, tagged_mesh(tag)));
            }
        }
    }
    // Extreme coordinates must saturate distance without panicking or wrapping.
    uploads.push(((i32::MAX, i32::MIN, i32::MAX), tagged_mesh(u64::MAX)));
    let unloaded_col = (5, 0);
    let mut spent = Vec::new();
    pending.push_batch(
        uploads,
        |k| (k.0, k.2) != unloaded_col,
        origin,
        false,
        &mut spent,
    );
    assert_eq!(spent.len(), 7);
    assert!(!pending.contains(&(5, 4, 0)));
    assert!(pending.contains(&(3, 5, -2)));

    let mut prev_dist = 0u32;
    let mut popped = 0usize;
    while let Some((peek_key, peek_mesh)) = pending.peek_nearest() {
        let peek_vis = peek_mesh.visibility;
        let (pop_key, pop_mesh) = pending.pop_nearest().expect("peeked above");
        assert_eq!(pop_key, peek_key);
        assert_eq!(pop_mesh.visibility, peek_vis);
        let dist = section_distance_sq(origin, pop_key);
        assert!(dist >= prev_dist, "distances must be non-decreasing");
        prev_dist = dist;
        popped += 1;
    }
    assert!(pending.is_empty());
    assert!(pending.heap.is_empty());
    assert_eq!(popped, 11 * 7 * 10 - 7 + 1);
}

#[test]
fn pending_uploads_overwrite_replaces_mesh_without_duplicating_heap_entries() {
    let mut pending = PendingUploads::new();
    let origin = ((0, 0), 4);
    let mut spent = Vec::new();
    pending.push_batch(
        vec![
            ((1, 4, 0), tagged_mesh(10)),
            ((3, 4, 0), tagged_mesh(30)),
            ((2, 4, 0), tagged_mesh(20)),
        ],
        |_| true,
        origin,
        false,
        &mut spent,
    );
    assert!(spent.is_empty());
    assert_eq!(pending.heap.len(), 3);

    // Overwrite (2, 4, 0) twice across stationary frames (including duplicate within batch).
    pending.push_batch(
        vec![((2, 4, 0), tagged_mesh(21)), ((2, 4, 0), tagged_mesh(22))],
        |_| true,
        origin,
        false,
        &mut spent,
    );
    assert_eq!(spent.len(), 2);
    assert_eq!(spent[0].1.visibility, 20);
    assert_eq!(spent[1].1.visibility, 21);
    assert_eq!(pending.len(), 3);
    assert_eq!(pending.heap.len(), 3);

    let order: Vec<_> = std::iter::from_fn(|| pending.pop_nearest())
        .map(|(k, m)| (k, m.visibility))
        .collect();
    assert_eq!(order, [((1, 4, 0), 10), ((2, 4, 0), 22), ((3, 4, 0), 30)]);
}

#[test]
fn pending_uploads_remove_keys_and_columns_bound_tombstones_and_handle_reinsert() {
    let mut pending = PendingUploads::new();
    let origin = ((0, 0), 0);
    let mut spent = Vec::new();
    pending.push_batch(
        (0..200)
            .map(|x| ((x, 0, 0), tagged_mesh(x as u64)))
            .collect(),
        |_| true,
        origin,
        false,
        &mut spent,
    );
    assert_eq!(pending.len(), 200);

    // Remove key 0, then reinsert a newer mesh for key 0 before compaction.
    pending.remove_keys([(0, 0, 0)], &mut spent);
    assert!(!pending.contains(&(0, 0, 0)));
    assert_eq!(spent.len(), 1);
    pending.push_batch(
        vec![((0, 0, 0), tagged_mesh(999))],
        |_| true,
        origin,
        false,
        &mut spent,
    );
    assert!(pending.contains(&(0, 0, 0)));
    assert_eq!(
        pending.peek_nearest().map(|(k, m)| (k, m.visibility)),
        Some(((0, 0, 0), 999))
    );
    let (k, m) = pending.pop_nearest().unwrap();
    assert_eq!((k, m.visibility), ((0, 0, 0), 999));
    // Duplicate tombstone for key 0 must be skipped cleanly, yielding key 1 next.
    assert_eq!(pending.peek_nearest().map(|(k, _)| k), Some((1, 0, 0)));

    // Remove 180 columns to trigger bounded tombstone compaction.
    let gone: FxHashSet<(i32, i32)> = (1..181).map(|x| (x, 0)).collect();
    spent.clear();
    pending.remove_columns(&gone, &mut spent);
    assert_eq!(spent.len(), 180);
    assert_eq!(pending.len(), 19);
    assert!(pending.heap.len() <= pending.len() * 2 + 64);
    assert_eq!(pending.heap.len(), 19);
    assert_eq!(pending.peek_nearest().map(|(k, _)| k), Some((181, 0, 0)));
}

#[test]
fn pending_uploads_rebuilds_priority_when_camera_origin_moves() {
    let mut pending = PendingUploads::new();
    let mut spent = Vec::new();
    pending.push_batch(
        vec![
            ((0, 0, 0), tagged_mesh(1)),
            ((10, 0, 0), tagged_mesh(2)),
            ((10, 8, 0), tagged_mesh(3)),
        ],
        |_| true,
        ((0, 0), 0),
        false,
        &mut spent,
    );
    assert_eq!(pending.peek_nearest().map(|(k, _)| k), Some((0, 0, 0)));

    // Move centre horizontally toward (10, 0): (10, 0, 0) becomes nearest.
    pending.push_batch(Vec::new(), |_| true, ((10, 0), 0), false, &mut spent);
    assert_eq!(pending.peek_nearest().map(|(k, _)| k), Some((10, 0, 0)));

    // Move cam_y vertically toward 8: (10, 8, 0) becomes nearest.
    pending.push_batch(Vec::new(), |_| true, ((10, 0), 8), false, &mut spent);
    assert_eq!(pending.peek_nearest().map(|(k, _)| k), Some((10, 8, 0)));
}

#[test]
fn pending_uploads_push_batch_for_chunks_tracks_chunk_map_removals_and_resets() {
    let mut chunks = crate::chunk_map::ChunkMap::default();
    let c0 = Arc::new(Chunk::with_layout(
        0,
        0,
        crate::chunk::ColumnLayout::VANILLA,
    ));
    let c1 = Arc::new(Chunk::with_layout(
        1,
        0,
        crate::chunk::ColumnLayout::VANILLA,
    ));
    chunks.insert((0, 0), c0);
    chunks.insert((1, 0), c1);

    let mut pending = PendingUploads::new();
    let origin = ((0, 0), 4);
    let mut spent = Vec::new();
    pending.push_batch_for_chunks(
        vec![
            ((0, 4, 0), tagged_mesh(1)),
            ((1, 4, 0), tagged_mesh(2)),
            ((2, 4, 0), tagged_mesh(3)),
        ],
        &chunks,
        origin,
        &mut spent,
    );
    // Column (2, 0) was never loaded -> sent directly to spent.
    assert_eq!(spent.len(), 1);
    assert_eq!(spent[0].0, (2, 4, 0));
    assert_eq!(pending.len(), 2);

    // Adding another chunk (Added-only delta) preserves existing entries.
    let c2 = Arc::new(Chunk::with_layout(
        2,
        0,
        crate::chunk::ColumnLayout::VANILLA,
    ));
    chunks.insert((2, 0), c2);
    spent.clear();
    pending.push_batch_for_chunks(Vec::new(), &chunks, origin, &mut spent);
    assert!(spent.is_empty());
    assert_eq!(pending.len(), 2);

    // Removing column (1, 0) triggers pruning on the next stationary frame.
    chunks.remove(&(1, 0));
    pending.push_batch_for_chunks(Vec::new(), &chunks, origin, &mut spent);
    assert_eq!(spent.len(), 1);
    assert_eq!(spent[0].0, (1, 4, 0));
    assert!(!pending.contains(&(1, 4, 0)));
    assert!(pending.contains(&(0, 4, 0)));

    // Clearing the ChunkMap (Reset delta) prunes remaining queued sections.
    chunks.clear();
    spent.clear();
    pending.push_batch_for_chunks(Vec::new(), &chunks, origin, &mut spent);
    assert_eq!(spent.len(), 1);
    assert_eq!(spent[0].0, (0, 4, 0));
    assert!(pending.is_empty());

    // take_all drains live entries and resets cached origin/revision.
    let c3 = Arc::new(Chunk::with_layout(
        3,
        0,
        crate::chunk::ColumnLayout::VANILLA,
    ));
    chunks.insert((3, 0), c3);
    pending.push_batch_for_chunks(
        vec![((3, 4, 0), tagged_mesh(9))],
        &chunks,
        origin,
        &mut spent,
    );
    let drained = pending.take_all();
    assert_eq!(drained.len(), 1);
    assert_eq!(drained[0].0, (3, 4, 0));
    assert!(pending.is_empty());
    assert!(pending.origin.is_none());
}

#[test]
fn upload_mesh_bytes_accounts_for_packed_solid_and_translucent_budgets() {
    let vertex = crate::mesher::TerrainVertex {
        pos: [0.0; 3],
        uv: [0; 2],
        layer: 0,
        light: 0,
        color: 0,
    };
    assert_eq!(upload_mesh_bytes(&SectionMesh::default()), 0);

    // Unpacked solid + translucent: 24 bytes per vertex.
    let mut unpacked = SectionMesh::default();
    unpacked.solid.resize(16, vertex);
    unpacked.translucent.resize(4, vertex);
    assert_eq!(upload_mesh_bytes(&unpacked), (16 + 4) * 24);

    // Packed solid with solid vertices also present: uses compact packed records (24 B each),
    // matching Renderer::upload_mesh, plus translucent vertices.
    let mut packed_with_solid = SectionMesh::default();
    packed_with_solid.solid.resize(400, vertex);
    packed_with_solid.packed.resize(100, [0u32; 6]);
    packed_with_solid.translucent.resize(12, vertex);
    assert_eq!(upload_mesh_bytes(&packed_with_solid), (100 + 12) * 24);

    // Packed-only mesh (empty solid Vec) still accounts for packed.len() * 24 bytes.
    let mut packed_only = SectionMesh::default();
    packed_only.packed.resize(50, [0u32; 6]);
    assert_eq!(upload_mesh_bytes(&packed_only), 50 * 24);

    // Verify byte budget enforcement stops before exceeding budget once bytes > 0,
    // while still allowing the first section and zero-byte empty sections.
    let mut pending = PendingUploads::new();
    let mut m1 = SectionMesh::default();
    m1.packed.resize(40, [0u32; 6]); // 960 B
    let mut m2 = SectionMesh::default();
    m2.packed.resize(40, [0u32; 6]); // 960 B
    let mut spent = Vec::new();
    pending.push_batch(
        vec![
            ((0, 0, 0), m1),
            ((1, 0, 0), SectionMesh::default()), // 0 B
            ((2, 0, 0), m2),
        ],
        |_| true,
        ((0, 0), 0),
        false,
        &mut spent,
    );
    let budget = 1024u64;
    let mut bytes = 0u64;
    let mut uploaded = Vec::new();
    while let Some((_, mesh)) = pending.peek_nearest() {
        let size = upload_mesh_bytes(mesh);
        if bytes > 0 && bytes + size > budget {
            break;
        }
        let (key, _mesh) = pending.pop_nearest().expect("peeked above");
        uploaded.push(key);
        bytes += size;
    }
    assert_eq!(uploaded, [(0, 0, 0), (1, 0, 0)]);
    assert_eq!(bytes, 960);
    assert_eq!(pending.len(), 1);
    assert!(pending.contains(&(2, 0, 0)));
}

#[test]
fn pending_uploads_shrink_to_fit_compacts_non_empty_and_empty_slabs() {
    let mut pending = PendingUploads::new();
    let origin = ((0, 0), 0);
    let mut spent = Vec::new();
    // Push 600 sections across 3 slab chunks (256 slots/chunk).
    pending.push_batch(
        (0..600)
            .map(|x| ((x, 0, 0), tagged_mesh(x as u64 + 1)))
            .collect(),
        |_| true,
        origin,
        false,
        &mut spent,
    );
    assert_eq!(pending.slots.chunks.len(), 3);

    // Remove the first 597 entries so only 3 entries in chunk 2 survive.
    pending.remove_keys((0..597).map(|x| (x, 0, 0)), &mut spent);
    assert_eq!(pending.len(), 3);
    assert_eq!(pending.slots.chunks.len(), 3);
    assert_eq!(pending.slots.free.len(), 597);

    // Non-empty shrink_to_fit must compact live meshes into a single right-sized chunk.
    pending.shrink_to_fit();
    assert_eq!(pending.len(), 3);
    assert_eq!(pending.slots.chunks.len(), 1);
    assert_eq!(pending.slots.chunks[0].len(), 3);
    assert!(pending.slots.free.is_empty());

    let popped: Vec<_> = std::iter::from_fn(|| pending.pop_nearest())
        .map(|(k, m)| (k, m.visibility))
        .collect();
    assert_eq!(
        popped,
        [((597, 0, 0), 598), ((598, 0, 0), 599), ((599, 0, 0), 600)]
    );
    assert!(pending.is_empty());

    // Empty shrink_to_fit must release all chunk and free-list storage.
    pending.shrink_to_fit();
    assert!(pending.slots.chunks.is_empty());
    assert_eq!(pending.slots.chunks.capacity(), 0);
    assert!(pending.slots.free.is_empty());
    assert_eq!(pending.slots.free.capacity(), 0);
}

#[test]
fn pending_uploads_clear_and_multi_chunk_slot_reuse() {
    let mut pending = PendingUploads::new();
    let origin = ((0, 0), 0);
    let mut spent = Vec::new();
    pending.push_batch(
        (0..600)
            .map(|x| ((x, 0, 0), tagged_mesh(x as u64)))
            .collect(),
        |_| true,
        origin,
        false,
        &mut spent,
    );
    assert_eq!(pending.slots.chunks.len(), 3);

    // Remove 300 entries spanning multiple chunks, then insert 300 new entries:
    // freed slots must be reused without allocating additional chunks.
    pending.remove_keys((0..300).map(|x| (x * 2, 0, 0)), &mut spent);
    assert_eq!(pending.len(), 300);
    assert_eq!(pending.slots.free.len(), 300);

    pending.push_batch(
        (1000..1300)
            .map(|x| ((x, 0, 0), tagged_mesh(x as u64)))
            .collect(),
        |_| true,
        origin,
        false,
        &mut spent,
    );
    assert_eq!(pending.len(), 600);
    assert_eq!(pending.slots.chunks.len(), 3);
    assert!(pending.slots.free.is_empty());

    // Clearing resets the slab cleanly and allows fresh inserts afterwards.
    pending.clear();
    assert!(pending.is_empty());
    assert!(pending.slots.chunks.is_empty());
    assert!(pending.slots.free.is_empty());

    pending.push_batch(
        vec![((4, 0, 0), tagged_mesh(44)), ((1, 0, 0), tagged_mesh(11))],
        |_| true,
        origin,
        false,
        &mut spent,
    );
    assert_eq!(
        pending.peek_nearest().map(|(k, m)| (k, m.visibility)),
        Some(((1, 0, 0), 11))
    );
    assert_eq!(
        pending.pop_nearest().map(|(k, m)| (k, m.visibility)),
        Some(((1, 0, 0), 11))
    );
    assert_eq!(
        pending.pop_nearest().map(|(k, m)| (k, m.visibility)),
        Some(((4, 0, 0), 44))
    );
    assert!(pending.pop_nearest().is_none());
}

/// The frame never waits for a worker: while one holds the mailbox, the
/// frame takes nothing and finds the results, in order, the next time.
#[test]
fn the_frame_takes_finished_jobs_without_waiting() {
    let mailbox = Mailbox::default();
    let lit = |seq| Done::Lit(0, 0, Vec::new(), seq);
    mailbox.send(lit(1));
    mailbox.send(lit(2));
    let mut finished = VecDeque::new();
    let sending = mailbox.done.lock().unwrap();
    mailbox.take_into(&mut finished);
    assert!(finished.is_empty());
    assert!(mailbox.try_recv().is_none());
    drop(sending);
    mailbox.take_into(&mut finished);
    assert!(matches!(
        finished.make_contiguous(),
        [Done::Lit(_, _, _, 1), Done::Lit(_, _, _, 2)]
    ));
    mailbox.take_into(&mut finished);
    assert!(finished.is_empty());
    let waiting = std::time::Instant::now();
    assert!(
        mailbox
            .recv_timeout(std::time::Duration::from_millis(10))
            .is_none()
    );
    assert!(waiting.elapsed() >= std::time::Duration::from_millis(10));
}

#[test]
fn mailbox_take_into_reuses_buffer_and_preserves_order() {
    let mailbox = Mailbox::default();
    let lit = |seq| Done::Lit(0, 0, Vec::new(), seq);
    mailbox.send(lit(10));
    mailbox.send(lit(20));
    let mut scratch = VecDeque::with_capacity(8);
    let sending = mailbox.done.lock().unwrap();
    mailbox.take_into(&mut scratch);
    assert!(scratch.is_empty());
    drop(sending);
    mailbox.take_into(&mut scratch);
    let seqs: Vec<u64> = scratch
        .drain(..)
        .map(|done| match done {
            Done::Lit(_, _, _, seq) => seq,
            _ => unreachable!(),
        })
        .collect();
    assert_eq!(seqs, [10, 20]);
    assert!(scratch.capacity() > 0);
    // Taking from an empty mailbox leaves scratch empty without disturbing capacity.
    let cap = scratch.capacity();
    mailbox.take_into(&mut scratch);
    assert!(scratch.is_empty());
    assert_eq!(scratch.capacity(), cap);
}

/// A section of nothing but the server's air that a mod draws a ghost block in goes to a
/// worker; only the others are resolved as empty.
#[test]
fn an_all_air_section_with_a_ghost_block_is_meshed() {
    let mut world = World::new(BlockStateId(0), 0);
    for z in -1..=1 {
        for x in -1..=1 {
            world.chunks.insert((x, z), Arc::new(Chunk::empty(x, z)));
        }
    }
    assert!(world.set_ghost([8, 72, 8], horizon_world::registry::BlockStateId(1), |_| 0));
    let ghosts = (72 - world.bottom_y()) >> 4;
    let mask = SectionMask::below(24);
    world.dirty_sections.insert_column_mask((0, 0), mask);
    let (mut jobs, mut uploads) = (Vec::new(), Vec::new());
    submit_mesh_candidates(
        &mut world,
        &mut vec![(0, 0, 0, mask)],
        64,
        7,
        0,
        &air_mesh_settings(),
        &mut Default::default(),
        &mut Default::default(),
        &mut Default::default(),
        |_| {},
        true,
        &mut Default::default(),
        &mut uploads,
        &mut 0,
        &mut 0,
        &mut None,
        &mut jobs,
    );
    let meshed: Vec<_> = jobs
        .iter()
        .map(|job| match job.job {
            Job::Mesh(x, sy, z, ..) => (x, sy, z),
            _ => unreachable!(),
        })
        .collect();
    assert_eq!(meshed, [(0, ghosts, 0)]);
    assert_eq!(uploads.len(), 23);
}

#[test]
fn split_mesh_batches_reuse_a_drawn_region_until_its_inputs_change() {
    let mut world = World::new(BlockStateId(0), 0);
    for z in -1..=1 {
        for x in -1..=1 {
            world.chunks.insert((x, z), Arc::new(Chunk::empty(x, z)));
        }
    }
    assert!(world.set_ghost([8, 72, 8], BlockStateId(1), |_| 0));
    world
        .dirty_sections
        .insert_column_mask((0, 0), SectionMask::below(24));
    let mut split_region = None;
    let mut submit = |world: &mut World| {
        let sections = world.dirty_sections.column(0, 0);
        let mut jobs = Vec::new();
        let (submitted, _) = submit_mesh_candidates(
            world,
            &mut vec![(0, 0, 0, sections)],
            1,
            7,
            0,
            &air_mesh_settings(),
            &mut Default::default(),
            &mut Default::default(),
            &mut Default::default(),
            |_| {},
            false,
            &mut Default::default(),
            &mut Vec::new(),
            &mut 0,
            &mut 0,
            &mut split_region,
            &mut jobs,
        );
        assert_eq!(submitted, 1);
        let Job::Mesh(.., region, _, _, _) = jobs.pop().unwrap().job else {
            unreachable!();
        };
        region
    };
    let first = submit(&mut world);
    assert_eq!(first.drawn()[1][1].as_ref().unwrap().block(8, 72, 8).0, 1);
    assert!(std::ptr::eq(first.drawn(), submit(&mut world).drawn()));

    assert!(world.set_ghost([8, 72, 8], BlockStateId(2), |_| 0));
    let ghost_changed = submit(&mut world);
    assert_eq!(
        ghost_changed.drawn()[1][1]
            .as_ref()
            .unwrap()
            .block(8, 72, 8)
            .0,
        2
    );
    assert!(Arc::ptr_eq(&ghost_changed, &submit(&mut world)));

    let neighbour = Arc::make_mut(world.chunks.get_mut(&(-1, 0)).unwrap());
    neighbour.set(8, 72, 8, 3);
    let chunk_changed = submit(&mut world);
    assert_eq!(
        chunk_changed.drawn()[1][0]
            .as_ref()
            .unwrap()
            .block(8, 72, 8)
            .0,
        3
    );
}

#[test]
fn order_column_sections_prioritizes_surface_section_first() {
    let mut chunk = Chunk::empty(0, 0);
    // Place ocean surface block in section 7 (y = 62 -> sy = (62 - (-64)) / 16 = 7).
    chunk.set(0, 62, 0, 1);
    let mut buf = [0i32; SectionMask::CAPACITY];
    let count = order_column_sections(SectionMask::below(24), Some(&chunk), 0, &mut buf);
    assert_eq!(count, 24);
    assert_eq!(buf[0], 7);
    assert_eq!(&buf[1..3], &[6, 8]);
    assert_eq!(&buf[3..5], &[5, 9]);
    // All-air column falls back to ascending section order.
    let empty = Chunk::empty(0, 0);
    let count = order_column_sections(SectionMask::below(4), Some(&empty), 0, &mut buf);
    assert_eq!(&buf[..count], &[0, 1, 2, 3]);
}

#[test]
fn dropping_unsaved_far_protos_clears_decorated_markers() {
    let world = World::new(BlockStateId(0), 0);
    let mut written = FxHashSet::from_iter([(11, 0)]);
    let mut protos: FxHashMap<(i32, i32), Option<Proto>> = FxHashMap::from_iter([
        ((10, 0), Some(Box::new(()) as Proto)),
        ((11, 0), Some(Box::new(()) as Proto)),
        ((12, 0), Some(Box::new(()) as Proto)),
    ]);
    let mut light_views = FxHashMap::from_iter([((10, 0), Arc::new(Chunk::empty(10, 0)))]);
    let mut decorated = FxHashSet::from_iter([(10, 0), (11, 0), (12, 0)]);
    let finishing = FxHashSet::from_iter([(12, 0)]);

    let to_save = drop_unsaved_protos(
        vec![(10, 0), (11, 0), (12, 0)],
        &mut written,
        &mut protos,
        &mut light_views,
        &mut decorated,
        &finishing,
        &world,
    );

    assert_eq!(to_save, vec![(11, 0)]);
    assert!(!protos.contains_key(&(10, 0)));
    assert!(!light_views.contains_key(&(10, 0)));
    assert!(!decorated.contains(&(10, 0)));
    assert!(protos.contains_key(&(11, 0)));
    assert!(decorated.contains(&(11, 0)));
    assert!(!protos.contains_key(&(12, 0)));
    assert!(decorated.contains(&(12, 0)));
}

#[derive(Default)]
struct MeshPass {
    meshed: FxHashSet<(i32, i32)>,
    meshing: FxHashMap<(i32, i32, i32), u64>,
    compile_started: SectionMap<u64>,
    uploads: Vec<((i32, i32, i32), SectionMesh)>,
    sequence: u64,
    order: u64,
    jobs: Vec<Queued>,
    cancelled: Vec<u64>,
}

impl MeshPass {
    fn submit(&mut self, world: &mut World, room: usize, skip_all_air: bool) -> (usize, usize) {
        let mut candidates: Vec<_> = world
            .dirty_sections
            .columns()
            .map(|((x, z), mask)| (i64::from(x * x + z * z), x, z, mask))
            .collect();
        submit_mesh_candidates(
            world,
            &mut candidates,
            room,
            usize::MAX, // Isolate the section budget from shared mesh timings.
            0,
            &air_mesh_settings(),
            &mut self.meshed,
            &mut Default::default(),
            &mut self.meshing,
            |seq| self.cancelled.push(seq),
            skip_all_air,
            &mut self.compile_started,
            &mut self.uploads,
            &mut self.sequence,
            &mut self.order,
            &mut None,
            &mut self.jobs,
        )
    }
}

#[test]
fn submit_mesh_candidates_respects_section_budget_and_keeps_unsubmitted_dirty() {
    let mut world = World::new(BlockStateId(0), 0);
    for z in -1..=1 {
        for x in -1..=2 {
            let mut chunk = Chunk::empty(x, z);
            if (x, z) == (0, 0) {
                // Surface block in section 7 (y = 62 -> sy = 7).
                chunk.set(0, 62, 0, 1);
            }
            world.chunks.insert((x, z), Arc::new(chunk));
        }
    }
    world
        .dirty_sections
        .insert_column_mask((0, 0), SectionMask::below(24));
    world
        .dirty_sections
        .insert_column_mask((1, 0), SectionMask::below(4));

    let mut pass = MeshPass::default();

    // A pass's jobs in the order the queue runs them once they are in it.
    let drain_sections = |jobs: &mut Vec<Queued>| -> Vec<(i32, i32, i32)> {
        let mut queue = BinaryHeap::from(std::mem::take(jobs));
        let mut out = Vec::new();
        while let Some(item) = queue.pop() {
            if let Job::Mesh(x, sy, z, ..) = item.job {
                out.push((x, sy, z));
            }
        }
        out
    };

    // Pass 1: room (3) < column (0, 0)'s 24 dirty sections.
    let (submitted, resolved) = pass.submit(&mut world, 3, false);
    assert_eq!(submitted, 3);
    assert_eq!(
        resolved, 0,
        "skipping off: even all-air sections queue jobs"
    );
    let first_batch = drain_sections(&mut pass.jobs);
    assert_eq!(first_batch, vec![(0, 7, 0), (0, 6, 0), (0, 8, 0)]);
    assert!(!pass.meshed.contains(&(0, 0)));
    assert_eq!(world.dirty_sections.len(), 21 + 4);
    for sy in [6, 7, 8] {
        assert!(!world.dirty_sections.contains(&(0, sy, 0)));
    }
    for sy in (0..24).filter(|sy| ![6, 7, 8].contains(sy)) {
        assert!(world.dirty_sections.contains(&(0, sy, 0)));
    }
    for sy in 0..4 {
        assert!(world.dirty_sections.contains(&(1, sy, 0)));
    }

    // Pass 2: room (22) finishes column (0, 0)'s remaining 21 sections plus 1 from (1, 0).
    let (submitted, resolved) = pass.submit(&mut world, 22, false);
    assert_eq!(submitted, 22);
    assert_eq!(resolved, 0);
    let second_batch = drain_sections(&mut pass.jobs);
    assert!(pass.meshed.contains(&(0, 0)));
    assert!(!pass.meshed.contains(&(1, 0)));
    assert_eq!(world.dirty_sections.len(), 3);
    assert!(!world.dirty_sections.contains(&(1, 0, 0)));
    for sy in 1..4 {
        assert!(world.dirty_sections.contains(&(1, sy, 0)));
    }

    // Pass 3: room (10) drains the remaining 3 sections of (1, 0).
    let (submitted, resolved) = pass.submit(&mut world, 10, false);
    assert_eq!(submitted, 3);
    assert_eq!(resolved, 0);
    assert!(pass.uploads.is_empty());
    assert!(pass.compile_started.is_empty());
    let third_batch = drain_sections(&mut pass.jobs);
    assert!(pass.meshed.contains(&(1, 0)));
    assert!(world.dirty_sections.is_empty());

    let all: FxHashSet<_> = first_batch
        .into_iter()
        .chain(second_batch)
        .chain(third_batch)
        .collect();
    assert_eq!(all.len(), 28);
    assert_eq!(pass.meshing.len(), 28);
}

/// A world whose centre column `(0, 0)` and eight neighbours are empty,
/// for `submit_mesh_candidates` tests: the centre chunk is replaced by
/// the test when it needs blocks.
fn air_mesh_world() -> World {
    let mut world = World::new(BlockStateId(0), 0);
    for z in -1..=1 {
        for x in -1..=1 {
            world.chunks.insert((x, z), Arc::new(Chunk::empty(x, z)));
        }
    }
    world
}

fn air_mesh_settings() -> MeshSettings {
    MeshSettings {
        nether: false,
        shader_pack_lighting: false,
        separate_ao: false,
        shader_pack: false,
        looks: false,
        ray_looks: false,
        zoom: BiomeZoom::new(0),
        blend_radius: 0,
        smooth_lighting: true,
        cutout_leaves: true,
        better_grass_mode: Default::default(),
        opaque_ice: false,
        translucent_layers: Arc::from([]),
        block_layers: Arc::default(),
        leaf_culling: LeafCullingMode::Off,
        defer: false,
        distant: false,
        merge_distant: false,
        flat_light: false,
    }
}

#[test]
fn superseded_queued_meshes_are_skipped_before_compilation() {
    struct MeshOnly;
    impl ChunkGenerator for MeshOnly {
        type Worker = ();
        fn worker(&self) {}
        fn proto(&self, _: &mut (), _: i32, _: i32) -> Proto {
            unreachable!()
        }
        fn finish(&self, _: Proto) -> Chunk {
            unreachable!()
        }
    }
    let (_scratch, context) = worker_fixture();
    let generator = Arc::new(MeshOnly);
    let mut streaming = Streaming::new(generator.clone(), context.clone(), 1);
    // Drive this source by hand. The registered workers have a separate, empty queue.
    streaming.shared = Arc::new(Shared::new(context.clone()));
    let source = Jobs {
        shared: streaming.shared.clone(),
        generator,
        light: context.light.clone(),
        locals: PerWorker::new(1),
        workers: Arc::new(GeneratorWorkers::new(1)),
    };
    let mut world = air_mesh_world();
    Arc::make_mut(world.chunks.get_mut(&(0, 0)).unwrap()).set(8, 62, 8, 1);
    let mut pass = MeshPass::default();
    let submit = |pass: &mut MeshPass, world: &mut World, sections: &[i32]| {
        for &sy in sections {
            world.dirty_sections.insert((0, sy, 0));
        }
        assert_eq!(pass.submit(world, 4, false), (sections.len(), 0));
        let mut queue = source.shared.queue.lock().unwrap();
        queue.cancelled_meshes.extend(pass.cancelled.drain(..));
        queue.pending.extend(pass.jobs.drain(..));
    };

    submit(&mut pass, &mut world, &[7]);
    assert!(source.run(0)); // The first result is still in the mailbox.
    submit(&mut pass, &mut world, &[7]);
    submit(&mut pass, &mut world, &[7, 8]); // Supersede the queued job for section 7.
    while source.run(0) {}
    let mut finished = VecDeque::new();
    source.shared.done.take_into(&mut finished);
    assert!(matches!(
        finished.make_contiguous(),
        [
            Done::Meshed(0, 7, 0, _, 1),
            Done::Meshed(0, 7, 0, _, 3),
            Done::Meshed(0, 8, 0, _, 4)
        ]
    ));

    streaming.meshing = pass.meshing;
    let plan = streaming.resume_plan_update(
        &mut world,
        PlanResume {
            sweep: false,
            uploads: Vec::new(),
            stale: Vec::new(),
            stale_sequences: SmallVec::new(),
            deferred: Vec::new().into_iter(),
            received: finished,
        },
    );
    let PlanStep::Ready(update) = plan else {
        panic!("meshes do not ask for a save");
    };
    assert_eq!(
        update
            .uploads
            .iter()
            .map(|(key, _)| *key)
            .collect::<Vec<_>>(),
        [(0, 7, 0), (0, 8, 0)]
    );
    assert_eq!(streaming.compile_started.get(&(0, 7, 0)), Some(&3));
    assert_eq!(streaming.compile_started.get(&(0, 8, 0)), Some(&4));
    assert!(streaming.meshing.is_empty());
    assert!(
        source
            .shared
            .queue
            .lock()
            .unwrap()
            .cancelled_meshes
            .is_empty()
    );
}

/// The mesh a worker sends for uniform air when no mod section geometry
/// draws into it: nothing drawn, every face visible.
fn assert_empty_section_mesh(mesh: &SectionMesh) {
    assert!(mesh.solid.is_empty(), "solid");
    assert!(mesh.translucent.is_empty(), "translucent");
    assert!(mesh.packed.is_empty(), "packed");
    assert!(mesh.block_entities.is_empty(), "block entities");
    assert!(mesh.lights.is_empty(), "lights");
    assert_eq!(mesh.visibility, crate::mesher::ALL_VISIBLE);
}

/// A fresh all-air section queues no job (#17408): it is resolved with
/// the empty mesh a worker would have sent, so the column still counts
/// as meshed and its compile start is recorded.
#[test]
fn submit_mesh_candidates_resolves_fresh_all_air_sections_without_jobs() {
    let mut world = air_mesh_world();
    world
        .dirty_sections
        .insert_column_mask((0, 0), SectionMask::below(4));
    let mut pass = MeshPass::default();
    let (submitted, resolved) = pass.submit(&mut world, 10, true);

    assert_eq!((submitted, resolved), (0, 4));
    assert!(pass.jobs.is_empty(), "no mesh job for an all-air section");
    let keys: Vec<_> = pass.uploads.iter().map(|(key, _)| *key).collect();
    assert_eq!(keys, vec![(0, 0, 0), (0, 1, 0), (0, 2, 0), (0, 3, 0)]);
    for (_, mesh) in &pass.uploads {
        assert_empty_section_mesh(mesh);
    }
    assert!(
        pass.meshing.is_empty(),
        "resolved sections are not in flight"
    );
    for sy in 0..4i32 {
        assert_eq!(
            pass.compile_started.get(&(0, sy, 0)),
            Some(&(sy as u64 + 1))
        );
    }
    assert!(pass.meshed.contains(&(0, 0)), "the column counts as meshed");
    assert!(world.dirty_sections.is_empty());
}

/// With mod section geometry in play (`skip_all_air` off) an all-air
/// section still queues its job, because a worker's mesh for it may
/// carry quads the renderer that registered the geometry drew.
#[test]
fn submit_mesh_candidates_queues_all_air_sections_when_skipping_is_off() {
    let mut world = air_mesh_world();
    world
        .dirty_sections
        .insert_column_mask((0, 0), SectionMask::below(2));
    let mut pass = MeshPass::default();
    let (submitted, resolved) = pass.submit(&mut world, 10, false);

    assert_eq!((submitted, resolved), (2, 0));
    assert_eq!(pass.jobs.len(), 2);
    assert!(pass.uploads.is_empty());
    assert_eq!(pass.meshing.len(), 2);
    assert!(pass.compile_started.is_empty());
    assert!(pass.meshed.contains(&(0, 0)));
    assert!(world.dirty_sections.is_empty());
}

/// A section that had a block, was broken down to all-air, and has a
/// mesh in flight from before the break: resolving it emits the empty
/// mesh whose upload releases the section's old GPU mesh (no ghost
/// geometry) and drops the in-flight entry, so that job's stale result
/// is discarded on arrival instead of resurrecting the old mesh.
#[test]
fn submit_mesh_candidates_clears_stale_mesh_when_section_becomes_all_air() {
    let mut world = air_mesh_world();
    // The section's only block (section 7, y = 62) was broken.
    let mut center = Chunk::empty(0, 0);
    center.set(0, 62, 0, 1);
    center.set(0, 62, 0, 0);
    world.chunks.insert((0, 0), Arc::new(center));
    world.dirty_sections.insert((0, 7, 0));
    // A mesh of the section was accepted earlier (compile start 40) and
    // a remesh dispatched at 41 is still in flight.
    let mut pass = MeshPass {
        meshing: FxHashMap::from_iter([((0, 7, 0), 41)]),
        compile_started: SectionMap::from_iter([((0, 7, 0), 40)]),
        sequence: 41,
        ..Default::default()
    };
    let (submitted, resolved) = pass.submit(&mut world, 10, true);

    assert_eq!((submitted, resolved), (0, 1));
    assert!(pass.jobs.is_empty());
    assert_eq!(pass.uploads.len(), 1);
    let (key, mesh) = &pass.uploads[0];
    assert_eq!(*key, (0, 7, 0));
    assert_empty_section_mesh(mesh);
    assert!(
        !pass.meshing.contains_key(&(0, 7, 0)),
        "the pre-break job's result must be stale on arrival"
    );
    assert_eq!(pass.compile_started.get(&(0, 7, 0)), Some(&42));
    assert_eq!(pass.cancelled, [41]);
    assert!(pass.meshed.contains(&(0, 0)));
    assert!(world.dirty_sections.is_empty());
}

/// A section holding a single block, and one holding a single fluid
/// block, queue normally; only the uniform-air section beside them in
/// the same column is resolved.
#[test]
fn submit_mesh_candidates_queues_single_block_and_fluid_sections() {
    let mut world = air_mesh_world();
    let mut center = Chunk::empty(0, 0);
    center.set(0, 62, 0, 1);
    center.set(0, 78, 0, 2);
    world.chunks.insert((0, 0), Arc::new(center));
    let mut mask = SectionMask::EMPTY;
    for sy in [7usize, 8, 9] {
        mask.insert(sy);
    }
    world.dirty_sections.insert_column_mask((0, 0), mask);
    let mut pass = MeshPass::default();
    let (submitted, resolved) = pass.submit(&mut world, 10, true);

    assert_eq!((submitted, resolved), (2, 1));
    let mut job_sections = Vec::new();
    for job in &pass.jobs {
        if let Job::Mesh(x, sy, z, ..) = &job.job {
            job_sections.push((*x, *sy, *z));
        }
    }
    job_sections.sort();
    assert_eq!(job_sections, vec![(0, 7, 0), (0, 8, 0)]);
    let mut meshing_keys: Vec<_> = pass.meshing.keys().copied().collect();
    meshing_keys.sort();
    assert_eq!(meshing_keys, vec![(0, 7, 0), (0, 8, 0)]);
    assert_eq!(pass.uploads.len(), 1);
    let (key, mesh) = &pass.uploads[0];
    assert_eq!(*key, (0, 9, 0));
    assert_empty_section_mesh(mesh);
    assert!(pass.compile_started.contains_key(&(0, 9, 0)));
    assert!(!pass.compile_started.contains_key(&(0, 7, 0)));
    assert!(pass.meshed.contains(&(0, 0)));
    assert!(world.dirty_sections.is_empty());
}

#[test]
fn edge_waves_preserve_all_work_and_do_not_starve_under_arrivals() {
    use std::time::Duration;
    let frame = Duration::from_micros(500);
    let mut ready = 33;
    let mut sent = 0;
    for i in 0..=12 {
        let take = edge_wave_limit(ready, frame, frame * i);
        if i == 0 {
            assert!(take < ready);
        }
        assert!((1..=ready).contains(&take));
        sent += take;
        ready -= take;
        if i < 12 {
            ready += 1;
        }
    }
    assert_eq!((sent, ready), (45, 0));
    assert_eq!(
        edge_wave_limit(33, Duration::from_millis(16), Duration::ZERO),
        33
    );
    assert_eq!(edge_wave_limit(1, Duration::ZERO, Duration::ZERO), 1);
}

/// Whether the forgotten columns are few (looked up by key) or many
/// (one pass over each store), exactly their pending sections go.
#[test]
fn forgotten_columns_lose_their_pending_sections_either_way() {
    let pending: Vec<(i32, i32, i32)> = (0..4)
        .flat_map(|x| (0..3).map(move |sy| (x, sy, -x)))
        .collect();
    for gone in [
        vec![(1, -1)],
        (0..400)
            .map(|x| (x, -x))
            .filter(|&c| c != (2, -2))
            .collect(),
    ] {
        let gone: FxHashSet<(i32, i32)> = gone.into_iter().collect();
        let mut meshing: FxHashMap<_, u64> = pending.iter().map(|&k| (k, 1)).collect();
        let mut started: SectionMap<u64> = pending.iter().map(|&k| (k, 1)).collect();
        let mut waiting = FxHashMap::<_, SectionMask>::default();
        for &(x, sy, z) in &pending {
            waiting.entry((x, z)).or_default().insert(sy as usize);
        }
        forget_pending_sections(&mut meshing, &mut started, &mut waiting, &gone, 3, |_| {});
        let mut left: Vec<_> = waiting
            .into_iter()
            .flat_map(|((x, z), mask)| mask.iter().map(move |sy| (x, sy as i32, z)))
            .collect();
        left.sort();
        let expected: Vec<_> = pending
            .iter()
            .copied()
            .filter(|&(x, _, z)| !gone.contains(&(x, z)))
            .collect();
        assert_eq!(left, expected, "{} gone", gone.len());
        let mut left: Vec<_> = meshing.into_keys().collect();
        left.sort();
        assert_eq!(left, expected);
        let mut left: Vec<_> = started.keys().collect();
        left.sort();
        assert_eq!(left, expected);
    }
}

/// Edits in two neighbouring columns light those and the ten around
/// them again; a column next to one that can't be lit whole keeps its
/// edits in the frame.
#[test]
fn whole_relights_cover_the_edited_columns_and_their_neighbours() {
    // Blocks in columns (0, 0) and (1, 0).
    let positions = vec![(3, 70, 4), (15, 64, 15), (16, 80, 0), (31, 64, 9)];
    let (columns, inline) = whole_relight_columns(positions.clone(), |_, _| true);
    let mut columns: Vec<_> = columns.into_iter().collect();
    columns.sort();
    let expected: Vec<(i32, i32)> = (-1..=2)
        .flat_map(|x| (-1..=1).map(move |z| (x, z)))
        .collect();
    assert_eq!(columns, expected);
    assert!(inline.is_empty());
    // (2, 1) is next to (1, 0) only: (0, 0) is still lit whole.
    let (columns, inline) = whole_relight_columns(positions, |x, z| (x, z) != (2, 1));
    assert_eq!(inline, vec![(16, 80, 0), (31, 64, 9)]);
    assert_eq!(columns.len(), 9);
    assert!(columns.contains(&(-1, -1)) && columns.contains(&(1, 1)));
    // Negative coordinates floor to their column.
    let (west, _) = whole_relight_columns(vec![(-1, 64, -17)], |_, _| true);
    assert!(west.contains(&(-2, -3)) && west.contains(&(0, -1)) && west.len() == 9);
}

/// Updates at the usual rate keep the usual jobs in flight; a tick that
/// left no slack gets as many periods' worth; a stall no more than the most.
#[test]
fn jobs_in_flight_scale_with_the_gap_since_the_last_update() {
    let ms = std::time::Duration::from_millis;
    // Pumped in a tick's slack, a frame at 60 a second, a tick on time, a
    // frame at 14 a second, a tick 24 ms late.
    for gap in [ms(0), ms(5), ms(16), ms(50), ms(71), ms(74)] {
        assert_eq!(in_flight_scale(gap, UPDATE_PERIOD), 1, "{gap:?}");
    }
    assert_eq!(in_flight_scale(ms(100), UPDATE_PERIOD), 2);
    // The spread bench's warm-up ticks (#11755).
    assert_eq!(in_flight_scale(ms(195), UPDATE_PERIOD), 4);
    assert_eq!(in_flight_scale(ms(400), UPDATE_PERIOD), 8);
    // An autosave, a level not ticked for an hour.
    for gap in [ms(2_000), std::time::Duration::from_secs(3_600)] {
        assert_eq!(in_flight_scale(gap, UPDATE_PERIOD), 8, "{gap:?}");
    }
}

#[test]
fn mesh_admission_gate_cold_empty_heavy_light() {
    let ms = |n: u64| Some(n * 1_000_000);
    assert!(mesh_admission_fits(100, None, 7), "cold admits");
    assert!(mesh_admission_fits(0, ms(500), 7), "empty pool admits");
    assert!(mesh_admission_fits(4, ms(30), 7), "5*30ms fits 7*25ms");
    assert!(!mesh_admission_fits(5, ms(30), 7), "6*30ms exceeds 7*25ms");
    assert!(mesh_admission_fits(100, ms(1), 7), "101*1ms fits 175ms");
    assert!(
        !mesh_admission_fits(1, ms(200), 7),
        "1 in flight plus a heavy candidate exceeds"
    );
    assert!(mesh_admission_fits(0, ms(200), 7), "empty pool admits");
}

#[test]
fn mesh_admission_simulation_keeps_workers_busy_for_fewer_ticks() {
    const WORKERS: usize = 7;
    const JOBS: usize = 28;
    const JOB_MS: u64 = 30;
    let estimate = Some(JOB_MS * 1_000_000);
    let simulate = |gated: bool| -> (usize, u64) {
        let mut remaining = JOBS;
        let mut queued = 0usize;
        let mut slots = [0u64; WORKERS];
        let mut busy_ticks = 0usize;
        let mut first_start = u64::MAX;
        for tick in 0..=JOBS as u64 {
            if gated {
                while remaining > 0
                    && mesh_admission_fits(
                        queued + slots.iter().filter(|&&s| s > 0).count(),
                        estimate,
                        WORKERS,
                    )
                {
                    queued += 1;
                    remaining -= 1;
                }
            } else {
                queued += remaining;
                remaining = 0;
            }
            if queued + slots.iter().filter(|&&s| s > 0).count() > 0 {
                first_start = first_start.min(tick);
            }
            for _ in 0..50 {
                for slot in &mut slots {
                    if *slot > 0 {
                        *slot -= 1;
                        if *slot == 0 && queued > 0 {
                            queued -= 1;
                            *slot = JOB_MS;
                        }
                    } else if queued > 0 {
                        queued -= 1;
                        *slot = JOB_MS;
                    }
                }
            }
            if slots.iter().all(|&s| s > 0) {
                busy_ticks += 1;
            }
            if remaining == 0 && queued == 0 && slots.iter().all(|&s| s == 0) {
                break;
            }
        }
        (busy_ticks, first_start)
    };
    let (gated_busy_ticks, gated_first_start) = simulate(true);
    let (ungated_busy_ticks, ungated_first_start) = simulate(false);
    assert!(
        gated_busy_ticks < ungated_busy_ticks,
        "gated {gated_busy_ticks} ticks vs count-only {ungated_busy_ticks}"
    );
    assert_eq!(gated_first_start, 0);
    assert_eq!(ungated_first_start, 0);
    assert!(gated_first_start <= ungated_first_start);
}

#[test]
fn extra_meshes_yield_to_generation_for_one_update() {
    let mut world = air_mesh_world();
    world
        .dirty_sections
        .insert_column_mask((0, 0), SectionMask::below(2));
    let mut pass = MeshPass::default();
    pass.submit(&mut world, 2, false);
    // One ordinary mesh, one extra, and generation at the edge of the view.
    let restore = lower_extra_mesh_priority(&mut pass.jobs, 1);
    let mut queue = BinaryHeap::from(pass.jobs);
    let edge = Job::Generate(24, 0, None);
    queue.push(Queued {
        priority: queued_priority(24 * 24, 0, &edge),
        at: Some((24, 0)),
        bias: 0,
        order: 3,
        job: edge,
    });
    assert_eq!(queue.pop().and_then(|job| job.at), Some((0, 0)));
    assert_eq!(queue.peek().and_then(|job| job.at), Some((24, 0)));

    // On the next update the camera has not moved and the edge is still busy.
    if restore {
        rank_again(&mut queue, |x, z| i64::from(x * x + z * z));
    }
    assert_eq!(queue.pop().and_then(|job| job.at), Some((0, 0)));
}

#[test]
fn queued_jobs_follow_the_centre() {
    let forced = HashSet::new();
    let ranges = |center| Ranges {
        center,
        radius: 32,
        extra: &[],
        forced: &forced,
        cover: None,
        forced_cover: None,
        band: None,
        alias: &NO_ALIAS,
    };
    let generate = |x, z, priority, order| Queued {
        priority,
        at: Some((x, z)),
        bias: 0,
        order,
        job: Job::Generate(x, z, None),
    };
    // Both queued around an earlier centre, where the farther job came first.
    let earlier = ranges((40, 0));
    let current = ranges((0, 0));
    let queued = || {
        BinaryHeap::from(vec![
            generate(3, 1, earlier.priority(3, 1) * 4, 1),
            generate(20, 0, earlier.priority(20, 0) * 4, 2),
            Queued {
                priority: i64::MIN,
                at: None,
                bias: 0,
                order: 3,
                job: Job::Save(Vec::new()),
            },
        ])
    };
    let pops = |mut queue: BinaryHeap<Queued>| {
        std::iter::from_fn(move || queue.pop())
            .map(|q| q.at)
            .collect::<Vec<_>>()
    };
    assert_eq!(
        pops(queued()),
        [None, Some((20, 0)), Some((3, 1))],
        "the stale order"
    );
    let mut queue = queued();
    rank_again(&mut queue, |x, z| current.priority(x, z));
    assert_eq!(pops(queue), [None, Some((3, 1)), Some((20, 0))]);
    // The player moved: the job near the new centre goes first.
    let mut queue = BinaryHeap::from(vec![generate(3, 1, 0, 1), generate(20, 0, 1, 2)]);
    let moved = ranges((19, 0));
    rank_again(&mut queue, |x, z| moved.priority(x, z));
    assert_eq!(queue.pop().and_then(|q| q.at), Some((20, 0)));
}

/// `ChunkTaskPriorityQueue.release`: a column that unloaded keeps no queued job, so
/// a teleport or a smaller render distance does not spend its workers on the world
/// it left; the other columns' jobs and the jobs without a column (saves, meshes to
/// free) stay, in the same order.
#[test]
fn a_released_column_keeps_no_queued_job() {
    let generate = |x, z, priority, order| Queued {
        priority,
        at: Some((x, z)),
        bias: 0,
        order,
        job: Job::Generate(x, z, None),
    };
    let save = |order| Queued {
        priority: i64::MIN,
        at: None,
        bias: 0,
        order,
        job: Job::Save(Vec::new()),
    };
    let queued = || JobQueue {
        pending: BinaryHeap::from([
            generate(0, 0, 0, 1),
            generate(0, 0, 4, 2),
            generate(1, 0, 8, 3),
            generate(9, 9, 12, 4),
            save(5),
        ]),
        ..Default::default()
    };
    let pops = |mut queue: BinaryHeap<Queued>| {
        std::iter::from_fn(move || queue.pop())
            .map(|q| q.at)
            .collect::<Vec<_>>()
    };
    // Nothing goes for a column that is still loaded, or for nothing at all.
    let mut queue = queued();
    assert_eq!(release_columns(&mut queue, &FxHashSet::default()), 0);
    assert_eq!(
        release_columns(&mut queue, &[(20, 20)].into_iter().collect()),
        0
    );
    assert_eq!(queue.pending.len(), 5);
    // Both of (0, 0)'s jobs go, its neighbour's and the save stay.
    let gone: FxHashSet<(i32, i32)> = [(0, 0)].into_iter().collect();
    assert_eq!(release_columns(&mut queue, &gone), 2);
    assert_eq!(pops(queue.pending), [None, Some((1, 0)), Some((9, 9))]);
    // Every column leaving at once: only the jobs without one are left.
    let mut queue = queued();
    let all: FxHashSet<(i32, i32)> = [(0, 0), (1, 0), (9, 9)].into_iter().collect();
    assert_eq!(release_columns(&mut queue, &all), 4);
    assert_eq!(pops(queue.pending), [None]);
}

/// What the scheduler counts as ready to light: every neighbour a
/// finished column, or a decorated proto chunk past the area — the
/// walk `light_region` makes without its snapshot.
#[test]
fn light_readiness_follows_the_region_a_light_job_reads() {
    let mut world = World::new(BlockStateId(0), 0);
    let chunk = Arc::new(Chunk::empty(0, 0));
    let nine = (-1..=1).flat_map(|dz| (-1..=1).map(move |dx| (dx, dz)));
    for key in nine {
        world.chunks.insert(key, chunk.clone());
    }
    // The kept area is the cross around (0, 0); the corners of the
    // 3x3 light reads lie past it.
    let in_range = |x: i32, z: i32| x.abs() + z.abs() <= 1;
    let none = FxHashSet::<(i32, i32)>::default();
    let empty = FxHashMap::<(i32, i32), Option<Proto>>::default();
    assert!(light_region_ready(
        &world,
        in_range,
        |_, _| false,
        &none,
        &empty,
        0,
        0
    ));
    // A corner is missing, and nothing stands in for it yet.
    world.chunks.remove(&(1, 1));
    assert!(!light_region_ready(
        &world,
        in_range,
        |_, _| false,
        &none,
        &empty,
        0,
        0
    ));
    // A decorated, checked-in proto chunk past the area lights against.
    let decorated: FxHashSet<(i32, i32)> = [(1, 1)].into_iter().collect();
    let mut protos: FxHashMap<(i32, i32), Option<Proto>> = Default::default();
    protos.insert((1, 1), Some(Box::new(()) as Proto));
    assert!(light_region_ready(
        &world,
        in_range,
        |_, _| false,
        &decorated,
        &protos,
        0,
        0
    ));
    // The proto is checked out to a job: it cannot be read.
    protos.insert((1, 1), None);
    assert!(!light_region_ready(
        &world,
        in_range,
        |_, _| false,
        &decorated,
        &protos,
        0,
        0
    ));
    // A neighbour inside the area waits for the chunk itself.
    world.chunks.remove(&(1, 0));
    let mut inside = decorated.clone();
    inside.insert((1, 0));
    protos.insert((1, 0), Some(Box::new(()) as Proto));
    assert!(!light_region_ready(
        &world,
        in_range,
        |_, _| false,
        &inside,
        &protos,
        0,
        0
    ));
}

/// A saved proto neighbour that arrived before its column was decorated
/// (`receive_saved` holds it without a `decorated` mark) still gives its
/// sections to the centre column's light layers, while a missing or
/// checked-out proto counts for nothing.
#[test]
fn an_undecorated_saved_proto_neighbour_gives_its_sections_to_the_centre_light() {
    let sections = |_: &Proto| Some(SectionMask::single(4));
    let mut protos: FxHashMap<(i32, i32), Option<Proto>> = Default::default();
    // Nothing held at the neighbour yet: it counts for nothing.
    assert_eq!(proto_sections(&protos, &sections, 1, 0), None);
    // The saved proto is back (`receive_saved` holds it without a
    // `decorated` mark, and the helper never sees one): its sections
    // are published to the centre's light layers.
    protos.insert((1, 0), Some(Box::new(()) as Proto));
    assert_eq!(
        proto_sections(&protos, &sections, 1, 0),
        Some(SectionMask::single(4))
    );
    // Checked out to a job, it is unavailable again.
    protos.insert((1, 0), None);
    assert_eq!(proto_sections(&protos, &sections, 1, 0), None);
}

#[test]
fn view_distance_is_vanillas_shape() {
    // ChunkTrackingView.isInViewDistance at render distance 12: a column
    // of slack on each axis, so 533 columns rather than the 441 of a
    // circle of radius 12.
    let count = |r: i32| {
        (-40..=40)
            .flat_map(|x| (-40..=40).map(move |z| (x, z)))
            .filter(|&(x, z)| in_view_distance((5, -7), r, x + 5, z - 7))
            .count()
    };
    assert_eq!(count(12), 533);
    assert_eq!(count(2), 25);
    for (x, z, inside) in [(12, 0, true), (13, 0, false), (9, 9, true), (10, 9, false)] {
        assert_eq!(in_view_distance((0, 0), 12, x, z), inside, "({x}, {z})");
        assert_eq!(
            in_view_distance((0, 0), 12, -z, -x),
            inside,
            "({}, {})",
            -z,
            -x
        );
    }
}

/// A view has arrived once the columns at both ends of each of its rows and
/// columns are in: exactly those with a neighbour outside it, at every radius.
/// Then it stays arrived until it changes; a view is `recent`, and waited for,
/// `VIEW_WAIT` at most, and one of no radius not at all.
#[test]
fn a_view_has_arrived_once_its_outermost_columns_are_in() {
    let start = std::time::Instant::now();
    let center = (3, -4);
    for r in 0..=16 {
        let view: FxHashSet<(i32, i32)> = (-r - 1..=r + 1)
            .flat_map(|x| (-r - 1..=r + 1).map(move |z| (center.0 + x, center.1 + z)))
            .filter(|&(x, z)| in_view_distance(center, r, x, z))
            .collect();
        let arriving = |has: &dyn Fn((i32, i32)) -> bool| {
            ViewArrival::default().arriving((center, r), start, has)
        };
        assert!(!arriving(&|c| view.contains(&c)), "radius {r}");
        for &(x, z) in &view {
            let edge = [(x + 1, z), (x - 1, z), (x, z + 1), (x, z - 1)]
                .iter()
                .any(|c| !view.contains(c));
            let missing = arriving(&|c| c != (x, z) && view.contains(&c));
            assert_eq!(missing, edge, "radius {r}, column ({x}, {z})");
        }
    }
    let mut arrival = ViewArrival::default();
    let (none, all) = (|_| false, |_| true);
    assert!(arrival.arriving(((0, 0), 2), start, none));
    assert!(!arrival.arriving(((0, 0), 2), start, all));
    assert!(!arrival.arriving(((0, 0), 2), start, none));
    // Moved: waited for again, until `VIEW_WAIT` after the move.
    let (late, ms) = (start + VIEW_WAIT, std::time::Duration::from_millis(1));
    assert!(arrival.arriving(((1, 0), 2), start, none));
    assert!(arrival.arriving(((1, 0), 2), late - ms, none));
    assert!(arrival.recent(late - ms) && !arrival.recent(late));
    assert!(!arrival.arriving(((1, 0), 2), late, none));
    assert!(!arrival.arriving(((1, 0), -1), start, none));
}

struct GenerationFixture {
    world: World,
    center: (i32, i32),
    radius: i32,
    extra: Vec<((i32, i32), i32)>,
    forced: HashSet<(i32, i32)>,
    generating: FxHashSet<(i32, i32)>,
    failed: FxHashSet<(i32, i32)>,
    protos: FxHashMap<(i32, i32), Option<Proto>>,
    finishing: FxHashSet<(i32, i32)>,
    decorates: bool,
    remote: bool,
}
impl GenerationFixture {
    fn new(radius: i32, decorates: bool) -> Self {
        Self {
            world: World::new(horizon_world::registry::BlockStateId(0), 0),
            center: (0, 0),
            radius,
            extra: Vec::new(),
            forced: HashSet::new(),
            generating: Default::default(),
            failed: Default::default(),
            protos: Default::default(),
            finishing: Default::default(),
            decorates,
            remote: false,
        }
    }
    fn input(&self) -> GenerationInputs<'_> {
        GenerationInputs {
            ranges: Ranges {
                center: self.center,
                radius: self.radius,
                extra: &self.extra,
                forced: &self.forced,
                cover: None,
                forced_cover: None,
                band: None,
                alias: &NO_ALIAS,
            },
            world: &self.world,
            generating: &self.generating,
            failed: &self.failed,
            protos: &self.protos,
            finishing: &self.finishing,
            decorates: self.decorates,
            remote: self.remote,
            lent: None,
            foreign: None,
        }
    }
    fn fill(&mut self) {
        // Scheduler only reads membership. Share one real empty column to
        // keep a radius-32 fixture small; chunk content is never consulted.
        let chunk = Arc::new(Chunk::empty(0, 0));
        for (_, x, z) in baseline_candidates(self.input(), usize::MAX) {
            self.world.chunks.insert((x, z), chunk.clone());
        }
    }
    fn fill_steady(&mut self) {
        let chunk = Arc::new(Chunk::empty(0, 0));
        for (_, x, z) in baseline_candidates(self.input(), usize::MAX) {
            if self.input().ranges.in_range(x, z, 1) {
                self.world.chunks.insert((x, z), chunk.clone());
            } else {
                // Generation's outer neighbour margin remains proto;
                // only columns in the finish range become resident.
                self.protos.insert((x, z), Some(Box::new(())));
            }
        }
    }
    fn assert_same(&self, gate: &mut GenerationScan, capacity: usize) -> bool {
        let expected = baseline_candidates(self.input(), capacity);
        let result = gate.candidates(self.input(), capacity);
        assert_eq!(result.as_deref().unwrap_or(&[]), expected);
        result.is_some()
    }
}

/// A decoration that holds back another must have its whole region
/// scheduled for generation even at the outer corners of the view.
#[test]
fn generation_covers_every_pending_decoration_region() {
    let band = Band {
        x0: -9,
        x1: 9,
        z0: 42,
        z1: 44,
        circle: Some(((0, 40), 6)),
    };
    for radius in [-1, 2, 8, 16, 32] {
        let mut f = GenerationFixture::new(radius, true);
        f.extra.push(((-43, 0), 3));
        f.forced.insert((43, 0));
        let input = || {
            let mut input = f.input();
            input.ranges.band = Some(&band);
            input
        };
        let generated: FxHashSet<_> = GenerationScan::default()
            .candidates(input(), usize::MAX)
            .unwrap()
            .into_iter()
            .map(|(_, x, z)| (x, z))
            .collect();
        let wait = DecorationWait {
            ranges: &input().ranges,
            world: &f.world,
            decorated: &FxHashSet::default(),
            protos: &f.protos,
            generating: &f.generating,
            failed: &f.failed,
            saves_beside_final: true,
        };
        for z in -36..=48 {
            for x in -50..=50 {
                if wait.waits_for(x, z) {
                    for dz in -1..=1 {
                        for dx in -1..=1 {
                            assert!(
                                generated.contains(&(x + dx, z + dz)),
                                "incomplete decoration at ({x}, {z}), radius {radius}"
                            );
                        }
                    }
                }
            }
        }
    }
}

// Original scheduling scan, without snapshot bookkeeping, for differential
// correctness and timing. Keep this independent of the production gate.
fn baseline_candidates(input: GenerationInputs<'_>, capacity: usize) -> Vec<(i64, i32, i32)> {
    if input.remote || input.generating.len() >= capacity {
        return Vec::new();
    }
    let margin: i32 = if input.decorates { 3 } else { 1 };
    let reach = if input.decorates { 2 } else { 1 };
    let mut wanted = Vec::new();
    let areas: Vec<_> = std::iter::once((input.ranges.center, input.ranges.radius))
        .chain(input.ranges.extra.iter().copied())
        .collect();
    let missing = |x, z| {
        !input.world.chunks.contains_key(&(x, z))
            && !input.generating.contains(&(x, z))
            && !input.failed.contains(&(x, z))
            && !input.protos.contains_key(&(x, z))
            && !input.finishing.contains(&(x, z))
    };
    for (center, radius) in areas {
        let r = radius + margin.max(reach + 1);
        for dz in -r..=r {
            for dx in -r..=r {
                let (x, z) = (center.0 + dx, center.1 + dz);
                if (input.ranges.in_range(x, z, margin) || input.ranges.near_finished(x, z, reach))
                    && missing(x, z)
                {
                    wanted.push((input.ranges.distance(x, z), x, z));
                }
            }
        }
    }
    let forced_reach = if input.decorates {
        FORCED_TERRAIN_RING
    } else {
        FORCED_FEATURES_RING
    };
    for &(fx, fz) in input.ranges.forced {
        for dz in -forced_reach..=forced_reach {
            for dx in -forced_reach..=forced_reach {
                let (x, z) = (fx + dx, fz + dz);
                if missing(x, z) {
                    wanted.push((input.ranges.distance(x, z), x, z));
                }
            }
        }
    }
    wanted.sort_unstable();
    wanted.dedup();
    wanted.truncate(capacity - input.generating.len());
    wanted
}

#[test]
fn generation_gate_tracks_public_ranges_and_exact_membership() {
    for decorates in [false, true] {
        let mut f = GenerationFixture::new(2, decorates);
        f.fill();
        let mut gate = GenerationScan::default();
        assert!(f.assert_same(&mut gate, 6));
        assert!(!f.assert_same(&mut gate, 6));
        // Light/mesh state and block content do not affect generation.
        f.world.dirty_light.insert((0, 0));
        f.world.dirty_sections.insert((0, 0, 0));
        Arc::make_mut(f.world.chunks.get_mut(&(0, 0)).unwrap()).lit = true;
        assert!(!f.assert_same(&mut gate, 6));
        // Same-count removal/replacement must not leave a hole unnoticed.
        let chunk = f.world.chunks.remove(&(0, 0)).unwrap();
        f.world.chunks.insert((100, 100), chunk.clone());
        assert!(f.assert_same(&mut gate, 6));
        f.world.chunks.remove(&(100, 100));
        f.world.chunks.insert((0, 0), chunk);
        assert!(f.assert_same(&mut gate, 6));
        assert!(!f.assert_same(&mut gate, 6));
        f.center = (1, -1);
        assert!(f.assert_same(&mut gate, 6));
        f.fill();
        f.assert_same(&mut gate, 6);
        f.radius += 1;
        assert!(f.assert_same(&mut gate, 6));
        f.fill();
        f.assert_same(&mut gate, 6);
        f.extra.push(((20, -20), 2));
        assert!(f.assert_same(&mut gate, 6));
        f.fill();
        f.assert_same(&mut gate, 6);
        f.forced.insert((40, 40));
        assert!(f.assert_same(&mut gate, 6));
        f.fill();
        f.assert_same(&mut gate, 6);
        f.extra.clear();
        f.forced.clear();
        assert!(f.assert_same(&mut gate, 6));
        f.remote = true;
        assert!(!f.assert_same(&mut gate, 6));
        f.world.chunks.clear();
        f.remote = false;
        assert!(f.assert_same(&mut gate, 6));
        f.fill();
        f.assert_same(&mut gate, 6);
        f.world = World::new(BlockStateId(0), 1);
        assert!(f.assert_same(&mut gate, 6));
    }
}

#[test]
fn generation_gate_preserves_batches_stage_transitions_and_retries() {
    for decorates in [false, true] {
        let mut f = GenerationFixture::new(2, decorates);
        let mut gate = GenerationScan::default();
        let mut scheduled = FxHashSet::default();
        loop {
            let expected = baseline_candidates(f.input(), 3);
            let batch = gate.candidates(f.input(), 3).unwrap_or_default();
            assert_eq!(batch, expected);
            if batch.is_empty() {
                break;
            }
            for (_, x, z) in batch {
                assert!(scheduled.insert((x, z)), "duplicate scheduling");
                f.generating.insert((x, z));
            }
            if f.generating.len() == 3 {
                assert!(!f.assert_same(&mut gate, 3)); // capacity pressure
            } else {
                f.assert_same(&mut gate, 3);
            }
            for key in std::mem::take(&mut f.generating) {
                // load miss -> proto -> checked out decoration -> finish.
                f.protos.insert(key, None);
            }
            gate.exhausted = false; // Done::Proto/Decorated invalidation
        }
        assert!(!scheduled.is_empty());
        assert!(!f.assert_same(&mut gate, 3));
        let key = (0, 0);
        f.protos.remove(&key);
        f.finishing.insert(key);
        assert!(!f.assert_same(&mut gate, 3)); // eligibility unchanged
        f.finishing.remove(&key);
        f.world.chunks.insert(key, Arc::new(Chunk::empty(0, 0)));
        gate.exhausted = false; // Done::Generated
        assert!(f.assert_same(&mut gate, 3));
        assert!(!f.assert_same(&mut gate, 3));
        // A discarded/pruned proto must be requested again, even without
        // any range or loaded-membership change.
        let key = scheduled.iter().copied().find(|k| *k != (0, 0)).unwrap();
        f.protos.remove(&key);
        gate.exhausted = false;
        assert!(f.assert_same(&mut gate, 3));
        assert_eq!(baseline_candidates(f.input(), 3).len(), 1);
    }
}

/// A column whose generation failed is not asked for again while the area
/// or a forced chunk's ring asks for it, so a generator that keeps failing
/// costs one attempt and one log line, not one per frame; once the sweep
/// drops the mark the scan asks for the column again, which is how it
/// recovers when the generator does.
#[test]
fn a_failed_column_is_not_asked_for_again_until_its_mark_is_dropped() {
    for decorates in [false, true] {
        let mut f = GenerationFixture::new(2, decorates);
        let mut gate = GenerationScan::default();
        let asked = |gate: &mut GenerationScan, f: &GenerationFixture| {
            let mut keys: Vec<(i32, i32)> = gate
                .candidates(f.input(), 64)
                .unwrap_or_default()
                .into_iter()
                .map(|(_, x, z)| (x, z))
                .collect();
            keys.sort_unstable();
            keys
        };
        // Every column is there but one.
        f.fill();
        f.world.chunks.remove(&(0, 0));
        assert_eq!(asked(&mut gate, &f), [(0, 0)]);
        // The generation of (0, 0) failed: still wanted, still missing,
        // and not asked for again even when the scan runs again (each
        // result arriving invalidates it).
        f.failed.insert((0, 0));
        gate.invalidate();
        assert!(asked(&mut gate, &f).is_empty());
        gate.invalidate();
        assert!(asked(&mut gate, &f).is_empty(), "asked every frame");
        // The sweep drops the mark of a column that left the area; back
        // in range, it is asked for again.
        f.failed.clear();
        gate.invalidate();
        assert_eq!(asked(&mut gate, &f), [(0, 0)]);
        // A forced column follows the same rule: a failed one is not asked
        // for again scan after scan, and is back once its mark is dropped.
        f.forced.insert((40, 40));
        gate.invalidate();
        assert!(asked(&mut gate, &f).contains(&(40, 40)));
        f.failed.insert((40, 40));
        gate.invalidate();
        assert!(
            !asked(&mut gate, &f).contains(&(40, 40)),
            "asked every scan"
        );
        f.failed.clear();
        f.forced.clear();
    }
}

/// A decoration region with a proto chunk of a failed generation keeps the
/// proto chunks that hold columns and hands back the failed key: only
/// generated columns reach `Job::Finish` and the save, and the region's
/// centre is not marked decorated, so it is decorated again later.
#[test]
fn a_failed_generation_is_not_kept_as_a_proto_chunk() {
    #[derive(Debug)]
    enum ProtoKind {
        Column,
        Failed,
    }
    let generated = |proto: &Proto| {
        proto
            .downcast_ref::<ProtoKind>()
            .is_some_and(|p| matches!(p, ProtoKind::Column))
    };
    let region = |failed: Option<usize>| -> [Proto; 9] {
        std::array::from_fn(|i| {
            let kind = if Some(i) == failed {
                ProtoKind::Failed
            } else {
                ProtoKind::Column
            };
            Box::new(kind) as Proto
        })
    };
    // Centre (10, -4), row-major (dz, dx); (10, -4) itself is the final
    // chunk in slot 4, and keeps its own chunk.
    let keys = |kept: &[((i32, i32), Proto)]| -> Vec<(i32, i32)> {
        kept.iter().map(|(key, _)| *key).collect()
    };
    let (kept, failed) = keep_decorated(region(None), (10, -4), &[4], &generated);
    assert!(failed.is_empty());
    assert_eq!(
        keys(&kept),
        [
            (9, -5),
            (10, -5),
            (11, -5),
            (9, -4),
            (11, -4),
            (9, -3),
            (10, -3),
            (11, -3)
        ]
    );
    // The generation at (11, -3) failed: the whole region reports it, so
    // nothing is decorated, and the failed column is not kept.
    let (kept, failed) = keep_decorated(region(Some(8)), (10, -4), &[4], &generated);
    assert_eq!(failed, [(11, -3)]);
    assert_eq!(keys(&kept).len(), 7);
    assert!(!keys(&kept).contains(&(11, -3)));
}

/// A failed generation blocks the forced load of the columns that need it:
/// its own column, or one whose decoration needs it (two chunks out when a
/// generator decorates). Only the sweep clears a mark, and the barrier runs
/// no sweep, so waiting again for the same chunk would never end.
#[test]
fn a_failed_generation_blocks_the_forced_load_of_its_neighbours() {
    let mut world = World::new(BlockStateId(0), 0);
    let blocked = |keys: &[(i32, i32)], world: &World, decorates: bool, x: i32, z: i32| {
        let failed: FxHashSet<(i32, i32)> = keys.iter().copied().collect();
        blocked_by_a_failed_generation(&failed, world, decorates, x, z)
    };
    // Nothing failed: nothing blocks.
    assert!(!blocked(&[], &world, false, 0, 0));
    assert!(!blocked(&[], &world, true, 0, 0));
    for decorates in [false, true] {
        // Its own failure, or a neighbour's: the column cannot come.
        assert!(blocked(&[(0, 0)], &world, decorates, 0, 0), "{decorates}");
        assert!(blocked(&[(1, 0)], &world, decorates, 0, 0), "{decorates}");
        // A failure three chunks out is outside either reach.
        assert!(!blocked(&[(3, 0)], &world, decorates, 0, 0), "{decorates}");
    }
    // Decoration needs the 3x3 around the column decorated, so a failure
    // two chunks out stops it; without decoration nothing that far does.
    assert!(blocked(&[(2, 0)], &world, true, 0, 0));
    assert!(!blocked(&[(2, 0)], &world, false, 0, 0));
    // A failed generation whose column has since arrived stops nothing.
    world.chunks.insert((1, 0), Arc::new(Chunk::empty(1, 0)));
    assert!(!blocked(&[(1, 0)], &world, true, 0, 0));
    assert!(!blocked(&[(1, 0)], &world, false, 0, 0));
}

/// An area has failed to load only when a failed generation stops one of
/// its missing columns: not while columns are only late, and not when all
/// of them are there beside a failure.
#[test]
fn an_area_fails_only_when_a_missing_column_is_blocked() {
    let mut world = World::new(BlockStateId(0), 0);
    let blocked = |keys: &[(i32, i32)], world: &World, decorates: bool| {
        let failed: FxHashSet<(i32, i32)> = keys.iter().copied().collect();
        area_blocked_by_a_failed_generation(&failed, world, decorates, (10, -5), 2)
    };
    for decorates in [false, true] {
        assert!(!blocked(&[], &world, decorates), "late, not failed");
        assert!(blocked(&[(10, -5)], &world, decorates));
        assert!(blocked(&[(13, -5)], &world, decorates));
        assert!(!blocked(&[(15, -5)], &world, decorates));
    }
    // Only decoration needs the terrain two chunks past a column.
    assert!(blocked(&[(14, -5)], &world, true));
    assert!(!blocked(&[(14, -5)], &world, false));
    for x in 8..=12 {
        for z in -7..=-3 {
            world.chunks.insert((x, z), Arc::new(Chunk::empty(x, z)));
        }
    }
    assert!(!blocked(&[(13, -5)], &world, true), "the area is loaded");
    world.chunks.remove(&(12, -5));
    assert!(blocked(&[(13, -5)], &world, true));
}

/// A generator that fails one column: the area is still loading until its
/// work settles, and has failed from then on. Without a failure it loads.
#[test]
fn a_failed_load_is_told_from_one_still_in_flight() {
    use std::time::Duration;

    struct FailsAt(Option<(i32, i32)>);
    impl ChunkGenerator for FailsAt {
        type Worker = ();
        fn worker(&self) {}
        fn proto(&self, _: &mut (), x: i32, z: i32) -> Proto {
            Box::new((x, z))
        }
        fn generated(&self, proto: &Proto) -> bool {
            proto.downcast_ref::<(i32, i32)>().copied() != self.0
        }
        fn finish(&self, proto: Proto) -> Chunk {
            let (x, z) = *proto.downcast::<(i32, i32)>().unwrap();
            let mut chunk = Chunk::empty(x, z);
            chunk.lit = true;
            chunk.light_loaded = true;
            chunk
        }
    }

    horizon_threads::jobs::configure(3);
    let (_scratch, context) = worker_fixture();
    let loaded =
        |world: &World| (-2..=2).all(|z| (-2..=2).all(|x| world.chunks.contains_key(&(x, z))));
    for failing in [None, Some((3, 0))] {
        let mut streaming = Streaming::new(Arc::new(FailsAt(failing)), context.clone(), 2);
        streaming.mesh = false;
        streaming.radius = -1;
        streaming.extra = vec![((0, 0), 2)];
        let mut world = World::new(BlockStateId(0), 0);
        let _ = streaming.update(&mut world);
        assert!(!streaming.load_failed(&world, (0, 0), 2), "in flight");
        let deadline = Instant::now() + Duration::from_secs(10);
        while !loaded(&world) && !streaming.load_failed(&world, (0, 0), 2) {
            assert!(Instant::now() < deadline, "the load did not settle");
            streaming.wait(Duration::from_millis(5));
            let _ = streaming.update(&mut world);
        }
        assert_eq!(loaded(&world), failing.is_none());
        // The sweeps keep the mark while the area is asked for.
        for _ in 0..20 {
            let _ = streaming.update(&mut world);
        }
        assert_eq!(streaming.load_failed(&world, (0, 0), 2), failing.is_some());
    }
}

/// A light job needs the 3x3 around its column finished, each of those its own 3x3 decorated, and
/// decoration its 3x3 generated: a failure that far away, across an alias's seam too, keeps a
/// player from being sent the column for good. What is saved, decorated, another streamer's or
/// still being read may do without, but nothing is sent beside a chunk that isn't there.
#[test]
fn a_failure_holds_back_every_column_that_needs_it() {
    struct Generator;
    impl ChunkGenerator for Generator {
        type Worker = ();
        fn worker(&self) {}
        fn proto(&self, _: &mut (), _: i32, _: i32) -> Proto {
            unreachable!("nothing runs")
        }
        fn generated(&self, proto: &Proto) -> bool {
            *proto.downcast_ref().unwrap()
        }
        fn finish(&self, _: Proto) -> Chunk {
            unreachable!("nothing runs")
        }
    }
    let (_scratch, context) = worker_fixture();
    // Column (0, 0) among proto chunks with a failure at `failed`, once `change` was made.
    let never = |decorates,
                 alias: bool,
                 failed: (i32, i32),
                 change: &dyn Fn(&mut Streaming, &mut World)| {
        let mut streaming = Streaming::new(Arc::new(Generator), context.clone(), 2);
        // As vanilla's generator, which also decorates beside chunks that are in the world.
        (streaming.decorates, streaming.saves_beside_final) = (decorates, true);
        if alias {
            streaming.set_alias(LevelAlias::new(Some(Arc::new(
                horizon_core::chunk_alias::RepeatX(16),
            ))));
        }
        let mut world = World::new(BlockStateId(0), 0);
        for (x, z) in (-5..=5).flat_map(|z| (-5..=5).map(move |x| (x, z))) {
            let key = streaming.stored(x, z);
            if key == failed {
                streaming.failed.insert(key);
            } else {
                streaming.protos.insert(key, None);
            }
        }
        change(&mut streaming, &mut world);
        streaming.never_ready(&world, 0, 0)
    };
    let row = |x: i32| (-1..=1).map(move |z| (x, z));
    let as_is = |_: &mut Streaming, _: &mut World| {};
    for (decorates, reach) in [(false, 2), (true, 3)] {
        for away in 0..=4 {
            assert_eq!(
                never(decorates, false, (away, 0), &as_is),
                away <= reach,
                "{away}"
            );
        }
        assert!(never(decorates, true, (15, 0), &as_is), "one to the west");
        assert!(!never(decorates, true, (11, 0), &as_is), "five to the west");
    }
    // A failure that only the decoration of (2, 0) finds.
    let found_late = |s: &mut Streaming, w: &mut World| {
        s.failed.clear();
        s.protos.insert((3, 0), None);
        let region = std::array::from_fn(|i| Box::new(i != 5) as Proto);
        s.receive_decorated(2, 0, region, Vec::new(), FinalWrites::default(), w);
    };
    assert!(never(true, false, (3, 0), &found_late));
    let decorated = |s: &mut Streaming, _: &mut World| s.decorated.extend(row(2));
    assert!(!never(true, false, (3, 0), &decorated));
    let saved = |_: &mut Streaming, w: &mut World| {
        for (x, z) in row(1) {
            w.chunks.insert((x, z), Arc::new(Chunk::empty(x, z)));
        }
    };
    assert!(!never(true, false, (3, 0), &saved));
    // Saved lit. What is sent beside proto chunks needs their sections, which this generator
    // doesn't tell: they would have to be finished, and those at x 1 cannot be.
    let lit = |s: &mut Streaming, w: &mut World| {
        s.insert_remote(w, Chunk::empty(0, 0));
    };
    assert!(!never(false, false, (2, 0), &lit), "they are with a worker");
    let untold = |s: &mut Streaming, w: &mut World| {
        lit(s, w);
        s.protos.insert((1, 0), Some(Box::new(true)));
    };
    assert!(never(false, false, (2, 0), &untold));
    assert!(!never(false, false, (3, 0), &untold));
    // Beside a failure a chunk that isn't read yet may be saved finished; one that is a proto
    // chunk cannot be finished any more.
    never(false, false, (1, 0), &|s, w| {
        assert!(s.never_loaded(w, 0, 0) && s.never_loaded(w, 1, 0));
        s.protos.remove(&(0, 0));
        assert!(s.never_ready(w, 0, 0) && !s.never_loaded(w, 0, 0));
    });
    // A light job that runs already needs nothing more.
    let lighting = |s: &mut Streaming, w: &mut World| {
        (w.chunks).insert((0, 0), Arc::new(Chunk::empty(0, 0)));
        s.lighting.insert((0, 0), 1);
    };
    assert!(!never(false, false, (2, 0), &lighting));
    // A generator that leaves decoration out beside a finished chunk.
    let left_out = |s: &mut Streaming, w: &mut World| {
        s.saves_beside_final = false;
        w.chunks.insert((1, 1), Arc::new(Chunk::empty(1, 1)));
        w.chunks.insert((1, -1), Arc::new(Chunk::empty(1, -1)));
    };
    assert!(!never(true, false, (3, 0), &left_out));
    let still_read = |s: &mut Streaming, _: &mut World| {
        s.protos.remove(&(0, 0));
    };
    assert!(!never(true, false, (2, 0), &still_read));
    assert!(never(true, false, (1, 0), &still_read));
    let lit = |s: &mut Streaming, w: &mut World| {
        s.lit.insert((0, 0));
        w.chunks.insert((0, 0), Arc::new(Chunk::empty(0, 0)));
    };
    assert!(!never(true, false, (2, 0), &lit));
    assert!(never(true, false, (1, 0), &lit));
    let elsewhere = |s: &mut Streaming, _: &mut World| {
        s.set_own(Some(Arc::new(|_, _| None)));
    };
    assert!(!never(true, false, (0, 0), &elsewhere));
}

/// Batches taken from the plan are the full scan's, as jobs finish,
/// columns and proto chunks leave and the centre moves.
#[test]
fn generation_plan_matches_full_scans_as_columns_arrive() {
    for decorates in [false, true] {
        let mut f = GenerationFixture::new(6, decorates);
        let mut gate = GenerationScan::default();
        let chunk = Arc::new(Chunk::empty(0, 0));
        let mut seed = 0x2545_F491_4F6C_DD1Du64;
        let mut rand = |n: u64| {
            seed ^= seed << 13;
            seed ^= seed >> 7;
            seed ^= seed << 17;
            seed % n
        };
        let mut scheduled = 0;
        for step in 0..600 {
            let capacity = 3 + rand(6) as usize;
            let expected = baseline_candidates(f.input(), capacity);
            let batch = gate.candidates(f.input(), capacity).unwrap_or_default();
            assert_eq!(batch, expected, "step {step}");
            for (_, x, z) in batch {
                f.generating.insert((x, z));
                scheduled += 1;
            }
            // Some jobs finish: as a proto chunk, or a final column.
            let mut done: Vec<_> = f.generating.iter().copied().collect();
            done.sort_unstable();
            for key in done {
                if rand(3) != 0 {
                    continue;
                }
                f.generating.remove(&key);
                match rand(5) {
                    0 | 1 => drop(f.protos.insert(key, None)),
                    2 | 3 => drop(f.world.chunks.insert(key, chunk.clone())),
                    // Dropped: missing again, which only its result tells.
                    _ => gate.invalidate(),
                }
            }
            // Now and then a column or a proto chunk leaves.
            if rand(20) == 0 {
                let mut keys: Vec<_> = f.world.chunks.keys().copied().collect();
                keys.sort_unstable();
                if let Some(key) = keys.get(rand(keys.len().max(1) as u64) as usize) {
                    f.world.chunks.remove(key);
                }
            }
            if rand(20) == 0 {
                let mut keys: Vec<_> = f.protos.keys().copied().collect();
                keys.sort_unstable();
                if let Some(key) = keys.get(rand(keys.len().max(1) as u64) as usize) {
                    f.protos.remove(key);
                    gate.invalidate();
                }
            }
            if step == 300 {
                f.center = (3, -2);
            }
        }
        assert!(scheduled > 200);
    }
}

#[test]
fn generation_scan_looks_at_overlapping_areas_once() {
    // A server's players: many areas around one spot, some apart, one
    // touching another only at a corner, and part of the land present.
    for decorates in [false, true] {
        let mut f = GenerationFixture::new(10, decorates);
        for i in 0..40 {
            f.extra.push(((i % 7 - 3, i / 7 - 3), 19));
        }
        f.extra.push(((200, -150), 19));
        f.extra.push(((243, -107), 19));
        f.extra.push(((-60, 5), 4));
        f.forced.insert((90, 90));
        let chunk = Arc::new(Chunk::empty(0, 0));
        for x in -40i32..40 {
            for z in -40i32..40 {
                match (x * 7 + z * 13).rem_euclid(5) {
                    0 => drop(f.world.chunks.insert((x, z), chunk.clone())),
                    1 => drop(f.protos.insert((x, z), None)),
                    2 if x % 3 == 0 => drop(f.generating.insert((x, z))),
                    _ => {}
                }
            }
        }
        assert!(baseline_candidates(f.input(), usize::MAX).len() > 1000);
        for capacity in [usize::MAX, f.generating.len() + 7] {
            let mut gate = GenerationScan::default();
            assert!(f.assert_same(&mut gate, capacity));
        }
    }
}

#[test]
#[ignore = "reproducible actual generation scheduler benchmark; run with --ignored --nocapture"]
fn generation_scan_benchmark() {
    use std::hint::black_box;
    let mut f = GenerationFixture::new(32, true);
    f.fill_steady();
    let mut gate = GenerationScan::default();
    f.assert_same(&mut gate, 12);
    assert!(!f.assert_same(&mut gate, 12));
    const FRAMES: usize = 2000;
    let measure = |optimized: bool, dynamic: bool| {
        let mut samples = Vec::new();
        let mut scans = 0;
        let mut jobs = 0;
        for repetition in 0..9 {
            let mut fixture = GenerationFixture::new(32, true);
            fixture.fill_steady();
            let saved = fixture.world.chunks.get(&(0, 0)).unwrap().clone();
            let mut gate = GenerationScan::default();
            gate.candidates(fixture.input(), 12);
            let start = Instant::now();
            let mut count = 0;
            let mut scheduled = 0;
            for frame in 0..FRAMES {
                // Remove a column, queue generation, then accept a saved
                // load completion. Both schedulers see identical events.
                if dynamic && frame % 32 == 0 {
                    fixture.world.chunks.remove(&(0, 0));
                }
                if dynamic && frame % 32 == 1 {
                    fixture.generating.remove(&(0, 0));
                    fixture.world.chunks.insert((0, 0), saved.clone());
                    gate.exhausted = false; // Done::Generated
                }
                let result = if optimized {
                    let result = gate.candidates(black_box(fixture.input()), 12);
                    count += usize::from(result.is_some());
                    result.unwrap_or_default()
                } else {
                    count += 1;
                    baseline_candidates(black_box(fixture.input()), 12)
                };
                let expected_jobs = usize::from(dynamic && frame % 32 == 0);
                assert_eq!(result.len(), expected_jobs);
                for (_, x, z) in black_box(result) {
                    assert_eq!((x, z), (0, 0));
                    fixture.generating.insert((x, z));
                    scheduled += 1;
                }
            }
            if repetition != 0 {
                samples.push(start.elapsed().as_secs_f64() * 1e9 / FRAMES as f64);
            }
            assert!(fixture.generating.is_empty());
            assert_eq!(fixture.world.chunks.len(), f.world.chunks.len());
            scans = count;
            jobs = scheduled;
        }
        samples.sort_by(f64::total_cmp);
        (samples[samples.len() / 2], scans, jobs)
    };
    println!(
        "radius=32 decorates=true positions/frame=5041 loaded_keys={} proto_keys={} frames/sample={FRAMES} warmup=1 measured=8",
        f.world.chunks.len(),
        f.protos.len()
    );
    for dynamic in [false, true] {
        let (before, baseline_scans, before_jobs) = measure(false, dynamic);
        let (after, optimized_scans, after_jobs) = measure(true, dynamic);
        assert_eq!(before_jobs, after_jobs);
        println!(
            "dynamic={dynamic}: baseline={before:.1}ns/frame optimized={after:.1}ns/frame speedup={:.2}x scans={baseline_scans}/{optimized_scans} jobs={before_jobs}/{after_jobs}",
            before / after
        );
    }
}

/// The ranges `Streaming::update` checks at each step, from generation to
/// light, must let every chunk the player spawns on finish and light: the
/// 3x3 columns around the player need their own 3x3 neighbours finished,
/// each of those its 3x3 neighbours decorated, and each of those its 3x3
/// neighbours generated and kept. Render distance 2 once stopped short.
#[test]
fn spawn_neighbourhood_completes_at_every_distance() {
    let forced = HashSet::new();
    for decorates in [true, false] {
        let (margin, reach) = Ranges::margins(decorates);
        for radius in 2..=32 {
            let r = Ranges {
                center: (5, -7),
                radius,
                extra: &[],
                forced: &forced,
                cover: None,
                forced_cover: None,
                band: None,
                alias: &NO_ALIAS,
            };
            let square = |x: i32, z: i32, n: i32| {
                (-n..=n).flat_map(move |dz| (-n..=n).map(move |dx| (x + dx, z + dz)))
            };
            let generated = |x, z| {
                r.requested(x, z, decorates)
                    && (x - r.center.0).abs() <= radius + margin.max(reach + 1)
                    && (z - r.center.1).abs() <= radius + margin.max(reach + 1)
            };
            let proto_kept = |x, z| r.in_range(x, z, 4) || r.near_finished(x, z, 2);
            let decorated = |x, z| !decorates || r.in_range(x, z, 2) || r.near_finished(x, z, 1);
            let chunk_kept = |x, z| r.chunk_kept(x, z, decorates);
            let unloaded = |x, z| r.unloaded(x, z, decorates);
            let finishes = |x: i32, z: i32| {
                r.in_range(x, z, 1)
                    && chunk_kept(x, z)
                    && !unloaded(x, z)
                    && square(x, z, 1).all(|(nx, nz)| {
                        decorated(nx, nz)
                            && (!decorates
                                || square(nx, nz, 1)
                                    .all(|(gx, gz)| generated(gx, gz) && proto_kept(gx, gz)))
                            && generated(nx, nz)
                            && proto_kept(nx, nz)
                    })
            };
            let (cx, cz) = r.center;
            for (x, z) in square(cx, cz, 1) {
                for (nx, nz) in square(x, z, 1) {
                    assert!(
                        finishes(nx, nz),
                        "radius {radius} (decorates: {decorates}): ({nx}, {nz}) never finishes"
                    );
                }
            }
        }
    }
}

/// A column generation asks for is kept when it arrives finished (loaded
/// from the save) and is not unloaded right after: either way it would be
/// asked for and loaded again on the next frame, forever (8 such columns
/// after a teleport at render distance 16 held 8 of the in-flight slots).
#[test]
fn requested_columns_stay_loaded() {
    let forced = HashSet::new();
    for decorates in [true, false] {
        for radius in 2..=32 {
            let r = Ranges {
                center: (5, -7),
                radius,
                extra: &[((radius * 2 + 9, 3), 4)],
                forced: &forced,
                cover: None,
                forced_cover: None,
                band: None,
                alias: &NO_ALIAS,
            };
            let span = radius * 3 + 20;
            for x in -span..=span {
                for z in -span..=span {
                    if r.requested(x, z, decorates) {
                        assert!(
                            r.chunk_kept(x, z, decorates),
                            "radius {radius} (decorates: {decorates}): ({x}, {z}) is asked for but dropped"
                        );
                    }
                    if r.chunk_kept(x, z, decorates) {
                        assert!(
                            !r.unloaded(x, z, decorates),
                            "radius {radius} (decorates: {decorates}): ({x}, {z}) is kept then unloaded"
                        );
                    }
                }
            }
        }
    }
}

/// On an aliased level the areas sit at stored chunks, and a stored chunk across the aliased
/// edge from one is kept as its alias beside the area is: a player at chunk 1 of a level
/// whose X repeats every 64 chunks keeps chunk 63 (its alias -1) and a forced chunk at 0 keeps
/// 63 meshed and loaded, as an endless level keeps -1.
/// A pregeneration band wider than the image reach across an aliased edge still asks for the
/// stored chunks its far aliases name: on a 64-chunk X repeat, a square band over X 63..=127
/// needs stored X 50 (its alias 114), and a circle shifted to X 1..=255 needs stored X 0 (its
/// alias 128).
#[test]
fn a_wide_band_across_an_aliased_edge_reaches_its_far_aliases() {
    let alias = LevelAlias::new(Some(Arc::new(horizon_core::chunk_alias::RepeatX(64))));
    let forced = HashSet::new();
    let ranges = |band| Ranges {
        center: (0, 0),
        radius: -1,
        extra: &[],
        forced: &forced,
        cover: None,
        forced_cover: None,
        band: Some(band),
        alias: &alias,
    };
    let square = Band {
        x0: 63,
        x1: 127,
        z0: 968,
        z1: 1032,
        circle: None,
    };
    assert!(ranges(&square).in_range(50, 1000, 0));
    assert!(!ranges(&square).in_range(50, 900, 0));
    let circle = Band {
        x0: 1,
        x1: 255,
        z0: 860,
        z1: 880,
        circle: Some(((128, 1000), 128)),
    };
    assert!(ranges(&circle).in_range(0, 873, 0));
}

/// A mod's ticket placed at a far alias holds its stored chunk and every alias of it: on a
/// 64-chunk X repeat a ticket at chunk 10265 holds stored chunk 25, and 89 and -39 with it.
#[test]
fn a_mod_ticket_at_a_far_alias_holds_its_stored_chunk() {
    let alias = LevelAlias::new(Some(Arc::new(horizon_core::chunk_alias::RepeatX(64))));
    let mut tickets = ModTickets::default();
    let ticket = ModTicket {
        controller: 0,
        owner: crate::mod_chunk_tickets::TicketOwner::Entity(1),
        chunk: (10265, 0),
        natural_spawning: false,
    };
    assert!(tickets.insert(ticket.clone()));
    for x in [25, 89, -39, 10265] {
        assert!(mod_holds_at(&tickets, &alias, x, 0), "{x}");
    }
    assert!(!mod_holds_at(&tickets, &alias, 26, 0));
    assert!(!mod_holds_at(&tickets, &alias, 25, 1));
    // Without the alias only the chunk it was placed at.
    assert!(mod_holds_at(&tickets, &NO_ALIAS, 10265, 0));
    assert!(!mod_holds_at(&tickets, &NO_ALIAS, 25, 0));
    assert!(tickets.remove(&ticket));
    assert!(!mod_holds_at(&tickets, &alias, 25, 0));
}

/// Mobs measure from stored blocks: a loader named at a far alias must stand in its stored
/// chunk too.
#[test]
fn a_loader_at_a_far_alias_stands_in_its_stored_chunk() {
    let alias = LevelAlias::new(Some(Arc::new(horizon_core::chunk_alias::RepeatX(64))));
    let mut tickets = ModTickets::default();
    assert!(tickets.insert_with_footprint(
        ModTicket {
            controller: 0,
            owner: crate::mod_chunk_tickets::TicketOwner::Block([164248, 64, 8]),
            chunk: (10265, 0),
            natural_spawning: true,
        },
        crate::mod_chunk_tickets::TicketFootprint::Compact3x3,
    ));
    let loader = compact_at_alias(&tickets, &alias, (25, 0)).and_then(|c| c.loader);
    assert_eq!(loader.map(|l| l.block), Some([408, 64, 8]));
}

#[test]
fn an_area_beside_an_aliased_edge_keeps_the_chunks_across_it() {
    let alias = LevelAlias::new(Some(Arc::new(horizon_core::chunk_alias::RepeatX(64))));
    let forced = HashSet::from([(0, 40)]);
    let r = Ranges {
        center: (1, 0),
        radius: 8,
        extra: &[],
        forced: &forced,
        cover: None,
        forced_cover: None,
        band: None,
        alias: &alias,
    };
    let flat = Ranges {
        center: (1, 0),
        radius: 8,
        extra: &[],
        forced: &forced,
        cover: None,
        forced_cover: None,
        band: None,
        alias: &NO_ALIAS,
    };
    for decorates in [true, false] {
        for z in -12..=12 {
            for x in 0..64 {
                // The alias of `x` beside the stored chunks at 0..64: x - 64 for the east end.
                let near = if x >= 32 { x - 64 } else { x };
                assert_eq!(
                    r.requested(x, z, decorates),
                    flat.requested(near, z, decorates),
                    "({x}, {z})"
                );
                assert_eq!(
                    r.unloaded(x, z, decorates),
                    flat.unloaded(near, z, decorates),
                    "({x}, {z})"
                );
                assert_eq!(r.in_view(x, z), flat.in_view(near, z), "({x}, {z})");
            }
        }
    }
    assert!(r.requested(63, 0, false) && !r.unloaded(63, 40, false));
    assert_eq!(r.stored(-1, 5), (63, 5));
}

/// An idle dedicated server keeps no area around its centre: only a spawn
/// search's chunk (FULL alone: its 3x3 decorated, 5x5 generated) and the
/// forced chunks.
#[test]
fn no_area_around_an_idle_servers_centre() {
    let forced = HashSet::from([(30, 30)]);
    let extra = [((5, -3), -1)];
    let r = Ranges {
        center: (5, -3),
        radius: -1,
        extra: &extra,
        forced: &forced,
        cover: None,
        forced_cover: None,
        band: None,
        alias: &NO_ALIAS,
    };
    for x in -5i32..=15 {
        for z in -13i32..=7 {
            let d = (x - 5).abs().max((z + 3).abs());
            assert_eq!(r.in_range(x, z, 1), d == 0, "({x}, {z})");
            assert_eq!(r.chunk_kept(x, z, true), d <= 2, "({x}, {z})");
            assert_eq!(r.requested(x, z, true), d <= 2, "({x}, {z})");
        }
    }
    assert!(r.in_range(30, 30, 1));
    let idle = Ranges { extra: &[], ..r };
    assert!(!idle.requested(5, -3, true) && idle.unloaded(5, -3, true));
}

/// A server player's area (`lan_update_streaming`: the server view
/// distance + 1) finishes vanilla's FULL square: PLAYER_LOADING tickets at
/// level 31 out to the view distance, FULL (33) two chunks past it. Every
/// chunk the player tracks has its 3x3 neighbourhood finished, so it can
/// be lit and sent, and generation reaches vanilla's FEATURES (34) and
/// TERRAIN (35) rings.
#[test]
fn server_player_areas_finish_vanillas_full_square() {
    let forced = HashSet::new();
    for view in 2..=32 {
        let extra = [((40, -9), view + 1)];
        let r = Ranges {
            // The window's own area, far away.
            center: (-400, 300),
            radius: 2,
            extra: &extra,
            forced: &forced,
            cover: None,
            forced_cover: None,
            band: None,
            alias: &NO_ALIAS,
        };
        let level = |x: i32, z: i32| 31 + ((x - 40).abs().max((z + 9).abs()) - view).max(0);
        for x in 40 - view - 8..=40 + view + 8 {
            for z in -9 - view - 8..=-9 + view + 8 {
                assert_eq!(
                    r.in_range(x, z, 1),
                    level(x, z) <= 33,
                    "view {view}: ({x}, {z})"
                );
                assert_eq!(
                    r.requested(x, z, true),
                    level(x, z) <= 35,
                    "view {view}: ({x}, {z})"
                );
                assert_eq!(
                    r.unloaded(x, z, true),
                    level(x, z) > 35,
                    "view {view}: ({x}, {z})"
                );
                // ChunkTrackingView.contains, at any view distance the player may ask for.
                let tracked = |v: i64| {
                    let gap = |d: i32| i64::from(((d).abs() - 2).max(0));
                    gap(x - 40).pow(2) + gap(z + 9).pow(2) < v * v
                };
                if tracked(i64::from(view)) {
                    for (dx, dz) in (-1..=1).flat_map(|dx| (-1..=1).map(move |dz| (dx, dz))) {
                        assert!(
                            r.in_range(x + dx, z + dz, 1),
                            "view {view}: ({x}, {z}) tracked, not lit"
                        );
                    }
                }
            }
        }
    }
}

/// A `/forceload`ed chunk holds a FORCED ticket at level 31
/// (`ChunkMap.FORCED_TICKET_LEVEL`): the level rises one per ring
/// (`ChunkTracker.computeLevelFromNeighbor`) and picks the column's
/// status (`ChunkLevel.generationStatus`). So vanilla finishes the two
/// rings around it (33), gives the third its features (34) and the
/// fourth its terrain (35), and the rings past that are left alone.
#[test]
fn forced_chunks_reach_vanillas_rings() {
    let forced: HashSet<(i32, i32)> = [(40, -40)].into();
    let r = Ranges {
        // The player's own area, far away.
        center: (-400, 300),
        radius: 2,
        extra: &[],
        forced: &forced,
        cover: None,
        forced_cover: None,
        band: None,
        alias: &NO_ALIAS,
    };
    let level = |x: i32, z: i32| 31 + (x - 40).abs().max((z + 40).abs());
    for x in 40 - 6..=40 + 6 {
        for z in -40 - 6..=-40 + 6 {
            // The full ring: the column becomes a level chunk.
            assert_eq!(r.in_range(x, z, 1), level(x, z) <= 33, "({x}, {z})");
            // The features ring, and the terrain ring.
            assert_eq!(r.in_range(x, z, 2), level(x, z) <= 34, "({x}, {z})");
            assert_eq!(r.in_range(x, z, 3), level(x, z) <= 35, "({x}, {z})");
            assert_eq!(r.requested(x, z, true), level(x, z) <= 35, "({x}, {z})");
            assert_eq!(r.chunk_kept(x, z, true), level(x, z) <= 35, "({x}, {z})");
            assert_eq!(r.unloaded(x, z, true), level(x, z) > 35, "({x}, {z})");
        }
    }
    // Generation reaches the terrain ring: the features ring is
    // decorated from it.
    let mut fixture = GenerationFixture::new(2, true);
    fixture.center = (-400, 300);
    fixture.forced = forced;
    let candidates = GenerationScan::default()
        .candidates(fixture.input(), usize::MAX)
        .expect("a scan");
    for (dx, dz) in [(-4, 0), (4, 0), (0, -4), (0, 4), (3, 3)] {
        assert!(
            candidates
                .iter()
                .any(|&(_, x, z)| (x, z) == (40 + dx, -40 + dz)),
            "the terrain ring at ({}, {}) is not generated",
            40 + dx,
            -40 + dz
        );
    }
}

/// An edit's light change in a neighbouring column marks that column
/// unsaved too, or a column saved before the edit keeps its old light on
/// disk.
#[test]
fn light_spilling_into_a_saved_neighbour_marks_it_unsaved() {
    use crate::light::tests::{AIR, TORCH, tables, world};
    let tables = tables();
    let mut w = World::new(BlockStateId(0), 0);
    for (key, chunk) in world(|c| {
        c.set(14, 0, 8, TORCH);
    }) {
        w.chunks.insert(key, chunk);
    }
    assert!(w.modified.is_empty());
    Arc::make_mut(w.chunks.get_mut(&(0, 0)).unwrap()).set(14, 0, 8, AIR);
    let mut changed = crate::light::LightChanges::default();
    crate::light::relight(
        &mut w.chunks,
        &tables,
        true,
        &[(14, 0, 8)],
        false,
        &mut changed,
    );
    assert_eq!(w.chunks[&(1, 0)].light(0, 0, 8) & 15, 0); // was 12
    Streaming::mark_light_changes(&mut w, &changed);
    assert!(w.modified.contains(&(1, 0)));
    assert!(w.modified.contains(&(0, 0)));
    // The torch never reached x -1: that column's light is unchanged.
    assert!(!w.modified.contains(&(-1, 0)));
}

fn resident_column(world: &mut World, light: u8) -> Chunk {
    let mut chunk = Chunk::empty(2, -3);
    chunk.set(1, 10, 1, 1);
    Arc::make_mut(&mut chunk.sections[0]).light = crate::chunk::Light::Uniform(light);
    chunk.lit = true;
    world.chunks.insert((2, -3), Arc::new(chunk.clone()));
    chunk
}

/// A server's resent column uses the light in its packet, as vanilla's
/// `handleLevelChunkWithLight` does: only a Horizon server's bulk edit,
/// whose packet light is from before its relight, is relit here. A proxy's
/// next server resends its whole world at the same coordinates, and
/// relighting every column and its neighbours is work that world never
/// asked for (#10273).
#[test]
fn a_resent_column_is_relit_only_for_a_horizon_servers_bulk_edit() {
    for relight in [false, true] {
        let mut world = World::new(BlockStateId(0), 0);
        let old = resident_column(&mut world, 0x50);
        let mut new = old.clone();
        new.set(1, 10, 1, 2);
        Arc::make_mut(&mut new.sections[0]).light = crate::chunk::Light::Uniform(0xF0);
        take_resent_column(&mut world, (2, -3), &old, new, relight);
        let chunk = &world.chunks[&(2, -3)];
        assert_eq!(chunk.block(1, 10, 1).0, 2);
        // The packet's light is what the column shows.
        assert_eq!(chunk.sections[0].light.get(0), 0xF0);
        // The changed section remeshes either way.
        assert!(world.dirty_sections.contains(&(2, 0, -3)));
        // Only a Horizon bulk edit queues light work, for the column and
        // its eight neighbours.
        assert_eq!(world.dirty_light.len(), if relight { 9 } else { 0 });
    }
}
