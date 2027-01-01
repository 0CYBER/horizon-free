//! A whole pregeneration over a generator that only notes what it was asked: the order overlapping
//! chunks are decorated in, whatever the workers' timing. The scheduler's shortcuts are compared
//! with their full scans by its debug assertions on every update of it.
use super::*;
use horizon_world::registry::BlockStateId;
use std::collections::HashMap;
use std::time::{Duration, Instant};

type Key = (i32, i32);

#[derive(Clone)]
struct NotedProto {
    key: Key,
    decorated: bool,
    /// The chunks whose decoration wrote here, in turn.
    writes: Vec<Key>,
}

#[derive(Default)]
struct NotingGenerator {
    beside_final: bool,
    failing: Option<Key>,
    decorations: Mutex<Vec<Key>>,
    saved: Mutex<HashMap<Key, NotedProto>>,
    finished: Mutex<HashMap<Key, Vec<Key>>>,
}

fn noted(proto: &Proto) -> &NotedProto {
    proto.downcast_ref().expect("a noted proto")
}

impl ChunkGenerator for NotingGenerator {
    type Worker = ();
    fn worker(&self) {}
    fn load(&self, x: i32, z: i32) -> Option<Chunk> {
        let finished = self.finished.lock().unwrap().contains_key(&(x, z));
        finished.then(|| Chunk::empty(x, z))
    }
    fn proto(&self, _: &mut (), x: i32, z: i32) -> Proto {
        let saved = self.saved.lock().unwrap().get(&(x, z)).cloned();
        Box::new(saved.unwrap_or(NotedProto {
            key: (x, z),
            decorated: false,
            writes: Vec::new(),
        }))
    }
    fn decorates(&self) -> bool {
        true
    }
    fn decorate(&self, _: &mut (), region: &mut [Proto; 9]) {
        if !region.iter().all(|proto| self.generated(proto)) {
            return;
        }
        let center = noted(&region[4]).key;
        self.decorations.lock().unwrap().push(center);
        // Uneven work, so that the jobs finish out of turn.
        let spins = (center.0 * 31 + center.1 * 17).rem_euclid(7) as u64;
        std::thread::sleep(Duration::from_micros(40 * spins));
        for proto in region.iter_mut() {
            let proto = proto.downcast_mut::<NotedProto>().unwrap();
            proto.writes.push(center);
            proto.decorated |= proto.key == center;
        }
    }
    fn decorates_beside_final(&self) -> bool {
        self.beside_final
    }
    fn proto_beside_final(&self, _: &mut (), snapshot: &Chunk) -> Option<Proto> {
        Some(Box::new(NotedProto {
            key: (snapshot.x, snapshot.z),
            decorated: true,
            writes: Vec::new(),
        }))
    }
    fn finish(&self, proto: Proto) -> Chunk {
        let proto = proto.downcast::<NotedProto>().unwrap();
        let (x, z) = proto.key;
        self.finished.lock().unwrap().insert((x, z), proto.writes);
        Chunk::empty(x, z)
    }
    fn is_decorated(&self, proto: &Proto) -> bool {
        noted(proto).decorated
    }
    fn generated(&self, proto: &Proto) -> bool {
        Some(noted(proto).key) != self.failing
    }
    fn light_view(&self, proto: &Proto) -> Option<Chunk> {
        let (x, z) = noted(proto).key;
        Some(Chunk::empty(x, z))
    }
    fn save_protos(&self, protos: &[&Proto]) {
        let mut saved = self.saved.lock().unwrap();
        for proto in protos {
            let proto = noted(proto);
            saved.insert(proto.key, proto.clone());
        }
    }
}

fn streamer(generator: &Arc<NotingGenerator>, workers: usize) -> Streaming {
    let (_scratch, assets, render, tables, biomes) = crate::mesher::source_tests::fixture();
    let context = Arc::new(WorkerContext {
        assets: Arc::new(assets),
        render: Arc::new(render),
        tables: Arc::new(tables),
        biomes: Arc::new(biomes),
        light: Arc::new(crate::light::tests::tables()),
        hidden_states: Arc::from([]),
        part_tables: Default::default(),
    });
    let mut streaming = Streaming::new(generator.clone(), context, workers);
    streaming.mesh = false;
    streaming.radius = -1;
    streaming
}

/// The strips' columns and their rows, swept with a band `DEPTH` rows deep.
const STRIPS: [(i32, i32); 2] = [(-9, 0), (1, 9)];
const ROWS: (i32, i32) = (-7, 6);
const DEPTH: i32 = 3;

/// Sweep the strips as `/pregen` does; `each` runs before every update, with its number, and ends
/// the sweep there by returning false. Whether the sweep came to its end.
fn sweep(
    streaming: &mut Streaming,
    world: &mut World,
    mut each: impl FnMut(&mut Streaming, &mut World, usize) -> bool,
) -> bool {
    let deadline = Instant::now() + Duration::from_secs(120);
    let mut updates = 0;
    for (x0, x1) in STRIPS {
        let mut row = ROWS.0;
        while row <= ROWS.1 {
            assert!(
                Instant::now() < deadline,
                "row {row} of strip {x0} never came: {:?}",
                streaming.stages()
            );
            if (x0..=x1).all(|x| streaming.is_swept(world, x, row)) {
                row += 1;
                continue;
            }
            streaming.set_band(Some(Band {
                x0,
                x1,
                z0: row,
                z1: (row + DEPTH - 1).min(ROWS.1),
                circle: None,
            }));
            if !each(streaming, world, updates) {
                return false;
            }
            updates += 1;
            let _ = streaming.update(world);
            streaming.wait(Duration::from_millis(5));
        }
    }
    streaming.set_band(None);
    true
}

fn overlap(a: Key, b: Key) -> bool {
    (a.0 - b.0).abs() <= 2 && (a.1 - b.1).abs() <= 2
}

/// The ranks of the whole sweep: strip after strip, row by row. The streamer forgets those behind
/// the band.
fn ranks() -> DecorationOrder {
    let mut ranks = DecorationOrder::default();
    for (x0, x1) in STRIPS {
        for z in ROWS.0 - 2..=ROWS.1 + 2 {
            for x in x0 - 2..=x1 + 2 {
                ranks.rank_or_append(x, z);
            }
        }
    }
    ranks
}

/// No chunk is decorated twice, or before a lower-ranked one it overlaps.
fn assert_decorated_by_rank(generator: &NotingGenerator) {
    let ranks = ranks();
    let decorations = generator.decorations.lock().unwrap();
    for (i, &later) in decorations.iter().enumerate() {
        for &earlier in decorations[..i].iter().filter(|&&key| overlap(key, later)) {
            let rank = |key: Key| ranks.rank(key.0, key.1).unwrap();
            assert!(
                rank(earlier) < rank(later),
                "{earlier:?} was decorated before {later:?}"
            );
        }
    }
}

/// What decoration wrote into each of the area's chunks: all nine around it, and the same
/// whatever the number of workers.
fn area_writes(generator: &NotingGenerator) -> Vec<(Key, Vec<Key>)> {
    let finished = generator.finished.lock().unwrap();
    let mut area = Vec::new();
    for (x0, x1) in STRIPS {
        for z in ROWS.0..=ROWS.1 {
            for x in x0..=x1 {
                let writes = finished[&(x, z)].clone();
                assert_eq!(writes.len(), 9, "({x}, {z})");
                area.push(((x, z), writes));
            }
        }
    }
    area
}

#[test]
fn a_band_decorates_in_rank_order_with_any_number_of_workers() {
    horizon_threads::jobs::configure(3);
    println!("{} pool threads", horizon_threads::jobs::pool().threads());
    let mut expected = None;
    for (workers, beside_final) in [(1, true), (3, false), (3, true), (11, true)] {
        let generator = Arc::new(NotingGenerator {
            beside_final,
            ..Default::default()
        });
        let mut streaming = streamer(&generator, workers);
        let mut world = World::new(BlockStateId(0), 0);
        let mut narrowed = 0;
        sweep(&mut streaming, &mut world, |streaming, _, _| {
            narrowed += usize::from(streaming.ready.columns().is_some());
            true
        });
        assert!(narrowed > 0, "every update looked at every proto chunk");
        assert_decorated_by_rank(&generator);
        let writes = area_writes(&generator);
        assert_eq!(expected.get_or_insert_with(|| writes.clone()), &writes);
    }
}

/// A row lit before the band reached it is not done until what it decorates after it is, or the next
/// strip would be decorated first.
#[test]
fn a_band_is_not_done_with_a_row_before_the_rows_after_it_are_decorated() {
    horizon_threads::jobs::configure(3);
    let generator = Arc::new(NotingGenerator::default());
    let mut streaming = streamer(&generator, 3);
    let mut world = World::new(BlockStateId(0), 0);
    let deadline = Instant::now() + Duration::from_secs(60);
    let mut hold = |z0, z1, done: &dyn Fn(&Streaming, &World) -> bool| {
        let (x0, x1, circle) = (0, 0, None);
        streaming.set_band(Some(Band {
            x0,
            x1,
            z0,
            z1,
            circle,
        }));
        while !done(&streaming, &world) {
            assert!(Instant::now() < deadline, "{:?}", streaming.stages());
            let _ = streaming.update(&mut world);
            streaming.wait(Duration::from_millis(5));
        }
    };
    hold(0, 2, &|streaming, _| streaming.is_lit(0, 3));
    hold(1, 3, &|streaming, world| streaming.is_swept(world, 0, 3));
    let decorations = generator.decorations.lock().unwrap();
    for x in -2..=2 {
        assert!(decorations.contains(&(x, 5)), "column {x}");
    }
}

/// The same area, while a player's area comes and goes, a chunk is forced, one generation fails
/// and columns are lent, taken from the world and given back.
#[test]
fn a_band_keeps_its_decoration_order_beside_other_areas() {
    horizon_threads::jobs::configure(3);
    let plain = Arc::new(NotingGenerator::default());
    let mut streaming = streamer(&plain, 3);
    let mut world = World::new(BlockStateId(0), 0);
    sweep(&mut streaming, &mut world, |_, _, _| true);
    let expected = area_writes(&plain);

    let generator = Arc::new(NotingGenerator {
        beside_final: true,
        failing: Some((81, 80)),
        ..Default::default()
    });
    let mut streaming = streamer(&generator, 3);
    let mut world = World::new(BlockStateId(0), 0);
    let mut taken = None;
    sweep(&mut streaming, &mut world, |streaming, world, update| {
        match update {
            3 => assert!(streaming.set_forced(-60, 0, true)),
            5 => streaming.extra = vec![((80, 80), 2), ((40, -60), 1)],
            60 => streaming.extra.clear(),
            20 => streaming.lent = Some(Arc::new([(200, 200)].into_iter().collect())),
            30 => streaming.lent = None,
            _ => {}
        }
        // A finished column of the forced chunk leaves the world unannounced and comes back.
        if let Some(chunk) = taken.take() {
            world.chunks.insert((-60, 0), chunk);
        } else if update % 16 == 0 {
            taken = world.chunks.remove(&(-60, 0));
        }
        true
    });
    assert_eq!(area_writes(&generator), expected);
}

/// Sweep up to row `at` of the strip from column `x0`, and on until a decoration is out.
fn sweep_to(streaming: &mut Streaming, world: &mut World, (x0, at): Key) {
    let ended = sweep(streaming, world, |streaming, _, _| {
        let band = streaming.band.expect("a band sweep");
        (band.x0, band.z0) < (x0, at) || streaming.decorating == 0
    });
    assert!(!ended, "no decoration was out from row {at} of strip {x0}");
}

/// Where the sweep stops in the two tests below: inside each of the strips.
const STOPS: [Key; 2] = [(STRIPS[0].0, -2), (STRIPS[1].0, 1)];

/// A pregeneration saved, stopped and started again decorates every chunk as one that ran through.
#[test]
fn a_band_stopped_and_started_again_changes_no_chunk() {
    horizon_threads::jobs::configure(3);
    let through = Arc::new(NotingGenerator {
        beside_final: true,
        ..Default::default()
    });
    let mut world = World::new(BlockStateId(0), 0);
    sweep(&mut streamer(&through, 11), &mut world, |_, _, _| true);
    let expected = area_writes(&through);

    for stop in STOPS {
        let generator = Arc::new(NotingGenerator {
            beside_final: true,
            ..Default::default()
        });
        let mut streaming = streamer(&generator, 11);
        let mut world = World::new(BlockStateId(0), 0);
        sweep_to(&mut streaming, &mut world, stop);
        streaming.save(&mut world, true);
        streaming.abort_generation();
        assert_decorated_by_rank(&generator);
        drop(streaming);

        let mut streaming = streamer(&generator, 11);
        let mut world = World::new(BlockStateId(0), 0);
        sweep(&mut streaming, &mut world, |_, _, _| true);
        assert_eq!(area_writes(&generator), expected, "stopped at {stop:?}");
    }
}

/// Generation given up with decorations out: the updates after it keep the order and pass the
/// scheduler's own checks, and the save does not wait for what will never come.
#[test]
fn a_band_aborted_with_decorations_out_still_updates_and_saves() {
    horizon_threads::jobs::configure(3);
    for stop in STOPS {
        let generator = Arc::new(NotingGenerator {
            beside_final: true,
            ..Default::default()
        });
        let mut streaming = streamer(&generator, 11);
        let mut world = World::new(BlockStateId(0), 0);
        sweep_to(&mut streaming, &mut world, stop);
        streaming.abort_generation();
        assert!(streaming.ready.columns().is_none());
        for step in 1..=20 {
            let band = streaming.band.unwrap();
            streaming.set_band(Some(Band {
                z1: (band.z1 + step % 2).min(ROWS.1),
                ..band
            }));
            let _ = streaming.update(&mut world);
            streaming.wait(Duration::from_millis(1));
        }
        assert_decorated_by_rank(&generator);
        let started = Instant::now();
        streaming.save(&mut world, true);
        assert!(started.elapsed() < Duration::from_secs(10));
    }
}

/// A decoration `wait` already took in is part of the save after it, which does not wait for it.
#[test]
fn a_save_takes_the_decoration_a_wait_took_in() {
    horizon_threads::jobs::configure(3);
    let generator = Arc::new(NotingGenerator::default());
    let mut streaming = streamer(&generator, 3);
    let mut world = World::new(BlockStateId(0), 0);
    let mut center = None;
    sweep(&mut streaming, &mut world, |streaming, _, _| {
        center = streaming.deferred.iter().find_map(|done| match done {
            Done::Decorated(x, z, ..) => Some((*x, *z)),
            _ => None,
        });
        center.is_none()
    });
    let center = center.expect("a wait that ended with a decoration");
    let started = Instant::now();
    streaming.save(&mut world, true);
    assert!(started.elapsed() < Duration::from_secs(10));
    let saved = generator.saved.lock().unwrap();
    assert!(saved[&center].writes.contains(&center));
}

/// A completed save may already be in the streamer's inbox when the world closes.
#[test]
fn dropping_after_wait_does_not_wait_again_for_a_completed_save() {
    horizon_threads::jobs::configure(3);
    let generator = Arc::new(NotingGenerator::default());
    let mut streaming = streamer(&generator, 1);
    streaming.submit_protos(vec![ProtoSave {
        pos: (0, 0),
        proto: generator.proto(&mut (), 0, 0),
    }]);
    streaming.wait(Duration::from_secs(10));
    assert!(streaming.has_done());
    assert!(generator.saved.lock().unwrap().contains_key(&(0, 0)));

    let started = Instant::now();
    drop(streaming);
    assert!(started.elapsed() < Duration::from_secs(10));
}

/// The light jobs in flight stay within the limit counted in columns, whether they light one or a
/// square of four, and what finds no room is lit later.
#[test]
fn squares_and_single_columns_share_the_room_for_light() {
    horizon_threads::jobs::configure(3);
    for workers in 1..=3 {
        let generator = Arc::new(NotingGenerator::default());
        let mut streaming = streamer(&generator, workers);
        // The pool may have fewer threads than asked for (`HORIZON_JOB_THREADS`).
        let workers = streaming.workers;
        let mut world = World::new(BlockStateId(0), 0);
        // Squares start at even columns: the band's outermost ones have only half of theirs.
        let band = Band {
            x0: 1,
            x1: 6,
            z0: 1,
            z1: 6,
            circle: None,
        };
        for z in band.z0 - 1..=band.z1 + 1 {
            for x in band.x0 - 1..=band.x1 + 1 {
                world.chunks.insert((x, z), Arc::new(Chunk::empty(x, z)));
                if band.within(x, z, 0) {
                    world.dirty_light.insert((x, z));
                }
            }
        }
        streaming.set_band(Some(band));
        let _ = streaming.update(&mut world);
        let lighting = streaming.lighting.len();
        assert!(
            (workers * 4 - 3..=workers * 4).contains(&lighting),
            "{lighting} columns for {workers} workers"
        );
        assert_eq!(world.dirty_light.len(), 36 - lighting);

        let deadline = Instant::now() + Duration::from_secs(30);
        while !(1..=6).all(|z| (1..=6).all(|x| streaming.is_lit(x, z))) {
            assert!(Instant::now() < deadline, "{:?}", streaming.stages());
            streaming.wait(Duration::from_millis(5));
            let _ = streaming.update(&mut world);
        }
    }
}

/// A region's jump grows the ticket map only once the server counts it. Its chunks wait for that,
/// then are decorated in the order of the grown map.
#[test]
fn a_region_decorates_only_once_its_jump_is_counted() {
    const RADIUS: i32 = 8;
    let (from, to) = ((-33, 4), (-73, -27));
    let generator = Arc::new(NotingGenerator::default());
    let mut level = streamer(&generator, 3);
    let mut region = level.fork();
    region.move_players([(1, Some(from))].into_iter());
    level.count_moves(std::iter::empty::<(u32, Option<Key>)>(), |_| false);

    let mut world = World::new(BlockStateId(0), 0);
    let deadline = Instant::now() + Duration::from_secs(120);
    let mut update = |region: &mut Streaming| {
        assert!(Instant::now() < deadline, "{:?}", region.stages());
        region.move_players([(1, Some(to))].into_iter());
        let _ = region.update(&mut world);
        region.wait(Duration::from_millis(5));
    };
    (region.center, region.radius) = (to, RADIUS);
    let generated = |region: &Streaming| region.protos.values().flatten().count();
    // Long after chunks could be decorated: 9 together are enough.
    let mut ticks = 0;
    while ticks < 20 {
        update(&mut region);
        ticks += usize::from(generated(&region) > 100);
    }
    assert_eq!(*generator.decorations.lock().unwrap(), []);

    level.count_moves(std::iter::empty::<(u32, Option<Key>)>(), |_| false);
    assert_eq!(level.ticket_slots(), 16_384);
    // The view is round: its corners do not come.
    let inner = |at: i32| at - RADIUS + 2..=at + RADIUS - 2;
    while !inner(to.0).all(|x| inner(to.1).all(|z| region.is_lit(x, z))) {
        update(&mut region);
    }
    // Pairs in the same order in three recorded vanilla runs of this jump
    // (`a_long_jump_grows_the_ticket_map_as_vanilla`); 8192 slots reverse each.
    let decorations = generator.decorations.lock().unwrap();
    let turn = |(dx, dz): Key| {
        let key = (to.0 + dx, to.1 + dz);
        decorations.iter().position(|&at| at == key).unwrap()
    };
    for (first, then) in [
        ((-2, 0), (0, 2)),
        ((-1, 2), (1, 2)),
        ((0, -2), (2, 0)),
        ((-3, 1), (-1, 3)),
    ] {
        assert!(turn(first) < turn(then), "{first:?} before {then:?}");
    }
}

/// A chunk a region's own thread waits for comes at once, though its jump is not counted yet: the
/// server's tick that counts it may itself wait for the region. The rest of the view still waits.
#[test]
fn a_region_loads_a_chunk_at_once_while_its_jump_is_not_counted() {
    let generator = Arc::new(NotingGenerator::default());
    let level = streamer(&generator, 3);
    let (mut region, mut world) = (level.fork(), World::new(BlockStateId(0), 0));
    (region.center, region.radius) = ((1000, 0), 3);
    region.move_players([(1, Some((1000, 0)))].into_iter());
    let _ = region.update(&mut world);
    assert!(!region.decoration_order.settled(&region.alias));
    assert!(region.load_full_chunk(&mut world, (1000, 0)));
    // Outside the view, or it could be ready already.
    let mut step = PumpColumn::Progress;
    assert_eq!(
        region.begin_full_column(&mut world, (1010, 0)),
        FullColumnStart::Loading
    );
    while step == PumpColumn::Progress {
        step = region.pump_column(&mut world, (1010, 0));
    }
    assert_eq!(step, PumpColumn::Ready);
    let decorations = generator.decorations.lock().unwrap();
    let needed = |x: i32, z: i32| (x - 1000).abs().min((x - 1010).abs()).max(z.abs()) <= 2;
    let others: Vec<_> = decorations.iter().filter(|c| !needed(c.0, c.1)).collect();
    assert!(others.is_empty(), "{others:?}");
}

/// A teleport confirmed while a pregeneration band is held ranks the view again. The chunks that
/// frees are looked at in that update, as the scheduler's debug assertion checks.
#[test]
fn a_view_ranked_again_beside_a_band_leaves_no_chunk_behind() {
    use horizon_world::worldgen::decoration_order::PlayerChunks;
    const TO: Key = (1020, 0);
    for decorated in [9, 25, 60] {
        let generator = Arc::new(NotingGenerator::default());
        let (mut streaming, mut world) = (streamer(&generator, 3), World::new(BlockStateId(0), 0));
        let here = |chunks: PlayerChunks| (1, Some(chunks));
        let other = |chunks: PlayerChunks| (2, Some(chunks));
        let count = |s: &mut Streaming, players: &[(u32, Option<PlayerChunks>)]| {
            s.count_moves(players.iter().copied(), |_| false);
        };
        // The two trade places. Together that would not grow the ticket map, one by one it does.
        let on_the_way = |tickets, at| PlayerChunks { at, tickets };
        count(&mut streaming, &[here((0, 0).into())]);
        count(
            &mut streaming,
            &[here((0, 0).into()), other((1000, 0).into())],
        );
        let second = other(on_the_way((1000, 0), (0, 0)));
        count(&mut streaming, &[here(on_the_way((0, 0), TO)), second]);
        (streaming.center, streaming.radius) = (TO, 6);
        streaming.set_band(Some(Band {
            x0: 0,
            x1: 0,
            z0: 0,
            z1: 0,
            circle: None,
        }));
        let deadline = Instant::now() + Duration::from_secs(60);
        let mut confirmed = false;
        let inner = |at: i32| at - 4..=at + 4;
        while !inner(TO.0).all(|x| inner(TO.1).all(|z| streaming.is_lit(x, z))) {
            assert!(Instant::now() < deadline, "{:?}", streaming.stages());
            if !confirmed && generator.decorations.lock().unwrap().len() >= decorated {
                assert!(streaming.ready.columns().is_some(), "nothing was narrowed");
                count(&mut streaming, &[here(TO.into()), second]);
                assert!(streaming.decoration_order.outgrown(&streaming.alias));
                confirmed = true;
            }
            let _ = streaming.update(&mut world);
            streaming.wait(Duration::from_millis(1));
        }
        assert!(confirmed);
    }
}

#[test]
fn a_mod_load_holds_a_column_after_a_ticketless_command_probe() {
    let mut streaming = streamer(&Arc::new(NotingGenerator::default()), 3);
    let mut world = World::new(BlockStateId(0), 0);
    let key = (4, 7);
    let mut chunk = Chunk::empty(4, 7);
    chunk.lit = true;
    world.chunks.insert(key, Arc::new(chunk));
    assert!(streaming.probe_full_column(&world, key));
    streaming.record_full_column_access(&world, key);
    assert!(!streaming.has_unknown_ticket(key));
    assert_eq!(
        streaming.begin_full_column(&mut world, key),
        FullColumnStart::Ready
    );
    streaming.purge_unknown_tickets();
    assert!(streaming.has_unknown_ticket(key));
    streaming.purge_unknown_tickets();
    assert!(!streaming.has_unknown_ticket(key));
}

/// A level that repeats along Z every so many chunks.
#[derive(Debug)]
struct RepeatZ(i32);

impl horizon_core::chunk_alias::ChunkAlias for RepeatZ {
    fn stored(&self, cx: i32, cz: i32) -> [i32; 2] {
        [cx, cz.rem_euclid(self.0)]
    }
    fn aliases_near(&self, cx: i32, cz: i32, reach: i32, out: &mut dyn FnMut([i32; 2])) {
        for copy in [cz - self.0, cz + self.0] {
            if (-reach..self.0 + reach).contains(&copy) {
                out([cx, copy]);
            }
        }
    }
}

/// On a level that repeats, the band moves to the stored chunks while pregeneration goes on asking
/// about the ones it was told to load.
#[test]
fn a_band_in_a_repeated_part_of_a_level_is_swept() {
    use horizon_core::chunk_alias::LevelAlias;
    const PERIOD: i32 = 64;
    let mut streaming = streamer(&Arc::new(NotingGenerator::default()), 3);
    let mut world = World::new(BlockStateId(0), 0);
    world.set_alias(LevelAlias::new(Some(Arc::new(RepeatZ(PERIOD)))));
    let (z0, z1) = (PERIOD + 20, PERIOD + 22);
    let deadline = Instant::now() + Duration::from_secs(60);
    while !(0..=2).all(|x| (z0..=z1).all(|z| streaming.is_swept(&world, x, z))) {
        assert!(Instant::now() < deadline, "{:?}", streaming.stages());
        streaming.set_band(Some(Band {
            x0: 0,
            x1: 2,
            z0,
            z1,
            circle: None,
        }));
        let _ = streaming.update(&mut world);
        streaming.wait(Duration::from_millis(1));
    }
}

#[test]
fn a_failed_final_neighbour_cannot_finish_an_undecorated_column() {
    let generator = Arc::new(NotingGenerator {
        beside_final: true,
        failing: Some((1, 0)),
        ..Default::default()
    });
    let mut streaming = streamer(&generator, 2);
    let mut world = World::new(BlockStateId(0), 0);
    // The saved neighbours are usable, but generating a stand-in for one of them fails.
    for z in -1..=1 {
        for x in -1..=1 {
            if (x, z) != (0, 0) {
                world.chunks.insert((x, z), Arc::new(Chunk::empty(x, z)));
            }
        }
    }
    for _ in 0..3 {
        assert!(!streaming.load_full_chunk(&mut world, (0, 0)));
        assert!(streaming.load_failed(&world, (0, 0), 0));
        assert!(world.chunks.contains_key(&(1, 0)));
    }
    // A sweep with no requests releases the failed area for a later visit.
    streaming.center = (100, 100);
    let _ = streaming.update(&mut world);
    assert!(!streaming.load_failed(&world, (0, 0), 0));
}
