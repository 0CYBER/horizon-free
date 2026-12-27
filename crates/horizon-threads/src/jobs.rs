//! One pool of worker threads for the whole process, shared by every source of
//! background work: chunk generation, light and meshing (the client's and each
//! of the server thread's levels), chunk encoding, far terrain.
//!
//! Before it, each of those started its own threads, about one per core each:
//! a single player world ran four or five such pools at once, ~100 threads on a
//! 32-thread CPU, and they fought each other and the render and server threads
//! for cores. Here the threads are counted once, for the machine
//! ([`configure`]), and the work goes to them in the order it matters.
//!
//! A [`Source`] keeps its own queue (it can rank its jobs again when the player
//! moves, or drop the ones that left the view); a worker that is free asks every
//! source for the [`Rank`] of its next job and runs the most urgent one: the
//! [`Class`] first, then the source's key (a chunk's distance from the player).
//! Every free worker takes the next job as soon as it is free, so no core waits
//! while work is queued, whichever source queued it. Jobs are coarse (a chunk, a
//! section, a tile: a millisecond or more), so one lock for the choice costs
//! nothing next to them.
//!
//! A worker asks the sources for their next rank under the pool's read lock
//! of its sources and nothing else, so a source may call [`Pool::notify`]
//! anywhere, its queue's lock held or not; a notify never waits for a worker.
//!
//! The pool's size is a ceiling, not a count of running threads: a worker
//! starts when a job is queued while every running one is busy, and its
//! thread ends after [`IDLE_RETIRE`] without a job. A notify wakes the worker
//! that went to sleep last, so a trickle of work stays on the few workers whose
//! buffers and allocator pages are warm, and the rest sleep long enough to
//! free them ([`IDLE_RELEASE`]) and end. Waking every sleeping worker in turn
//! (one condvar, first come first served) kept each worker's generator
//! buffers, heap pages and stack in use on a server whose work never filled
//! the pool. A worker that takes a job while more are queued wakes one more.
//!
//! How many workers run jobs at once follows the demand: a target that starts
//! at [`MIN_TARGET`], grows by one each [`GROW_AFTER`] that work stays queued
//! without the queues ever running dry, and shrinks once a [`SHRINK_PERIOD`]
//! towards one and a half times the workers the jobs kept busy, plus one. Each
//! worker that runs keeps its sources' buffers (a generator's some 7 MB, a light
//! scratch 4 MB) and its allocator heap's pages; a server whose bursts woke
//! every worker kept all of them in use while the work filled two cores. Work
//! that fills the target keeps raising it, up to the pool's size.
use std::panic::{AssertUnwindSafe, catch_unwind};
use std::sync::atomic::{AtomicBool, AtomicU64, AtomicUsize, Ordering};
use std::sync::{Arc, Condvar, Mutex, MutexGuard, OnceLock, RwLock};
use std::time::{Duration, Instant};

/// How urgent a job is, before its source's key: every queued job of a lower
/// class runs before any of a higher one.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub enum Class {
    /// Work something waits for now: saves, a tick's chunk encoding.
    Urgent,
    /// The chunks around the player: generation, light, meshing.
    Near,
    /// Far terrain and the meshing of levels the player only views: runs on
    /// what the near work leaves, and never on every worker at once, so near
    /// work that arrives finds a worker free.
    Far,
}

/// A job's place in the pool's order: lower runs first.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub struct Rank {
    pub class: Class,
    /// The source's own order within the class (a column's distance).
    pub key: i64,
}

impl Rank {
    pub const fn new(class: Class, key: i64) -> Self {
        Self { class, key }
    }
}

/// Work queued for the pool.
pub trait Source: Send + Sync {
    /// The rank of the job [`Source::run`] would take next, or None while
    /// nothing is queued. Called under the pool's lock: cheap, no blocking.
    fn next(&self) -> Option<Rank>;
    /// Take the next job and run it on worker `worker` (0..[`Pool::threads`]).
    /// False if there was none after all.
    fn run(&self, worker: usize) -> bool;
    /// Worker `worker` has waited [`IDLE_RELEASE`] with no work: free what it
    /// keeps between jobs.
    fn idle(&self, _worker: usize) {}
    /// Every worker is idle: free what the workers share.
    fn all_idle(&self) {}
    /// How many jobs are queued: how many workers a burst may wake at once.
    /// Called under the pool's lock, as [`Source::next`].
    fn queued(&self) -> usize {
        usize::from(self.next().is_some())
    }
    /// What a heap-census build tags its jobs' allocations (`crate::heap_tag`).
    fn label(&self) -> &'static str {
        std::any::type_name::<Self>()
    }
}

/// How long a worker waits with no job before it frees its buffers.
pub const IDLE_RELEASE: Duration = Duration::from_secs(5);

/// How long a worker waits with no job before its thread ends (its stack and
/// its allocator heap go with it); the next burst that needs it starts it again.
pub const IDLE_RETIRE: Duration = Duration::from_secs(30);

/// Workers kept running however long the pool waits for work.
const MIN_LIVE: usize = 1;

/// The fewest workers that may run jobs at once (the pool's size, if smaller).
pub const MIN_TARGET: usize = 2;

/// How long work stays queued, the queues never running dry, before one more
/// worker may run jobs at once.
pub const GROW_AFTER: Duration = Duration::from_millis(25);

/// How often the target is measured against the work: it then drops by one
/// if the jobs kept fewer workers busy than it allows.
pub const SHRINK_PERIOD: Duration = Duration::from_secs(1);

/// Per-worker state for a source: worker `i` only ever touches slot `i`, so
/// the locks are never contended. The source owns it, so it goes with the source.
pub struct PerWorker<T> {
    slots: Box<[Padded<Mutex<Option<T>>>]>,
}

impl<T> PerWorker<T> {
    pub fn new(workers: usize) -> Self {
        Self {
            slots: (0..workers.max(1))
                .map(|_| Padded::new(Mutex::new(None)))
                .collect(),
        }
    }
    /// `f` with worker `worker`'s state, made by `init` the first time.
    pub fn with<R>(
        &self,
        worker: usize,
        init: impl FnOnce() -> T,
        f: impl FnOnce(&mut T) -> R,
    ) -> R {
        let mut slot = lock(&self.slots[worker % self.slots.len()]);
        f(slot.get_or_insert_with(init))
    }
    /// `f` with worker `worker`'s state if it has one.
    pub fn with_existing<R>(&self, worker: usize, f: impl FnOnce(&mut T) -> R) -> Option<R> {
        lock(&self.slots[worker % self.slots.len()]).as_mut().map(f)
    }
    /// Drop worker `worker`'s state.
    pub fn clear(&self, worker: usize) -> Option<T> {
        lock(&self.slots[worker % self.slots.len()]).take()
    }
}

/// One counter on a cache line of its own (as [`crate::alloc_count`]'s slots are):
/// these are written by every worker on every job, and two of them within one
/// 64-byte line make the cores that own the others re-read it for nothing
/// (false sharing). Padding is per field, never by position: rustc's field
/// order is not a contract.
#[repr(align(64))]
struct Padded<T>(T);

impl<T> Padded<T> {
    const fn new(value: T) -> Self {
        Self(value)
    }
}

impl<T> std::ops::Deref for Padded<T> {
    type Target = T;
    fn deref(&self) -> &T {
        &self.0
    }
}

struct Entry {
    id: u64,
    source: Arc<dyn Source>,
    /// Workers running one of its jobs.
    running: Padded<AtomicUsize>,
    /// Taken out of the pool: the worker that ends its last job tells
    /// [`Registration`]'s drop, which waits for it.
    retired: AtomicBool,
    /// When one of its jobs last ended (or it was registered), in nanoseconds
    /// since [`Inner::origin`].
    last_job_nanos: Padded<AtomicU64>,
    /// It was told it is idle ([`release_quiet_sources`]) since that job.
    quiet: Padded<AtomicBool>,
}

/// Where one sleeping worker is woken.
struct Parker {
    woken: Mutex<bool>,
    wake: Condvar,
}

impl Parker {
    fn unpark(&self) {
        *lock(&self.woken) = true;
        self.wake.notify_one();
    }
}

/// The pool's sleeping and running workers, under one lock.
struct Sched {
    /// Sleeping workers, the one that went to sleep last on top: it is woken
    /// first, its buffers and allocator pages still warm.
    idle: Vec<usize>,
    /// Which worker slots have a thread.
    live: Vec<bool>,
}

type Spawner = Box<dyn Fn(Arc<Inner>, usize) -> std::io::Result<()> + Send + Sync>;

struct Inner {
    /// Pool and registrations only: workers keep the allocation alive, not the pool.
    owners: AtomicUsize,
    /// Read by every choice, written only to add or take out a source.
    sources: RwLock<Vec<Arc<Entry>>>,
    next_id: AtomicU64,
    /// Bumped by every [`Pool::notify`]: a worker that found nothing sleeps
    /// only if it has not changed since it looked, so a job queued meanwhile
    /// is not missed. A notify is two atomic operations while every worker is
    /// busy and the pool is full, and takes `sched` (held by no source code)
    /// only to wake or start one: the thread queuing work (a frame, a tick)
    /// never waits behind a worker's choice.
    epoch: Padded<AtomicU64>,
    /// Workers asleep: `sched.idle`'s length, read without its lock.
    sleepers: Padded<AtomicUsize>,
    /// Workers with a thread: `sched.live`'s count.
    live: Padded<AtomicUsize>,
    sched: Mutex<Sched>,
    parkers: Box<[Padded<Parker>]>,
    /// Signalled (under `done`) when a retired source's job ends.
    finished: Condvar,
    done: Mutex<()>,
    /// Workers running a [`Class::Far`] job.
    far: Padded<AtomicUsize>,
    /// Workers that freed their buffers and took no job since.
    released: Padded<AtomicUsize>,
    /// The most workers the pool can run at once: its size, and one more where it has a core to
    /// lend ([`Pool::lend_core`]).
    slots: usize,
    /// Its size without that one.
    own: usize,
    /// The most it runs at once now.
    max: Padded<AtomicUsize>,
    /// How many may run jobs at once now (`MIN_TARGET.min(max)..=max`), and
    /// how many do.
    target: Padded<AtomicUsize>,
    running: Padded<AtomicUsize>,
    /// Since when (nanoseconds from `origin`, 0 for not) work has waited for
    /// the target with the queues never empty.
    starved_at: Padded<AtomicU64>,
    /// A worker sleeps [`GROW_AFTER`] to raise the target if the wait goes on.
    watching: Padded<AtomicBool>,
    /// When [`release_quiet_sources`] last scanned (nanoseconds from `origin`).
    quiet_check_at: Padded<AtomicU64>,
    /// Minimum nanoseconds between [`release_quiet_sources`] scans.
    quiet_check_nanos: u64,
    /// `idle_release` in nanoseconds (clamped to `u64::MAX`).
    idle_release_nanos: u64,
    /// The current [`SHRINK_PERIOD`]'s start, and the busy time before it.
    period_at: AtomicU64,
    period_busy: AtomicU64,
    origin: Instant,
    idle_release: Duration,
    idle_retire: Duration,
    spawn: Spawner,
    /// Time workers spent in jobs, and the threads started and ended.
    busy_nanos: Padded<AtomicU64>,
    started: AtomicU64,
    ended: AtomicU64,
    peak_live: AtomicUsize,
}

/// What the pool has done so far, for a memory or performance report.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct PoolStats {
    /// The most workers it runs at once.
    pub max: usize,
    /// How many may run jobs at once now.
    pub target: usize,
    /// Workers with a thread now, and the most there were.
    pub live: usize,
    pub peak_live: usize,
    /// Workers asleep now.
    pub sleeping: usize,
    /// Threads started and ended since the pool began.
    pub started: u64,
    pub ended: u64,
    /// Time the workers spent in jobs.
    pub busy: Duration,
}

struct Owner(Arc<Inner>);

impl std::ops::Deref for Owner {
    type Target = Arc<Inner>;

    fn deref(&self) -> &Self::Target {
        &self.0
    }
}

impl Clone for Owner {
    fn clone(&self) -> Self {
        self.owners.fetch_add(1, Ordering::Relaxed);
        Self(self.0.clone())
    }
}

impl Drop for Owner {
    fn drop(&mut self) {
        if self.owners.fetch_sub(1, Ordering::AcqRel) != 1 {
            return;
        }
        // A worker not yet listed will see zero under this same lock in park.
        let mut sched = lock(&self.sched);
        for worker in sched.idle.drain(..) {
            self.parkers[worker].unpark();
        }
        self.sleepers.store(0, Ordering::SeqCst);
    }
}

/// The pool: [`pool`] for the process's own, [`Pool::new`] for a test's.
pub struct Pool {
    inner: Owner,
}

/// A source's place in the pool; dropping it takes the source out and waits
/// for the jobs of it that are running (so never drop it in one of its own jobs),
/// unless [`Self::leave_running`] was called.
pub struct Registration {
    inner: Owner,
    id: u64,
    leaves_running: bool,
}

fn lock<T>(m: &Mutex<T>) -> MutexGuard<'_, T> {
    // A panic in a job is caught; the pool's own state is never left half
    // changed, so a poisoned lock is still consistent.
    m.lock().unwrap_or_else(|e| e.into_inner())
}

thread_local! {
    /// This thread is a pool worker (its priority already lowered).
    static IN_POOL: std::cell::Cell<bool> = const { std::cell::Cell::new(false) };
}

static CONFIGURED: AtomicUsize = AtomicUsize::new(0);
/// [`CONFIGURED`] is a count someone chose, not the machine's own.
static CHOSEN: AtomicBool = AtomicBool::new(false);
static POOL: OnceLock<Pool> = OnceLock::new();

/// The number of workers the machine gets by default: one thread per core
/// but one ([`crate::default_workers`]: per performance core on Apple silicon), which the
/// render and server threads share with them (they run ahead of the workers:
/// [`crate::favour_current`], [`crate::behind_server`]).
pub fn default_threads() -> usize {
    crate::default_workers()
}

/// Size the process's pool before its first use (later calls change
/// nothing): `threads` workers, or `HORIZON_JOB_THREADS` when it is set.
/// Either is a cap: the pool has no core to lend ([`Pool::lend_core`]).
pub fn configure(threads: usize) {
    CHOSEN.store(true, Ordering::Relaxed);
    CONFIGURED.store(threads.max(1), Ordering::Relaxed);
}

/// [`configure`] with the automatic count, which leaves a core free that the
/// pool may be lent.
pub fn configure_automatic(threads: usize) {
    CHOSEN.store(false, Ordering::Relaxed);
    CONFIGURED.store(threads.max(1), Ordering::Relaxed);
}

/// The process's pool, started on first use.
pub fn pool() -> &'static Pool {
    POOL.get_or_init(|| {
        let set = std::env::var("HORIZON_JOB_THREADS")
            .ok()
            .and_then(|v| v.trim().parse::<usize>().ok())
            .filter(|&n| n > 0);
        let chosen = set.is_some() || CHOSEN.load(Ordering::Relaxed);
        let threads = set.unwrap_or_else(|| match CONFIGURED.load(Ordering::Relaxed) {
            0 => default_threads(),
            n => n,
        });
        let spare = !chosen && threads < crate::usable_cores();
        // The name the crash reports know a worker by (vanilla's `Util` workers).
        Pool::with_spare(threads, spare, "horizon-worker", IDLE_RELEASE, IDLE_RETIRE)
    })
}

impl Pool {
    /// A pool of up to `threads` workers named `name-<i>`, started as work
    /// needs them. A worker the system refuses to start leaves the work to the
    /// others; a pool none of whose first workers starts panics.
    pub fn new(threads: usize, name: &str) -> Self {
        Self::with_idle_release(threads, name, IDLE_RELEASE)
    }

    /// [`Pool::new`] whose workers free their buffers after `idle_release`.
    pub fn with_idle_release(threads: usize, name: &str, idle_release: Duration) -> Self {
        Self::with_idle_times(threads, name, idle_release, IDLE_RETIRE)
    }

    /// [`Pool::new`] whose workers free their buffers after `idle_release`
    /// with no job, and end after `idle_retire`.
    pub fn with_idle_times(
        threads: usize,
        name: &str,
        idle_release: Duration,
        idle_retire: Duration,
    ) -> Self {
        Self::with_spare(threads, false, name, idle_release, idle_retire)
    }

    /// [`Pool::with_idle_times`], with one more worker for [`Pool::lend_core`] if `spare`.
    fn with_spare(
        threads: usize,
        spare: bool,
        name: &str,
        idle_release: Duration,
        idle_retire: Duration,
    ) -> Self {
        let name = name.to_owned();
        Self::with_spawner(
            threads,
            spare,
            idle_release,
            idle_retire,
            move |worker, i| {
                // A worker started by another (a burst's wake-up) inherits its
                // lowered priority, and lowering it again from there would put it
                // in the idle class on Linux, where a thread's nice is its own.
                let lowered = IN_POOL.get();
                horizon_guest_stack::builder()
                    .name(format!("{name}-{i}"))
                    .spawn(move || {
                        IN_POOL.set(true);
                        if lowered {
                            // Windows does not inherit the caller's priority, so a
                            // child started here begins at normal priority and
                            // must lower itself; `leave_reserved` only adjusts
                            // CPU placement. Elsewhere the lowered priority is
                            // inherited, and lowering again would overdo it.
                            #[cfg(windows)]
                            crate::behind_server();
                            #[cfg(not(windows))]
                            crate::server_core::leave_reserved();
                        } else {
                            crate::behind_server();
                        }
                        work(&worker, i);
                    })
                    .map(|_| ())
            },
        )
    }

    fn with_spawner(
        threads: usize,
        spare: bool,
        idle_release: Duration,
        idle_retire: Duration,
        spawn: impl Fn(Arc<Inner>, usize) -> std::io::Result<()> + Send + Sync + 'static,
    ) -> Self {
        let max = threads.max(1);
        let slots = max + usize::from(spare);
        let idle_release_nanos = idle_release.as_nanos().min(u64::MAX as u128) as u64;
        let quiet_check_nanos = Duration::from_secs(1)
            .min(idle_release / 2)
            .as_nanos()
            .min(u64::MAX as u128) as u64;
        let inner = Owner(Arc::new(Inner {
            owners: AtomicUsize::new(1),
            sources: RwLock::new(Vec::new()),
            next_id: AtomicU64::new(0),
            epoch: Padded::new(AtomicU64::new(0)),
            sleepers: Padded::new(AtomicUsize::new(0)),
            live: Padded::new(AtomicUsize::new(0)),
            sched: Mutex::new(Sched {
                idle: Vec::with_capacity(slots),
                live: vec![false; slots],
            }),
            parkers: (0..slots)
                .map(|_| {
                    Padded::new(Parker {
                        woken: Mutex::new(false),
                        wake: Condvar::new(),
                    })
                })
                .collect(),
            finished: Condvar::new(),
            done: Mutex::new(()),
            far: Padded::new(AtomicUsize::new(0)),
            released: Padded::new(AtomicUsize::new(0)),
            slots,
            own: max,
            max: Padded::new(AtomicUsize::new(max)),
            target: Padded::new(AtomicUsize::new(MIN_TARGET.min(max))),
            running: Padded::new(AtomicUsize::new(0)),
            starved_at: Padded::new(AtomicU64::new(0)),
            watching: Padded::new(AtomicBool::new(false)),
            quiet_check_at: Padded::new(AtomicU64::new(0)),
            quiet_check_nanos,
            idle_release_nanos,
            period_at: AtomicU64::new(0),
            period_busy: AtomicU64::new(0),
            origin: Instant::now(),
            idle_release,
            idle_retire: idle_retire.max(idle_release),
            spawn: Box::new(spawn),
            busy_nanos: Padded::new(AtomicU64::new(0)),
            started: AtomicU64::new(0),
            ended: AtomicU64::new(0),
            peak_live: AtomicUsize::new(0),
        }));
        let mut last_error = None;
        for _ in 0..MIN_LIVE.min(max) {
            if let Err(error) = inner.start_worker() {
                last_error = Some(error);
            }
        }
        assert!(
            inner.live.load(Ordering::SeqCst) > 0,
            "GuestWorkerUnavailable: no job worker could start: {last_error:?}"
        );
        Self { inner }
    }

    /// The most workers the pool can run at once: the size of a source's
    /// [`PerWorker`] and of the work it keeps queued.
    pub fn threads(&self) -> usize {
        self.inner.slots
    }

    /// Lend the pool the core its automatic size leaves to the render and server threads, or
    /// take it back: for a server that only generates chunks, with nobody on it to notice a
    /// late tick. A pool whose size someone chose has none to lend, and a core the server thread
    /// has to itself ([`crate::server_core`]) stays its own.
    pub fn lend_core(&self, lend: bool) {
        let inner = &self.inner;
        let lend = lend && crate::server_core::whole_set().is_none();
        let max = if lend { inner.slots } else { inner.own };
        if inner.max.swap(max, Ordering::SeqCst) > max {
            inner.target.fetch_min(max, Ordering::SeqCst);
        }
    }

    /// How many times jobs were queued so far, and how many workers run one now: a count that
    /// stayed the same with nothing running means the pool was quiet in between. Two atomic
    /// loads, for a caller that asks every frame. A job pushed but not yet notified, or one that
    /// ends between the two loads, shows only at the next call.
    pub fn activity(&self) -> (u64, usize) {
        (
            self.inner.epoch.load(Ordering::SeqCst),
            self.inner.running.load(Ordering::SeqCst),
        )
    }

    /// What the pool has done so far.
    pub fn stats(&self) -> PoolStats {
        let inner = &self.inner;
        PoolStats {
            max: inner.max.load(Ordering::Relaxed),
            target: inner.target.load(Ordering::Relaxed),
            live: inner.live.load(Ordering::SeqCst),
            peak_live: inner.peak_live.load(Ordering::Relaxed),
            sleeping: inner.sleepers.load(Ordering::SeqCst),
            started: inner.started.load(Ordering::Relaxed),
            ended: inner.ended.load(Ordering::Relaxed),
            busy: Duration::from_nanos(inner.busy_nanos.load(Ordering::Relaxed)),
        }
    }

    /// Add a source; its jobs run until the registration is dropped.
    pub fn register(&self, source: Arc<dyn Source>) -> Registration {
        let id = self.inner.next_id.fetch_add(1, Ordering::Relaxed);
        let registered_at = self.inner.now_nanos();
        self.inner
            .sources
            .write()
            .unwrap_or_else(|e| e.into_inner())
            .push(Arc::new(Entry {
                id,
                source,
                running: Padded::new(AtomicUsize::new(0)),
                retired: AtomicBool::new(false),
                last_job_nanos: Padded::new(AtomicU64::new(registered_at)),
                quiet: Padded::new(AtomicBool::new(false)),
            }));
        self.inner.notify(true);
        Registration {
            inner: self.inner.clone(),
            id,
            leaves_running: false,
        }
    }

    /// Wake a worker for a job just queued (after the queue's lock is released).
    pub fn notify(&self) {
        self.inner.notify(false);
    }

    /// Many jobs were queued at once: workers wake one another while jobs
    /// are left, as many as the pool has.
    pub fn notify_all(&self) {
        self.inner.notify(true);
    }
}

/// How a worker's sleep ended.
enum Parked {
    /// No pool or registration can submit more work.
    Shutdown,
    /// Woken for work, or work came while it was going to sleep.
    Woken,
    /// Its wait ran out with no work.
    TimedOut,
}

impl Inner {
    /// One worker is woken either way: a source may notify with its queue's
    /// lock held, so the queue isn't asked how many jobs it has here. The
    /// worker that takes the first job wakes the next while more are queued
    /// (`work`), a wake-up each, microseconds next to a job.
    fn notify(self: &Arc<Self>, _all: bool) {
        self.epoch.fetch_add(1, Ordering::SeqCst);
        self.wake_one();
    }

    /// Wake the worker that went to sleep last, or start one while every
    /// running worker is busy and the pool has room; false if neither.
    fn wake_one(self: &Arc<Self>) -> bool {
        self.adjust();
        if self.running.load(Ordering::SeqCst) >= self.target.load(Ordering::SeqCst) {
            // Every place the target allows is taken: the work waits, and a
            // worker watches whether the wait lasts.
            self.mark_starved();
            if self.watching.load(Ordering::SeqCst) {
                return false;
            }
        }
        if self.sleepers.load(Ordering::SeqCst) > 0 {
            let mut sched = lock(&self.sched);
            if let Some(worker) = sched.idle.pop() {
                self.sleepers.fetch_sub(1, Ordering::SeqCst);
                // Told under `sched`, so a worker whose wait just ran out
                // finds it either still listed or already told.
                self.parkers[worker].unpark();
                return true;
            }
        }
        self.live.load(Ordering::SeqCst) < self.max.load(Ordering::SeqCst)
            && self.start_worker().is_ok()
    }

    fn nanos_at(&self, now: Instant) -> u64 {
        (now.saturating_duration_since(self.origin)
            .as_nanos()
            .min(u64::MAX as u128) as u64)
            .max(1)
    }

    fn now_nanos(&self) -> u64 {
        self.nanos_at(Instant::now())
    }

    /// Work is waiting for a place: note since when, unless already noted.
    fn mark_starved(&self) {
        let _ = self.starved_at.compare_exchange(
            0,
            self.now_nanos(),
            Ordering::SeqCst,
            Ordering::SeqCst,
        );
    }

    /// Raise the target if work has waited [`GROW_AFTER`] (the queues never
    /// empty meanwhile); lower it by one once a [`SHRINK_PERIOD`] if the jobs
    /// kept fewer workers busy than it allows. True if it grew.
    fn adjust(&self) -> bool {
        self.adjust_at(self.now_nanos())
    }

    fn adjust_at(&self, now: u64) -> bool {
        let starved = self.starved_at.load(Ordering::SeqCst);
        let mut grew = false;
        if starved != 0
            && now - starved.min(now) >= GROW_AFTER.as_nanos() as u64
            && self
                .starved_at
                .compare_exchange(starved, now, Ordering::SeqCst, Ordering::SeqCst)
                .is_ok()
        {
            grew = self
                .target
                .try_update(Ordering::SeqCst, Ordering::SeqCst, |t| {
                    (t < self.max.load(Ordering::SeqCst)).then_some(t + 1)
                })
                .is_ok();
        }
        let began = self.period_at.load(Ordering::Relaxed);
        let period = now.saturating_sub(began);
        if period >= SHRINK_PERIOD.as_nanos() as u64
            && self
                .period_at
                .compare_exchange(began, now, Ordering::Relaxed, Ordering::Relaxed)
                .is_ok()
        {
            let busy = self.busy_nanos.load(Ordering::Relaxed);
            let before = self.period_busy.swap(busy, Ordering::Relaxed);
            // Workers busy on average over the period, with half again and
            // one more for the bursts within it.
            let busy = busy.saturating_sub(before) as f64 / period as f64;
            let wanted = ((busy * 1.5).ceil() as usize + 1).max(MIN_TARGET.min(self.own));
            let _ = self
                .target
                .try_update(Ordering::SeqCst, Ordering::SeqCst, |t| {
                    (wanted < t && !grew).then_some(t - 1)
                });
        }
        grew
    }

    /// Start a worker in the first free slot.
    fn start_worker(self: &Arc<Self>) -> std::io::Result<()> {
        let slot = {
            let mut sched = lock(&self.sched);
            if self.owners.load(Ordering::Acquire) == 0 {
                return Err(std::io::Error::other("pool shut down"));
            }
            let Some(slot) = sched.live.iter().position(|l| !l) else {
                return Err(std::io::Error::other("every worker is running"));
            };
            sched.live[slot] = true;
            slot
        };
        let live = self.live.fetch_add(1, Ordering::SeqCst) + 1;
        match (self.spawn)(self.clone(), slot) {
            Ok(()) => {
                self.started.fetch_add(1, Ordering::Relaxed);
                self.peak_live.fetch_max(live, Ordering::Relaxed);
                Ok(())
            }
            Err(error) => {
                lock(&self.sched).live[slot] = false;
                self.live.fetch_sub(1, Ordering::SeqCst);
                Err(error)
            }
        }
    }

    /// Sleep until woken or `wait` runs out, unless a notify came since the
    /// worker read `epoch` (before it looked for work).
    fn park(&self, worker: usize, epoch: u64, wait: Duration) -> Parked {
        {
            let mut sched = lock(&self.sched);
            if self.owners.load(Ordering::Acquire) == 0 {
                return Parked::Shutdown;
            }
            // Counted asleep before the epoch is read again: a notify that
            // bumps the epoch after that read sees the count and takes `sched`,
            // so it finds this worker listed.
            self.sleepers.fetch_add(1, Ordering::SeqCst);
            if self.epoch.load(Ordering::SeqCst) != epoch {
                self.sleepers.fetch_sub(1, Ordering::SeqCst);
                return Parked::Woken;
            }
            sched.idle.push(worker);
        }
        let parker = &self.parkers[worker];
        let deadline = Instant::now() + wait;
        let mut woken = lock(&parker.woken);
        while !*woken {
            let left = deadline.saturating_duration_since(Instant::now());
            if left.is_zero() {
                break;
            }
            woken = parker
                .wake
                .wait_timeout(woken, left)
                .unwrap_or_else(|e| e.into_inner())
                .0;
        }
        if std::mem::take(&mut *woken) {
            return Parked::Woken;
        }
        drop(woken);
        let mut sched = lock(&self.sched);
        match sched.idle.iter().rposition(|&w| w == worker) {
            Some(at) => {
                sched.idle.remove(at);
                self.sleepers.fetch_sub(1, Ordering::SeqCst);
                Parked::TimedOut
            }
            // Taken off the list as the wait ran out: told under `sched`,
            // so the word is already here; take it, and look for the work.
            None => {
                *lock(&parker.woken) = false;
                Parked::Woken
            }
        }
    }

    /// Let the calling worker's thread end if more than [`MIN_LIVE`] started
    /// workers run and no notify arrived since `epoch` (the one it read
    /// before looking for work). It is not listed asleep (its wait ran out,
    /// or it was woken and found nothing). The caller frees the slot with
    /// [`Inner::free_slot`] as its thread ends, so no new thread takes the
    /// slot while this one is still leaving.
    fn retire(&self, epoch: u64) -> bool {
        let _sched = lock(&self.sched);
        // A spawn reserved in [`Inner::start_worker`] but not yet started is
        // in `live` but not in `started - ended`: it must not let the last
        // started worker retire, or its failure would leave a queued job
        // with no worker. A notify that raced with this worker's timeout
        // (it unlisted itself, so `wake_one` found no sleeper and could not
        // start a worker while every slot was live) bumps `epoch`; refusing
        // here sends it round to look for that work instead.
        if self.epoch.load(Ordering::SeqCst) != epoch {
            return false;
        }
        if self
            .started
            .load(Ordering::Relaxed)
            .saturating_sub(self.ended.load(Ordering::Relaxed))
            <= MIN_LIVE as u64
        {
            return false;
        }
        self.live.fetch_sub(1, Ordering::SeqCst);
        self.released.fetch_sub(1, Ordering::Relaxed);
        self.ended.fetch_add(1, Ordering::Relaxed);
        true
    }

    /// Free `worker`'s slot, called as a retired worker's thread ends. A wake
    /// that tried to start a worker while every slot was still marked live by
    /// threads on their way out found nowhere to put it and was lost; retry it
    /// now that this slot is free, if work is still queued under the target.
    fn free_slot(self: &Arc<Self>, worker: usize) {
        lock(&self.sched).live[worker] = false;
        if self.running.load(Ordering::SeqCst) < self.target.load(Ordering::SeqCst)
            && any_queued(self)
        {
            self.wake_one();
        }
    }
}

impl Registration {
    /// Wake a worker for a job just queued: [`Pool::notify`].
    pub fn notify(&self) {
        self.inner.notify(false);
    }
    pub fn notify_all(&self) {
        self.inner.notify(true);
    }
    /// Dropping it no longer waits for a running job, for a process about to end
    /// whose job may never return. The job keeps its source until it does.
    pub fn leave_running(&mut self) {
        self.leaves_running = true;
    }
}

impl Drop for Registration {
    fn drop(&mut self) {
        let entry = {
            let mut sources = self
                .inner
                .sources
                .write()
                .unwrap_or_else(|e| e.into_inner());
            let Some(at) = sources.iter().position(|e| e.id == self.id) else {
                return;
            };
            sources.swap_remove(at)
        };
        // No worker takes a job of it now (a worker counts itself running
        // while it holds the sources' read lock); wait for those that did.
        entry.retired.store(true, Ordering::SeqCst);
        if self.leaves_running {
            return;
        }
        let mut done = lock(&self.inner.done);
        while entry.running.load(Ordering::SeqCst) > 0 {
            done = self
                .inner
                .finished
                .wait(done)
                .unwrap_or_else(|e| e.into_inner());
        }
        drop(done);
        // The source's last reference may go here, outside every lock.
        drop(entry);
    }
}

/// What a worker found to do.
enum Choice {
    /// A job of this source, counted as running; whether it is far work, and
    /// whether more than that job is queued (another worker may help).
    Job(Arc<Entry>, bool, bool),
    /// Work is queued, but as many workers run jobs as the target allows.
    Full,
    /// Nothing is queued that may run now.
    Empty,
}

/// Whether any source has a job queued.
fn any_queued(inner: &Inner) -> bool {
    inner
        .sources
        .read()
        .unwrap_or_else(|e| e.into_inner())
        .iter()
        .any(|e| e.source.next().is_some())
}

enum JobChoice {
    Job(Arc<Entry>, bool, bool),
    BlockedFar,
    Empty,
}

/// The most urgent queued job's source, if it may run now: a place under the
/// target is taken for it (given back when the job ends).
fn choose(inner: &Inner) -> Choice {
    let mut running = inner.running.load(Ordering::SeqCst);
    loop {
        // The target may have grown just as a lent core was taken back: `max` holds all the same.
        let most = inner
            .target
            .load(Ordering::SeqCst)
            .min(inner.max.load(Ordering::SeqCst));
        if running >= most {
            if !any_queued(inner) {
                // The queues ran dry: whatever waited has its worker.
                inner.starved_at.store(0, Ordering::SeqCst);
                return Choice::Empty;
            }
            inner.mark_starved();
            return Choice::Full;
        }
        match inner.running.compare_exchange_weak(
            running,
            running + 1,
            Ordering::SeqCst,
            Ordering::SeqCst,
        ) {
            Ok(_) => break,
            Err(now) => running = now,
        }
    }
    match choose_job(inner) {
        JobChoice::Job(entry, far, more) => Choice::Job(entry, far, more),
        JobChoice::BlockedFar => {
            inner.running.fetch_sub(1, Ordering::SeqCst);
            // Work is queued but may not run now (only far jobs, and the
            // far places are taken): it waits for a place, so the target
            // can grow towards it (the far cap follows the target).
            inner.mark_starved();
            Choice::Full
        }
        JobChoice::Empty => {
            inner.running.fetch_sub(1, Ordering::SeqCst);
            // The queues ran dry: whatever waited has its worker.
            inner.starved_at.store(0, Ordering::SeqCst);
            Choice::Empty
        }
    }
}

fn choose_job(inner: &Inner) -> JobChoice {
    // Far work keeps one place free for near work (when there are two or more).
    let far_cap = inner.target.load(Ordering::SeqCst).saturating_sub(1).max(1);
    let sources = inner.sources.read().unwrap_or_else(|e| e.into_inner());
    let far_open = inner.far.load(Ordering::SeqCst) < far_cap;
    let mut best: Option<(&Arc<Entry>, Rank)> = None;
    let mut ready = 0usize;
    let mut skipped_far = false;
    for entry in sources.iter() {
        let Some(rank) = entry.source.next() else {
            continue;
        };
        if rank.class == Class::Far && !far_open {
            skipped_far = true;
            continue;
        }
        ready += 1;
        if best.is_none_or(|(_, b)| rank < b) {
            best = Some((entry, rank));
        }
    }
    let Some((entry, rank)) = best else {
        return if skipped_far {
            JobChoice::BlockedFar
        } else {
            JobChoice::Empty
        };
    };
    let far = rank.class == Class::Far;
    if far && !take_far_place(inner, far_cap) {
        // Another worker took the last far place meanwhile. Because
        // `Class::Urgent < Class::Near < Class::Far`, picking a Far job means
        // no non-Far job was ready during this scan. Only report `BlockedFar`
        // if more than the single job the winner is taking remains queued.
        return if ready > 1 || entry.source.queued() > 1 {
            JobChoice::BlockedFar
        } else {
            JobChoice::Empty
        };
    }
    let more = inner.slots > 1 && (ready > 1 || entry.source.queued() > 1);
    entry.running.fetch_add(1, Ordering::SeqCst);
    JobChoice::Job(entry.clone(), far, more)
}

/// Tell each source that has had no job for the idle delay, while others keep
/// the workers busy, that it is idle: its state in every worker
/// ([`Source::idle`]) and what its workers share ([`Source::all_idle`]). The
/// pool's own release needs every worker idle at once, which a client that
/// keeps meshing after its world loaded never is, while its server's
/// generator holds buffers and caches nothing reads until the player moves on.
///
/// Throttled to at most once per `inner.quiet_check_nanos` (~1 s in production)
/// so completing a job does not take `inner.sources` or poll every source on
/// every worker iteration.
fn release_quiet_sources(inner: &Inner, now_nanos: u64) {
    let last = inner.quiet_check_at.load(Ordering::Relaxed);
    if now_nanos.saturating_sub(last) < inner.quiet_check_nanos {
        return;
    }
    if inner
        .quiet_check_at
        .compare_exchange(last, now_nanos, Ordering::AcqRel, Ordering::Relaxed)
        .is_err()
    {
        return;
    }
    let quiet: Vec<Arc<Entry>> = inner
        .sources
        .read()
        .unwrap_or_else(|e| e.into_inner())
        .iter()
        .filter(|e| {
            !e.quiet.load(Ordering::SeqCst)
                && e.running.load(Ordering::SeqCst) == 0
                && now_nanos.saturating_sub(e.last_job_nanos.load(Ordering::Acquire))
                    >= inner.idle_release_nanos
                && e.source.next().is_none()
        })
        .cloned()
        .collect();
    let mut freed = false;
    for entry in quiet {
        if entry.quiet.swap(true, Ordering::SeqCst) {
            continue;
        }
        for worker in 0..inner.slots {
            let _ = catch_unwind(AssertUnwindSafe(|| entry.source.idle(worker)));
        }
        let _ = catch_unwind(AssertUnwindSafe(|| entry.source.all_idle()));
        freed = true;
    }
    if freed {
        crate::release_free_memory();
    }
}

/// One more far job running, if fewer than `cap` are.
fn take_far_place(inner: &Inner, cap: usize) -> bool {
    let mut n = inner.far.load(Ordering::SeqCst);
    while n < cap {
        match inner
            .far
            .compare_exchange_weak(n, n + 1, Ordering::SeqCst, Ordering::SeqCst)
        {
            Ok(_) => return true,
            Err(now) => n = now,
        }
    }
    false
}

fn work(inner: &Arc<Inner>, worker: usize) {
    let mut released = false;
    // When this worker last ran a job. A wake that finds no job for it (another
    // worker took it, or a source woke the pool for nothing) doesn't restart its
    // wait: with jobs queued every few seconds on some worker, a pool of idle
    // workers would otherwise never free anything.
    let mut idle_since = Instant::now();
    let mut release_seen = crate::release_seen();
    loop {
        let epoch = inner.epoch.load(Ordering::SeqCst);
        let choice = choose(inner);
        if let Choice::Full = choice {
            // Work waits for the target: one worker sleeps a growth step and
            // raises it if the work still waits; the others sleep as usual.
            if !inner.watching.swap(true, Ordering::SeqCst) {
                let parked = inner.park(worker, epoch, GROW_AFTER);
                inner.watching.store(false, Ordering::SeqCst);
                if let Parked::Shutdown = parked {
                    return;
                }
                inner.adjust();
                continue;
            }
        }
        if let Choice::Job(entry, far, more) = choice {
            crate::server_core::leave_reserved();
            if released {
                inner.released.fetch_sub(1, Ordering::Relaxed);
                released = false;
            }
            // More is queued than this job: another worker (the warmest
            // asleep, or a new one) takes the next while this one runs.
            if more {
                inner.wake_one();
            }
            let began = Instant::now();
            // A panicking job loses its own work, not the worker: the panic
            // hook has already reported it.
            let _ = catch_unwind(AssertUnwindSafe(|| {
                let _tag =
                    crate::HEAP_CENSUS.then(|| crate::heap_census::tag(entry.source.label()));
                entry.source.run(worker)
            }));
            let now = Instant::now();
            let now_nanos = inner.nanos_at(now);
            inner.busy_nanos.fetch_add(
                now.duration_since(began).as_nanos() as u64,
                Ordering::Relaxed,
            );
            if far {
                inner.far.fetch_sub(1, Ordering::SeqCst);
            }
            inner.running.fetch_sub(1, Ordering::SeqCst);
            if inner.adjust_at(now_nanos) {
                inner.wake_one();
            }
            entry.last_job_nanos.store(now_nanos, Ordering::Release);
            if entry.quiet.load(Ordering::Acquire) {
                entry.quiet.store(false, Ordering::SeqCst);
            }
            entry.running.fetch_sub(1, Ordering::SeqCst);
            if entry.retired.load(Ordering::SeqCst) {
                drop(lock(&inner.done));
                inner.finished.notify_all();
            }
            idle_since = now;
            release_quiet_sources(inner, now_nanos);
            // Asked to give memory back while jobs keep this worker busy (no
            // gap for the timed checks below): do it between two jobs.
            if crate::release_asked(&mut release_seen) {
                crate::release_free_memory();
            }
            continue;
        }
        if released && idle_since.elapsed() >= inner.idle_retire && inner.retire(epoch) {
            // Woken for work, found none (another worker took it), and the
            // idle deadline has passed: end here instead of parking again.
            // A job queued for that wake was taken above, so none is lost.
            // The timed park below is only the poll while retirement is
            // refused (the pool minimum, or a notify that raced with it).
            crate::release_free_memory();
            inner.free_slot(worker);
            return;
        }
        let wait = if released {
            // Already released: wake only for a job, to give back what other
            // threads freed into this worker's heap since (`release_everywhere`),
            // or to end (a worker the pool keeps polls on).
            match inner.idle_retire.saturating_sub(idle_since.elapsed()) {
                Duration::ZERO => crate::RELEASE_POLL,
                left => crate::RELEASE_POLL.min(left),
            }
        } else {
            inner.idle_release.saturating_sub(idle_since.elapsed())
        };
        match inner.park(worker, epoch, wait) {
            Parked::Shutdown => return,
            Parked::Woken => continue,
            Parked::TimedOut => {}
        }
        if released {
            if idle_since.elapsed() >= inner.idle_retire && inner.retire(epoch) {
                // Its buffers went at the release; what its heap still holds
                // goes back with the thread.
                crate::release_free_memory();
                inner.free_slot(worker);
                return;
            }
            if crate::release_asked(&mut release_seen) {
                crate::release_free_memory();
            }
            continue;
        }
        // Nothing to do for a while (a server nobody is on, a player standing
        // still): free this worker's buffers until the next job needs them.
        released = true;
        let last =
            inner.released.fetch_add(1, Ordering::Relaxed) + 1 >= inner.live.load(Ordering::SeqCst);
        let sources: Vec<_> = inner
            .sources
            .read()
            .unwrap_or_else(|e| e.into_inner())
            .iter()
            .map(|e| e.source.clone())
            .collect();
        for source in &sources {
            let _ = catch_unwind(AssertUnwindSafe(|| source.idle(worker)));
        }
        if last {
            for source in &sources {
                let _ = catch_unwind(AssertUnwindSafe(|| source.all_idle()));
            }
        }
        // The allocator keeps freed pages until memory runs short: hand back
        // what this worker just freed (its own heap), and the shared arenas'
        // once every worker has.
        crate::release_asked(&mut release_seen);
        crate::release_free_memory();
    }
}

#[cfg(test)]
mod tests;
