use super::*;
use horizon_world::registry::BlockStateId;
use std::{sync::atomic::Ordering, time::Duration};

#[test]
fn reload_marks_every_section_of_loaded_lit_columns() {
    let mut world = World::new(BlockStateId(0), 0);
    world.chunks.insert((2, -3), Arc::new(Chunk::empty(2, -3)));
    world.chunks.insert((4, 5), Arc::new(Chunk::empty(4, 5)));
    let lit = FxHashSet::from_iter([(2, -3), (99, 99)]);

    Streaming::mark_loaded_sections_dirty(&mut world, &lit);

    let sections = world.layout().sections() as i32;
    assert_eq!(world.dirty_sections.len(), sections as usize);
    for sy in 0..sections {
        assert!(world.dirty_sections.contains(&(2, sy, -3)));
        assert!(!world.dirty_sections.contains(&(4, sy, 5)));
    }
}

#[test]
fn reload_keeps_existing_work_and_ignores_unloaded_lit_columns() {
    let mut world = World::new(BlockStateId(0), 0);
    world.chunks.insert((4, 5), Arc::new(Chunk::empty(4, 5)));
    world.dirty_sections.insert((4, 3, 5));
    let lit = FxHashSet::from_iter([(99, 99)]);

    Streaming::mark_loaded_sections_dirty(&mut world, &lit);

    assert_eq!(world.dirty_sections.len(), 1);
    assert!(world.dirty_sections.contains(&(4, 3, 5)));
}

#[test]
fn chunk_pos_is_valid_matches_max_chunk_coordinate() {
    assert!(chunk_pos_is_valid(0, 0));
    assert!(chunk_pos_is_valid(
        MAX_CHUNK_COORDINATE,
        -MAX_CHUNK_COORDINATE
    ));
    assert!(chunk_pos_is_valid(
        -MAX_CHUNK_COORDINATE,
        MAX_CHUNK_COORDINATE
    ));
    assert!(!chunk_pos_is_valid(MAX_CHUNK_COORDINATE + 1, 0));
    assert!(!chunk_pos_is_valid(0, -MAX_CHUNK_COORDINATE - 1));
    assert!(!chunk_pos_is_valid(i32::MIN, 0));
    assert!(!chunk_pos_is_valid(0, i32::MAX));
}

#[test]
fn unknown_ticket_survives_one_purge_and_expires_on_the_second() {
    let mut tickets = UnknownTickets::default();
    tickets.add((7, -3));
    tickets.touch_recent((7, -3));
    assert!(tickets.contains((7, -3)));
    assert!(tickets.is_recent((7, -3)));

    // Tick T+1: purge clears recent cache and decrements timeout 1 -> 0, so ticket survives.
    tickets.purge();
    assert!(!tickets.is_recent((7, -3)));
    assert!(tickets.contains((7, -3)));

    // Re-adding resets timeout back to 1, so it survives another purge.
    tickets.add((7, -3));
    tickets.purge();
    assert!(tickets.contains((7, -3)));

    // Next purge decrements 0 -> -1, so the ticket expires.
    tickets.purge();
    assert!(tickets.is_empty());
}

#[test]
fn disabled_radius_streams_only_ticket_areas_without_origin_work() {
    use std::sync::atomic::AtomicUsize;

    struct PortalLevel {
        portals: Vec<(i32, i32)>,
        origin_work: AtomicUsize,
        saved_loads: AtomicUsize,
    }
    impl PortalLevel {
        fn in_saved_portal(&self, x: i32, z: i32) -> bool {
            self.portals
                .iter()
                .any(|&(px, pz)| (x - px).abs().max((z - pz).abs()) <= 5)
        }
    }
    impl ChunkGenerator for PortalLevel {
        type Worker = ();
        fn worker(&self) {}
        fn decorates(&self) -> bool {
            true
        }
        fn load(&self, x: i32, z: i32) -> Option<Chunk> {
            if self.in_saved_portal(x, z) {
                self.saved_loads.fetch_add(1, Ordering::Relaxed);
                let mut chunk = Chunk::empty(x, z);
                chunk.lit = true;
                chunk.light_loaded = true;
                Some(chunk)
            } else {
                if x.abs() <= 16 && z.abs() <= 16 {
                    self.origin_work.fetch_add(1, Ordering::Relaxed);
                }
                None
            }
        }
        fn proto(&self, _: &mut (), x: i32, z: i32) -> Proto {
            if x.abs() <= 16 && z.abs() <= 16 {
                self.origin_work.fetch_add(1, Ordering::Relaxed);
            }
            Box::new((x, z))
        }
        fn finish(&self, proto: Proto) -> Chunk {
            let (x, z) = *proto.downcast::<(i32, i32)>().unwrap();
            let mut chunk = Chunk::empty(x, z);
            chunk.lit = true;
            chunk.light_loaded = true;
            chunk
        }
    }

    // Priority ignores `(0, 0)` when `radius < 0` and extra ticket areas are active,
    // both without an `ExtraCover` (single area) and with one (multiple areas).
    let extra = [((4, 0), 2)];
    let forced = HashSet::new();
    let ranges = Ranges {
        center: (0, 0),
        radius: -1,
        extra: &extra,
        forced: &forced,
        cover: None,
        forced_cover: None,
        band: None,
        alias: &NO_ALIAS,
    };
    assert_eq!(ranges.priority(4, 0), 0);
    assert_eq!(ranges.priority(1, 0), 9);

    let two_areas = [((4, 0), 2), ((20, 0), 2)];
    let cover = ExtraCover::new(&two_areas).expect("two areas build an ExtraCover");
    let covered_ranges = Ranges {
        center: (0, 0),
        radius: -1,
        extra: &two_areas,
        forced: &forced,
        cover: Some(&cover),
        forced_cover: None,
        band: None,
        alias: &NO_ALIAS,
    };
    assert_eq!(covered_ranges.priority(4, 0), 0);
    assert_eq!(covered_ranges.priority(20, 0), 0);
    assert_eq!(covered_ranges.priority(1, 0), 9);

    horizon_threads::jobs::configure(3);
    let (_scratch, context) = worker_fixture();

    let make_dim = |portals: Vec<(i32, i32)>| {
        let generator = Arc::new(PortalLevel {
            portals: portals.clone(),
            origin_work: AtomicUsize::new(0),
            saved_loads: AtomicUsize::new(0),
        });
        let mut streaming = Streaming::new(generator.clone(), context.clone(), 3);
        streaming.mesh = false;
        streaming.radius = -1;
        streaming.center = (0, 0);
        streaming.extra = portals.iter().map(|&p| (p, 2)).collect();
        let world = World::new(BlockStateId(0), 0);
        (generator, streaming, world, portals)
    };

    let mut dims = [
        make_dim(vec![(40, 40), (-35, 30)]),
        make_dim(vec![(30, -30), (-40, -25)]),
    ];
    let ready = |world: &World, portals: &[(i32, i32)]| {
        portals.iter().all(|&(cx, cz)| {
            (cz - 2..=cz + 2).all(|z| {
                (cx - 2..=cx + 2).all(|x| {
                    world.chunks.get(&(x, z)).is_some_and(|c| c.lit)
                        && world.chunks.surrounded((x, z))
                })
            })
        })
    };

    for (_, streaming, world, _) in &mut dims {
        let _ = streaming.update(world);
    }
    let deadline = Instant::now() + Duration::from_secs(10);
    while dims.iter().any(|(_, _, w, p)| !ready(w, p)) {
        assert!(
            Instant::now() < deadline,
            "portal ticket chunks did not finish loading"
        );
        if !dims.iter().any(|(_, s, _, _)| s.has_done()) {
            dims[0].1.wait(Duration::from_millis(1));
        }
        for (_, streaming, world, portals) in &mut dims {
            if !ready(world, portals) {
                let _ = streaming.update(world);
            }
        }
    }

    for (generator, _, world, portals) in &dims {
        assert!(ready(world, portals));
        assert_eq!(
            generator.origin_work.load(Ordering::Relaxed),
            0,
            "radius = -1 must not schedule or generate chunks around (0, 0)"
        );
        assert!(generator.saved_loads.load(Ordering::Relaxed) >= 98);
    }
}

/// A level's save that several streamers write, and one streamer's hold on its chunk (1, 0).
struct SharedLevel {
    /// The block chunk (1, 0) was saved with last.
    saved: std::sync::Mutex<Option<u32>>,
    /// The entities saved for it, apart from its terrain.
    entities: std::sync::Mutex<Vec<horizon_core::nbt::Tag>>,
    hold: std::sync::Mutex<Option<Tenure>>,
    /// Reads of (1, 0) that found what was saved, and wait to hand it over while `closed`.
    read: std::sync::atomic::AtomicUsize,
    closed: std::sync::atomic::AtomicBool,
    /// How often (1, 0) was finished from its proto chunk, which waits while `finish_closed`.
    finished: std::sync::atomic::AtomicUsize,
    finish_closed: std::sync::atomic::AtomicBool,
    /// Whether a look for what somebody saved in (1, 0) fails.
    unreadable: std::sync::atomic::AtomicBool,
    /// The thread that ticks: it reads nothing from the save.
    tick: std::thread::ThreadId,
}
impl SharedLevel {
    fn new(saved: Option<u32>, hold: Option<Tenure>, closed: bool) -> Self {
        Self {
            saved: std::sync::Mutex::new(saved),
            entities: Default::default(),
            hold: std::sync::Mutex::new(hold),
            read: Default::default(),
            closed: std::sync::atomic::AtomicBool::new(closed),
            finished: Default::default(),
            finish_closed: Default::default(),
            unreadable: Default::default(),
            tick: std::thread::current().id(),
        }
    }
    fn wait_while(gate: &std::sync::atomic::AtomicBool) {
        let deadline = std::time::Instant::now() + std::time::Duration::from_secs(20);
        while gate.load(std::sync::atomic::Ordering::SeqCst) && std::time::Instant::now() < deadline
        {
            std::thread::sleep(std::time::Duration::from_millis(1));
        }
    }
}
fn entity(id: &str) -> horizon_core::nbt::Tag {
    horizon_core::nbt::Tag::compound([("id", horizon_core::nbt::Tag::String(id.into()))])
}
impl ChunkGenerator for SharedLevel {
    type Worker = ();
    fn worker(&self) {}
    fn proto(&self, _: &mut (), x: i32, z: i32) -> Proto {
        Box::new((x, z))
    }
    fn finish(&self, proto: Proto) -> Chunk {
        let (x, z) = *proto.downcast::<(i32, i32)>().unwrap();
        let mut chunk = Chunk::empty(x, z);
        if (x, z) == (1, 0) {
            self.finished
                .fetch_add(1, std::sync::atomic::Ordering::SeqCst);
            Self::wait_while(&self.finish_closed);
            chunk.entities.push(entity("placed"));
        }
        chunk
    }
    fn read_entities(&self, chunk: &mut Chunk) {
        let (x, z) = (chunk.x, chunk.z);
        let stored = if (x, z) == (1, 0) {
            self.entities.lock().unwrap().clone()
        } else {
            Vec::new()
        };
        chunk.entities.extend(stored);
    }
    fn load(&self, x: i32, z: i32) -> Option<Chunk> {
        assert_ne!(
            std::thread::current().id(),
            self.tick,
            "a chunk read from the save on the thread that ticks"
        );
        let mut chunk = Chunk::empty(x, z);
        chunk.lit = true;
        chunk.light_loaded = true;
        if (x, z) == (1, 0) {
            let block = *self.saved.lock().unwrap();
            self.read.fetch_add(1, Ordering::SeqCst);
            Self::wait_while(&self.closed);
            chunk.set(0, 64, 0, block?);
        }
        Some(chunk)
    }
    fn load_again(&self, x: i32, z: i32) -> (Option<Chunk>, bool) {
        let unread = (x, z) == (1, 0) && self.unreadable.load(Ordering::SeqCst);
        (self.load(x, z).filter(|_| !unread), unread)
    }
    /// As high as its X.
    fn lod_surface(&self, _: &mut (), x: i32, _z: i32) -> Option<crate::lod::Surface> {
        Some(crate::lod::Surface {
            height: x,
            state: horizon_world::registry::BlockStateId(0),
            water: None,
            biome: 0,
        })
    }
}

/// A streamer of `level` that holds chunk (1, 0) as the level says, and has it asked for.
fn streamer_of(level: &Arc<SharedLevel>) -> Streaming {
    horizon_threads::jobs::configure(3);
    let (_scratch, context) = worker_fixture();
    let mut streaming = Streaming::new(level.clone(), context, 2);
    streaming.mesh = false;
    streaming.radius = -1;
    streaming.extra = vec![((1, 0), 0)];
    let own = level.clone();
    streaming.set_own(Some(Arc::new(move |x, z| {
        if (x, z) == (1, 0) {
            *own.hold.lock().unwrap()
        } else {
            Some(Tenure {
                since: 1,
                open: true,
            })
        }
    })));
    streaming
}

/// A column whose proto chunk is still being made counts as begun, and so do a proto chunk out
/// on a job and a decorated column.
#[test]
fn begun_columns_are_those_generating_the_proto_chunks_and_the_decorated_ones() {
    let mut streaming = streamer_of(&Arc::new(SharedLevel::new(None, None, false)));
    streaming.generating.insert((1, 2));
    streaming.protos.insert((3, 4), None);
    streaming.decorated.insert((5, 6));
    let begun: Vec<_> = streaming.columns_begun().collect();
    assert_eq!(begun, [(1, 2), (3, 4), (5, 6)]);
}

/// On a 5-chunk X repeat the square out to 3 round the origin is stored at X 0..=4, and X 4 only as raw
/// X -1: between two chunks 4 apart.
#[test]
fn an_aliased_square_holds_ground_stored_between_every_fourth_chunk() {
    let mut streaming = streamer_of(&Arc::new(SharedLevel::new(None, None, false)));
    streaming.set_alias(LevelAlias::new(Some(Arc::new(
        horizon_core::chunk_alias::RepeatX(5),
    ))));
    let owns = |column| -> Own {
        Arc::new(move |x, _| {
            (x == column).then_some(Tenure {
                since: 1,
                open: true,
            })
        })
    };
    streaming.set_own(Some(owns(4)));
    assert!(streaming.holds_any((0, 0), 3));
    streaming.set_own(Some(owns(7)));
    assert!(!streaming.holds_any((0, 0), 3));
}

/// The alias a level opens with is the one its chunk map has, so no plan update sees it change.
#[test]
fn far_terrain_follows_the_alias_the_level_opened_with() {
    let mut streaming = streamer_of(&Arc::new(SharedLevel::new(None, None, false)));
    let source = streaming.lod_source();
    streaming.set_alias(LevelAlias::new(Some(Arc::new(
        horizon_core::chunk_alias::RepeatX(5),
    ))));
    // X repeats every 80 blocks.
    let surface = source.sampler().sample(83, 7).unwrap();
    assert_eq!(surface.height, 3);
}

/// Streams a level of `saved` with `hold` on chunk (1, 0) until `until`, then hands the chunk over: the
/// holder before saved it with block 42, and it is this streamer's under `then`. The block it gets.
fn block_after_a_hand_over(
    saved: Option<u32>,
    hold: Option<Tenure>,
    closed: bool,
    until: impl Fn(&Streaming, &SharedLevel) -> bool,
    then: Tenure,
) -> u32 {
    let level = Arc::new(SharedLevel::new(saved, hold, closed));
    let mut streaming = streamer_of(&level);
    let mut world = World::new(BlockStateId(0), 0);
    let deadline = Instant::now() + Duration::from_secs(20);
    while !until(&streaming, &level) {
        assert!(Instant::now() < deadline, "nothing to hand over");
        let _ = streaming.update(&mut world);
        streaming.wait(Duration::from_millis(5));
    }
    assert!(!world.chunks.contains_key(&(1, 0)));
    *level.saved.lock().unwrap() = Some(42);
    *level.hold.lock().unwrap() = Some(then);
    level
        .closed
        .store(false, std::sync::atomic::Ordering::SeqCst);
    while !world.chunks.contains_key(&(1, 0)) {
        assert!(Instant::now() < deadline, "the chunk never came");
        let _ = streaming.update(&mut world);
        streaming.wait(Duration::from_millis(5));
    }
    world.block(16, 64, 0).0
}

/// A read of a chunk that began before the chunk was this streamer's brings what an earlier holder has saved
/// over since: it is read again.
#[test]
fn a_read_from_before_a_hand_over_is_not_used_after_it() {
    let tenure = |since, open| Tenure { since, open };
    for (name, hold, then) in [
        ("somebody else's", None, tenure(3, true)),
        (
            "claimed, still held",
            Some(tenure(3, false)),
            tenure(3, true),
        ),
        ("given up and back", Some(tenure(2, true)), tenure(4, true)),
    ] {
        let started = |_: &Streaming, l: &SharedLevel| l.read.load(Ordering::SeqCst) == 1;
        let got = block_after_a_hand_over(Some(7), hold, true, started, then);
        assert_eq!(got, 42, "{name}");
    }
}

/// The same for a chunk that was not saved yet when this streamer made its proto chunk, for the chunks beside
/// it: finishing that one would undo what was built in the chunk since.
#[test]
fn a_proto_from_before_a_hand_over_does_not_replace_the_chunk_saved_since() {
    let made = |s: &Streaming, _: &SharedLevel| s.protos.contains_key(&(1, 0));
    let then = Tenure {
        since: 3,
        open: true,
    };
    assert_eq!(block_after_a_hand_over(None, None, false, made, then), 42);
}

/// A chunk that changed hands while it was generated is looked for in the save by a worker, and once for each
/// change: what nobody saved is kept as it was generated, and what somebody did is taken instead. The
/// entities saved for it alone join the ones it was generated with, as the last holder left them.
#[test]
fn a_chunk_generated_across_a_hand_over_is_checked_off_the_tick_and_not_generated_again() {
    let held = |since| Some(Tenure { since, open: true });
    for (name, saved, reads) in [("nobody saved it", None, 1), ("somebody did", Some(42), 2)] {
        let level = Arc::new(SharedLevel::new(None, held(2), false));
        level.finish_closed.store(true, Ordering::SeqCst);
        *level.entities.lock().unwrap() = vec![entity("left"), entity("stays")];
        let mut streaming = streamer_of(&level);
        let mut world = World::new(BlockStateId(0), 0);
        let deadline = Instant::now() + Duration::from_secs(20);
        let mut run = |until: &dyn Fn(&World) -> bool| {
            while !until(&world) {
                assert!(Instant::now() < deadline, "{name}: it never came");
                let _ = streaming.update(&mut world);
                streaming.wait(Duration::from_millis(5));
            }
            world.block(16, 64, 0).0
        };
        run(&|_| level.finished.load(Ordering::SeqCst) == 1);
        let before = level.read.load(Ordering::SeqCst);
        *level.hold.lock().unwrap() = held(4);
        level.closed.store(true, Ordering::SeqCst);
        level.finish_closed.store(false, Ordering::SeqCst);
        run(&|_| level.read.load(Ordering::SeqCst) == before + 1);
        *level.entities.lock().unwrap() = vec![entity("stays"), entity("came")];
        // It changes hands once more under that look at the save.
        if saved.is_some() {
            *level.saved.lock().unwrap() = saved;
            *level.hold.lock().unwrap() = held(6);
        }
        level.closed.store(false, Ordering::SeqCst);
        let got = run(&|w| w.chunks.contains_key(&(1, 0)));
        assert_eq!(got, saved.unwrap_or(0), "{name}");
        assert_eq!(level.read.load(Ordering::SeqCst) - before, reads, "{name}");
        assert_eq!(level.finished.load(Ordering::SeqCst), 1, "{name}");
        // `load` above brings no entities with the terrain somebody saved.
        let expected = match saved {
            None => vec![entity("placed"), entity("stays"), entity("came")],
            Some(_) => Vec::new(),
        };
        let got: Vec<_> = std::mem::take(&mut world.loaded_entities)
            .into_iter()
            .filter(|(key, _)| *key == (1, 0))
            .flat_map(|(_, entities)| entities)
            .map(|e| e.into_parts().0)
            .collect();
        assert_eq!(got, expected, "{name}");
    }
}

/// A chunk is a stand-in when the look for what another holder saved in it fails: as it is
/// finished from its proto chunk, and as it is checked after changing hands once finished. It
/// brings only the entities stored for it, not the ones generation placed.
#[test]
fn a_generated_chunk_is_a_stand_in_when_the_look_for_a_saved_one_fails() {
    let held = |since| Some(Tenure { since, open: true });
    for (name, fails_finishing, expected) in [
        ("both read", None, false),
        ("finishing", Some(true), true),
        ("checked after", Some(false), true),
    ] {
        let level = Arc::new(SharedLevel::new(None, held(2), false));
        level.finish_closed.store(true, Ordering::SeqCst);
        level
            .unreadable
            .store(fails_finishing == Some(true), Ordering::SeqCst);
        *level.entities.lock().unwrap() = vec![entity("stored")];
        let mut streaming = streamer_of(&level);
        let mut world = World::new(BlockStateId(0), 0);
        let deadline = Instant::now() + Duration::from_secs(20);
        let mut run = |until: &dyn Fn(&World) -> bool| {
            while !until(&world) {
                assert!(Instant::now() < deadline, "{name}: it never came");
                let _ = streaming.update(&mut world);
                streaming.wait(Duration::from_millis(5));
            }
            world.chunks.get(&(1, 0)).map(|chunk| chunk.stand_in)
        };
        run(&|_| level.finished.load(Ordering::SeqCst) == 1);
        level
            .unreadable
            .store(fails_finishing == Some(false), Ordering::SeqCst);
        // It changes hands while it is finished, so it is looked for once more.
        *level.hold.lock().unwrap() = held(4);
        level.finish_closed.store(false, Ordering::SeqCst);
        let got = run(&|w| w.chunks.contains_key(&(1, 0)));
        assert_eq!(got, Some(expected), "{name}");
        let (_, entities) = (world.loaded_entities.iter())
            .find(|(key, _)| *key == (1, 0))
            .unwrap();
        assert_eq!(entities.len(), if expected { 1 } else { 2 }, "{name}");
    }
}

struct ReleaseGuard {
    release: Arc<(Mutex<bool>, Condvar)>,
}
impl ReleaseGuard {
    fn release(&self) {
        let (lock, cvar) = &*self.release;
        *lock.lock().unwrap() = true;
        cvar.notify_all();
    }
}
impl Drop for ReleaseGuard {
    fn drop(&mut self) {
        self.release();
    }
}

fn block_column_job(entered: &(Mutex<bool>, Condvar), release: &(Mutex<bool>, Condvar)) {
    {
        let (lock, cvar) = entered;
        *lock.lock().unwrap() = true;
        cvar.notify_all();
    }
    let (lock, cvar) = release;
    let mut released = lock.lock().unwrap();
    while !*released {
        released = cvar.wait(released).unwrap();
    }
}

/// Marks generation aborted without draining the queue, so that what is queued next is still
/// there for `abort_generation`. A worker that chose this streamer for a job another one took may
/// yet take one more, and drops it: each gets an empty job, which goes first.
fn hold_queued_jobs(streaming: &mut Streaming) {
    streaming.shared.aborted.store(true, Ordering::SeqCst);
    for _ in 0..horizon_threads::jobs::pool().threads() {
        streaming.submit(None, 0, Job::Free(Vec::new()));
    }
}

fn isolate_column_job(
    streaming: &mut Streaming,
    world: &mut World,
    entered: &(Mutex<bool>, Condvar),
    job: &str,
) {
    let _ = streaming.update(world);

    // Wait until the target job is actively running on a worker thread.
    {
        let (lock, cvar) = entered;
        let mut started = lock.lock().unwrap();
        let deadline = Instant::now() + Duration::from_secs(5);
        while !*started {
            let left = deadline.saturating_duration_since(Instant::now());
            assert!(!left.is_zero(), "{job}(1, 0) did not start in time");
            let (guard, _) = cvar.wait_timeout(started, left).unwrap();
            started = guard;
        }
    }

    // Cancel unstarted sibling jobs still sitting in the queue (required on 1-worker
    // pools where `(1, 0)` occupies the sole worker) and drain any sibling jobs already
    // running on other workers, so `(1, 0)` is the sole in-flight job when released.
    streaming.extra.clear();
    {
        let mut queue = streaming.shared.queue.lock().unwrap();
        for queued in queue.pending.drain() {
            if let Job::Generate(x, z, _) = queued.job {
                streaming.generating.remove(&(x, z));
            }
        }
    }
    let deadline = Instant::now() + Duration::from_secs(5);
    loop {
        let _ = streaming.update(world);
        if streaming.generating.iter().all(|&k| k == (1, 0))
            && streaming.pending() == 0
            && !streaming.has_done()
        {
            break;
        }
        assert!(
            Instant::now() < deadline,
            "neighbor jobs did not drain before releasing {job}(1, 0)"
        );
        streaming.wait(Duration::from_millis(5));
    }
}

#[test]
fn receive_generated_ignores_stale_disk_chunk_adopted_while_in_flight() {
    use horizon_core::nbt::Tag;
    use std::sync::atomic::AtomicBool;

    struct GatedLoad {
        entered: Arc<(Mutex<bool>, Condvar)>,
        release: Arc<(Mutex<bool>, Condvar)>,
        finished: Arc<AtomicBool>,
    }
    impl ChunkGenerator for GatedLoad {
        type Worker = ();
        fn worker(&self) {}
        fn proto(&self, _: &mut (), x: i32, z: i32) -> Proto {
            Box::new((x, z))
        }
        fn finish(&self, proto: Proto) -> Chunk {
            let (x, z) = *proto.downcast::<(i32, i32)>().unwrap();
            Chunk::empty(x, z)
        }
        fn load(&self, x: i32, z: i32) -> Option<Chunk> {
            if (x, z) == (1, 0) {
                block_column_job(&self.entered, &self.release);
                let mut stale = Chunk::empty(1, 0);
                stale.set(0, 64, 0, 99);
                stale
                    .block_entities
                    .push(((16, 64, 0), crate::containers::BlockEntity::Chest(vec![])));
                stale
                    .entities
                    .push(Tag::compound([("id", Tag::String("minecraft:pig".into()))]));
                stale.lit = true;
                stale.light_loaded = true;
                self.finished.store(true, Ordering::Release);
                return Some(stale);
            }
            let mut chunk = Chunk::empty(x, z);
            chunk.lit = true;
            chunk.light_loaded = true;
            Some(chunk)
        }
    }

    horizon_threads::jobs::configure(3);
    let (_scratch, context) = worker_fixture();

    let entered = Arc::new((Mutex::new(false), Condvar::new()));
    let release = Arc::new((Mutex::new(false), Condvar::new()));
    let finished = Arc::new(AtomicBool::new(false));
    let generator = Arc::new(GatedLoad {
        entered: entered.clone(),
        release: release.clone(),
        finished: finished.clone(),
    });
    let owns_one = Arc::new(AtomicBool::new(false));
    let owns_one_cb = owns_one.clone();

    let mut streaming = Streaming::new(generator, context, 2);
    // Declared after `streaming` so unwind always opens `release` before
    // `Streaming`'s `Registration::drop` waits on worker threads.
    let release_guard = ReleaseGuard {
        release: release.clone(),
    };
    streaming.mesh = false;
    streaming.radius = -1;
    streaming.center = (0, 0);
    streaming.extra = vec![((1, 0), 0)];
    streaming.set_own(Some(Arc::new(move |x, _| {
        (x <= 0 || owns_one_cb.load(Ordering::Acquire)).then_some(Tenure {
            since: 1,
            open: true,
        })
    })));

    let mut world = World::new(BlockStateId(0), 0);
    isolate_column_job(&mut streaming, &mut world, &entered, "load");

    // Simulate `absorb_region`: live column `(1, 0)` is installed and adopted,
    // `(1, 0)` stays in range, and ownership flips to this region while `load(1, 0)`
    // is still in flight.
    streaming.extra = vec![((1, 0), 0)];
    let mut live_chunk = Chunk::empty(1, 0);
    live_chunk.set(0, 64, 0, 42);
    live_chunk.lit = true;
    live_chunk.light_loaded = true;
    let live = Arc::new(live_chunk);
    world.chunks.insert((1, 0), live.clone());
    world.block_entities.insert(
        (16, 64, 0),
        crate::containers::BlockEntity::Chest(vec![None; 27]),
    );
    streaming.adopt_columns(std::iter::once(&live));
    owns_one.store(true, Ordering::Release);
    assert!(streaming.generating.is_empty());
    assert!(!streaming.has_done());

    // Release the stale disk load; since it is the sole in-flight job, `has_done()`
    // guarantees `Done::Generated(1, 0)` is queued for the next `update`.
    release_guard.release();
    let deadline = Instant::now() + Duration::from_secs(5);
    while !finished.load(Ordering::Acquire) || !streaming.has_done() {
        assert!(
            Instant::now() < deadline,
            "stale Done::Generated(1, 0) did not arrive in time"
        );
        streaming.wait(Duration::from_millis(5));
    }
    let _ = streaming.update(&mut world);

    assert!(finished.load(Ordering::Acquire));
    assert!(
        world.loaded_entities.is_empty(),
        "stale disk chunk must not queue duplicate entities: {:?}",
        world.loaded_entities
    );
    assert_eq!(
        world.block(16, 64, 0),
        BlockStateId(42),
        "live adopted chunk block must not be overwritten by stale disk chunk"
    );
    assert!(
        matches!(
            world.block_entities.get(&(16, 64, 0)),
            Some(crate::containers::BlockEntity::Chest(slots)) if slots.len() == 27
        ),
        "live adopted block entity must not be overwritten by stale disk chunk"
    );
}

#[test]
fn done_proto_ignores_column_adopted_while_in_flight() {
    use std::sync::atomic::AtomicBool;

    struct GatedProto {
        entered: Arc<(Mutex<bool>, Condvar)>,
        release: Arc<(Mutex<bool>, Condvar)>,
        finished: Arc<AtomicBool>,
    }
    impl ChunkGenerator for GatedProto {
        type Worker = ();
        fn worker(&self) {}
        fn proto(&self, _: &mut (), x: i32, z: i32) -> Proto {
            if (x, z) == (1, 0) {
                block_column_job(&self.entered, &self.release);
                self.finished.store(true, Ordering::Release);
            }
            Box::new((x, z))
        }
        fn finish(&self, proto: Proto) -> Chunk {
            let (x, z) = *proto.downcast::<(i32, i32)>().unwrap();
            Chunk::empty(x, z)
        }
    }

    horizon_threads::jobs::configure(3);
    let (_scratch, context) = worker_fixture();

    let entered = Arc::new((Mutex::new(false), Condvar::new()));
    let release = Arc::new((Mutex::new(false), Condvar::new()));
    let finished = Arc::new(AtomicBool::new(false));
    let generator = Arc::new(GatedProto {
        entered: entered.clone(),
        release: release.clone(),
        finished: finished.clone(),
    });

    let mut streaming = Streaming::new(generator, context, 2);
    // Declared after `streaming` so unwind always opens `release` before
    // `Streaming`'s `Registration::drop` waits on worker threads.
    let release_guard = ReleaseGuard {
        release: release.clone(),
    };
    streaming.mesh = false;
    streaming.radius = -1;
    streaming.center = (0, 0);
    streaming.extra = vec![((1, 0), 0)];

    let mut world = World::new(BlockStateId(0), 0);
    isolate_column_job(&mut streaming, &mut world, &entered, "proto");

    // Adopt `(1, 0)` into `world.chunks` while its proto generation is in flight,
    // keeping `(1, 0)` in range so only the `world.chunks` guard drops `Done::Proto`.
    streaming.extra = vec![((1, 0), 0)];
    let mut live_chunk = Chunk::empty(1, 0);
    live_chunk.lit = true;
    live_chunk.light_loaded = true;
    let live = Arc::new(live_chunk);
    world.chunks.insert((1, 0), live.clone());
    streaming.adopt_columns(std::iter::once(&live));
    assert!(streaming.generating.is_empty());
    assert!(!streaming.has_done());

    // Release `proto(1, 0)` and drain its `Done::Proto` result.
    release_guard.release();
    let deadline = Instant::now() + Duration::from_secs(5);
    while !finished.load(Ordering::Acquire) || !streaming.has_done() {
        assert!(
            Instant::now() < deadline,
            "stale Done::Proto(1, 0) did not arrive in time"
        );
        streaming.wait(Duration::from_millis(5));
    }
    let _ = streaming.update(&mut world);

    assert!(finished.load(Ordering::Acquire));
    assert!(
        !streaming.protos.contains_key(&(1, 0)),
        "stale Done::Proto for an already-adopted column must not enter streaming.protos"
    );
    assert!(!streaming.light_views.contains_key(&(1, 0)));
    assert!(!streaming.generating.contains(&(1, 0)));
}

#[test]
fn shrink_to_fit_releases_generation_plan_foreign_and_failed() {
    struct NoopGen;
    impl ChunkGenerator for NoopGen {
        type Worker = ();
        fn worker(&self) {}
        fn proto(&self, _: &mut (), x: i32, z: i32) -> Proto {
            Box::new((x, z))
        }
        fn finish(&self, proto: Proto) -> Chunk {
            let (x, z) = *proto.downcast::<(i32, i32)>().unwrap();
            Chunk::empty(x, z)
        }
    }

    let (_scratch, context) = worker_fixture();
    let mut streaming = Streaming::new(Arc::new(NoopGen), context, 1);

    for i in 0..1024 {
        streaming.generation_scan.plan.push((i64::from(i), i, 0));
        streaming.foreign.insert((i, 0));
        streaming.failed.insert((i, 1));
    }
    streaming.generation_scan.exhausted = true;
    streaming.foreign.clear();
    streaming.failed.clear();
    streaming
        .decoration_order
        .reassign((0, 0), 16, &LevelAlias::NONE, |_, _| false);
    streaming.decoration_order.retain(|_, _| false);

    let plan_cap = streaming.generation_scan.plan.capacity();
    let foreign_cap = streaming.foreign.capacity();
    let failed_cap = streaming.failed.capacity();
    assert!(plan_cap >= 1024);
    assert!(foreign_cap >= 1024);
    assert!(failed_cap >= 1024);

    streaming.shrink_to_fit();

    assert_eq!(streaming.generation_scan.plan.capacity(), 0);
    assert_eq!(streaming.generation_scan.next, 0);
    assert!(streaming.foreign.capacity() < foreign_cap);
    assert!(streaming.failed.capacity() < failed_cap);
}

#[test]
fn a_streamer_and_its_forks_keep_one_generator_worker_per_pool_worker() {
    /// The thread each generator worker was made on: a pool worker is one thread.
    #[derive(Default)]
    struct Made(std::sync::Mutex<Vec<std::thread::ThreadId>>);
    impl ChunkGenerator for Made {
        type Worker = ();
        fn worker(&self) {
            self.0.lock().unwrap().push(std::thread::current().id());
        }
        fn proto(&self, _: &mut (), x: i32, z: i32) -> Proto {
            Box::new((x, z))
        }
        fn finish(&self, _: Proto) -> Chunk {
            Chunk::empty(0, 0)
        }
        fn load(&self, x: i32, z: i32) -> Option<Chunk> {
            Some(Chunk::empty(x, z))
        }
    }
    let (_scratch, context) = worker_fixture();
    let generator = Arc::new(Made::default());
    let mut level = Streaming::new(generator.clone(), context, 2);
    level.mesh = false;
    level.radius = 3;
    let regions: Vec<_> = (0..8).map(|_| level.fork()).collect();
    for mut streaming in regions {
        let mut world = World::new(BlockStateId(0), 0);
        let deadline = std::time::Instant::now() + Duration::from_secs(30);
        while !world.chunks.contains_key(&(3, 3)) || !world.chunks.contains_key(&(-3, -3)) {
            assert!(std::time::Instant::now() < deadline, "columns not loaded");
            let _ = streaming.update(&mut world);
            std::thread::sleep(Duration::from_millis(1));
        }
    }
    let made = generator.0.lock().unwrap();
    let threads: std::collections::HashSet<_> = made.iter().collect();
    assert_eq!(made.len(), threads.len(), "{made:?}");
}

#[test]
fn decorated_mark_of_a_column_that_left_the_world_is_dropped_on_the_next_update() {
    struct NoopGen;
    impl ChunkGenerator for NoopGen {
        type Worker = ();
        fn worker(&self) {}
        fn proto(&self, _: &mut (), x: i32, z: i32) -> Proto {
            Box::new((x, z))
        }
        fn finish(&self, proto: Proto) -> Chunk {
            let (x, z) = *proto.downcast::<(i32, i32)>().unwrap();
            Chunk::empty(x, z)
        }
    }
    let (_scratch, context) = worker_fixture();
    let mut streaming = Streaming::new(Arc::new(NoopGen), context, 1);
    streaming.mesh = false;
    streaming.radius = -1;
    streaming.center = (0, 0);
    streaming.extra = vec![((40, 40), 0)];
    let mut world = World::new(BlockStateId(0), 0);
    world
        .chunks
        .insert((40, 40), Arc::new(Chunk::empty(40, 40)));
    streaming.decorated.insert((40, 40));
    // Several quiet updates: the column is resident, so its mark stays.
    for _ in 0..3 {
        let _ = streaming.update(&mut world);
        assert!(streaming.decorated.contains(&(40, 40)));
    }
    // The column leaves the world without the streamer being told.
    streaming.extra.clear();
    world.chunks.remove(&(40, 40));
    let _ = streaming.update(&mut world);
    assert!(!streaming.decorated.contains(&(40, 40)));
}

/// A world can close with one decoration's result not taken yet, another running and a third
/// queued, and what earlier ones wrote sits in the proto chunks those hold. The save takes the
/// results of the two that started, and the third's proto chunks as they are. A crash stop and an
/// abandoned load wait for nothing.
#[test]
fn a_save_after_abort_has_the_proto_chunks_decorations_held() {
    type Writes = ((i32, i32), Vec<(i32, i32)>);
    struct Decorating {
        entered: Arc<(Mutex<bool>, Condvar)>,
        release: Arc<(Mutex<bool>, Condvar)>,
    }
    impl ChunkGenerator for Decorating {
        type Worker = ();
        fn worker(&self) {}
        fn proto(&self, _: &mut (), x: i32, z: i32) -> Proto {
            Box::new(((x, z), Vec::<(i32, i32)>::new()))
        }
        fn decorate(&self, _: &mut (), region: &mut [Proto; 9]) {
            let at = region[4].downcast_ref::<Writes>().unwrap().0;
            if at == (2, 0) {
                block_column_job(&self.entered, &self.release);
            }
            for proto in region {
                proto.downcast_mut::<Writes>().unwrap().1.push(at);
            }
        }
        fn finish(&self, _: Proto) -> Chunk {
            unreachable!()
        }
    }
    /// A decoration of `centre` on its way, as `update` sends one out. `earlier` wrote into its
    /// western column.
    fn send_out(streaming: &mut Streaming, centre: (i32, i32), earlier: (i32, i32)) {
        let region: [Proto; 9] = std::array::from_fn(|i| {
            let key = (centre.0 + i as i32 % 3 - 1, i as i32 / 3 - 1);
            let mut writes = Vec::new();
            if i % 3 == 0 {
                writes.push(earlier);
                streaming.written.insert(key);
            }
            streaming.protos.insert(key, None);
            Box::new((key, writes)) as Proto
        });
        streaming.decorating += 1;
        let job = Job::Decorate(centre.0, centre.1, Box::new(region), Vec::new());
        streaming.submit(Some(centre), 1, job);
    }
    horizon_threads::jobs::configure(3);
    let (_scratch, context) = worker_fixture();
    for stop in ["close", "crash", "abandon"] {
        let entered = Arc::new((Mutex::new(false), Condvar::new()));
        let release = Arc::new((Mutex::new(false), Condvar::new()));
        let generator = Arc::new(Decorating {
            entered: entered.clone(),
            release: release.clone(),
        });
        let mut streaming = Streaming::new(generator, context.clone(), 2);
        let release_guard = ReleaseGuard {
            release: release.clone(),
        };
        let mut world = World::new(BlockStateId(0), 0);

        // One whose result waits to be taken, then one that a worker is still running.
        send_out(&mut streaming, (8, 0), (6, 0));
        let started = std::time::Instant::now();
        while !streaming.shared.done.has_pending() {
            assert!(started.elapsed() < Duration::from_secs(10));
            std::thread::yield_now();
        }
        send_out(&mut streaming, (2, 0), (0, 0));
        let (lock, cvar) = &*entered;
        let (running, _) = cvar
            .wait_timeout_while(lock.lock().unwrap(), Duration::from_secs(10), |on| !*on)
            .unwrap();
        assert!(*running);
        drop(running);
        // No worker takes a decoration from now on: the third stays queued.
        hold_queued_jobs(&mut streaming);
        send_out(&mut streaming, (5, 0), (3, 0));

        match stop {
            "close" => streaming.abort_generation(),
            "crash" => streaming.abort_generation_for_a_crash(),
            _ => streaming.abandon_generation(),
        }
        // Dropping and closing both abort: a second time must change nothing.
        streaming.abort_generation();
        // After a crash or an abandoned load nothing releases the running one.
        let releasing = (stop == "close").then(|| {
            let release = release.clone();
            std::thread::spawn(move || {
                std::thread::sleep(Duration::from_millis(100));
                ReleaseGuard { release }.release();
            })
        });
        let deadline = std::time::Instant::now() + Duration::from_secs(10);
        let SaveStep::Protos(saved) = streaming.prepare_save(&mut world, true, deadline) else {
            panic!("no proto chunks to save")
        };
        assert!(std::time::Instant::now() < deadline, "{stop}");
        assert!(!streaming.decorated.contains(&(5, 0)));
        let Some(releasing) = releasing else {
            release_guard.release();
            continue;
        };
        releasing.join().unwrap();

        let saved: std::collections::BTreeMap<_, _> = saved
            .into_iter()
            .map(|save| (save.pos, save.proto.downcast::<Writes>().unwrap().1))
            .collect();
        let mut expected = std::collections::BTreeMap::new();
        for z in -1..=1 {
            // The running one and the finished one.
            expected.insert((1, z), vec![(0, 0), (2, 0)]);
            expected.extend([((2, z), vec![(2, 0)]), ((3, z), vec![(2, 0)])]);
            expected.insert((7, z), vec![(6, 0), (8, 0)]);
            expected.extend([((8, z), vec![(8, 0)]), ((9, z), vec![(8, 0)])]);
            // The queued one never ran: what was written before it comes back as it was.
            expected.insert((4, z), vec![(3, 0)]);
        }
        assert_eq!(saved, expected);
        assert!(streaming.decorated.contains(&(2, 0)));
        assert!(streaming.decorated.contains(&(8, 0)));
        assert_eq!(streaming.decorating, 0);
    }
}

/// Columns being finished, checked and read for light as a world closes, whether their job is
/// queued, running or its result not taken yet: the save ends up holding every one. A crash stop
/// and an abandoned load wait for none.
#[test]
fn a_save_after_abort_has_the_columns_other_jobs_held() {
    type Marked = ((i32, i32), u32);
    struct Holding {
        entered: Arc<(Mutex<bool>, Condvar)>,
        release: Arc<(Mutex<bool>, Condvar)>,
    }
    impl ChunkGenerator for Holding {
        type Worker = ();
        fn worker(&self) {}
        fn proto(&self, _: &mut (), x: i32, z: i32) -> Proto {
            Box::new(((x, z), 0_u32))
        }
        fn finish(&self, proto: Proto) -> Chunk {
            let (at, mark) = *proto.downcast::<Marked>().unwrap();
            if at == (0, 0) {
                block_column_job(&self.entered, &self.release);
            }
            marked(at, mark)
        }
        fn light_view(&self, proto: &Proto) -> Option<Chunk> {
            if proto.downcast_ref::<Marked>().unwrap().0 == (0, 0) {
                block_column_job(&self.entered, &self.release);
            }
            None
        }
    }
    fn marked((x, z): (i32, i32), mark: u32) -> Chunk {
        let mut chunk = Chunk::empty(x, z);
        chunk.set(0, 64, 0, mark);
        chunk.generated = true;
        chunk.fresh = true;
        chunk
    }
    fn finish(streaming: &mut Streaming, at: (i32, i32), mark: u32, shared: bool) {
        streaming.finishing.insert(at);
        let read = streaming.read_under(at.0, at.1);
        let job = Job::Finish(Box::new((at, mark)), at, read, shared);
        streaming.submit(Some(at), 0, job);
    }
    fn view(streaming: &mut Streaming, at: (i32, i32), mark: u32) {
        streaming.protos.insert(at, None);
        streaming.written.insert(at);
        streaming.viewing.insert(at);
        let job = Job::LightView(at.0, at.1, Box::new((at, mark)));
        streaming.submit(Some(at), 0, job);
    }
    horizon_threads::jobs::configure(3);
    let (_scratch, context) = worker_fixture();
    for running in ["finish", "view"] {
        for stop in ["close", "crash", "abandon"] {
            let entered = Arc::new((Mutex::new(false), Condvar::new()));
            let release = Arc::new((Mutex::new(false), Condvar::new()));
            let generator = Arc::new(Holding {
                entered: entered.clone(),
                release: release.clone(),
            });
            let mut streaming = Streaming::new(generator, context.clone(), 2);
            streaming.mesh = false;
            streaming.radius = -1;
            streaming.center = (1000, 1000);
            let release_guard = ReleaseGuard {
                release: release.clone(),
            };
            let mut world = World::new(BlockStateId(0), 0);

            // Results waiting to be taken, then a job a worker is still running.
            finish(&mut streaming, (4, 0), 4, false);
            view(&mut streaming, (6, 0), 6);
            let started = std::time::Instant::now();
            while streaming.shared.done.done.lock().unwrap().len() < 2 {
                assert!(started.elapsed() < Duration::from_secs(10));
                std::thread::yield_now();
            }
            if running == "finish" {
                finish(&mut streaming, (0, 0), 1, false);
            } else {
                view(&mut streaming, (0, 0), 1);
            }
            let (lock, cvar) = &*entered;
            let (on, _) = cvar
                .wait_timeout_while(lock.lock().unwrap(), Duration::from_secs(10), |on| !*on)
                .unwrap();
            assert!(*on);
            drop(on);
            // A result whose column changed hands: the save that takes it asks for a check.
            streaming.finishing.insert((20, 0));
            let late = Done::Generated(marked((20, 0), 20), Some(0));
            streaming.shared.done.send(late);
            // No worker takes these before the abort, which drains them. Nothing that still runs
            // after one is queued with them, or the worker it wakes could drop them instead.
            hold_queued_jobs(&mut streaming);
            finish(&mut streaming, (8, 0), 8, false);
            view(&mut streaming, (10, 0), 10);
            streaming.abort_generation();
            // These run whether a worker takes them before or after the next abort.
            finish(&mut streaming, (12, 0), 12, true);
            streaming.finishing.insert((16, 0));
            let read = streaming.read_under(16, 0);
            streaming.submit(Some((16, 0)), 0, Job::Recheck(marked((16, 0), 16), read));

            match stop {
                "close" => streaming.abort_generation(),
                "crash" => streaming.abort_generation_for_a_crash(),
                _ => streaming.abandon_generation(),
            }
            streaming.abort_generation();
            let releasing = (stop == "close").then(|| {
                let release = release.clone();
                std::thread::spawn(move || {
                    std::thread::sleep(Duration::from_millis(100));
                    ReleaseGuard { release }.release();
                })
            });
            let deadline = std::time::Instant::now() + Duration::from_secs(10);
            let mut full = std::collections::BTreeMap::new();
            let protos = loop {
                match streaming.prepare_save(&mut world, true, deadline) {
                    SaveStep::Full(chunk) => {
                        full.insert(chunk.x, chunk.get(0, 64, 0));
                    }
                    SaveStep::Protos(protos) => break protos,
                    SaveStep::Pending => unreachable!(),
                }
            };
            assert!(std::time::Instant::now() < deadline, "{running} {stop}");
            let Some(releasing) = releasing else {
                release_guard.release();
                continue;
            };
            releasing.join().unwrap();

            let protos: std::collections::BTreeMap<_, _> = protos
                .into_iter()
                .map(|save| (save.pos.0, save.proto.downcast::<Marked>().unwrap().1))
                .collect();
            let mut expected_full = std::collections::BTreeMap::from([
                // Not taken yet, shared, queued to be checked, checked during the save.
                (4, 4),
                (12, 12),
                (16, 16),
                (20, 20),
            ]);
            // The queued column to finish and the ones read for light stay proto chunks.
            let mut expected_protos = std::collections::BTreeMap::from([(6, 6), (8, 8), (10, 10)]);
            if running == "finish" {
                expected_full.insert(0, 1);
            } else {
                expected_protos.insert(0, 1);
            }
            assert_eq!(
                (full, protos),
                (expected_full, expected_protos),
                "{running}"
            );
            assert!(streaming.finishing.is_empty() && streaming.viewing.is_empty());
        }
    }
}

/// After an abort no worker runs a new decoration, finishing or light view, so nothing hands one
/// a proto chunk: the save still holds them all.
#[test]
fn nothing_takes_a_proto_chunk_after_an_abort() {
    struct Plain;
    impl ChunkGenerator for Plain {
        type Worker = ();
        fn worker(&self) {}
        fn decorates(&self) -> bool {
            true
        }
        fn proto(&self, _: &mut (), x: i32, z: i32) -> Proto {
            Box::new((x, z))
        }
        fn finish(&self, _: Proto) -> Chunk {
            unreachable!()
        }
    }
    horizon_threads::jobs::configure(3);
    let (_scratch, context) = worker_fixture();
    for stage in ["decorate", "finish", "light"] {
        let mut streaming = Streaming::new(Arc::new(Plain), context.clone(), 2);
        streaming.mesh = false;
        streaming.radius = 1;
        let mut world = World::new(BlockStateId(0), 0);
        for z in -3..=3 {
            for x in -3..=3 {
                streaming.protos.insert((x, z), Some(Box::new((x, z))));
                streaming.written.insert((x, z));
                if stage != "decorate" {
                    streaming.decorated.insert((x, z));
                }
            }
        }
        streaming.abort_generation();
        if stage == "light" {
            streaming.radius = -1;
            streaming.center = (1000, 1000);
            for (x, z) in [(-1, -1), (0, -1), (1, -1), (-1, 0), (0, 0)] {
                streaming.protos.remove(&(x, z));
                world.chunks.insert((x, z), Arc::new(Chunk::empty(x, z)));
            }
            assert!(streaming.light_region::<3>(&world, 0, 0).is_none());
        } else {
            for _ in 0..4 {
                let _ = streaming.update(&mut world);
            }
        }
        assert_eq!(streaming.decorating, 0, "{stage}");
        assert!(streaming.finishing.is_empty() && streaming.viewing.is_empty());
        let held = streaming.protos.len();
        let started = std::time::Instant::now();
        let deadline = started + Duration::from_secs(5);
        let SaveStep::Protos(saved) = streaming.prepare_save(&mut world, true, deadline) else {
            panic!("no proto chunks to save")
        };
        assert!(std::time::Instant::now() < deadline, "{stage}");
        assert_eq!(saved.len(), held, "{stage}");
        assert!(held >= 44, "{stage}");
    }
}
