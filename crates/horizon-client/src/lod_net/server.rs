//! The server side of `horizon:lod`. A request is checked where it arrives,
//! on its connection's network thread ([`Seat::request`]), against the
//! player's limits and the position and level the tick last gave it
//! ([`Seat::settle`]); the tiles admitted wait for the sampling threads, every
//! player in turn; and a finished tile leaves from the thread that made it,
//! once the player's level is still the tile's ([`Seat::deliver`]). The game
//! thread does nothing per request or per tile: it settles each player's
//! position and level once a tick. A tile sampled once answers every player
//! who asks for it next (`cache`), and one being sampled answers the players
//! who ask meanwhile: no two threads sample a tile at once.
//!
//! # A tile never reaches a client that left its level
//!
//! A tile is sampled in the level its request found the player in. The
//! snapshot a player's requests and replies are judged by is `Player::view`,
//! behind the same lock whoever uses it, and a reply is sent while that lock
//! is held. The tick (1) writes the new level of a player who changes level,
//! then (2) sends it the `Respawn` (or `Login`), and `Guest::send` calls
//! [`Seat::unsettle`] before queueing either: the view is empty from before
//! the client can hear of the new level until the tick has settled the
//! player with it. Requests and replies wait while it is empty. So a tile of
//! the old level is either sent before the `Respawn` is queued (it precedes
//! it on the connection), or meets a view of the new level and is refused,
//! and no request of the new level is judged against the old one.
use super::{
    Bucket, MAX_DISTANCE, Offer, Request, SIDE,
    cache::TileCache,
    encode_tile, refusal, reply, reply_id,
    throttle::Throttle,
    timing::{self, Worked},
};
use crate::{
    lan::conn::PlayerSender,
    streaming::{LodSampler, LodSource},
};
use horizon_protocol::packets::{configuration::CustomPayload, play};
use std::{
    collections::{HashMap, VecDeque},
    panic::{AssertUnwindSafe, catch_unwind},
    sync::{
        Arc, Condvar, Mutex, MutexGuard, PoisonError, Weak,
        atomic::{AtomicBool, AtomicUsize, Ordering},
    },
    thread,
    time::Instant,
};

/// Tiles the server lets a player ask for at once, past the offer's rate (as
/// a multiple of it, so a second's worth of the burst is four seconds'): the
/// network bunches requests the client spaced out.
const BURST_SECONDS: f64 = 4.0;
/// Requests a Horizon client never sends (unreadable, or past the offer's
/// rate) a player may make before they are disconnected.
pub const STRIKES: u32 = 64;
/// Bytes a player's connection may have waiting before far terrain holds its
/// replies back: a client that reads slowly gets the game's packets first.
pub const BACKLOG: usize = 1 << 20;

/// The most sampling threads, whatever [`WORKERS_VARIABLE`] asks.
const MAX_WORKERS: usize = 64;
/// Logical CPUs the sampling threads leave to the ticks, the connections and the world's own workers.
const SPARE_CPUS: usize = 2;
/// How long a tile may wait behind nearer ones. A player who keeps moving keeps asking for tiles
/// nearer than those it asked for before; ordered by distance alone the far ones would wait for as
/// long as it moves, holding their slots, so the oldest goes first once it has waited this long.
const MAX_WAIT: std::time::Duration = std::time::Duration::from_millis(250);
/// How often an idle thread looks at the connections whose replies wait for
/// their backlog to drain.
const RETRY: std::time::Duration = std::time::Duration::from_millis(10);
/// The variable that sets the number of sampling threads (1 to [`MAX_WORKERS`]).
const WORKERS_VARIABLE: &str = "HORIZON_FAR_WORKERS";

/// How many threads sample: the logical CPUs less [`SPARE_CPUS`], at least 1, or what
/// [`WORKERS_VARIABLE`] says. How many of them work at once is the brake's
/// (`throttle`): all of them while the ticks are short, fewer as they run long.
fn default_workers() -> usize {
    let asked = std::env::var(WORKERS_VARIABLE)
        .ok()
        .and_then(|v| v.trim().parse::<usize>().ok());
    asked
        .unwrap_or_else(|| {
            horizon_threads::available_parallelism()
                .map_or(1, |n| n.get().saturating_sub(SPARE_CPUS))
        })
        .clamp(1, MAX_WORKERS)
}

/// How a player's connection takes what far terrain sends it.
pub trait Wire: Send + Sync {
    /// Queue a `horizon:lod` payload for the player.
    fn send(&self, data: Vec<u8>);
    /// Bytes queued for the player and not on the wire yet.
    fn backlog(&self) -> usize;
}
impl Wire for PlayerSender {
    fn send(&self, data: Vec<u8>) {
        let packet = play::Clientbound::CustomPayload(CustomPayload {
            channel: super::CHANNEL.into(),
            data,
        });
        match packet.try_encode() {
            Ok(body) => PlayerSender::send(self, body),
            Err(error) => eprintln!("[lan] far terrain send refused: {error}"),
        }
    }
    fn backlog(&self) -> usize {
        self.pending.load(Ordering::Relaxed)
    }
}

/// Where a player is as far terrain judges requests: set by the tick.
struct View {
    position: [f64; 3],
    /// The level's id, which the tiles sampled for the player are tagged with.
    level: String,
    /// The level's far terrain; none when it has none, or the player's view
    /// of the terrain is protected (`terrain_protected`): everything is refused.
    source: Option<Arc<dyn LodSource>>,
    /// The level's save, whose changes drop the tiles made from it.
    save: Option<Arc<crate::save::SaveDir>>,
}

/// Where a player is, for the sampling threads to order and cull their queued tiles by:
/// the position and level the tick last settled, and whether the level's terrain is
/// served. It is read with the queue locked, so it has a lock of its own (never held
/// across another).
struct Where {
    position: [f64; 3],
    level: Arc<str>,
    serving: bool,
}

/// One player's limits at the server, and what waits for the tick.
struct Player {
    /// What the player was offered: the limits it is held to (a client keeps
    /// to the offer it read, so a server's numbers may change between versions).
    offer: Offer,
    bucket: Bucket,
    /// Requests admitted whose reply the player's connection hasn't taken.
    in_flight: usize,
    strikes: u32,
    /// None from before the player is told of a new level until the tick has
    /// settled it there (see the module docs).
    view: Option<View>,
    /// Requests admitted (they hold a slot) while there is no view, to be
    /// judged when there is one.
    held: Vec<Request>,
    /// Replies sampled, not sent: no view, or the connection has a backlog.
    ready: VecDeque<Completed>,
    /// Listed in the queue's blocked players to be tried again.
    retrying: bool,
}

/// What an unjudged request becomes.
enum Admit {
    /// Sampled in `level`: push it.
    Serve(
        String,
        Arc<dyn LodSource>,
        Option<Arc<crate::save::SaveDir>>,
        Request,
    ),
    /// Waits for a view.
    Hold,
    /// Answered at once with this refusal: out of reach, in a level with no
    /// far terrain, or every slot taken.
    Refuse(Vec<u8>, Refused),
    /// Not answered: unreadable, or past the rate. A strike.
    Ignore,
    /// Too many strikes: disconnect the player.
    Kick,
}
/// Why a request was refused, for the timing summary.
#[derive(Clone, Copy)]
enum Refused {
    Full,
    Other,
}

impl Player {
    fn new(offer: Offer, now: Instant) -> Self {
        let rate = f64::from(offer.per_second);
        Self {
            offer,
            bucket: Bucket::new(rate, BURST_SECONDS * rate, now),
            in_flight: 0,
            strikes: 0,
            view: None,
            held: Vec::new(),
            ready: VecDeque::new(),
            retrying: false,
        }
    }

    /// What a request `data` gets. Every request takes a token, refused or
    /// not; one with no token left, or unreadable, is a strike. A served one
    /// holds a slot until its reply leaves.
    fn admit(&mut self, distance: u32, data: &[u8], now: Instant) -> Admit {
        // The token goes first, so an unreadable request is charged too.
        let token = self.bucket.take(now);
        let request = match Request::decode(data) {
            Ok(request) if token => request,
            _ => {
                self.strikes += 1;
                return if self.strikes >= STRIKES {
                    Admit::Kick
                } else {
                    Admit::Ignore
                };
            }
        };
        if self.in_flight >= self.offer.in_flight as usize {
            return Admit::Refuse(refusal(request.id), Refused::Full);
        }
        if self.view.is_none() {
            self.in_flight += 1;
            self.held.push(request);
            return Admit::Hold;
        }
        self.judge(distance, request)
    }

    /// A readable request with a slot free, against the view.
    fn judge(&mut self, distance: u32, request: Request) -> Admit {
        let Some(view) = &self.view else {
            return Admit::Hold;
        };
        match &view.source {
            Some(source) if request.allowed(distance, view.position) => {
                let served = Admit::Serve(
                    view.level.clone(),
                    source.clone(),
                    view.save.clone(),
                    request,
                );
                self.in_flight += 1;
                served
            }
            _ => Admit::Refuse(refusal(request.id), Refused::Other),
        }
    }

    /// Send the replies ready, in order, while there is a view and the
    /// connection has room. A reply of the view's level (whose terrain is
    /// not protected) is sent as it is; any other is a refusal (the player
    /// is elsewhere now, or its terrain is protected), and a refusal is
    /// never held for the connection's backlog: a reply that becomes
    /// ineligible when the seat settles in another level is refused then,
    /// so it is not sent if the seat later returns to its level. The whole
    /// queue is swept for those, including ineligible replies standing
    /// behind an eligible one the backlog is holding: they are refused at
    /// once (freeing their slots), while the held eligible replies keep
    /// their order for when the backlog drains. One sent frees its slot.
    /// True when the connection's backlog stopped it: replies wait for it
    /// to drain.
    ///
    /// The shared timing report is merged only after the sends, in one
    /// short lock: holding it through `wire.send` (encoding and queueing)
    /// would make the tick's settlement of one seat wait on another seat's
    /// worker sending. The seat lock the caller holds still orders sends.
    fn drain(&mut self, wire: &dyn Wire, report: &Mutex<timing::Report>) -> bool {
        if self.ready.is_empty() {
            return false;
        }
        let Some(view) = &self.view else {
            return false;
        };
        let level = view.level.clone();
        let has_source = view.source.is_some();
        let now = Instant::now();
        let mut tick = timing::Span::default();
        let mut total = timing::Span::default();
        // Eligible sampled replies the backlog holds, in their order. An unsampled refusal
        // goes out anyway (below, like an ineligible reply): it frees its slot at once.
        let mut held = VecDeque::new();
        let mut busy = false;
        for mut done in std::mem::take(&mut self.ready) {
            let tile = done.level == level && has_source;
            if tile && done.sampled && (busy || wire.backlog() > BACKLOG) {
                busy = true;
                held.push_back(done);
                continue;
            }
            let data = if tile {
                Some(std::mem::take(&mut done.data))
            } else {
                reply_id(&done.data).map(refusal)
            };
            if let Some(data) = data {
                wire.send(data);
            }
            self.in_flight = self.in_flight.saturating_sub(1);
            if done.sampled {
                tick.add(now.saturating_duration_since(done.finished));
                total.add(now.saturating_duration_since(done.queued));
            }
        }
        self.ready = held;
        let mut report = lock(report);
        report.busy += u64::from(busy);
        report.tick.merge(tick);
        report.total.merge(total);
        busy
    }
}

/// One connected Horizon player, as far terrain knows them: made when the
/// connection enters play ([`Front::seat`]), used by its network thread
/// ([`Self::request`]), the sampling threads ([`Self::deliver`]) and the tick
/// ([`Self::settle`]).
pub struct Seat {
    conn: u32,
    service: Weak<WorkerShared>,
    wire: Arc<dyn Wire>,
    /// The connection ended: its tiles are not sampled, nothing is sent.
    gone: AtomicBool,
    player: Mutex<Player>,
    /// [`Where`] the player is: none from [`Seat::unsettle`] until the tick settles it again.
    at: Mutex<Option<Where>>,
}

/// What a request does to its connection.
#[derive(Debug, PartialEq, Eq)]
pub enum Handled {
    Ok,
    /// Too many strikes: disconnect the player.
    Kick,
}

impl Seat {
    /// The request `data` of this player, on its network thread: refused
    /// (answered at once), queued for the sampling threads, or held until
    /// the tick settles the player (see the module docs).
    pub fn request(self: &Arc<Self>, data: &[u8], now: Instant) -> Handled {
        let Some(service) = self.service.upgrade() else {
            // The server is stopping: don't leave the client waiting.
            if let Ok(request) = Request::decode(data) {
                self.wire.send(refusal(request.id));
            }
            return Handled::Ok;
        };
        let mut player = lock(&self.player);
        if self.gone.load(Ordering::Acquire) {
            return Handled::Ok;
        }
        let job = match player.admit(service.distance, data, now) {
            Admit::Serve(level, source, save, request) => Some(Job {
                seat: self.clone(),
                level,
                source,
                save,
                request,
            }),
            Admit::Hold => None,
            Admit::Refuse(reply, why) => {
                let mut report = lock(&service.report);
                match why {
                    Refused::Full => report.full += 1,
                    Refused::Other => report.refused += 1,
                }
                drop(report);
                self.wire.send(reply);
                None
            }
            Admit::Ignore => {
                lock(&service.report).ignored += 1;
                None
            }
            Admit::Kick => {
                lock(&service.report).ignored += 1;
                return Handled::Kick;
            }
        };
        // Replies waiting for room may have it now.
        self.drain(&mut player, &service);
        drop(player);
        if let Some(job) = job {
            service.push(job, now);
        }
        Handled::Ok
    }

    /// The tick: the player is at `position` in `level`, whose far terrain is
    /// `source` (none: nothing is served, as when the terrain is protected).
    /// Requests that waited are judged, replies that waited go.
    pub fn settle(
        self: &Arc<Self>,
        position: [f64; 3],
        level: &str,
        source: Option<Arc<dyn LodSource>>,
        save: Option<Arc<crate::save::SaveDir>>,
    ) {
        let Some(service) = self.service.upgrade() else {
            return;
        };
        let mut player = lock(&self.player);
        if self.gone.load(Ordering::Acquire) {
            return;
        }
        match &mut player.view {
            Some(view) if view.level == level => {
                view.position = position;
                view.source = source;
                view.save = save;
            }
            view => {
                *view = Some(View {
                    position,
                    level: level.to_owned(),
                    source,
                    save,
                });
            }
        }
        if let Some(view) = &player.view {
            let mut at = lock(&self.at);
            match &mut *at {
                Some(at) if *at.level == *level => {
                    at.position = position;
                    at.serving = view.source.is_some();
                }
                at => {
                    *at = Some(Where {
                        position,
                        level: level.into(),
                        serving: view.source.is_some(),
                    });
                }
            }
        }
        let mut jobs = Vec::new();
        for request in std::mem::take(&mut player.held) {
            // It took its slot when it was held: judging takes it again.
            player.in_flight -= 1;
            match player.judge(service.distance, request) {
                Admit::Serve(level, source, save, request) => jobs.push(Job {
                    seat: self.clone(),
                    level,
                    source,
                    save,
                    request,
                }),
                Admit::Refuse(reply, _) => {
                    lock(&service.report).refused += 1;
                    self.wire.send(reply);
                }
                _ => {}
            }
        }
        self.drain(&mut player, &service);
        drop(player);
        let now = Instant::now();
        for job in jobs {
            service.push(job, now);
        }
    }

    /// The player is about to be told of another level (`Respawn`, `Login`):
    /// until the tick settles it there, nothing is judged or sent.
    pub fn unsettle(&self) {
        let mut player = lock(&self.player);
        player.view = None;
        *lock(&self.at) = None;
    }

    /// The connection ended: forget what waits, sample no more for it.
    pub fn close(&self) {
        self.gone.store(true, Ordering::Release);
        let mut player = lock(&self.player);
        player.held.clear();
        player.ready.clear();
    }

    /// A tile of this player's, made by a sampling thread.
    fn deliver(self: &Arc<Self>, service: &WorkerShared, done: Completed) {
        let mut player = lock(&self.player);
        if self.gone.load(Ordering::Acquire) {
            return;
        }
        player.ready.push_back(done);
        self.drain(&mut player, service);
    }

    /// The connection's backlog may have drained: send what waited for it.
    fn retry(self: &Arc<Self>, service: &WorkerShared) {
        let mut player = lock(&self.player);
        player.retrying = false;
        if !self.gone.load(Ordering::Acquire) {
            self.drain(&mut player, service);
        }
    }

    /// [`Player::drain`]; a connection with a backlog is looked at again
    /// soon, by the sampling threads, not at the next tick.
    fn drain(self: &Arc<Self>, player: &mut Player, service: &WorkerShared) {
        if player.drain(&*self.wire, &service.report)
            && !std::mem::replace(&mut player.retrying, true)
        {
            service.block(Arc::downgrade(self));
        }
    }
}

/// What a connection holds to reach the far terrain service: a stopped one
/// refuses.
#[derive(Clone)]
pub struct Front(Weak<WorkerShared>);
impl Front {
    /// A player whose connection entered play, reached through `wire`.
    pub fn seat(&self, conn: u32, wire: Arc<dyn Wire>) -> Arc<Seat> {
        // A stopped service offered nothing: its seats refuse every request.
        let offer = self
            .0
            .upgrade()
            .map_or_else(|| Offer::new(0), |s| Offer::new(s.distance));
        Arc::new(Seat {
            conn,
            service: self.0.clone(),
            wire,
            gone: AtomicBool::new(false),
            player: Mutex::new(Player::new(offer, Instant::now())),
            at: Mutex::new(None),
        })
    }
}

/// The server's far terrain: the threads that sample the tiles admitted, and
/// the numbers every player's [`Seat`] is held to. Stopping it (dropping it)
/// ends the threads.
pub struct Service {
    pub distance: u32,
    shared: Arc<WorkerShared>,
    threads: Vec<thread::JoinHandle<()>>,
    /// How many threads may sample now (the brake, once a second: [`Service::brake`]).
    throttle: Throttle,
}
/// A tile admitted, waiting for a sampling thread.
pub struct Job {
    seat: Arc<Seat>,
    /// The level's id: its sampler is kept.
    level: String,
    source: Arc<dyn LodSource>,
    /// The level's save, whose changes drop the tiles made from it.
    save: Option<Arc<crate::save::SaveDir>>,
    request: Request,
}

struct Completed {
    level: String,
    data: Vec<u8>,
    /// When the job was pushed, and when its reply was ready.
    queued: Instant,
    finished: Instant,
    /// A tile was sampled for it. An unsampled refusal is counted as dropped,
    /// not in the sent tiles' totals and spans.
    sampled: bool,
}

impl Service {
    pub fn new(distance: u32, biome_names: Vec<String>) -> Self {
        Self::with_workers(distance, biome_names, default_workers())
    }
    /// A service sampling with `workers` threads.
    pub fn with_workers(distance: u32, biome_names: Vec<String>, workers: usize) -> Self {
        let distance = distance.min(MAX_DISTANCE);
        let workers = workers.max(1);
        let shared = Arc::new(WorkerShared::new(distance, workers));
        let biome_names = Arc::new(biome_names);
        let threads = (0..workers)
            .map(|n| {
                let worker = shared.clone();
                let biome_names = biome_names.clone();
                thread::Builder::new()
                    .name(format!("Far terrain server {n}"))
                    .spawn(move || worker.run(n, &biome_names))
                    .expect("far terrain server thread")
            })
            .collect();
        Self {
            distance,
            shared,
            threads,
            throttle: Throttle::new(workers),
        }
    }
    /// Once a second, with the server's average tick in milliseconds: the brake says how many
    /// threads may take a tile from now on (one that is sampling finishes its tile).
    pub fn brake(&mut self, mspt: f64) {
        let allowed = self.throttle.step(mspt);
        let before = self.shared.set_allowed(allowed);
        if before != allowed {
            log::info!(
                "[far] sampling threads allowed: {before} -> {allowed} of {} (tick {mspt:.1} ms)",
                self.shared.workers
            );
        }
    }
    /// How many sampling threads may take a tile now.
    pub fn allowed(&self) -> usize {
        self.shared.allowed.load(Ordering::Relaxed)
    }
    /// The offer Horizon clients hear.
    pub fn offer(&self) -> Offer {
        Offer::new(self.distance)
    }
    /// What connections reach this service by.
    pub fn front(&self) -> Front {
        Front(Arc::downgrade(&self.shared))
    }
}
impl Drop for Service {
    fn drop(&mut self) {
        lock(&self.shared.queue).stop = true;
        self.shared.wake.notify_all();
        self.shared.parked.notify_all();
        for thread in self.threads.drain(..) {
            let _ = thread.join();
        }
    }
}

fn lock<T>(mutex: &Mutex<T>) -> MutexGuard<'_, T> {
    mutex.lock().unwrap_or_else(PoisonError::into_inner)
}

/// What the sampling threads, the connections and the tick share.
struct WorkerShared {
    distance: u32,
    /// How many threads sample, for the timing summary.
    workers: usize,
    queue: Mutex<Queue>,
    wake: Condvar,
    /// Threads that may not sample now wait here, for the brake to let more work or the service to stop.
    parked: Condvar,
    /// How many threads may take a tile: thread `n` does when `n < allowed`, so the same few
    /// threads work (and keep their samplers) while the brake holds the rest.
    allowed: AtomicUsize,
    tiles: Mutex<TileCache>,
    /// Queue and sampling times since the last timing summary.
    worked: Mutex<Worked>,
    /// Where the time goes, logged while `HORIZON_FAR_TIMING` is set.
    report: Mutex<timing::Report>,
    timing: bool,
}
#[derive(Default)]
struct Queue {
    /// Each player's tiles, players in turn.
    players: VecDeque<(u32, VecDeque<(Job, Instant)>)>,
    /// The tiles a thread is sampling now, with the jobs that asked for them
    /// meanwhile: they are answered by that sample, not sampled again.
    sampling: HashMap<TileKey, Vec<(Job, Instant)>>,
    /// Players with replies held for their connection's backlog. Under this
    /// queue's lock, the one `wake` is waited on with, so a player blocked
    /// between an idle thread's check and its wait is not missed.
    blocked: Vec<Weak<Seat>>,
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
impl WorkerShared {
    fn new(distance: u32, workers: usize) -> Self {
        Self {
            distance,
            workers,
            queue: Mutex::default(),
            wake: Condvar::new(),
            parked: Condvar::new(),
            allowed: AtomicUsize::new(workers),
            tiles: Mutex::new(TileCache::new(super::caches().memory)),
            worked: Mutex::default(),
            report: Mutex::new(timing::Report::starting_at(Instant::now())),
            timing: timing::enabled(),
        }
    }
    /// Let `allowed` threads sample; the number before.
    fn set_allowed(&self, allowed: usize) -> usize {
        // Under the queue's lock, so a thread that has just read the old number is waiting by the
        // time the others are told.
        let queue = lock(&self.queue);
        let before = self.allowed.swap(allowed, Ordering::Relaxed);
        drop(queue);
        self.wake.notify_all();
        self.parked.notify_all();
        before
    }

    /// Sampling thread `n`: the next tile of the next player, until the
    /// service stops.
    fn run(&self, n: usize, biome_names: &[String]) {
        // The ticks come first (horizon_threads).
        horizon_threads::behind_server();
        // A sampler of its own per level, kept while its level's source is
        // the same.
        let mut samplers: HashMap<String, (Arc<dyn LodSource>, Box<dyn LodSampler>)> =
            HashMap::new();
        while let Some((job, queued, key)) = self.take(n, Instant::now()) {
            let taken = Instant::now();
            let r = job.request;
            // Bound before the `if let`, so the cache lock is released before
            // `finish` delivers (which takes seat locks).
            let cached = {
                let mut tiles = lock(&self.tiles);
                if let Some(save) = &job.save {
                    tiles.follow(&job.level, &job.source, save);
                }
                tiles.get_tile(&job.level, &job.source, &r)
            };
            if let Some(tile) = cached {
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

    /// A player whose replies wait for their connection's backlog.
    fn block(&self, seat: Weak<Seat>) {
        lock(&self.queue).blocked.push(seat);
        // An idle thread waits with a timeout from now on.
        self.wake.notify_one();
    }
    /// Try again for every player whose replies waited for their backlog.
    fn retry_blocked(&self) {
        let seats = std::mem::take(&mut lock(&self.queue).blocked);
        for seat in seats.iter().filter_map(Weak::upgrade) {
            seat.retry(self);
        }
    }

    /// Queue `job` behind its player's other tiles.
    fn push(&self, job: Job, now: Instant) {
        let mut queue = lock(&self.queue);
        let conn = job.seat.conn;
        match queue.players.iter_mut().find(|(c, _)| *c == conn) {
            Some((_, jobs)) => jobs.push_back((job, now)),
            None => queue
                .players
                .push_back((conn, VecDeque::from([(job, now)]))),
        }
        drop(queue);
        self.wake.notify_one();
    }

    /// The next player's next tile that no thread is sampling already (a
    /// tile being sampled takes the job along, to answer it too), None once
    /// the service stops. The tile is marked as sampling: [`Self::finish`] it.
    /// Thread `n` takes none while the brake allows `n` threads or fewer: it waits
    /// (thread 0 too, but it goes on retrying the connections with a backlog). `now` judges how
    /// long the queued tiles have waited (see [`Self::pick`]).
    fn take(&self, n: usize, now: Instant) -> Option<(Job, Instant, TileKey)> {
        let mut queue = lock(&self.queue);
        // When the blocked players are next retried: set on first finding
        // them, kept across wakeups (a pushed job must not put it off).
        let mut retry_at: Option<Instant> = None;
        loop {
            if queue.stop {
                return None;
            }
            let may_sample = n < self.allowed.load(Ordering::Relaxed);
            if !may_sample && n > 0 {
                queue = self
                    .parked
                    .wait(queue)
                    .unwrap_or_else(PoisonError::into_inner);
                continue;
            }
            let next = if may_sample {
                queue.players.pop_front()
            } else {
                None
            };
            let Some((conn, mut jobs)) = next else {
                if queue.blocked.is_empty() {
                    retry_at = None;
                    queue = self
                        .wake
                        .wait(queue)
                        .unwrap_or_else(PoisonError::into_inner);
                    continue;
                }
                // Idle with a connection's replies held back: look at it again
                // soon, at the deadline set when first found, however often a
                // pushed job wakes this thread meanwhile.
                let deadline = *retry_at.get_or_insert_with(|| Instant::now() + RETRY);
                let remaining = deadline.saturating_duration_since(Instant::now());
                if remaining.is_zero() {
                    retry_at = None;
                    drop(queue);
                    self.retry_blocked();
                    queue = lock(&self.queue);
                    continue;
                }
                let (idle, _) = self
                    .wake
                    .wait_timeout(queue, remaining)
                    .unwrap_or_else(PoisonError::into_inner);
                queue = idle;
                continue;
            };
            // The player's nearest tile now; tiles nobody needs any more are refused, unsampled.
            let mut dropped = Vec::new();
            let picked = self.pick(&mut jobs, &mut dropped, now);
            if !jobs.is_empty() {
                queue.players.push_back((conn, jobs));
            }
            if !dropped.is_empty() {
                // Answered with the queue unlocked: a reply takes its player's lock.
                drop(queue);
                self.refuse(dropped);
                queue = lock(&self.queue);
                if queue.stop {
                    continue;
                }
            }
            let Some((job, queued)) = picked else {
                continue;
            };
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

    /// The tile of `jobs` (one player's, oldest first) to sample next: the nearest to where the
    /// player is now, the oldest of equals, unless the oldest has waited [`MAX_WAIT`]. A tile the player left behind (past the distance
    /// and `SLACK` from where it is, in a level it left, or in terrain that is not served
    /// any more) goes to `dropped`; one of a player who left is forgotten. A player the tick
    /// has not settled (it is changing level) is not judged: its oldest tile. `now` is when the
    /// picking happens (the tests pass the instant they queued at, so a paused test thread cannot
    /// age a tile past [`MAX_WAIT`] by itself).
    fn pick(
        &self,
        jobs: &mut VecDeque<(Job, Instant)>,
        dropped: &mut Vec<(Job, Instant)>,
        now: Instant,
    ) -> Option<(Job, Instant)> {
        let at = jobs.front().and_then(|(job, _)| {
            lock(&job.seat.at)
                .as_ref()
                .map(|at| (at.position, at.level.clone(), at.serving))
        });
        let Some((position, level, serving)) = at else {
            // Not judged (changing level), but a player who left is not sampled for.
            while jobs
                .front()
                .is_some_and(|(job, _)| job.seat.gone.load(Ordering::Acquire))
            {
                jobs.pop_front();
            }
            return jobs.pop_front();
        };
        let mut kept = VecDeque::with_capacity(jobs.len());
        for (job, queued) in jobs.drain(..) {
            if job.seat.gone.load(Ordering::Acquire) {
                continue;
            }
            if serving && *job.level == *level && job.request.allowed(self.distance, position) {
                kept.push_back((job, queued));
            } else {
                dropped.push((job, queued));
            }
        }
        *jobs = kept;
        if jobs
            .front()
            .is_some_and(|(_, queued)| now.saturating_duration_since(*queued) >= MAX_WAIT)
        {
            return jobs.pop_front();
        }
        let nearest = jobs
            .iter()
            .enumerate()
            .min_by(|(_, (a, _)), (_, (b, _))| {
                let (a, b) = (
                    a.request.gap_squared(position),
                    b.request.gap_squared(position),
                );
                a.total_cmp(&b)
            })
            .map(|(at, _)| at)?;
        jobs.remove(nearest)
    }

    /// Answer the jobs `pick` dropped with a refusal, which frees their slots. The client
    /// asks again for a tile it still wants.
    fn refuse(&self, jobs: Vec<(Job, Instant)>) {
        let now = Instant::now();
        lock(&self.report).dropped += jobs.len() as u64;
        for (job, queued) in jobs {
            job.seat.deliver(
                self,
                Completed {
                    level: job.level,
                    data: refusal(job.request.id),
                    queued,
                    finished: now,
                    sampled: false,
                },
            );
        }
    }

    /// `job`'s tile is `tile`: answer it and every job that waited for it,
    /// each to its player, from here.
    fn finish(&self, key: TileKey, tile: &[u8], job: Job, queued: Instant) {
        let waiting = lock(&self.queue).sampling.remove(&key).unwrap_or_default();
        let finished = Instant::now();
        lock(&self.worked).hits += waiting.len() as u64;
        for (job, queued) in std::iter::once((job, queued)).chain(waiting) {
            job.seat.deliver(
                self,
                Completed {
                    level: job.level,
                    data: reply(job.request.id, tile),
                    queued,
                    finished,
                    sampled: true,
                },
            );
        }
        self.retry_blocked();
        if self.timing {
            lock(&self.report).log_if_due(
                Instant::now(),
                self.workers,
                self.allowed.load(Ordering::Relaxed),
                || std::mem::take(&mut *lock(&self.worked)),
            );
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
    use horizon_protocol::buf::Reader;
    use std::{sync::atomic::AtomicUsize, time::Duration};

    const OVERWORLD: &str = "minecraft:overworld";
    const NETHER: &str = "minecraft:the_nether";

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

    /// A connection that keeps what it is sent.
    #[derive(Default)]
    struct Tap {
        sent: Mutex<Vec<Vec<u8>>>,
        backlog: AtomicUsize,
    }
    impl Wire for Tap {
        fn send(&self, data: Vec<u8>) {
            lock(&self.sent).push(data);
        }
        fn backlog(&self) -> usize {
            self.backlog.load(Ordering::Relaxed)
        }
    }
    impl Tap {
        fn count(&self) -> usize {
            lock(&self.sent).len()
        }
        /// What was sent, by request id.
        fn replies(&self) -> Vec<Vec<u8>> {
            let mut replies = lock(&self.sent).clone();
            replies.sort_by_key(|r| reply_id(r));
            replies
        }
    }
    /// Whether a reply is a refusal.
    fn refused(reply: &[u8]) -> bool {
        // The id's varint, then the status.
        let mut r = Reader::new(reply);
        r.varint().unwrap();
        r.u8().unwrap() == 1
    }

    /// A player in `level`, as the tick settles it, at the origin.
    fn seat(
        service: &Service,
        conn: u32,
        level: &str,
        source: &Arc<dyn LodSource>,
    ) -> (Arc<Seat>, Arc<Tap>) {
        let tap = Arc::new(Tap::default());
        let seat = service.front().seat(conn, tap.clone());
        seat.settle([0.0; 3], level, Some(source.clone()), None);
        (seat, tap)
    }

    fn wait_for(what: &str, mut done: impl FnMut() -> bool) {
        let start = Instant::now();
        while !done() {
            assert!(start.elapsed() < Duration::from_secs(10), "{what}");
            thread::sleep(Duration::from_millis(2));
        }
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
    struct Counted(Arc<AtomicUsize>);
    impl LodSampler for Counted {
        fn sample(&mut self, x: i32, z: i32) -> Option<crate::lod::Surface> {
            self.0.fetch_add(1, Ordering::Relaxed);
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
    fn counted() -> (Arc<AtomicUsize>, Arc<dyn LodSource>) {
        let columns = Arc::new(AtomicUsize::new(0));
        (columns.clone(), Arc::new(Counted(columns)))
    }

    /// A player at the origin, in the Overworld, held to `offer`.
    fn player(offer: Offer, source: &Arc<dyn LodSource>, now: Instant) -> Player {
        let mut player = Player::new(offer, now);
        player.view = Some(View {
            position: [0.0; 3],
            level: OVERWORLD.into(),
            source: Some(source.clone()),
            save: None,
        });
        player
    }

    /// What a player's slots and burst are, by asking until each refuses.
    fn limits_of(offer: Offer, source: &Arc<dyn LodSource>, now: Instant) -> (usize, usize) {
        let served = |a: Admit| matches!(a, Admit::Serve(..));
        let mut one = player(offer, source, now);
        let mut slots = 0;
        while served(one.admit(64, &request(0, 0), now)) {
            slots += 1;
        }
        // Out-of-reach requests are refused, and charged like any: the rest of the burst.
        let mut spent = slots + 1;
        while matches!(one.admit(64, &request(0, 1 << 20), now), Admit::Refuse(..)) {
            spent += 1;
        }
        (slots, spent)
    }

    #[test]
    fn players_are_held_to_their_rate_and_slots() {
        let now = Instant::now();
        let (_, source) = counted();
        let served = |a: Admit| matches!(a, Admit::Serve(..));
        let offer = Offer::new(64);
        let mut one = player(offer, &source, now);
        for _ in 0..offer.in_flight {
            assert!(served(one.admit(64, &request(0, 0), now)));
        }
        // Every slot taken: refused until a reply leaves.
        let Admit::Refuse(reply, Refused::Full) = one.admit(64, &request(5, 0), now) else {
            panic!("slots full");
        };
        assert_eq!(reply, refusal(5));
        let mut two = player(offer, &source, now);
        assert!(served(two.admit(64, &request(0, 0), now)));
        // Out of reach: refused, and charged like any request.
        assert!(matches!(
            two.admit(64, &request(0, 1 << 20), now),
            Admit::Refuse(_, Refused::Other)
        ));
        let mut spent = offer.in_flight as usize + 1;
        while matches!(one.admit(64, &request(0, 1 << 20), now), Admit::Refuse(..)) {
            spent += 1;
        }
        // The burst spent, every request is a strike, up to a kick.
        assert_eq!(
            spent,
            (BURST_SECONDS * f64::from(offer.per_second)) as usize
        );
        for _ in 1..STRIKES - 1 {
            assert!(matches!(one.admit(64, &request(0, 0), now), Admit::Ignore));
        }
        assert!(matches!(one.admit(64, b"junk", now), Admit::Kick));
        // A second later there are tokens again; a free slot serves.
        let later = now + Duration::from_secs(1);
        one.in_flight = 0;
        assert!(served(one.admit(64, &request(0, 0), later)));
        // A level with no far terrain refuses.
        one.view.as_mut().unwrap().source = None;
        assert!(matches!(
            one.admit(64, &request(9, 0), later),
            Admit::Refuse(..)
        ));
    }

    #[test]
    fn a_player_is_held_to_the_offer_it_was_given_not_the_servers_newest() {
        // A client of an older server reads 8 waiting and 64 a second and keeps to it; the
        // server's limits for any player are the numbers it offered that player. Independent
        // expected values: the slots are the offer's, the burst four seconds of its rate.
        let now = Instant::now();
        let (_, source) = counted();
        for (in_flight, per_second) in [(8, 64), (32, 256), (3, 10)] {
            let offer = Offer {
                distance: 64,
                in_flight,
                per_second,
            };
            assert_eq!(
                limits_of(offer, &source, now),
                (in_flight as usize, 4 * per_second as usize),
                "{in_flight} waiting, {per_second} a second"
            );
        }
        // The offer a server makes is the one its players are held to.
        let offer = Offer::new(64);
        assert_eq!(
            limits_of(offer, &source, now),
            (offer.in_flight as usize, 4 * offer.per_second as usize)
        );
    }

    #[test]
    fn a_player_who_breaks_the_limits_is_kicked() {
        let (_, source) = counted();
        let service = Service::with_workers(64, Vec::new(), 1);
        let (seat, tap) = seat(&service, 1, OVERWORLD, &source);
        let now = Instant::now();
        // Junk takes a token each and is a strike each: the 64th kicks.
        let results: Vec<Handled> = (0..STRIKES).map(|_| seat.request(b"junk", now)).collect();
        assert!(
            results[..STRIKES as usize - 1]
                .iter()
                .all(|h| *h == Handled::Ok)
        );
        assert_eq!(results[STRIKES as usize - 1], Handled::Kick);
        // Nothing was answered: the client sent none it can read.
        assert_eq!(tap.count(), 0);
    }

    #[test]
    fn a_player_asking_faster_than_the_offer_is_kicked_after_its_burst_and_strikes() {
        let (_, source) = counted();
        let service = Service::with_workers(64, Vec::new(), 1);
        let (seat, tap) = seat(&service, 1, OVERWORLD, &source);
        let offer = service.offer();
        let now = Instant::now();
        // Requests out of reach are answered with a refusal as long as the bucket has tokens;
        // past the offer's burst each is a strike, and the 64th of them kicks.
        let burst = 4 * offer.per_second as usize;
        for i in 0..burst {
            assert_eq!(
                seat.request(&request(0, 1 << 20), now),
                Handled::Ok,
                "request {i}"
            );
        }
        wait_for("the burst refused", || tap.count() == burst);
        for _ in 1..STRIKES {
            assert_eq!(seat.request(&request(0, 1 << 20), now), Handled::Ok);
        }
        assert_eq!(seat.request(&request(0, 1 << 20), now), Handled::Kick);
        // The strikes were not answered.
        assert_eq!(tap.count(), burst);
    }

    #[test]
    fn a_request_is_answered_without_a_tick() {
        let names: Vec<String> = ["minecraft:plains", "minecraft:desert"]
            .map(String::from)
            .into();
        let (columns, source) = counted();
        let service = Service::with_workers(64, names.clone(), 2);
        // The tick settles the player once, and never again.
        let (seat, tap) = seat(&service, 1, OVERWORLD, &source);
        seat.request(&request(5, -16), Instant::now());
        // Out of reach is refused on the spot.
        seat.request(&request(6, 1 << 20), Instant::now());
        wait_for("both answered", || tap.count() == 2);
        let mut fresh = Counted(Arc::default());
        let fresh = fresh.grid(-16, 0, 1, SIDE);
        let got = tap.replies();
        assert_eq!(got[0], encode_reply(5, Some(&fresh), &names));
        assert_eq!(got[1], refusal(6));
        // Each answered its slot: the 8 slots are free again.
        assert_eq!(lock(&seat.player).in_flight, 0);
        assert_eq!(columns.load(Ordering::Relaxed), SIDE * SIDE);
    }

    #[test]
    fn a_request_before_the_tick_settled_the_player_waits_for_it() {
        let (_, source) = counted();
        let service = Service::with_workers(64, Vec::new(), 1);
        let tap = Arc::new(Tap::default());
        let seat = service.front().seat(1, tap.clone());
        // It holds its slot, and nothing is sampled or answered.
        seat.request(&request(1, -16), Instant::now());
        seat.request(&request(2, 1 << 20), Instant::now());
        assert_eq!(lock(&seat.player).in_flight, 2);
        thread::sleep(Duration::from_millis(50));
        assert_eq!(tap.count(), 0);
        // The tick settles it: the one out of reach is refused now, the other served.
        seat.settle([0.0; 3], OVERWORLD, Some(source), None);
        wait_for("both answered", || tap.count() == 2);
        let got = tap.replies();
        assert!(!refused(&got[0]) && refused(&got[1]));
        assert_eq!(lock(&seat.player).in_flight, 0);
    }

    #[test]
    fn a_request_that_waited_for_the_tick_is_refused_when_the_player_settles_on_protected_terrain()
    {
        let service = Service::with_workers(64, Vec::new(), 1);
        let tap = Arc::new(Tap::default());
        let seat = service.front().seat(1, tap.clone());
        seat.request(&request(1, -16), Instant::now());
        assert_eq!(lock(&seat.player).in_flight, 1);
        // Settled with no source (`terrain_protected`): the request in reach is refused, not sampled.
        seat.settle([0.0; 3], OVERWORLD, None, None);
        assert_eq!(tap.count(), 1);
        assert!(refused(&tap.replies()[0]));
        assert_eq!(lock(&seat.player).in_flight, 0);
    }

    #[test]
    fn players_asking_for_the_same_tile_cost_one_sample_and_get_the_same_bytes() {
        let names: Vec<String> = ["minecraft:plains", "minecraft:desert"]
            .map(String::from)
            .into();
        let service = Service::new(64, names.clone());
        let (columns, source) = counted();
        let now = Instant::now();
        // Four players, the same tile, each its own id; one asks again later.
        let seats: Vec<_> = (1..=4)
            .map(|conn| seat(&service, conn, OVERWORLD, &source))
            .collect();
        for (i, id) in [(0, 5), (1, 300), (2, 7), (3, 1 << 20), (0, 6)] {
            seats[i].0.request(&request(id, -16), now);
        }
        wait_for("five replies", || {
            seats.iter().map(|(_, tap)| tap.count()).sum::<usize>() == 5
        });
        // Five jobs waited in the queue; one was sampled, four came from the cache.
        let worked = *lock(&service.shared.worked);
        assert_eq!(
            (worked.queue.count(), worked.sample.count(), worked.hits),
            (5, 1, 4)
        );
        assert_eq!(columns.load(Ordering::Relaxed), SIDE * SIDE);
        // Each the bytes a fresh sample makes for its id.
        let mut fresh = Counted(Arc::default());
        let fresh = fresh.grid(-16, 0, 1, SIDE);
        for (_, tap) in &seats {
            for reply in tap.replies() {
                let id = reply_id(&reply).unwrap();
                assert_eq!(reply, encode_reply(id, Some(&fresh), &names));
            }
        }
        // Another level, or the same one under another source, is sampled anew.
        let reopened = counted().1;
        seats[1]
            .0
            .settle([0.0; 3], NETHER, Some(source.clone()), None);
        seats[1].0.request(&request(8, -16), now);
        seats[2].0.settle([0.0; 3], OVERWORLD, Some(reopened), None);
        seats[2].0.request(&request(8, -16), now);
        wait_for("both replies", || {
            seats[1].1.count() == 2 && seats[2].1.count() == 2
        });
        // `reopened` counts apart: 1 more tile of this one, 1 of the other.
        assert_eq!(columns.load(Ordering::Relaxed), 2 * SIDE * SIDE);
    }

    #[test]
    fn a_sampler_that_panics_refuses_the_tile_and_frees_the_slot() {
        let source: Arc<dyn LodSource> = Arc::new(Brittle);
        let service = Service::new(64, Vec::new());
        let (seat, tap) = seat(&service, 1, OVERWORLD, &source);
        for (id, x) in [(1, -16), (2, 0)] {
            seat.request(&request(id, x), Instant::now());
        }
        wait_for("both answered", || tap.count() == 2);
        // By request id, whichever thread finished first.
        let by_id: Vec<(u32, bool)> = tap
            .replies()
            .iter()
            .map(|reply| (reply_id(reply).unwrap(), refused(reply)))
            .collect();
        assert_eq!(by_id, [(1, true), (2, false)]);
        assert_eq!(lock(&seat.player).in_flight, 0);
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
        columns: Arc<AtomicUsize>,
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

    fn gated(until: usize) -> (Arc<Gate>, Arc<AtomicUsize>, Arc<dyn LodSource>) {
        let gate = Arc::new(Gate::default());
        let columns = Arc::new(AtomicUsize::new(0));
        let source = Arc::new(Gated {
            gate: gate.clone(),
            until,
            columns: columns.clone(),
        });
        (gate, columns, source)
    }

    fn job(seat: &Arc<Seat>, id: u32, x: i32, source: &Arc<dyn LodSource>) -> Job {
        Job {
            seat: seat.clone(),
            level: OVERWORLD.into(),
            source: source.clone(),
            save: None,
            request: Request {
                id,
                x,
                z: 0,
                stride: 1,
                approximate: false,
            },
        }
    }

    #[test]
    fn a_tile_being_sampled_answers_the_players_who_ask_meanwhile() {
        let names: Vec<String> = ["minecraft:plains", "minecraft:desert"]
            .map(String::from)
            .into();
        let (gate, columns, source) = gated(usize::MAX);
        let service = Service::with_workers(64, names.clone(), 2);
        let seats: Vec<_> = (1..=3)
            .map(|conn| seat(&service, conn, OVERWORLD, &source))
            .collect();
        let now = Instant::now();
        service.shared.push(job(&seats[0].0, 5, -16, &source), now);
        wait_for("a thread starts sampling", || gate.arrived() == 1);
        // The tile is in the middle of being sampled: the other thread takes
        // these two and leaves them waiting for it.
        service
            .shared
            .push(job(&seats[1].0, 300, -16, &source), now);
        service.shared.push(job(&seats[2].0, 7, -16, &source), now);
        wait_for("the other thread takes both jobs", || {
            let queue = lock(&service.shared.queue);
            queue.players.is_empty() && queue.sampling.values().map(Vec::len).sum::<usize>() == 2
        });
        gate.open();
        wait_for("three replies", || {
            seats.iter().map(|(_, tap)| tap.count()).sum::<usize>() == 3
        });
        let mut fresh = Counted(Arc::default());
        let fresh = fresh.grid(-16, 0, 1, SIDE);
        for ((_, tap), id) in seats.iter().zip([5, 300, 7]) {
            assert_eq!(tap.replies(), [encode_reply(id, Some(&fresh), &names)]);
        }
        // One sample of SIDE * SIDE columns served the three.
        assert_eq!(columns.load(Ordering::Relaxed), SIDE * SIDE);
        let worked = *lock(&service.shared.worked);
        assert_eq!((worked.sample.count(), worked.hits), (1, 2));
        assert!(lock(&service.shared.queue).sampling.is_empty());
    }

    #[test]
    fn the_threads_sample_different_tiles_at_once() {
        // Each sampler waits for the other: a lone thread would time out.
        let (gate, _, source) = gated(2);
        let service = Service::with_workers(64, Vec::new(), 2);
        let (seat, tap) = seat(&service, 1, OVERWORLD, &source);
        let now = Instant::now();
        service.shared.push(job(&seat, 1, -16, &source), now);
        service.shared.push(job(&seat, 2, 16, &source), now);
        wait_for("both answered", || tap.count() == 2);
        let state = lock(&gate.state);
        assert_eq!(state.arrived, 2);
        assert!(!state.timed_out);
    }

    #[test]
    fn threads_past_the_number_allowed_take_no_tile_until_more_are() {
        // Every sampler waits at the gate until it opens.
        let (gate, columns, source) = gated(usize::MAX);
        let service = Service::with_workers(64, Vec::new(), 3);
        let (seat, tap) = seat(&service, 1, OVERWORLD, &source);
        let now = Instant::now();
        service.shared.set_allowed(0);
        for id in 0..3 {
            service
                .shared
                .push(job(&seat, id, 16 * id as i32, &source), now);
        }
        thread::sleep(Duration::from_millis(150));
        assert_eq!(gate.arrived(), 0, "none allowed, none samples");
        service.shared.set_allowed(1);
        wait_for("one thread samples", || gate.arrived() == 1);
        thread::sleep(Duration::from_millis(150));
        assert_eq!(gate.arrived(), 1, "one allowed, one samples");
        service.shared.set_allowed(3);
        wait_for("the others sample too", || gate.arrived() == 3);
        gate.open();
        wait_for("all answered", || tap.count() == 3);
        assert_eq!(columns.load(Ordering::Relaxed), 3 * SIDE * SIDE);
        // Back to one: a further tile is still sampled, by the first thread.
        service.shared.set_allowed(1);
        service.shared.push(job(&seat, 3, 48, &source), now);
        wait_for("answered", || tap.count() == 4);
    }

    #[test]
    fn each_thread_takes_the_next_players_next_tile() {
        let source = counted().1;
        let shared = Arc::new(WorkerShared::new(64, 1));
        let front = Front(Arc::downgrade(&shared));
        let now = Instant::now();
        // Player 1 queued three tiles before the others queued one each.
        let seats: Vec<_> = (1..=3)
            .map(|conn| front.seat(conn, Arc::new(Tap::default())))
            .collect();
        for (conn, x) in [(1, 0), (1, 16), (1, 32), (2, 48), (3, 64)] {
            shared.push(job(&seats[conn - 1], 0, x, &source), now);
        }
        let order: Vec<(u32, i32)> = (0..5)
            .map(|_| {
                let (job, _, _) = shared.take(0, now).expect("a job");
                (job.seat.conn, job.request.x)
            })
            .collect();
        assert_eq!(order, [(1, 0), (2, 48), (3, 64), (1, 16), (1, 32)]);
    }

    /// The x of the next `count` tiles thread 0 takes (at `now`, the instant they were queued
    /// at), each finished (refused) as it is taken.
    fn takes(shared: &WorkerShared, count: usize, now: Instant) -> Vec<i32> {
        (0..count)
            .map(|_| {
                let (job, queued, key) = shared.take(0, now).expect("a job");
                let x = job.request.x;
                shared.finish(key, &encode_tile(None, &[]), job, queued);
                x
            })
            .collect()
    }

    #[test]
    fn a_player_s_next_tile_is_the_nearest_to_where_it_is_now() {
        let source = counted().1;
        let shared = Arc::new(WorkerShared::new(64, 1));
        let front = Front(Arc::downgrade(&shared));
        let now = Instant::now();
        let seat = front.seat(1, Arc::new(Tap::default()));
        // Tiles are 16 blocks wide; asked far to near, from the origin.
        seat.settle([0.0; 3], OVERWORLD, Some(source.clone()), None);
        for x in [640, 160, 320, 0] {
            shared.push(job(&seat, 0, x, &source), now);
        }
        assert_eq!(takes(&shared, 4, now), [0, 160, 320, 640]);
        // The player moved on after the tiles were asked: the nearest to where it is now first.
        // From x = 700 the tiles at 640, 320, 160 and 0 are 44, 364, 524 and 684 blocks away.
        for x in [0, 160, 320, 640] {
            shared.push(job(&seat, 0, x, &source), now);
        }
        seat.settle([700.0, 64.0, 0.0], OVERWORLD, Some(source.clone()), None);
        assert_eq!(takes(&shared, 4, now), [640, 320, 160, 0]);
        // Tiles as near as each other keep their order: from x = 8 the tiles at -16 and 16
        // are both 8 blocks away.
        seat.settle([8.0, 64.0, 0.0], OVERWORLD, Some(source.clone()), None);
        for x in [16, -16] {
            shared.push(job(&seat, 0, x, &source), now);
        }
        assert_eq!(takes(&shared, 2, now), [16, -16]);
        // Players still take turns, each its own nearest.
        let other = front.seat(2, Arc::new(Tap::default()));
        other.settle([0.0; 3], OVERWORLD, Some(source.clone()), None);
        seat.settle([0.0; 3], OVERWORLD, Some(source.clone()), None);
        for x in [320, 48] {
            shared.push(job(&seat, 0, x, &source), now);
        }
        shared.push(job(&other, 0, 480, &source), now);
        assert_eq!(takes(&shared, 3, now), [48, 480, 320]);
    }

    #[test]
    fn a_tile_that_waited_too_long_goes_before_nearer_ones() {
        let source = counted().1;
        let shared = Arc::new(WorkerShared::new(64, 1));
        let front = Front(Arc::downgrade(&shared));
        let seat = front.seat(1, Arc::new(Tap::default()));
        seat.settle([0.0; 3], OVERWORLD, Some(source.clone()), None);
        let now = Instant::now();
        // The far tile was asked a second ago, the near ones just now: a player on the move
        // keeps asking for nearer ones, which would leave the far tile waiting for ever.
        shared.push(job(&seat, 0, 640, &source), now - 4 * MAX_WAIT);
        for x in [320, 0] {
            shared.push(job(&seat, 0, x, &source), now);
        }
        assert_eq!(takes(&shared, 3, now), [640, 0, 320]);
    }

    #[test]
    fn a_queued_tile_the_player_left_behind_is_refused_and_not_sampled() {
        let names: Vec<String> = ["minecraft:plains", "minecraft:desert"]
            .map(String::from)
            .into();
        let (gate, columns, source) = gated(usize::MAX);
        let service = Service::with_workers(64, names.clone(), 1);
        let (player, tap) = seat(&service, 1, OVERWORLD, &source);
        let (other, other_tap) = seat(&service, 2, OVERWORLD, &source);
        // The only thread is busy with the first tile; two more of the player's wait behind
        // it, and another player asks for one of them.
        for (id, x) in [(1, -16), (2, 16), (3, 32)] {
            player.request(&request(id, x), Instant::now());
        }
        wait_for("sampling starts", || gate.arrived() == 1);
        other.request(&request(9, 16), Instant::now());
        // The player is now 100,000 blocks away: past 64 chunks and `SLACK`.
        player.settle(
            [100_000.0, 64.0, 0.0],
            OVERWORLD,
            Some(source.clone()),
            None,
        );
        gate.open();
        wait_for("all answered", || {
            tap.count() == 3 && other_tap.count() == 1
        });
        // The tile being sampled was not cancelled. The two waiting were refused, each under
        // its id, and not sampled; every slot is free. The other player's own request for
        // one of them is served: dropping one player's job takes nothing from another's.
        let got = tap.replies();
        assert!(!refused(&got[0]) && refused(&got[1]) && refused(&got[2]));
        assert_eq!(
            other_tap.replies(),
            [encode_reply(
                9,
                Some(&Counted(Arc::default()).grid(16, 0, 1, SIDE)),
                &names
            )]
        );
        assert_eq!(columns.load(Ordering::Relaxed), 2 * SIDE * SIDE);
        assert_eq!(lock(&player.player).in_flight, 0);
        assert_eq!(lock(&service.shared.report).dropped, 2);
        // The two refusals are not among the sent tiles the timing spans describe:
        // only the sampled tile and the other player's count there.
        wait_for("sent totals settled", || {
            lock(&service.shared.report).total.count() == 2
        });
    }

    #[test]
    fn unsampled_refusals_bypass_a_backlogged_connection_so_their_slots_free() {
        let (gate, _, source) = gated(usize::MAX);
        let service = Service::with_workers(64, Vec::new(), 1);
        let (seat, tap) = seat(&service, 1, OVERWORLD, &source);
        // The connection is backlogged: sampled replies are held for it to drain.
        tap.backlog.store(BACKLOG + 1, Ordering::Relaxed);
        for (id, x) in [(1, -16), (2, 16), (3, 32)] {
            seat.request(&request(id, x), Instant::now());
        }
        wait_for("sampling starts", || gate.arrived() == 1);
        // The player is now 100,000 blocks away, still in this level and source.
        seat.settle(
            [100_000.0, 64.0, 0.0],
            OVERWORLD,
            Some(source.clone()),
            None,
        );
        gate.open();
        // The tiles still queued are refused unsampled: the refusals go out behind the
        // backlog anyway, freeing their slots, while the sampled tile is held.
        wait_for("the refusals", || tap.count() == 2);
        let got: Vec<_> = tap
            .replies()
            .iter()
            .map(|r| (reply_id(r), refused(r)))
            .collect();
        assert_eq!(got, [(Some(2), true), (Some(3), true)]);
        {
            let player = lock(&seat.player);
            assert_eq!(player.ready.len(), 1);
            assert_eq!(player.in_flight, 1);
        }
        tap.backlog.store(0, Ordering::Relaxed);
        wait_for("the sampled tile", || tap.count() == 3);
        assert_eq!(lock(&seat.player).in_flight, 0);
    }

    #[test]
    fn a_player_who_left_while_changing_level_is_not_sampled_for() {
        let source = counted().1;
        let shared = Arc::new(WorkerShared::new(64, 1));
        let front = Front(Arc::downgrade(&shared));
        let now = Instant::now();
        let gone = front.seat(1, Arc::new(Tap::default()));
        gone.settle([0.0; 3], OVERWORLD, Some(source.clone()), None);
        shared.push(job(&gone, 0, 640, &source), now);
        let staying = front.seat(2, Arc::new(Tap::default()));
        staying.settle([0.0; 3], OVERWORLD, Some(source.clone()), None);
        shared.push(job(&staying, 0, 320, &source), now);
        // Changing level (unsettled, so no `Where` to judge by), then gone:
        // its queued tile is dropped, not sampled, and the other player's is taken.
        gone.unsettle();
        gone.close();
        assert_eq!(takes(&shared, 1, now), [320]);
    }

    #[test]
    fn a_queued_tile_of_a_level_the_player_left_or_of_protected_terrain_is_refused() {
        let (gate, columns, source) = gated(usize::MAX);
        let service = Service::with_workers(64, Vec::new(), 1);
        let (first, first_tap) = seat(&service, 1, OVERWORLD, &source);
        let (left, left_tap) = seat(&service, 2, OVERWORLD, &source);
        let (protected, protected_tap) = seat(&service, 3, OVERWORLD, &source);
        first.request(&request(1, -16), Instant::now());
        wait_for("sampling starts", || gate.arrived() == 1);
        left.request(&request(2, 16), Instant::now());
        protected.request(&request(3, 32), Instant::now());
        left.settle([0.0; 3], NETHER, Some(source.clone()), None);
        protected.settle([0.0; 3], OVERWORLD, None, None);
        gate.open();
        wait_for("all answered", || {
            first_tap.count() + left_tap.count() + protected_tap.count() == 3
        });
        assert!(!refused(&first_tap.replies()[0]));
        assert!(refused(&left_tap.replies()[0]) && refused(&protected_tap.replies()[0]));
        assert_eq!(columns.load(Ordering::Relaxed), SIDE * SIDE);
    }

    #[test]
    fn a_tile_whose_asker_moved_away_while_it_was_sampled_still_serves_the_others() {
        let names: Vec<String> = ["minecraft:plains", "minecraft:desert"]
            .map(String::from)
            .into();
        let (gate, columns, source) = gated(usize::MAX);
        let service = Service::with_workers(64, names.clone(), 2);
        let (a, tap_a) = seat(&service, 1, OVERWORLD, &source);
        let (b, tap_b) = seat(&service, 2, OVERWORLD, &source);
        a.request(&request(1, -16), Instant::now());
        wait_for("sampling starts", || gate.arrived() == 1);
        // B asks for it meanwhile: the other thread leaves its job waiting for the sample.
        b.request(&request(2, -16), Instant::now());
        wait_for("B waits for it", || {
            lock(&service.shared.queue)
                .sampling
                .values()
                .map(Vec::len)
                .sum::<usize>()
                == 1
        });
        a.settle(
            [100_000.0, 64.0, 0.0],
            OVERWORLD,
            Some(source.clone()),
            None,
        );
        gate.open();
        wait_for("both answered", || tap_a.count() + tap_b.count() == 2);
        let mut fresh = Counted(Arc::default());
        let fresh = fresh.grid(-16, 0, 1, SIDE);
        assert_eq!(tap_a.replies(), [encode_reply(1, Some(&fresh), &names)]);
        assert_eq!(tap_b.replies(), [encode_reply(2, Some(&fresh), &names)]);
        // It is kept: the next player's request is answered without a sample.
        let (c, tap_c) = seat(&service, 3, OVERWORLD, &source);
        c.request(&request(3, -16), Instant::now());
        wait_for("C answered", || tap_c.count() == 1);
        assert_eq!(tap_c.replies(), [encode_reply(3, Some(&fresh), &names)]);
        assert_eq!(columns.load(Ordering::Relaxed), SIDE * SIDE);
    }

    #[test]
    fn stopping_the_service_ends_its_threads_and_drops_what_waits() {
        let source = counted().1;
        let tap = Arc::new(Tap::default());
        let seat = {
            let service = Service::with_workers(64, Vec::new(), 3);
            let seat = service.front().seat(1, tap.clone());
            for x in 0..40 {
                service
                    .shared
                    .push(job(&seat, 0, 16 * x, &source), Instant::now());
            }
            seat
        };
        // The threads were joined, the queue dropped: nothing holds the source
        // (or a sampler of it).
        assert_eq!(Arc::strong_count(&source), 1);
        // A request to a stopped service is refused, not left to time out.
        seat.request(&request(9, 0), Instant::now());
        assert_eq!(tap.replies(), [refusal(9)]);
    }

    #[test]
    fn a_tile_sampled_in_the_level_the_player_left_is_refused_never_sent() {
        let (gate, _, source) = gated(usize::MAX);
        let service = Service::with_workers(64, Vec::new(), 1);
        let (seat, tap) = seat(&service, 1, OVERWORLD, &source);
        seat.request(&request(4, -16), Instant::now());
        wait_for("sampling starts", || gate.arrived() == 1);
        // The player changes level while the tile is sampled: the tick
        // unsettles it before it queues the `Respawn`, and settles it in the
        // new level at its end.
        seat.unsettle();
        gate.open();
        wait_for("the tile waits", || lock(&seat.player).ready.len() == 1);
        // Nothing is sent while the player's level is unknown.
        thread::sleep(Duration::from_millis(30));
        assert_eq!(tap.count(), 0);
        seat.settle([0.0; 3], NETHER, Some(source.clone()), None);
        let reply = &tap.replies()[0];
        assert!(refused(reply));
        assert_eq!(reply_id(reply), Some(4));
        assert_eq!(lock(&seat.player).in_flight, 0);
    }

    #[test]
    fn a_tile_that_waited_for_the_tick_is_sent_when_the_player_stayed() {
        let (gate, _, source) = gated(usize::MAX);
        let service = Service::with_workers(64, Vec::new(), 1);
        let (seat, tap) = seat(&service, 1, OVERWORLD, &source);
        seat.request(&request(4, -16), Instant::now());
        wait_for("sampling starts", || gate.arrived() == 1);
        // A respawn in the same level.
        seat.unsettle();
        gate.open();
        wait_for("the tile waits", || lock(&seat.player).ready.len() == 1);
        assert_eq!(tap.count(), 0);
        seat.settle([0.0; 3], OVERWORLD, Some(source), None);
        assert!(!refused(&tap.replies()[0]));
    }

    #[test]
    fn a_tile_for_a_player_whose_terrain_became_protected_is_refused() {
        let (gate, _, source) = gated(usize::MAX);
        let service = Service::with_workers(64, Vec::new(), 1);
        let (seat, tap) = seat(&service, 1, OVERWORLD, &source);
        seat.request(&request(4, -16), Instant::now());
        wait_for("sampling starts", || gate.arrived() == 1);
        // The tick settles the same level with no source: protected terrain.
        seat.settle([0.0; 3], OVERWORLD, None, None);
        gate.open();
        wait_for("the reply", || tap.count() == 1);
        assert!(refused(&tap.replies()[0]));
        // And a request now is refused at once.
        seat.request(&request(5, -16), Instant::now());
        assert!(refused(&tap.replies()[1]));
    }

    #[test]
    fn a_slow_connection_gets_its_tiles_once_its_backlog_drains_without_a_tick() {
        let (_, source) = counted();
        let service = Service::with_workers(64, Vec::new(), 1);
        let (seat, tap) = seat(&service, 1, OVERWORLD, &source);
        tap.backlog.store(BACKLOG + 1, Ordering::Relaxed);
        seat.request(&request(1, -16), Instant::now());
        seat.request(&request(2, 0), Instant::now());
        wait_for("both sampled", || {
            lock(&service.shared.worked).sample.count() == 2
        });
        // Nothing is sent to a connection with a backlog, and the slots stay taken.
        thread::sleep(Duration::from_millis(50));
        assert_eq!(tap.count(), 0);
        assert_eq!(lock(&seat.player).in_flight, 2);
        // It drains: no tick, no request, and the tiles go, in order.
        tap.backlog.store(0, Ordering::Relaxed);
        wait_for("both sent", || tap.count() == 2);
        let ids: Vec<_> = lock(&tap.sent).iter().map(|r| reply_id(r)).collect();
        assert_eq!(ids, [Some(1), Some(2)]);
        assert_eq!(lock(&seat.player).in_flight, 0);
    }

    #[test]
    fn a_reply_held_for_backlog_is_refused_when_the_seat_settles_elsewhere_even_if_it_returns() {
        let (gate, _, source) = gated(usize::MAX);
        let service = Service::with_workers(64, Vec::new(), 1);
        let (seat, tap) = seat(&service, 1, OVERWORLD, &source);
        seat.request(&request(4, -16), Instant::now());
        wait_for("sampling starts", || gate.arrived() == 1);
        // The connection's backlog holds the finished reply.
        tap.backlog.store(BACKLOG + 1, Ordering::Relaxed);
        gate.open();
        wait_for("the tile waits", || lock(&seat.player).ready.len() == 1);
        // The seat settles in another level, backlog still there: the held
        // reply is refused, not kept for a possible return to its level.
        seat.unsettle();
        seat.settle([0.0; 3], NETHER, Some(source.clone()), None);
        wait_for("the refusal", || tap.count() == 1);
        assert!(refused(&tap.replies()[0]));
        assert_eq!(reply_id(&tap.replies()[0]), Some(4));
        // Back in the first level with room: nothing more is sent for it.
        tap.backlog.store(0, Ordering::Relaxed);
        seat.settle([0.0; 3], OVERWORLD, Some(source), None);
        thread::sleep(Duration::from_millis(30));
        assert_eq!(tap.count(), 1);
        assert_eq!(lock(&seat.player).in_flight, 0);
    }

    #[test]
    fn replies_behind_a_backlogged_reply_are_refused_when_the_seat_settles_in_another_level() {
        // The ready queue holds replies of both levels, `[A1, B1, A2]`
        // (B1 a late completion from an earlier visit to the other level),
        // while the player is in A with a backlogged connection. Settling
        // in B refuses the A replies — A2 too, though it stands behind the
        // eligible B1 the backlog holds — so no tile is sent when the seat
        // later returns to A.
        let (_, source) = counted();
        let service = Service::with_workers(64, Vec::new(), 1);
        let (seat, tap) = seat(&service, 1, OVERWORLD, &source);
        let now = Instant::now();
        {
            let mut player = lock(&seat.player);
            player.in_flight = 3;
            for (id, level) in [(1, OVERWORLD), (2, NETHER), (3, OVERWORLD)] {
                player.ready.push_back(Completed {
                    level: level.into(),
                    data: reply(id, b"tile"),
                    queued: now,
                    finished: now,
                    sampled: true,
                });
            }
        }
        tap.backlog.store(BACKLOG + 1, Ordering::Relaxed);
        seat.unsettle();
        seat.settle([0.0; 3], NETHER, Some(source.clone()), None);
        // Both A replies refused at once; B1 held for the backlog, its slot kept.
        let refusals: Vec<_> = tap
            .replies()
            .iter()
            .map(|r| (reply_id(r), refused(r)))
            .collect();
        assert_eq!(refusals, [(Some(1), true), (Some(3), true)]);
        {
            let player = lock(&seat.player);
            assert_eq!(player.ready.len(), 1);
            assert_eq!(player.in_flight, 1);
        }
        // Back in A with room: only B1's refusal follows. A2 is not sent
        // as a tile on the return to its level.
        tap.backlog.store(0, Ordering::Relaxed);
        seat.unsettle();
        seat.settle([0.0; 3], OVERWORLD, Some(source), None);
        let got: Vec<_> = tap
            .replies()
            .iter()
            .map(|r| (reply_id(r), refused(r)))
            .collect();
        assert_eq!(got, [(Some(1), true), (Some(2), true), (Some(3), true)]);
        assert_eq!(lock(&seat.player).in_flight, 0);
    }

    #[test]
    fn a_player_who_left_is_not_sampled_for() {
        let (gate, columns, source) = gated(usize::MAX);
        let service = Service::with_workers(64, Vec::new(), 1);
        let (a, tap_a) = seat(&service, 1, OVERWORLD, &source);
        let (b, tap_b) = seat(&service, 2, OVERWORLD, &source);
        a.request(&request(1, -16), Instant::now());
        wait_for("the thread is busy", || gate.arrived() == 1);
        b.request(&request(1, 0), Instant::now());
        b.close();
        gate.open();
        wait_for("a is answered", || tap_a.count() == 1);
        // A third player, queued behind b: answered only once the thread has
        // been past b's tile, so no fixed wait is needed to know it was dropped.
        let (c, tap_c) = seat(&service, 3, OVERWORLD, &source);
        c.request(&request(1, 32), Instant::now());
        wait_for("c is answered", || tap_c.count() == 1);
        // Only a's and c's tiles were sampled; b's was dropped, unsent.
        assert_eq!(columns.load(Ordering::Relaxed), 2 * SIDE * SIDE);
        assert_eq!(tap_b.count(), 0);
        assert!(lock(&service.shared.queue).players.is_empty());
    }
}
