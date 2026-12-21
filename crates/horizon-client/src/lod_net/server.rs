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
mod tests;
