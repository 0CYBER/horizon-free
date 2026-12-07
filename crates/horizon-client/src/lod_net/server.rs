//! The server side of `horizon:lod`: what each request gets
//! ([`Service::request`]), the background threads that sample the tiles
//! admitted, every player in turn, and the replies they hand back to the game
//! thread ([`Service::deliver`]), which sends them with its own packets. A
//! tile sampled once answers every player who asks for it next (`cache`), and
//! one being sampled answers the players who ask meanwhile: no two threads
//! sample a tile at once.
use super::{
    Bucket, IN_FLIGHT, MAX_DISTANCE, Offer, PER_SECOND, Request, SIDE,
    cache::{self, TileCache},
    encode_tile, refusal, reply,
    timing::{self, Worked},
};
use crate::streaming::{LodSampler, LodSource};
use std::{
    collections::{HashMap, VecDeque},
    panic::{AssertUnwindSafe, catch_unwind},
    sync::{Arc, Condvar, Mutex, MutexGuard, PoisonError},
    thread,
    time::Instant,
};

/// Tiles the server lets a player ask for at once, past [`PER_SECOND`]: the
/// network bunches requests the client spaced out.
const SERVER_BURST: f64 = 4.0 * PER_SECOND as f64;
/// Requests a Horizon client never sends (unreadable, or past the offer's
/// rate) a player may make before they are disconnected.
pub const STRIKES: u32 = 64;

/// The most sampling threads. Measured on 12 logical CPUs (6 cores) with 10
/// players asking at once, the fill time and the ticks' MSPT over a server
/// asking for no far terrain: 1 thread 240 s, +0.4 ms; 2 threads 123 s,
/// +0.7 ms; 3 threads 89 to 96 s, +1.0 to +2.1 ms; 4 threads 75 s, +2.5 ms.
const MAX_WORKERS: usize = 3;
/// The variable that sets the number of sampling threads (1 to [`MAX_WORKERS`]).
const WORKERS_VARIABLE: &str = "HORIZON_FAR_WORKERS";

/// How many threads sample: a sixth of the logical CPUs (a thread takes a
/// core's worth from the ticks, the world's chunks and the connections, and
/// shares it with its hyperthread), 1 to [`MAX_WORKERS`], or what
/// [`WORKERS_VARIABLE`] says.
fn default_workers() -> usize {
    let asked = std::env::var(WORKERS_VARIABLE)
        .ok()
        .and_then(|v| v.trim().parse::<usize>().ok());
    asked
        .unwrap_or_else(|| horizon_threads::available_parallelism().map_or(1, |n| n.get() / 6))
        .clamp(1, MAX_WORKERS)
}

/// One player's limits at the server.
struct Player {
    bucket: Bucket,
    /// Requests admitted whose reply the player's connection hasn't taken.
    in_flight: usize,
    strikes: u32,
}

/// What a request gets.
#[derive(Debug, PartialEq, Eq)]
pub enum Verdict {
    /// Sampled: [`Service::push`] it.
    Serve(Request),
    /// Answered at once with this refusal: out of reach, in a level with no
    /// far terrain, or every slot taken.
    Refuse(Vec<u8>),
    /// Not answered: unreadable, or past the rate. A strike.
    Ignore,
    /// Too many strikes: disconnect the player.
    Kick,
}

/// How [`Service::deliver`]'s connection took a reply.
pub enum Delivery {
    Sent,
    /// Its backlog is long: the reply waits for the next delivery.
    Busy,
    /// The player left.
    Gone,
}

/// The server's far terrain: what each request gets ([`Self::request`]), and
/// the threads that sample the tiles admitted.
pub struct Service {
    pub distance: u32,
    players: HashMap<u32, Player>,
    biome_names: Arc<Vec<String>>,
    pool: Option<Pool>,
    /// Sampling threads the pool starts with.
    workers: usize,
    /// Replies the pool finished, waiting for their connection.
    ready: VecDeque<Completed>,
    /// Where the time goes, logged while `HORIZON_FAR_TIMING` is set.
    report: timing::Report,
    timing: bool,
}
/// A tile admitted, waiting for a sampling thread.
pub struct Job {
    pub conn: u32,
    /// The level's id: its sampler is kept.
    pub level: String,
    pub source: Arc<dyn LodSource>,
    pub request: Request,
}

struct Completed {
    conn: u32,
    level: String,
    data: Vec<u8>,
    /// When the job was pushed, and when its reply was ready.
    queued: Instant,
    finished: Instant,
}

impl Service {
    pub fn new(distance: u32, biome_names: Vec<String>) -> Self {
        Self::with_workers(distance, biome_names, default_workers())
    }
    /// A service sampling with `workers` threads.
    pub fn with_workers(distance: u32, biome_names: Vec<String>, workers: usize) -> Self {
        Self {
            distance: distance.min(MAX_DISTANCE),
            players: HashMap::new(),
            biome_names: Arc::new(biome_names),
            pool: None,
            workers: workers.max(1),
            ready: VecDeque::new(),
            report: timing::Report::starting_at(Instant::now()),
            timing: timing::enabled(),
        }
    }
    /// The offer Horizon clients hear.
    pub fn offer(&self) -> Offer {
        Offer::new(self.distance)
    }
    /// What `conn`'s request `data` gets from a player at `position`, in a
    /// level with far terrain when `open`. Every
    /// request takes a token, refused or not; one with no token left, or
    /// unreadable, is a strike. A served one holds a slot until its reply
    /// leaves ([`Self::deliver`]).
    pub fn request(
        &mut self,
        conn: u32,
        data: &[u8],
        position: [f64; 3],
        open: bool,
        now: Instant,
    ) -> Verdict {
        let player = self.players.entry(conn).or_insert_with(|| Player {
            bucket: Bucket::new(f64::from(PER_SECOND), SERVER_BURST, now),
            in_flight: 0,
            strikes: 0,
        });
        // The token goes first, so an unreadable request is charged too.
        let token = player.bucket.take(now);
        let request = match Request::decode(data) {
            Ok(request) if token => request,
            _ => {
                self.report.ignored += 1;
                player.strikes += 1;
                return if player.strikes >= STRIKES {
                    Verdict::Kick
                } else {
                    Verdict::Ignore
                };
            }
        };
        if player.in_flight >= IN_FLIGHT as usize {
            self.report.full += 1;
            return Verdict::Refuse(refusal(request.id));
        }
        if !open || !request.allowed(self.distance, position) {
            self.report.refused += 1;
            return Verdict::Refuse(refusal(request.id));
        }
        player.in_flight += 1;
        Verdict::Serve(request)
    }
    /// Forget the players for whom `keep` is false (they left).
    pub fn retain(&mut self, keep: impl Fn(u32) -> bool) {
        self.players.retain(|&conn, _| keep(conn));
    }
    pub fn players(&self) -> usize {
        self.players.len()
    }
    /// Queue a served tile: the threads start with the first.
    pub fn push(&mut self, job: Job) {
        let names = self.biome_names.clone();
        let workers = self.workers;
        let pool = self.pool.get_or_insert_with(|| Pool::start(names, workers));
        pool.shared.push(job, Instant::now());
    }
    /// Hands the finished replies to `send`, on the game thread, so they
    /// keep their place among the game's packets. A reply its connection
    /// is too busy for waits; one taken frees its player's slot.
    pub fn deliver(&mut self, mut send: impl FnMut(u32, &mut Vec<u8>) -> Delivery) {
        self.deliver_in_level(|conn, _, data| send(conn, data));
    }

    /// Also supplies the level sampled by the worker, so the game can recheck the
    /// player's current dimension and terrain view before sending the reply.
    pub fn deliver_in_level(&mut self, mut send: impl FnMut(u32, &str, &mut Vec<u8>) -> Delivery) {
        if let Some(pool) = &self.pool {
            self.ready.extend(lock(&pool.shared.done).drain(..));
        }
        let players = &mut self.players;
        let report = &mut self.report;
        let now = Instant::now();
        self.ready.retain_mut(
            |reply| match send(reply.conn, &reply.level, &mut reply.data) {
                Delivery::Sent => {
                    if let Some(p) = players.get_mut(&reply.conn) {
                        p.in_flight = p.in_flight.saturating_sub(1);
                    }
                    report
                        .tick
                        .add(now.saturating_duration_since(reply.finished));
                    report
                        .total
                        .add(now.saturating_duration_since(reply.queued));
                    false
                }
                Delivery::Busy => {
                    report.busy += 1;
                    true
                }
                Delivery::Gone => false,
            },
        );
        if self.timing {
            let pool = self.pool.as_ref();
            let workers = self.workers;
            self.report.log_if_due(now, workers, || {
                pool.map_or_else(Worked::default, |p| {
                    std::mem::take(&mut *lock(&p.shared.worked))
                })
            });
        }
    }
    /// What the threads did since the timing summary last took it.
    #[cfg(test)]
    fn worked(&self) -> Worked {
        self.pool
            .as_ref()
            .map_or_else(Worked::default, |p| *lock(&p.shared.worked))
    }
}

fn lock<T>(mutex: &Mutex<T>) -> MutexGuard<'_, T> {
    mutex.lock().unwrap_or_else(PoisonError::into_inner)
}

/// The sampling threads: [`Service::push`]ed jobs wait in `shared`, each
/// thread takes the next player's next one.
struct Pool {
    shared: Arc<WorkerShared>,
    threads: Vec<thread::JoinHandle<()>>,
}
struct WorkerShared {
    queue: Mutex<Queue>,
    wake: Condvar,
    /// Replies sampled, for [`Service::deliver`].
    done: Mutex<Vec<Completed>>,
    tiles: Mutex<TileCache>,
    /// Queue and sampling times since the last timing summary.
    worked: Mutex<Worked>,
}
#[derive(Default)]
struct Queue {
    /// Each player's tiles, players in turn.
    players: VecDeque<(u32, VecDeque<(Job, Instant)>)>,
    /// The tiles a thread is sampling now, with the jobs that asked for them
    /// meanwhile: they are answered by that sample, not sampled again.
    sampling: HashMap<TileKey, Vec<(Job, Instant)>>,
    stop: bool,
}
/// A tile as the cache keeps it: its level under one source, and what the
/// request asks for. The source is held by the job sampling it, so its
/// address stands for it.
#[derive(Clone, PartialEq, Eq, Hash)]
struct TileKey {
    level: String,
    source: usize,
    x: i32,
    z: i32,
    stride: i32,
    approximate: bool,
}
impl TileKey {
    fn new(job: &Job) -> Self {
        Self {
            level: job.level.clone(),
            source: Arc::as_ptr(&job.source).cast::<()>() as usize,
            x: job.request.x,
            z: job.request.z,
            stride: job.request.stride,
            approximate: job.request.approximate,
        }
    }
}
impl Pool {
    fn start(biome_names: Arc<Vec<String>>, workers: usize) -> Self {
        let shared = Arc::new(WorkerShared::new());
        let threads = (0..workers)
            .map(|n| {
                let worker = shared.clone();
                let biome_names = biome_names.clone();
                thread::Builder::new()
                    .name(format!("Far terrain server {n}"))
                    .spawn(move || worker.run(&biome_names))
                    .expect("far terrain server thread")
            })
            .collect();
        Self { shared, threads }
    }
}
impl WorkerShared {
    fn new() -> Self {
        Self {
            queue: Mutex::default(),
            wake: Condvar::new(),
            done: Mutex::default(),
            tiles: Mutex::new(TileCache::new(cache::MAX_BYTES)),
            worked: Mutex::default(),
        }
    }

    /// One sampling thread: the next tile of the next player, until the
    /// service stops.
    fn run(&self, biome_names: &[String]) {
        // The ticks come first (horizon_threads).
        horizon_threads::behind_server();
        // A sampler of its own per level, kept while its level's source is
        // the same.
        let mut samplers: HashMap<String, (Arc<dyn LodSource>, Box<dyn LodSampler>)> =
            HashMap::new();
        while let Some((job, queued, key)) = self.take() {
            let taken = Instant::now();
            let r = job.request;
            if let Some(tile) = lock(&self.tiles).get_tile(&job.level, &job.source, &r) {
                lock(&self.worked).hits += 1;
                self.finish(key, &tile, job, queued);
                continue;
            }
            // A sampler that panics is dropped, and the tile refused
            // (not kept): every job gets a reply, which frees its slot.
            let mut sampled = false;
            let tile = catch_unwind(AssertUnwindSafe(|| {
                let same = samplers
                    .get(&job.level)
                    .is_some_and(|(source, _)| same_source(source, &job.source));
                if !same {
                    let main = job.source.clone().sampler();
                    // A fork leaves out the client's chunk decoration threads.
                    let sampler = main.fork().unwrap_or(main);
                    samplers.insert(job.level.clone(), (job.source.clone(), sampler));
                }
                let (_, sampler) = samplers.get_mut(&job.level).expect("inserted above");
                sampler.set_approximate(r.approximate);
                let columns = sampler.grid(r.x, r.z, r.stride, SIDE);
                let tile = encode_tile(Some(&columns), biome_names);
                // Kept only once encoded: an unwind leaves `sampled` false.
                sampled = true;
                tile
            }));
            let tile = tile.unwrap_or_else(|_| {
                log::warn!("Far terrain: sampling {} failed; tile refused", job.level);
                samplers.remove(&job.level);
                encode_tile(None, &[])
            });
            // The tile, not this request's reply: a refusal kept is
            // one every request gets (`encode_tile`).
            if sampled {
                lock(&self.tiles).put(&job.level, &job.source, &r, &tile);
            }
            lock(&self.worked)
                .sample
                .add(Instant::now().saturating_duration_since(taken));
            self.finish(key, &tile, job, queued);
        }
    }

    /// Queue `job` behind its player's other tiles.
    fn push(&self, job: Job, now: Instant) {
        let mut queue = lock(&self.queue);
        match queue.players.iter_mut().find(|(conn, _)| *conn == job.conn) {
            Some((_, jobs)) => jobs.push_back((job, now)),
            None => queue
                .players
                .push_back((job.conn, VecDeque::from([(job, now)]))),
        }
        drop(queue);
        self.wake.notify_one();
    }

    /// The next player's next tile that no thread is sampling already (a
    /// tile being sampled takes the job along, to answer it too), None once
    /// the service stops. The tile is marked as sampling: [`Self::finish`] it.
    fn take(&self) -> Option<(Job, Instant, TileKey)> {
        let mut queue = lock(&self.queue);
        loop {
            if queue.stop {
                return None;
            }
            let Some((conn, mut jobs)) = queue.players.pop_front() else {
                queue = self
                    .wake
                    .wait(queue)
                    .unwrap_or_else(PoisonError::into_inner);
                continue;
            };
            let Some((job, queued)) = jobs.pop_front() else {
                continue;
            };
            if !jobs.is_empty() {
                queue.players.push_back((conn, jobs));
            }
            lock(&self.worked)
                .queue
                .add(Instant::now().saturating_duration_since(queued));
            let key = TileKey::new(&job);
            match queue.sampling.get_mut(&key) {
                Some(waiting) => waiting.push((job, queued)),
                None => {
                    queue.sampling.insert(key.clone(), Vec::new());
                    return Some((job, queued, key));
                }
            }
        }
    }

    /// `job`'s tile is `tile`: answer it and every job that waited for it.
    fn finish(&self, key: TileKey, tile: &[u8], job: Job, queued: Instant) {
        let waiting = lock(&self.queue).sampling.remove(&key).unwrap_or_default();
        let finished = Instant::now();
        lock(&self.worked).hits += waiting.len() as u64;
        let replies = std::iter::once((job, queued)).chain(waiting);
        lock(&self.done).extend(replies.map(|(job, queued)| Completed {
            conn: job.conn,
            level: job.level,
            data: reply(job.request.id, tile),
            queued,
            finished,
        }));
    }
}
impl Drop for Pool {
    fn drop(&mut self) {
        lock(&self.shared.queue).stop = true;
        self.shared.wake.notify_all();
        for thread in self.threads.drain(..) {
            let _ = thread.join();
        }
    }
}
fn same_source(a: &Arc<dyn LodSource>, b: &Arc<dyn LodSource>) -> bool {
    std::ptr::addr_eq(Arc::as_ptr(a), Arc::as_ptr(b))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::lod_net::encode_reply;
    use std::time::Duration;

    fn request(id: u32, x: i32) -> Vec<u8> {
        Request {
            id,
            x,
            z: 0,
            stride: 1,
            approximate: false,
        }
        .encode()
    }

    #[test]
    fn players_are_held_to_their_rate_and_slots() {
        let now = Instant::now();
        let mut service = Service::new(64, Vec::new());
        let at = [0.0; 3];
        let served = |v: Verdict| matches!(v, Verdict::Serve(_));
        for _ in 0..IN_FLIGHT {
            assert!(served(service.request(1, &request(0, 0), at, true, now)));
        }
        // Every slot taken: refused until a reply leaves.
        assert_eq!(
            service.request(1, &request(5, 0), at, true, now),
            Verdict::Refuse(refusal(5))
        );
        assert!(served(service.request(2, &request(0, 0), at, true, now)));
        // Out of reach: refused, and charged like any request.
        assert!(matches!(
            service.request(2, &request(0, 1 << 20), at, true, now),
            Verdict::Refuse(_)
        ));
        let mut spent = IN_FLIGHT as usize + 1;
        while matches!(
            service.request(1, &request(0, 1 << 20), at, true, now),
            Verdict::Refuse(_)
        ) {
            spent += 1;
        }
        // The burst spent, every request is a strike, up to a kick.
        assert_eq!(spent, SERVER_BURST as usize);
        for _ in 1..STRIKES - 1 {
            assert_eq!(
                service.request(1, &request(0, 0), at, true, now),
                Verdict::Ignore
            );
        }
        assert_eq!(service.request(1, b"junk", at, true, now), Verdict::Kick);
        // A second later there are tokens again; slots come back as replies leave.
        let later = now + Duration::from_secs(1);
        assert!(matches!(
            service.request(1, &request(0, 0), at, true, later),
            Verdict::Refuse(_)
        ));
        for conn in [1, 2] {
            service.ready.push_back(Completed {
                conn,
                level: "minecraft:overworld".into(),
                data: Vec::new(),
                queued: now,
                finished: now,
            });
        }
        service.deliver(|conn, _| {
            if conn == 1 {
                Delivery::Sent
            } else {
                Delivery::Busy
            }
        });
        assert_eq!(service.ready.len(), 1);
        assert!(served(service.request(1, &request(0, 0), at, true, later)));
        // A level with no far terrain refuses.
        assert!(matches!(
            service.request(1, &request(9, 0), at, false, later),
            Verdict::Refuse(_)
        ));
        service.retain(|conn| conn == 2);
        assert_eq!(service.players(), 1);
    }

    /// Far terrain that fails west of x = 0.
    struct Brittle;
    impl LodSampler for Brittle {
        fn sample(&mut self, x: i32, _z: i32) -> Option<crate::lod::Surface> {
            assert!(x >= 0, "a broken chunk");
            None
        }
    }
    impl LodSource for Brittle {
        fn sampler(self: Arc<Self>) -> Box<dyn LodSampler> {
            Box::new(Brittle)
        }
    }

    /// Far terrain that counts the columns it samples.
    struct Counted(Arc<std::sync::atomic::AtomicUsize>);
    impl LodSampler for Counted {
        fn sample(&mut self, x: i32, z: i32) -> Option<crate::lod::Surface> {
            self.0.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
            Some(crate::lod::Surface {
                height: 60 + (x ^ z) % 9,
                state: horizon_world::registry::BlockStateId(1 + (x & 3) as u32),
                water: (z % 5 == 0).then_some((62, horizon_world::registry::BlockStateId(86))),
                biome: (x & 1) as u16,
            })
        }
    }
    impl LodSource for Counted {
        fn sampler(self: Arc<Self>) -> Box<dyn LodSampler> {
            Box::new(Counted(self.0.clone()))
        }
    }

    /// Every reply in `service` for `count` requests.
    fn replies(service: &mut Service, count: usize) -> Vec<(String, Vec<u8>)> {
        let mut replies = Vec::new();
        let start = Instant::now();
        while replies.len() < count && start.elapsed() < Duration::from_secs(10) {
            service.deliver_in_level(|_, level, data| {
                replies.push((level.to_owned(), std::mem::take(data)));
                Delivery::Sent
            });
            thread::sleep(Duration::from_millis(2));
        }
        replies
    }

    #[test]
    fn players_asking_for_the_same_tile_cost_one_sample_and_get_the_same_bytes() {
        let now = Instant::now();
        let names: Vec<String> = ["minecraft:plains", "minecraft:desert"]
            .map(String::from)
            .into();
        let mut service = Service::new(64, names.clone());
        let columns = Arc::new(std::sync::atomic::AtomicUsize::new(0));
        let source: Arc<dyn LodSource> = Arc::new(Counted(columns.clone()));
        let at = [0.0; 3];
        // Four players, the same tile, each its own id; one asks again later.
        for (conn, id) in [(1, 5), (2, 300), (3, 7), (4, 1 << 20), (1, 6)] {
            let Verdict::Serve(request) = service.request(conn, &request(id, -16), at, true, now)
            else {
                panic!("served");
            };
            service.push(Job {
                conn,
                level: "minecraft:overworld".into(),
                source: source.clone(),
                request,
            });
        }
        let got = replies(&mut service, 5);
        assert_eq!(got.len(), 5);
        // Five jobs waited in the queue; one was sampled, four came from the cache.
        let worked = service.worked();
        assert_eq!(
            (worked.queue.count(), worked.sample.count(), worked.hits),
            (5, 1, 4)
        );
        assert_eq!(
            columns.load(std::sync::atomic::Ordering::Relaxed),
            SIDE * SIDE
        );
        // Each the bytes a fresh sample makes for its id.
        let mut fresh = Counted(Arc::default());
        let fresh = fresh.grid(-16, 0, 1, SIDE);
        for (level, reply) in &got {
            assert_eq!(level, "minecraft:overworld");
            let id = super::super::reply_id(reply).unwrap();
            assert_eq!(*reply, encode_reply(id, Some(&fresh), &names));
        }
        // Another level, or the same one under another source, is sampled anew.
        let reopened: Arc<dyn LodSource> = Arc::new(Counted(columns.clone()));
        for (level, source) in [
            ("minecraft:the_nether", &source),
            ("minecraft:overworld", &reopened),
        ] {
            let Verdict::Serve(request) = service.request(2, &request(8, -16), at, true, now)
            else {
                panic!("served");
            };
            service.push(Job {
                conn: 2,
                level: level.into(),
                source: source.clone(),
                request,
            });
        }
        // Threads finish in either order.
        let mut levels: Vec<_> = replies(&mut service, 2)
            .into_iter()
            .map(|(level, _)| level)
            .collect();
        levels.sort();
        assert_eq!(levels, ["minecraft:overworld", "minecraft:the_nether"]);
        assert_eq!(
            columns.load(std::sync::atomic::Ordering::Relaxed),
            3 * SIDE * SIDE
        );
    }

    #[test]
    fn a_sampler_that_panics_refuses_the_tile_and_frees_the_slot() {
        let now = Instant::now();
        let mut service = Service::new(64, Vec::new());
        let source: Arc<dyn LodSource> = Arc::new(Brittle);
        let mut replies = Vec::new();
        for (id, x) in [(1, -16), (2, 0)] {
            let Verdict::Serve(request) = service.request(1, &request(id, x), [0.0; 3], true, now)
            else {
                panic!("served");
            };
            service.push(Job {
                conn: 1,
                level: "minecraft:overworld".into(),
                source: source.clone(),
                request,
            });
        }
        let start = Instant::now();
        while replies.len() < 2 && start.elapsed() < Duration::from_secs(10) {
            service.deliver(|_, data| {
                replies.push(std::mem::take(data));
                Delivery::Sent
            });
            thread::sleep(Duration::from_millis(5));
        }
        // By request id, whichever thread finished first.
        let mut by_id: Vec<(u32, bool)> = replies
            .iter()
            .map(|data| (super::super::reply_id(data).unwrap(), data[1] == 1))
            .collect();
        by_id.sort();
        assert_eq!(by_id, [(1, true), (2, false)]);
        assert_eq!(service.players[&1].in_flight, 0);
    }

    /// What the gated far terrain's threads did at its gate.
    #[derive(Default)]
    struct GateState {
        arrived: usize,
        open: bool,
        timed_out: bool,
    }
    #[derive(Default)]
    struct Gate {
        state: Mutex<GateState>,
        changed: Condvar,
    }
    impl Gate {
        /// A sampler arrives and waits for the gate to open, or for `until`
        /// samplers to have arrived (5 seconds at most).
        fn pass(&self, until: usize) {
            let mut state = lock(&self.state);
            state.arrived += 1;
            self.changed.notify_all();
            let (mut state, wait) = self
                .changed
                .wait_timeout_while(state, Duration::from_secs(5), |s| {
                    !s.open && s.arrived < until
                })
                .unwrap_or_else(PoisonError::into_inner);
            state.timed_out |= wait.timed_out();
        }
        fn open(&self) {
            lock(&self.state).open = true;
            self.changed.notify_all();
        }
        fn arrived(&self) -> usize {
            lock(&self.state).arrived
        }
    }

    /// [`Counted`] far terrain whose samplers wait at a gate before their first column.
    struct Gated {
        gate: Arc<Gate>,
        until: usize,
        columns: Arc<std::sync::atomic::AtomicUsize>,
    }
    struct GatedSampler {
        source: Arc<Gated>,
        inner: Counted,
        passed: bool,
    }
    impl LodSampler for GatedSampler {
        fn sample(&mut self, x: i32, z: i32) -> Option<crate::lod::Surface> {
            if !std::mem::replace(&mut self.passed, true) {
                self.source.gate.pass(self.source.until);
            }
            self.inner.sample(x, z)
        }
    }
    impl LodSource for Gated {
        fn sampler(self: Arc<Self>) -> Box<dyn LodSampler> {
            Box::new(GatedSampler {
                inner: Counted(self.columns.clone()),
                source: self,
                passed: false,
            })
        }
    }

    fn gated(
        until: usize,
    ) -> (
        Arc<Gate>,
        Arc<std::sync::atomic::AtomicUsize>,
        Arc<dyn LodSource>,
    ) {
        let gate = Arc::new(Gate::default());
        let columns = Arc::new(std::sync::atomic::AtomicUsize::new(0));
        let source = Arc::new(Gated {
            gate: gate.clone(),
            until,
            columns: columns.clone(),
        });
        (gate, columns, source)
    }

    fn job(conn: u32, id: u32, x: i32, source: &Arc<dyn LodSource>) -> Job {
        Job {
            conn,
            level: "minecraft:overworld".into(),
            source: source.clone(),
            request: Request {
                id,
                x,
                z: 0,
                stride: 1,
                approximate: false,
            },
        }
    }

    fn wait_for(what: &str, mut done: impl FnMut() -> bool) {
        let start = Instant::now();
        while !done() {
            assert!(start.elapsed() < Duration::from_secs(10), "{what}");
            thread::sleep(Duration::from_millis(2));
        }
    }

    #[test]
    fn a_tile_being_sampled_answers_the_players_who_ask_meanwhile() {
        let names: Vec<String> = ["minecraft:plains", "minecraft:desert"]
            .map(String::from)
            .into();
        let (gate, columns, source) = gated(usize::MAX);
        let mut service = Service::with_workers(64, names.clone(), 2);
        service.push(job(1, 5, -16, &source));
        wait_for("a thread starts sampling", || gate.arrived() == 1);
        // The tile is in the middle of being sampled: the other thread takes
        // these two and leaves them waiting for it.
        service.push(job(2, 300, -16, &source));
        service.push(job(3, 7, -16, &source));
        let pool = service.pool.as_ref().unwrap();
        wait_for("the other thread takes both jobs", || {
            let queue = lock(&pool.shared.queue);
            queue.players.is_empty() && queue.sampling.values().map(Vec::len).sum::<usize>() == 2
        });
        gate.open();
        let mut got = replies(&mut service, 3);
        got.sort_by_key(|(_, reply)| super::super::reply_id(reply));
        let mut fresh = Counted(Arc::default());
        let fresh = fresh.grid(-16, 0, 1, SIDE);
        for ((_, reply), id) in got.iter().zip([5, 7, 300]) {
            assert_eq!(*reply, encode_reply(id, Some(&fresh), &names));
        }
        assert_eq!(got.len(), 3);
        // One sample of SIDE * SIDE columns served the three.
        assert_eq!(
            columns.load(std::sync::atomic::Ordering::Relaxed),
            SIDE * SIDE
        );
        let worked = service.worked();
        assert_eq!((worked.sample.count(), worked.hits), (1, 2));
        assert!(
            lock(&service.pool.as_ref().unwrap().shared.queue)
                .sampling
                .is_empty()
        );
    }

    #[test]
    fn the_threads_sample_different_tiles_at_once() {
        // Each sampler waits for the other: a lone thread would time out.
        let (gate, _, source) = gated(2);
        let mut service = Service::with_workers(64, Vec::new(), 2);
        service.push(job(1, 1, -16, &source));
        service.push(job(1, 2, 16, &source));
        assert_eq!(replies(&mut service, 2).len(), 2);
        let state = lock(&gate.state);
        assert_eq!(state.arrived, 2);
        assert!(!state.timed_out);
    }

    #[test]
    fn each_thread_takes_the_next_players_next_tile() {
        let source: Arc<dyn LodSource> = Arc::new(Counted(Arc::default()));
        let shared = WorkerShared::new();
        let now = Instant::now();
        // Player 1 queued three tiles before the others queued one each.
        for (conn, x) in [(1, 0), (1, 16), (1, 32), (2, 48), (3, 64)] {
            shared.push(job(conn, 0, x, &source), now);
        }
        let order: Vec<(u32, i32)> = (0..5)
            .map(|_| {
                let (job, _, _) = shared.take().expect("a job");
                (job.conn, job.request.x)
            })
            .collect();
        assert_eq!(order, [(1, 0), (2, 48), (3, 64), (1, 16), (1, 32)]);
    }

    #[test]
    fn stopping_the_service_ends_its_threads_and_drops_what_waits() {
        let source: Arc<dyn LodSource> = Arc::new(Counted(Arc::default()));
        {
            let mut service = Service::with_workers(64, Vec::new(), 3);
            for x in 0..40 {
                service.push(job(1 + x as u32 % 2, 0, 16 * x, &source));
            }
        }
        // The threads were joined: none holds the source (or a sampler of it).
        assert_eq!(Arc::strong_count(&source), 1);
    }
}
