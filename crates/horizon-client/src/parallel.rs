//! The helper threads of the server tick's parallel phases: one pool, made once, the first time a
//! phase (or a frame, [`frame_pool`]) shares its work, instead of threads started for every phase
//! of every tick. A phase hands it work that gives the same result in whatever order the threads
//! take it, and each part's results stay in order.
//!
//! Whether a tick's phases share their work is the Parallel Tick setting's
//! (`graphics::ParallelTickMode`: Off, Auto or On), decided between ticks for the next one
//! ([`after_tick`]) and never during one. `HORIZON_PARALLEL_TICK` wins over the setting, and is
//! all a dedicated server follows (`server.toml`'s `parallel_tick`).
//!
//! A window's frames share the same helpers for their long loops ([`hand_to_frames`]) while the
//! server tick doesn't, and only then do the helpers run at the render thread's priority;
//! `HORIZON_SERIAL_FRAME=1` keeps those loops on the render thread and the helpers as they were.
use crate::graphics::ParallelTickMode;
use std::cell::Cell;
use std::sync::atomic::{AtomicBool, AtomicU8, AtomicUsize, Ordering};
use std::sync::{Mutex, OnceLock, PoisonError};
use std::time::{Duration, Instant};

/// What `HORIZON_PARALLEL_TICK` asked for: the mode it forces, and whether it asks for the Auto
/// setting instead of forcing one.
///
/// `0` keeps every tick serial, `1` turns the server tick's parallel phases on, `verify` does too
/// and also checks the phases that can be checked against the serial code, and `auto` hands the
/// decision to the machine (the setting), as the window's settings screen would. Anything else,
/// and no variable at all, leaves the setting alone.
fn from_env(value: Option<&str>) -> (Option<u8>, bool) {
    match value {
        Some("0" | "off" | "false") => (Some(0), false),
        Some("1" | "on" | "true") => (Some(1), false),
        Some("verify") => (Some(2), false),
        Some("auto") => (None, true),
        _ => (None, false),
    }
}

/// What reading `HORIZON_PARALLEL_TICK` does: the mode it forces, and, for `auto`, the Auto
/// setting, which then decides between ticks itself.
fn init_forced(raw: Option<&str>) -> Option<u8> {
    let (mode, auto) = from_env(raw);
    if auto {
        apply_setting(ParallelTickMode::Auto);
    }
    mode
}

/// `HORIZON_PARALLEL_TICK`, whatever the setting says, except `auto`: that one applies the Auto
/// setting once and forces nothing, so the machine decides (a dedicated server's `"auto"`). It is
/// read before any setting is applied ([`set_setting`]), so on a client the window's own setting
/// (`apply_ui_settings`, a settings change or a pack reload) stands either way; a dedicated server
/// has no window, so its `auto` stays.
fn forced() -> Option<u8> {
    static FORCED: OnceLock<Option<u8>> = OnceLock::new();
    *FORCED.get_or_init(|| init_forced(std::env::var("HORIZON_PARALLEL_TICK").ok().as_deref()))
}

/// The Parallel Tick setting, as last applied: by the window's settings on a client, and on a
/// dedicated server by `HORIZON_PARALLEL_TICK=auto` or `server.toml`'s `parallel_tick = "auto"`,
/// which starts the game with that variable. Off until one of them does.
static SETTING: AtomicU8 = AtomicU8::new(0);
/// Whether the server's next tick shares its phases' work, by the setting ([`after_tick`]).
static SHARED: AtomicU8 = AtomicU8::new(0);
/// What Auto is doing, for the status ([`status`]).
static AUTO_STATE: AtomicU8 = AtomicU8::new(0);
static AUTO: Mutex<Auto> = Mutex::new(Auto::new());

/// Whether this tick's phases share their work: 0 serial, 1 shared, 2 shared and checked against
/// the serial code (`HORIZON_PARALLEL_TICK=verify`). Each phase gives the serial result either way.
pub fn parallel_tick() -> u8 {
    forced().unwrap_or_else(|| SHARED.load(Ordering::Relaxed))
}

/// The Parallel Tick setting, from the window's settings: it stands over the variable's `auto`.
/// The variable is read first, and its `auto` applies the Auto setting at that reading and never
/// after this call, so it cannot land on top of the setting.
pub fn set_setting(mode: ParallelTickMode) {
    let _ = forced();
    if apply_setting(mode) {
        follow_frames();
    }
}

/// The setting applied: On and Off apply from the next tick, and Auto starts watching the ticks again.
/// Returns whether it changed. It does not call [`follow_frames`]: reading the variable (`auto`)
/// applies the setting inside `FORCED.get_or_init`, and `follow_frames` reads `forced()` again
/// (through `FrameGate::now`), which would re-enter that `OnceLock` on the same thread and deadlock.
fn apply_setting(mode: ParallelTickMode) -> bool {
    let mode = mode as u8;
    if SETTING.swap(mode, Ordering::Relaxed) != mode {
        *AUTO.lock().unwrap_or_else(PoisonError::into_inner) = Auto::new();
        AUTO_STATE.store(0, Ordering::Relaxed);
        SHARED.store(
            u8::from(mode == ParallelTickMode::On as u8),
            Ordering::Relaxed,
        );
        true
    } else {
        false
    }
}

/// The server thread, after a tick that took `ms`, `cpu_ms` of them on the processor (where the
/// system tells): decides whether the next tick shares its phases' work. Only Auto has something
/// to decide. A dedicated server feeds it from its tick loop as the integrated one does, when the
/// host asks for Auto (`parallel_tick = "auto"`, `HORIZON_PARALLEL_TICK=auto`).
pub fn after_tick(ms: f32, cpu_ms: Option<f32>) {
    if forced().is_some() || SETTING.load(Ordering::Relaxed) != ParallelTickMode::Auto as u8 {
        return;
    }
    let mut auto = AUTO.lock().unwrap_or_else(PoisonError::into_inner);
    let was = auto.shared;
    let shared = auto.after_tick(ms, cpu_ms.unwrap_or(ms), horizon_threads::worker_count());
    AUTO_STATE.store(auto.state as u8, Ordering::Relaxed);
    if shared != was {
        let ms = auto.last_median;
        if shared {
            log::info!("Horizon: the tick takes {ms:.1} ms, sharing it among threads");
        } else {
            log::info!("Horizon: the tick takes {ms:.1} ms, back on one thread");
        }
        SHARED.store(u8::from(shared), Ordering::Relaxed);
        drop(auto);
        follow_frames();
    }
}

/// The setting, whether the next tick shares its work, and what Auto is doing (`watching`,
/// `trial` or `kept`), for the control status.
pub fn status() -> (&'static str, bool, &'static str) {
    let setting = match (forced(), SETTING.load(Ordering::Relaxed)) {
        (Some(_), _) => "forced",
        (None, 1) => "auto",
        (None, 2) => "on",
        _ => "off",
    };
    let auto = match AUTO_STATE.load(Ordering::Relaxed) {
        1 => "trial",
        2 => "kept",
        _ => "watching",
    };
    (setting, parallel_tick() > 0, auto)
}

/// Ticks in one of Auto's verdicts: five seconds of them.
const WINDOW: usize = 100;
/// The serial tick's median time on the processor, in milliseconds, from which Auto tries
/// sharing it: half of a tick's 50 ms. Below it the server keeps up easily, and helper threads
/// would only take cores from the frame and the chunk workers. Time on the processor, not on the
/// clock: ticks that are slow because the machine is busy or swapping have no work to share.
const HEAVY_MS: f32 = 25.0;
/// The shared tick's median under which Auto goes back to one thread: far enough under
/// `HEAVY_MS` that the serial tick it returns to doesn't start a trial again.
const LIGHT_MS: f32 = 10.0;
/// A trial is kept when the tick's median dropped under this share of what it was.
const KEEP_BELOW: f32 = 0.95;
/// Heavy windows in a row before a trial, and light ones before going back.
const STREAK: u8 = 2;
/// Windows left out after a switch, while the helper threads start and the caches settle.
const SETTLE: u8 = 1;
/// How many ticks after a trial that didn't help before the next one: 5 minutes after the
/// first, 20 after every later one.
const RETRY_AFTER: [u64; 2] = [5 * 60 * 20, 20 * 60 * 20];
/// Fewer hardware threads than this and Auto never shares the tick: the helpers would run on
/// the cores the frame and the chunk workers need.
const MIN_THREADS: usize = 4;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum State {
    /// On one thread, looking for heavy ticks.
    Watching = 0,
    /// Shared for a trial: left out `SETTLE` windows, then measured against the ticks before.
    Trial = 1,
    /// The trial made the ticks faster: shared until they are light again.
    Kept = 2,
}

/// What Auto has decided and why, a window of ticks at a time. Nothing here starts a thread:
/// the caller applies what it answers.
struct Auto {
    window: Vec<f32>,
    /// The same ticks' time on the processor.
    cpu: Vec<f32>,
    shared: bool,
    state: State,
    /// Heavy windows in a row while watching, light ones while kept.
    streak: u8,
    /// The serial tick's median before the trial, in milliseconds.
    before: f32,
    /// Windows still left out after a switch.
    settling: u8,
    /// Ticks watched so far, and the tick from which the next trial may start.
    ticks: u64,
    retry_at: u64,
    /// Trials that didn't help.
    rejected: usize,
    last_median: f32,
}

impl Auto {
    const fn new() -> Self {
        Self {
            window: Vec::new(),
            cpu: Vec::new(),
            shared: false,
            state: State::Watching,
            streak: 0,
            before: 0.0,
            settling: 0,
            ticks: 0,
            retry_at: 0,
            rejected: 0,
            last_median: 0.0,
        }
    }

    /// A tick took `ms`, `cpu_ms` of them on the processor, on a machine with `threads`
    /// hardware threads: whether the next one shares its phases' work.
    fn after_tick(&mut self, ms: f32, cpu_ms: f32, threads: usize) -> bool {
        self.ticks += 1;
        self.window.push(ms);
        self.cpu.push(cpu_ms);
        if self.window.len() < WINDOW {
            return self.shared;
        }
        self.window.sort_by(f32::total_cmp);
        self.cpu.sort_by(f32::total_cmp);
        let (median, working) = (self.window[WINDOW / 2], self.cpu[WINDOW / 2]);
        self.window.clear();
        self.cpu.clear();
        self.last_median = median;
        if self.settling > 0 {
            self.settling -= 1;
            return self.shared;
        }
        match self.state {
            State::Watching => {
                let heavy =
                    working >= HEAVY_MS && threads >= MIN_THREADS && self.ticks >= self.retry_at;
                self.streak = if heavy { self.streak + 1 } else { 0 };
                if self.streak >= STREAK {
                    self.before = median;
                    self.switch(State::Trial, true);
                }
            }
            State::Trial => {
                if median < self.before * KEEP_BELOW {
                    self.state = State::Kept;
                    self.streak = 0;
                } else {
                    self.retry_at = self.ticks + RETRY_AFTER[self.rejected.min(1)];
                    self.rejected += 1;
                    self.switch(State::Watching, false);
                }
            }
            State::Kept => {
                self.streak = if median < LIGHT_MS {
                    self.streak + 1
                } else {
                    0
                };
                if self.streak >= STREAK {
                    self.switch(State::Watching, false);
                }
            }
        }
        self.shared
    }

    fn switch(&mut self, state: State, shared: bool) {
        self.state = state;
        self.shared = shared;
        self.streak = 0;
        self.settling = SETTLE;
    }
}

/// Whether a villager's brain draws from the villager's own random instead of the level's.
///
/// The level random is one stream, so a draw has to wait for every mob before it (`OrderedDraws`),
/// and a villager's brain draws on nearly every turn (behaviour durations, one-in-N rolls).
/// With the parallel tick on, those draws come from a stream seeded from the villager's own, so
/// no villager waits on another mob and the lanes run apart. That is the one place the parallel
/// tick departs from vanilla's draw order: the villagers' rolls have the same odds but not the
/// same values a vanilla level would give them. The seed is derived from the mob's id and the game
/// time, so the villager's entity random keeps vanilla's sequence. The serial loop does the same while the parallel
/// tick is on, so which path a tick takes never changes the result.
pub fn villagers_own_random() -> bool {
    OWN_RANDOM_TEST.load(Ordering::Relaxed) || parallel_tick() > 0
}

/// Whether a mob's turn draws the level-random rolls from a stream of its own instead of the level's.
///
/// A draw from the level's one stream waits until every mob before it in the list has had its turn
/// (`OrderedDraws`), in whatever lane those run. Some mobs draw on every tick (a fish that leads a
/// school rolls one in 200, `AbstractSchoolingFish.tick`; a parrot one in 400; brains draw their
/// durations), so on a busy level the lanes took turns instead of running side by side. With the
/// parallel tick on, a turn's level-random draws come from [`mob_turn_random`]: the same odds, not
/// the values a vanilla level would give, as for the villagers' brains above. No player can rely on
/// those values: the level's stream is shared with the spawns and the blocks of every chunk. The
/// mob's own entity random keeps vanilla's sequence, and the serial loop draws the same way while
/// the parallel tick is on, so which path a tick takes never changes the result.
pub fn mobs_own_random() -> bool {
    parallel_tick() > 0
}

/// The stream a mob's turn draws its level-random rolls from under [`mobs_own_random`]: seeded
/// from the mob's id and the game time (a splitmix64 mix), not from a draw.
pub fn mob_turn_random(id: u32, game_time: i64) -> horizon_core::random::LegacyRandom {
    let mut z = (u64::from(id) << 32) ^ (game_time as u64) ^ 0x6d6f_625f_7475_726e;
    z = z.wrapping_add(0x9e37_79b9_7f4a_7c15);
    z = (z ^ (z >> 30)).wrapping_mul(0xbf58_476d_1ce4_e5b9);
    z = (z ^ (z >> 27)).wrapping_mul(0x94d0_49bb_1331_11eb);
    horizon_core::random::LegacyRandom::new((z ^ (z >> 31)) as i64)
}

/// A test's switch for [`villagers_own_random`], process-wide because the lanes are threads: any
/// gameplay test running at the same time in the same binary sees villagers on their own random, so
/// the tests that set it run alone (`--test-threads=1`).
#[doc(hidden)]
pub static OWN_RANDOM_TEST: std::sync::atomic::AtomicBool =
    std::sync::atomic::AtomicBool::new(false);

/// How many threads a phase may share its work among: `horizon-threads`' count (at most 8) while
/// the parallel tick is on, else 1.
pub fn lanes() -> usize {
    if parallel_tick() > 0 {
        horizon_threads::worker_count().clamp(1, 8)
    } else {
        1
    }
}

/// The pool, made the first time a phase or a frame shares its work: one thread fewer than a
/// phase's lanes (the server thread takes parts too). `None` if its threads couldn't start.
static POOL: OnceLock<Option<rayon::ThreadPool>> = OnceLock::new();

/// [`POOL`], made now if it isn't yet. Its threads start at the ordinary priority and take the
/// render thread's only while frames can share them ([`follow_frames`]).
fn try_pool() -> Option<&'static rayon::ThreadPool> {
    let mut made = false;
    let pool = POOL
        .get_or_init(|| {
            made = true;
            log::info!("Horizon: starting the tick's helper threads");
            rayon::ThreadPoolBuilder::new()
                .num_threads(horizon_threads::sizing::for_pool(
                    horizon_threads::sizing::Pool::TickHelper,
                ))
                .thread_name(|i| format!("tick-helper-{i}"))
                .start_handler(|_| {
                    horizon_threads::behind_server();
                    // Windows runs a thread below normal only when none at normal wants the
                    // core, and a frame that shares a crowd ([`share_crowd`]) waits for its
                    // helpers: there they stand level with the render thread. A run that turns
                    // the sharing off for a comparison keeps them as they were.
                    if cfg!(windows)
                        && frame_threads() == CROWD_THREADS
                        && !crate::par::serial_frame()
                        && forced().is_none()
                    {
                        horizon_threads::unfavour_current();
                    }
                    horizon_threads::release_if_asked();
                })
                .build()
                .inspect_err(|e| log::warn!("Horizon: the tick's helper threads didn't start: {e}"))
                .ok()
        })
        .as_ref();
    if pool.is_some() && made {
        horizon_threads::register_release_helper(release_helpers);
    }
    // A change `follow_frames` made while the pool was being made found no pool to tell.
    if let Some(pool) = pool.filter(|_| made)
        && *RAISE.lock().unwrap_or_else(PoisonError::into_inner)
    {
        pool.spawn_broadcast(|_| follow_priority());
    }
    pool
}

/// [`try_pool`] for a tick phase, which stops the game when its helpers can't start, as it
/// always did; a frame keeps to the render thread instead ([`frame_pool`]).
fn pool() -> &'static rayon::ThreadPool {
    try_pool().expect("the tick's helper threads start")
}

/// Broadcasts [`horizon_threads::release_if_asked`] to every parked `tick-helper-*` worker
/// when [`horizon_threads::release_everywhere`] runs from outside the pool (#19332).
fn release_helpers() {
    if let Some(Some(pool)) = POOL.get()
        && pool.current_thread_index().is_none()
    {
        pool.spawn_broadcast(|_| {
            horizon_threads::release_if_asked();
        });
    }
}

/// Whether a tick phase has parts in the pool now, queued or running (0 or 1). A frame shares
/// the helpers only while none has ([`run_parts_on`]), so its parts never queue behind a phase's;
/// the lock orders a phase's start against a frame queueing its parts.
static PHASES: Mutex<usize> = Mutex::new(0);

/// A tick phase's `work` on this thread and `lanes - 1` helpers, each taking the phase's parts
/// until none is left, or all on this thread while another tick phase owns the helpers.
/// [`PHASES`] stays occupied from before the owner's parts are queued until all have run.
fn share_out(lanes: usize, work: &(dyn Fn() + Sync)) {
    share_out_on(lanes, pool(), &PHASES, work);
}

fn share_out_on(
    lanes: usize,
    pool: &rayon::ThreadPool,
    phases: &Mutex<usize>,
    work: &(dyn Fn() + Sync),
) {
    /// Takes the phase off the count however it ends, a part's panic included.
    struct Phase<'a>(&'a Mutex<usize>);
    impl Drop for Phase<'_> {
        fn drop(&mut self) {
            *self.0.lock().unwrap_or_else(PoisonError::into_inner) -= 1;
        }
    }
    // Reserve the helpers before queueing work. A second phase could finish every part on its
    // own thread and still have to join empty helper jobs queued behind the first one.
    let mut occupied = phases.lock().unwrap_or_else(PoisonError::into_inner);
    if *occupied != 0 {
        drop(occupied);
        work();
        return;
    }
    *occupied = 1;
    drop(occupied);
    let _phase = Phase(phases);
    pool.in_place_scope(|s| {
        for _ in 1..lanes {
            s.spawn(|_| work());
        }
        work();
    });
}

/// Fewer hardware threads than this and frames don't share their long loops: the helpers can't
/// take the render thread's priority there (`favour_current`), and would wait behind the chunk
/// workers. The one exception is a large crowd ([`share_crowd`]).
const FRAME_MIN_THREADS: usize = 5;

/// The hardware threads on which a large crowd's posing is still shared, on Linux and Windows
/// only. The limits below were measured on Linux; Windows takes them over unmeasured, with its
/// helpers at normal priority ([`try_pool`]).
const CROWD_THREADS: usize = 4;
/// The fewest mobs worth sharing on [`CROWD_THREADS`]: with 300, waiting for a helper that lost
/// its core cost the slowest frames more than sharing saved; with 600 it didn't.
pub const CROWD_BODIES: usize = 400;
/// The threads a crowd is posed on there, the render thread among them: one stays free for the
/// integrated server.
const CROWD_LANES: usize = 3;
/// How long the chunk workers must have had nothing to do before a crowd is shared there. While
/// terrain loads they never do, so a frame never waits for a helper behind them.
const QUIET: Duration = Duration::from_millis(40);

/// Since when the chunk workers were seen to have nothing to do; `None` while they were last seen
/// busy.
struct Quiet {
    queued: u64,
    since: Option<Instant>,
}

impl Quiet {
    /// Takes in the job pool's [`activity`](horizon_threads::jobs::Pool::activity) at `now`:
    /// whether it has been quiet for [`QUIET`].
    fn observe(&mut self, (queued, running): (u64, usize), now: Instant) -> bool {
        if running > 0 || queued != self.queued {
            self.queued = queued;
            self.since = None;
        }
        // A job's end isn't counted, so the wait starts at the first look that finds none running.
        running == 0 && now.duration_since(*self.since.get_or_insert(now)) >= QUIET
    }
}

thread_local! {
    /// This thread holds a [`CrowdShare`].
    static CROWD: Cell<bool> = const { Cell::new(false) };
}

/// While held, the frame loops of the thread that took it run on [`CROWD_LANES`] threads.
pub struct CrowdShare(());

impl Drop for CrowdShare {
    fn drop(&mut self) {
        CROWD.set(false);
    }
}

/// On a machine of [`CROWD_THREADS`], where frames otherwise keep to the render thread: lets the
/// caller share the posing of a crowd of [`CROWD_BODIES`] or more, if nothing else wants the
/// helpers or the cores now. `None` there while the chunk workers have work, and on every other
/// machine, whose frames go by [`frame_lanes`] alone.
pub fn share_crowd() -> Option<CrowdShare> {
    static SEEN: Mutex<Option<Quiet>> = Mutex::new(None);
    if !FrameGate::now().crowd() {
        return None;
    }
    let activity = horizon_threads::jobs::pool().activity();
    let now = Instant::now();
    let quiet = SEEN
        .lock()
        .unwrap_or_else(PoisonError::into_inner)
        .get_or_insert(Quiet {
            queued: activity.0,
            since: None,
        })
        .observe(activity, now);
    quiet.then(|| {
        CROWD.set(true);
        CrowdShare(())
    })
}

/// The hardware threads frames count by: `horizon_threads::worker_count`, which
/// `HORIZON_WORKER_THREADS` caps, never more than the machine's own count, the one
/// `favour_current` goes by. So frames share only where the helpers' raise takes, and a run
/// capped under [`FRAME_MIN_THREADS`] keeps them on the render thread like a machine that small.
fn frame_threads() -> usize {
    static THREADS: OnceLock<usize> = OnceLock::new();
    *THREADS.get_or_init(|| {
        let machine = std::thread::available_parallelism().map_or(1, |n| n.get());
        horizon_threads::worker_count().min(machine)
    })
}

/// Whether this process draws frames ([`hand_to_frames`]): a window's game. A dedicated server
/// never does, and its helpers keep the ordinary priority.
static FRAMES: AtomicBool = AtomicBool::new(false);

/// What decides whether a frame's loops may share the helpers ([`frame_lanes`]), and with it
/// whether the helpers run at the render thread's priority ([`follow_frames`]). A frame waits
/// for every helper it wakes, so the helpers go ahead of the chunk workers while frames can wake
/// them, and keep the ordinary priority otherwise, the tick's phases included.
#[derive(Clone, Copy)]
struct FrameGate {
    /// A window's game handed its frames the helpers ([`hand_to_frames`]).
    frames: bool,
    /// `HORIZON_SERIAL_FRAME=1`: every frame loop on the render thread, the helpers as before.
    serial_frame: bool,
    /// `HORIZON_PARALLEL_TICK`, when set to a value it reads ([`forced`]): an A/B run of the
    /// tick has the helpers to itself.
    forced: Option<u8>,
    /// The tick's phases share the helpers now (Parallel Tick On, Auto during heavy ticks): they
    /// are the tick's then.
    tick_shares: bool,
    /// [`frame_threads`].
    threads: usize,
}

impl FrameGate {
    fn now() -> Self {
        Self {
            frames: FRAMES.load(Ordering::Relaxed),
            serial_frame: crate::par::serial_frame(),
            forced: forced(),
            tick_shares: SHARED.load(Ordering::Relaxed) > 0,
            threads: frame_threads(),
        }
    }

    /// Whether frames may share the helpers now, and the helpers run at the render thread's
    /// priority.
    fn open(self) -> bool {
        self.frames
            && !self.serial_frame
            && self.forced.is_none()
            && !self.tick_shares
            && self.threads >= FRAME_MIN_THREADS
    }

    /// Whether a large crowd may be shared on a machine whose frames are otherwise serial. The
    /// helpers keep their priority ([`Self::open`] stays false).
    fn crowd(self) -> bool {
        cfg!(any(target_os = "linux", windows))
            && self.frames
            && !self.serial_frame
            && self.forced.is_none()
            && !self.tick_shares
            && self.threads == CROWD_THREADS
    }
}

/// How many threads a frame's loop may share now, the render thread among them
/// (`horizon_client::par::FramePool::lanes`, handed over by [`hand_to_frames`]): the helpers and
/// the render thread while `FrameGate` is open, else 1.
pub fn frame_lanes() -> usize {
    if CROWD.get() {
        CROWD_LANES
    } else if FrameGate::now().open() {
        horizon_threads::sizing::for_pool(horizon_threads::sizing::Pool::TickHelper) + 1
    } else {
        1
    }
}

/// Hands a window's frames the helpers for their long loops (`horizon_client::par::extend_frame`),
/// as its game starts. They share them from then on whenever they may (Parallel Tick isn't
/// sharing the tick, no `HORIZON_PARALLEL_TICK` or `HORIZON_SERIAL_FRAME=1`, five hardware
/// threads or more), and the helpers run at the render thread's priority for as long. Four
/// threads share a large crowd only ([`share_crowd`]), at the helpers' own priority.
pub fn hand_to_frames() {
    FRAMES.store(true, Ordering::Relaxed);
    crate::par::set_frame_pool(crate::par::FramePool {
        lanes: frame_lanes,
        run: frame_pool,
    });
    follow_frames();
}

/// Whether the helpers should run at the render thread's priority: [`FrameGate::open`] as
/// [`follow_frames`] last found it. Its lock keeps two changes from crossing.
static RAISE: Mutex<bool> = Mutex::new(false);

/// After a change to what [`FrameGate`] reads: the helpers' priority follows it. Each helper
/// asks for it between jobs ([`follow_priority`]), before any tick phase or frame queued after
/// this call, since a pool thread takes the jobs broadcast to it before queued ones.
fn follow_frames() {
    let mut raise = RAISE.lock().unwrap_or_else(PoisonError::into_inner);
    let open = FrameGate::now().open();
    if std::mem::replace(&mut *raise, open) != open
        && let Some(Some(pool)) = POOL.get()
    {
        pool.spawn_broadcast(|_| follow_priority());
    }
}

thread_local! {
    /// Whether this helper asked for the render thread's priority ([`follow_priority`]).
    static RAISED: Cell<bool> = const { Cell::new(false) };
}

/// On a helper: the priority [`follow_frames`] decided last, asked of the system only when it
/// changes. A helper it never raised keeps the priority it started with, as on a dedicated
/// server and with `HORIZON_SERIAL_FRAME=1`; one it raised goes back to the ordinary priority.
fn follow_priority() {
    let raise = *RAISE.lock().unwrap_or_else(PoisonError::into_inner);
    if RAISED.with(|raised| raised.replace(raise)) != raise {
        if raise {
            horizon_threads::favour_current();
        } else {
            horizon_threads::unfavour_current();
        }
    }
}

/// The frames' pool (`horizon_client::par::FramePool::run`): `run(k)` for every `k` in
/// `0..parts`, the parts taken in turn by the render thread and the helpers, on
/// [`frame_lanes`] threads; all on the render thread, in order, if the helpers can't start.
pub fn frame_pool(parts: usize, run: &(dyn Fn(usize) + Sync)) {
    let lanes = frame_lanes();
    let pool = if lanes > 1 { try_pool() } else { None };
    run_parts_on(parts, lanes, pool, &PHASES, run);
}

/// [`frame_pool`] on `lanes` threads of `pool`, this one among them; in order on this one alone
/// when that is all there is, without a pool, or while `phases` counts a tick phase in it.
///
/// A frame waits until every helper it woke has started, even one that finds no part left:
/// `phases` is held while its parts are queued, so a phase that starts meanwhile queues behind
/// them (each helper finishes the frame's part it holds first), and the frame never queues
/// behind a phase.
fn run_parts_on(
    parts: usize,
    lanes: usize,
    pool: Option<&rayon::ThreadPool>,
    phases: &Mutex<usize>,
    run: &(dyn Fn(usize) + Sync),
) {
    let next = AtomicUsize::new(0);
    let work = || {
        loop {
            let k = next.fetch_add(1, Ordering::Relaxed);
            if k >= parts {
                break;
            }
            run(k);
        }
    };
    let lanes = lanes.min(parts);
    let Some(pool) = pool.filter(|_| lanes > 1) else {
        work();
        return;
    };
    let queueing = phases.lock().unwrap_or_else(PoisonError::into_inner);
    if *queueing > 0 {
        drop(queueing);
        work();
        return;
    }
    let mut queueing = Some(queueing);
    pool.in_place_scope(|s| {
        for _ in 1..lanes {
            s.spawn(|_| work());
        }
        drop(queueing.take());
        work();
    });
}

/// `f` over `items` in parts on the pool, or all on this thread while the parallel tick is off or
/// for fewer than `min` items: every part's results, in the order of `items`, as one thread would
/// give them.
pub fn par_map<T: Sync, R: Send>(
    items: &[T],
    min: usize,
    f: impl Fn(&[T], &mut Vec<R>) + Sync,
) -> Vec<R> {
    par_map_on(items, min, lanes(), f)
}

/// `f` over `items` in chunks of `chunk`, in place, on the pool, without starting threads for
/// every call. A chunk runs on
/// whatever thread takes it, so `f` must not depend on the order. Unlike [`par_map`] it does not
/// wait for the parallel tick's switch (the phases that use it ran shared out before the pool
/// existed, #8158): it shares out unless `HORIZON_SERIAL_TICK=all` or one thread is all there is.
/// The thread-locals the tick relies on do not follow a helper.
pub fn par_chunks_mut<T: Send>(items: &mut [T], chunk: usize, f: impl Fn(&mut [T]) + Send + Sync) {
    let lanes = if horizon_threads::serial_tick_all() {
        1
    } else {
        horizon_threads::worker_count().clamp(1, 8)
    };
    par_chunks_mut_on(items, chunk, lanes, f);
}

/// Worker lane count without the 8-lane cap of [`par_chunks_mut`]: 1 when `HORIZON_SERIAL_TICK=all`,
/// else all workers configured in `horizon_threads`.
pub fn worker_lanes() -> usize {
    if horizon_threads::serial_tick_all() {
        1
    } else {
        horizon_threads::worker_count().max(1)
    }
}

/// [`worker_lanes`] for work outside the tick, which must not stop the game when the helpers can't
/// start: 1 then, so [`par_map_on`] stays on the calling thread.
pub fn helper_lanes() -> usize {
    match worker_lanes() {
        lanes if lanes > 1 && try_pool().is_some() => lanes,
        _ => 1,
    }
}

/// [`par_chunks_mut`] on `lanes` threads of the persistent `tick-helper` pool.
pub fn par_chunks_mut_on<T: Send>(
    items: &mut [T],
    chunk: usize,
    lanes: usize,
    f: impl Fn(&mut [T]) + Send + Sync,
) {
    par_chunks_mut_with(items, chunk, lanes, f, share_out);
}

fn par_chunks_mut_with<T: Send>(
    items: &mut [T],
    chunk: usize,
    lanes: usize,
    f: impl Fn(&mut [T]) + Send + Sync,
    share: impl FnOnce(usize, &(dyn Fn() + Sync)),
) {
    let chunk = chunk.max(1);
    let count = items.len().div_ceil(chunk);
    if lanes <= 1 || count < 2 {
        for slice in items.chunks_mut(chunk) {
            f(slice);
        }
        return;
    }
    // Every thread, this one too, takes the next chunk as it finishes one, so costly chunks that
    // sit together don't pile up on one thread. The lock is only held while a chunk is taken: the
    // chunk is taken in a statement of its own, so the guard is gone before `f`.
    let pending = Mutex::new(items.chunks_mut(chunk));
    let work = || {
        loop {
            let next = pending
                .lock()
                .unwrap_or_else(PoisonError::into_inner)
                .next();
            let Some(slice) = next else { break };
            f(slice);
        }
    };
    share(lanes.min(count), &work);
}

/// [`par_map`] on `lanes` threads (a test's count, or a caller that caps them).
///
/// The parts are small (four a thread) and go to whichever thread is free, this one too: a helper
/// the machine is slow to run (the chunk workers compete for the same cores) holds the phase up by
/// one part at most instead of an eighth of the work, and the server thread works instead of only
/// waiting.
pub fn par_map_on<T: Sync, R: Send>(
    items: &[T],
    min: usize,
    lanes: usize,
    f: impl Fn(&[T], &mut Vec<R>) + Sync,
) -> Vec<R> {
    if lanes <= 1 || items.len() < min.max(2) {
        let mut out = Vec::with_capacity(items.len());
        f(items, &mut out);
        return out;
    }
    let size = items.len().div_ceil(lanes * 4);
    let count = items.len().div_ceil(size);
    let next = AtomicUsize::new(0);
    let slots: Vec<Mutex<Vec<R>>> = (0..count).map(|_| Mutex::new(Vec::new())).collect();
    let work = || {
        loop {
            let k = next.fetch_add(1, Ordering::Relaxed);
            if k >= count {
                break;
            }
            let part = &items[k * size..((k + 1) * size).min(items.len())];
            let mut done = Vec::with_capacity(part.len());
            f(part, &mut done);
            *slots[k].lock().unwrap_or_else(PoisonError::into_inner) = done;
        }
    };
    share_out(lanes, &work);
    let mut out = Vec::with_capacity(items.len());
    for slot in slots {
        out.extend(slot.into_inner().unwrap_or_else(PoisonError::into_inner));
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    /// `HORIZON_PARALLEL_TICK` forces a mode for `0`, `1` and `verify`, and asks for Auto for
    /// `auto` instead of forcing one, so the machine still decides; anything else, and no variable,
    /// leaves the setting alone.
    #[test]
    fn the_variable_asks_for_auto_without_forcing_it() {
        assert_eq!(from_env(None), (None, false));
        assert_eq!(from_env(Some("auto")), (None, true), "the machine decides");
        assert_eq!(from_env(Some("0")), (Some(0), false));
        assert_eq!(from_env(Some("1")), (Some(1), false));
        assert_eq!(from_env(Some("verify")), (Some(2), false));
        for off in ["off", "false"] {
            assert_eq!(from_env(Some(off)), (Some(0), false), "{off}");
        }
        for on in ["on", "true"] {
            assert_eq!(from_env(Some(on)), (Some(1), false), "{on}");
        }
        for junk in ["", "2", "sometimes", "AUTO", " on"] {
            assert_eq!(from_env(Some(junk)), (None, false), "{junk:?}");
        }
    }

    /// Runs `body` in a process of its own with `HORIZON_PARALLEL_TICK=auto`: the variable is read
    /// once per process, so the case that needs it there needs its own process too, as
    /// `game::in_own_process` runs the cases that need their own process-wide state.
    fn with_auto_in_own_process(name: &str, body: impl FnOnce()) {
        const OWN_PROCESS: &str = "HORIZON_TEST_OWN_PROCESS";
        if std::env::var_os(OWN_PROCESS).is_some_and(|v| v == name) {
            return body();
        }
        let out = std::process::Command::new(std::env::current_exe().unwrap())
            .args([name, "--include-ignored", "--exact", "--test-threads=1"])
            .env(OWN_PROCESS, name)
            .env("HORIZON_PARALLEL_TICK", "auto")
            .output()
            .unwrap();
        let report = format!(
            "{}{}",
            String::from_utf8_lossy(&out.stdout),
            String::from_utf8_lossy(&out.stderr)
        );
        assert!(
            out.status.success() && report.contains("test result: ok. 1 passed;"),
            "{name} failed in its own process:\n{report}"
        );
    }

    /// `HORIZON_PARALLEL_TICK=auto` must not land on top of a setting a window applied first: the
    /// window's settings run before the first tick, and the variable is read before a setting is
    /// applied, so the setting stands and the next tick stays on one thread.
    #[test]
    #[ignore = "daily"]
    fn the_variable_does_not_override_a_setting_applied_first() {
        with_auto_in_own_process(
            "parallel::tests::the_variable_does_not_override_a_setting_applied_first",
            || {
                set_setting(ParallelTickMode::Off);
                assert_eq!(status().0, "off", "the window's setting stands");
                assert!(!status().1, "the next tick stays on one thread");
            },
        );
    }

    /// The variable's `auto` applies the Auto setting when the variable is read, and a setting
    /// applied after that stands: `set_setting` reads the variable first, so Auto cannot land on
    /// top of a setting the window has applied.
    #[test]
    fn a_setting_applied_after_the_reading_stands() {
        assert_eq!(init_forced(Some("auto")), None, "auto forces no mode");
        assert_eq!(
            SETTING.load(Ordering::Relaxed),
            ParallelTickMode::Auto as u8,
            "auto puts the setting in Auto"
        );
        set_setting(ParallelTickMode::Off);
        assert_eq!(
            SETTING.load(Ordering::Relaxed),
            ParallelTickMode::Off as u8,
            "the setting stands"
        );
    }

    /// Auto keeps a quiet world on one thread, shares a heavy tick only after two heavy windows,
    /// keeps the trial when the ticks got faster, goes back once they are light, and after a
    /// trial that didn't help waits before the next.
    #[test]
    fn auto_shares_only_heavy_ticks_and_only_while_it_helps() {
        let run = |auto: &mut Auto, ms: f32, windows: usize| {
            let mut shared = auto.shared;
            for _ in 0..windows * WINDOW {
                shared = auto.after_tick(ms, ms, 8);
            }
            shared
        };
        let mut auto = Auto::new();
        assert!(!run(&mut auto, 4.0, 20), "a quiet world stays serial");
        assert!(!run(&mut auto, 36.0, 1), "one heavy window is not enough");
        assert!(run(&mut auto, 36.0, 1), "the second starts a trial");
        // The window after the switch is left out; the next one is faster: kept.
        assert!(run(&mut auto, 30.0, 2));
        assert_eq!(auto.state, State::Kept);
        // Light ticks for two windows: back on one thread, and it stays there.
        assert!(run(&mut auto, 6.0, 1));
        assert!(!run(&mut auto, 6.0, 1));
        assert!(!run(&mut auto, 9.0, 20));
        // A trial that doesn't help is undone, and not tried again for five minutes.
        assert!(
            run(&mut auto, 36.0, 3),
            "two heavy windows, then the one left out"
        );
        assert!(!run(&mut auto, 36.0, 2), "no faster: undone");
        assert!(!run(&mut auto, 36.0, 40), "waiting");
        assert!(run(&mut auto, 36.0, 20), "tried again after five minutes");
        // Too few hardware threads: never.
        let mut small = Auto::new();
        for _ in 0..20 * WINDOW {
            assert!(!small.after_tick(40.0, 40.0, 2));
        }
        // Ticks that are slow on the clock while the thread hardly works (a busy or swapping
        // machine) have nothing to share.
        let mut starved = Auto::new();
        for _ in 0..20 * WINDOW {
            assert!(!starved.after_tick(150.0, 4.0, 8));
        }
    }

    /// On several threads, every item's result comes back once, in the items' order, for item
    /// counts that don't divide into the parts evenly; a part may give several results or none.
    #[test]
    fn parts_come_back_in_order() {
        for n in [0usize, 1, 7, 33, 1000, 4097] {
            let items: Vec<u64> = (0..n as u64).collect();
            let f = |part: &[u64], out: &mut Vec<u64>| {
                for &x in part {
                    // Spin a little so the threads overlap.
                    let mut h = x;
                    for _ in 0..200 {
                        h = h.wrapping_mul(6364136223846793005).wrapping_add(1);
                    }
                    if x % 3 != 0 {
                        out.push(x * 10);
                    }
                    if x % 5 == 0 {
                        out.push(h);
                    }
                }
            };
            let mut serial = Vec::new();
            f(&items, &mut serial);
            assert_eq!(par_map_on(&items, 1, 4, f), serial, "{n} items");
        }
    }

    /// Every chunk is handled once, whole, and its items changed in place, for item counts that
    /// don't divide into chunks evenly.
    #[test]
    fn chunks_are_each_handled_once() {
        for n in [0usize, 1, 15, 16, 17, 79, 80, 1000] {
            let mut items: Vec<u64> = (0..n as u64).collect();
            par_chunks_mut_on(&mut items, 16, 4, |chunk| {
                assert!(chunk.len() <= 16);
                for x in chunk {
                    *x = *x * 3 + 1;
                }
            });
            assert_eq!(items, (0..n as u64).map(|x| x * 3 + 1).collect::<Vec<_>>());
        }
    }

    /// Chunks really run at the same time: one waits (bounded, so a serial run fails instead of
    /// hanging) until another has started, and each item is still handled exactly once.
    #[test]
    fn chunks_overlap_and_run_once() {
        use std::time::{Duration, Instant};
        let active = AtomicUsize::new(0);
        let overlapped = AtomicBool::new(false);
        let deadline = Instant::now() + Duration::from_secs(10);
        let runs: Vec<AtomicUsize> = (0..64).map(|_| AtomicUsize::new(0)).collect();
        let mut items: Vec<usize> = (0..64).collect();
        // This fixture owns its helpers: unrelated tests may have active tick phases.
        let pool = rayon::ThreadPoolBuilder::new()
            .num_threads(3)
            .build()
            .unwrap();
        let phases = Mutex::new(0);
        par_chunks_mut_with(
            &mut items,
            4,
            4,
            |chunk| {
                for &i in chunk.iter() {
                    runs[i].fetch_add(1, Ordering::SeqCst);
                }
                if active.fetch_add(1, Ordering::SeqCst) >= 1 {
                    overlapped.store(true, Ordering::SeqCst);
                }
                while !overlapped.load(Ordering::SeqCst) && Instant::now() < deadline {
                    std::thread::sleep(Duration::from_millis(1));
                }
                active.fetch_sub(1, Ordering::SeqCst);
            },
            |lanes, work| share_out_on(lanes, &pool, &phases, work),
        );
        assert!(
            overlapped.load(Ordering::SeqCst),
            "no two chunks ran at once"
        );
        assert!(runs.iter().all(|r| r.load(Ordering::SeqCst) == 1));
    }

    /// A second tick phase finishes on its caller while the first phase still owns its helper.
    /// Even a helper job that finds no work left would otherwise block the second phase's join.
    #[test]
    fn an_overlapping_tick_phase_never_waits_for_helpers() {
        use std::{sync::mpsc, thread, time::Duration};
        let pool = rayon::ThreadPoolBuilder::new()
            .num_threads(1)
            .build()
            .unwrap();
        let phases = Mutex::new(0);
        let (entered_tx, entered_rx) = mpsc::channel();
        let (release_tx, release_rx) = mpsc::channel();
        let release_rx = Mutex::new(release_rx);
        let (done_tx, done_rx) = mpsc::channel();
        let calls = Mutex::new(Vec::new());
        thread::scope(|s| {
            let first = s.spawn(|| {
                let caller = thread::current().id();
                share_out_on(2, &pool, &phases, &|| {
                    if thread::current().id() != caller {
                        entered_tx.send(()).unwrap();
                        release_rx
                            .lock()
                            .unwrap()
                            .recv_timeout(Duration::from_secs(10))
                            .unwrap();
                    }
                });
            });
            entered_rx.recv_timeout(Duration::from_secs(10)).unwrap();
            let second = s.spawn(|| {
                let caller = thread::current().id();
                share_out_on(2, &pool, &phases, &|| {
                    calls.lock().unwrap().push(thread::current().id());
                });
                done_tx.send(caller).unwrap();
            });
            // Always release the held helper before asserting the result, including on the old
            // implementation where the second phase times out waiting for an empty helper job.
            let completed_before_release = done_rx.recv_timeout(Duration::from_secs(2));
            release_tx.send(()).unwrap();
            first.join().unwrap();
            second.join().unwrap();
            let caller = completed_before_release.expect("second phase waited for a busy helper");
            assert_eq!(*calls.lock().unwrap(), [caller]);
        });
    }

    /// When a part panics, the phase must relinquish its helpers to the next tick phase.
    #[test]
    fn a_panicking_phase_releases_helpers() {
        use std::{panic, thread};
        let pool = rayon::ThreadPoolBuilder::new()
            .num_threads(1)
            .build()
            .unwrap();
        let phases = Mutex::new(0);
        let caller = thread::current().id();
        let caught = panic::catch_unwind(panic::AssertUnwindSafe(|| {
            share_out_on(2, &pool, &phases, &|| {
                assert_ne!(thread::current().id(), caller, "caller part failed");
            });
        }));
        assert!(caught.is_err());
        let helper_ran = AtomicBool::new(false);
        share_out_on(2, &pool, &phases, &|| {
            if thread::current().id() != caller {
                helper_ran.store(true, Ordering::Relaxed);
            }
        });
        assert!(
            helper_ran.load(Ordering::Relaxed),
            "helpers were not released"
        );
    }

    /// A frame's parts each run once, on more than one thread while there are lanes for them (one
    /// part waits, bounded, until another has started), and in order on the caller with one lane.
    #[test]
    fn frame_parts_run_once_each() {
        use std::time::{Duration, Instant};
        let runs: Vec<AtomicUsize> = (0..64).map(|_| AtomicUsize::new(0)).collect();
        let (active, overlapped) = (AtomicUsize::new(0), AtomicBool::new(false));
        let deadline = Instant::now() + Duration::from_secs(10);
        // Its own count of phases: the other tests' phases in the pool would keep it serial.
        let no_phase = Mutex::new(0);
        run_parts_on(64, 4, Some(pool()), &no_phase, &|k: usize| {
            runs[k].fetch_add(1, Ordering::SeqCst);
            if active.fetch_add(1, Ordering::SeqCst) >= 1 {
                overlapped.store(true, Ordering::SeqCst);
            }
            while !overlapped.load(Ordering::SeqCst) && Instant::now() < deadline {
                std::thread::sleep(Duration::from_millis(1));
            }
            active.fetch_sub(1, Ordering::SeqCst);
        });
        assert!(
            overlapped.load(Ordering::SeqCst),
            "no two parts ran at once"
        );
        assert!(runs.iter().all(|r| r.load(Ordering::SeqCst) == 1));
        let order = Mutex::new(Vec::new());
        let here = std::thread::current().id();
        run_parts_on(5, 1, Some(pool()), &no_phase, &|k: usize| {
            assert_eq!(std::thread::current().id(), here);
            order.lock().unwrap().push(k);
        });
        assert_eq!(order.into_inner().unwrap(), [0, 1, 2, 3, 4]);
    }

    /// Where the helpers couldn't start, a frame with lanes to share runs every part itself, in
    /// order, instead of failing.
    #[test]
    fn a_frame_without_helpers_runs_its_parts_here() {
        let (order, here) = (Mutex::new(Vec::new()), std::thread::current().id());
        run_parts_on(6, 4, None, &Mutex::new(0), &|k: usize| {
            assert_eq!(std::thread::current().id(), here);
            order.lock().unwrap().push(k);
        });
        assert_eq!(order.into_inner().unwrap(), [0, 1, 2, 3, 4, 5]);
    }

    /// While a tick phase has parts in the pool, a frame queues none behind them: it runs every
    /// part itself, in order.
    #[test]
    fn a_frame_never_queues_behind_a_phase() {
        let (order, here) = (Mutex::new(Vec::new()), std::thread::current().id());
        run_parts_on(6, 4, Some(pool()), &Mutex::new(1), &|k: usize| {
            assert_eq!(std::thread::current().id(), here);
            order.lock().unwrap().push(k);
        });
        assert_eq!(order.into_inner().unwrap(), [0, 1, 2, 3, 4, 5]);
    }

    /// A window's frames on a machine of five threads or more, nothing in the way.
    const OPEN: FrameGate = FrameGate {
        frames: true,
        serial_frame: false,
        forced: None,
        tick_shares: false,
        threads: 5,
    };

    /// The helpers are raised exactly while frames can share them: not on a dedicated server,
    /// not with `HORIZON_SERIAL_FRAME=1`, not while the tick's phases share them, and not under
    /// five threads.
    #[test]
    fn helpers_are_raised_only_while_frames_can_share_them() {
        assert!(OPEN.open());
        assert!(
            FrameGate {
                threads: 16,
                ..OPEN
            }
            .open()
        );
        for (gate, case) in [
            (
                FrameGate {
                    frames: false,
                    ..OPEN
                },
                "a dedicated server",
            ),
            (
                FrameGate {
                    serial_frame: true,
                    ..OPEN
                },
                "HORIZON_SERIAL_FRAME=1",
            ),
            (
                FrameGate {
                    tick_shares: true,
                    ..OPEN
                },
                "the tick's phases share the helpers",
            ),
            (FrameGate { threads: 4, ..OPEN }, "four threads"),
        ] {
            assert!(!gate.open(), "{case}");
        }
    }

    /// Four threads share a large crowd on Linux and Windows, and nothing else: not on two or
    /// three threads, not where frames share anyway, and not while anything else closes the gate.
    #[test]
    fn only_four_threads_share_a_crowd() {
        let four = FrameGate { threads: 4, ..OPEN };
        assert_eq!(four.crowd(), cfg!(any(target_os = "linux", windows)));
        assert!(!four.open(), "other loops stay serial");
        for threads in [1, 2, 3, 5, 16] {
            assert!(!FrameGate { threads, ..OPEN }.crowd(), "{threads} threads");
        }
        for (gate, case) in [
            (
                FrameGate {
                    frames: false,
                    ..four
                },
                "a dedicated server",
            ),
            (
                FrameGate {
                    serial_frame: true,
                    ..four
                },
                "HORIZON_SERIAL_FRAME=1",
            ),
            (
                FrameGate {
                    forced: Some(0),
                    ..four
                },
                "HORIZON_PARALLEL_TICK",
            ),
            (
                FrameGate {
                    tick_shares: true,
                    ..four
                },
                "the tick's phases share the helpers",
            ),
        ] {
            assert!(!gate.crowd(), "{case}");
        }
    }

    /// The chunk workers count as quiet only after [`QUIET`] with nothing running and nothing
    /// queued, a job that came and went between two frames included.
    #[test]
    fn a_crowd_waits_for_the_chunk_workers_to_fall_quiet() {
        let start = Instant::now();
        let at = |ms| start + Duration::from_millis(ms);
        let mut quiet = Quiet {
            queued: 7,
            since: None,
        };
        assert!(!quiet.observe((7, 0), at(0)));
        assert!(!quiet.observe((7, 0), at(39)));
        assert!(quiet.observe((7, 0), at(40)));
        assert!(!quiet.observe((7, 1), at(50)), "a job is running");
        assert!(
            !quiet.observe((7, 0), at(100)),
            "it may have ended just now"
        );
        assert!(!quiet.observe((7, 0), at(139)));
        assert!(quiet.observe((7, 0), at(140)));
        assert!(!quiet.observe((8, 0), at(150)), "a job came and went");
        assert!(!quiet.observe((8, 0), at(189)));
        assert!(quiet.observe((8, 0), at(190)));
    }

    /// `HORIZON_PARALLEL_TICK` keeps frames on the render thread and the helpers unraised
    /// whatever it says, `0` included: an A/B run of the tick has the helpers to itself.
    #[test]
    fn horizon_parallel_tick_keeps_frames_off_the_helpers() {
        for forced in [0, 1, 2] {
            let gate = FrameGate {
                forced: Some(forced),
                ..OPEN
            };
            assert!(!gate.open(), "HORIZON_PARALLEL_TICK as {forced}");
        }
    }

    /// A panic in a part reaches the caller instead of being lost on a helper.
    #[test]
    fn a_panic_reaches_the_caller() {
        let items: Vec<u32> = (0..256).collect();
        let caught = std::panic::catch_unwind(|| {
            par_map_on(&items, 1, 4, |part, out: &mut Vec<u32>| {
                assert!(!part.contains(&200), "item 200");
                out.extend(part);
            })
        });
        assert!(caught.is_err());
    }

    /// Repeated calls reuse the persistent `tick-helper` pool threads rather than spawning new ones.
    #[test]
    fn chunks_reuse_persistent_helper_threads() {
        use std::collections::HashSet;
        let seen = Mutex::new(HashSet::new());
        for _ in 0..8 {
            let mut items: Vec<u32> = (0..128).collect();
            par_chunks_mut_on(&mut items, 16, 4, |_| {
                seen.lock()
                    .unwrap_or_else(PoisonError::into_inner)
                    .insert(std::thread::current().id());
            });
        }
        let limit =
            horizon_threads::sizing::for_pool(horizon_threads::sizing::Pool::TickHelper) + 1;
        assert!(seen.lock().unwrap().len() <= limit);
    }

    #[test]
    fn release_helpers_answers_asks_on_all_workers_without_deadlock() {
        use std::time::{Duration, Instant};
        let pool = pool();
        let expected = pool.current_num_threads();
        // Calling from inside a worker thread is a guarded no-op and never deadlocks.
        pool.install(release_helpers);

        horizon_threads::release_everywhere();
        let deadline = Instant::now() + Duration::from_secs(5);
        loop {
            let (total, answered) = horizon_threads::release_answered_count("tick-helper-");
            if total == expected && answered == expected {
                break;
            }
            assert!(
                Instant::now() < deadline,
                "tick-helper-* workers did not all answer release_everywhere: {answered}/{total} (expected {expected})"
            );
            std::thread::sleep(Duration::from_millis(2));
        }
    }
}
