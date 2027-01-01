//! The anticheat on a dedicated server's hub (`docs/anticheat.md`): the checks run where the hub
//! handles what players send, and a flag is carried out here (structured log, moderator alert,
//! or targeted temporary action restriction — never auto-kick or auto-ban).
use super::guest::Guest;
use super::hub::{HostEvent, Hub, TickCtx};
use super::prediction::{self, LagCredit};
use crate::collisions::SceneCollisions;
use horizon_anticheat::{
    AlertDecision, CaseStore, Check, CheckEvidence, CircuitBreaker, Config, EnglishCatalog,
    ExportEvent, Exporter, FlagContext, FlagReport, GlideLog, GraceReason, MessageCatalog,
    MessageKey, RuledOutFactors, SkipMetrics,
};
use horizon_core::geometry::{Aabb, Vec3};
use horizon_core::nbt::{JavaString, Tag};
use std::{
    borrow::Cow,
    collections::{HashMap, HashSet, VecDeque},
    io::Write,
    path::Path,
    sync::{
        Arc, Mutex, PoisonError,
        atomic::{AtomicBool, AtomicU64, Ordering},
    },
    time::{Duration, Instant},
};

/// A server tick this long is a stall: the timer judges nothing through it, and for
/// [`AFTER_STALL`] hub ticks after it (2 s at 20 a second), while the backlog it left is heard.
const STALL: Duration = Duration::from_millis(250);
const AFTER_STALL: u64 = 40;
/// Rolling MSPT above this threshold (ms) suppresses temporary restrictions so server or region lag
/// does not punish honest players.
const LAG_MSPT_THRESHOLD_MS: f64 = 40.0;
/// Number of recent tick durations averaged for rolling MSPT (1 s at 20 TPS).
const MSPT_WINDOW: usize = 20;
/// Bounded capacity for the async flag-log channel.
const LOG_CHANNEL_CAP: usize = 4096;
/// The server ticks between one player's glide lines.
const GLIDE_LOG_GAP: u64 = 40;

/// Whether a flag may issue a teleport setback to the player.
enum Setback {
    /// Normal flag: send the player back to `back` (or their current position when `None`).
    Allow(Option<([f64; 3], Option<super::prediction::MoveBoundary>)>),
    /// Never issue a teleport setback (e.g. overdue unanswered pings into a stalled downlink).
    Skip,
}

/// Flags kept this long for `/anticheat top`.
const RECENT_KEEP: Duration = Duration::from_secs(60 * 60);
/// At most this many flags are kept; the oldest go first.
const RECENT_CAP: usize = 4096;

/// What the log says of `blatant`'s gross ticks in `over`.
fn blatant_detail(over: &super::prediction::Over, dimension: &str, using: &str) -> String {
    let ticks = if over.gross == 1 { "tick" } else { "ticks" };
    let worst = over.gross_worst.map_or(String::new(), |p| {
        format!("; {}, dim {dimension}, using {using}", p.describe())
    });
    let kind = if over.gross_air {
        "air flight exceeded replay"
    } else {
        "ground speed exceeded replay"
    };
    format!("{kind} ({} {ticks}{worst})", over.gross)
}

/// What the log says of `prediction`'s ticks in `over`.
fn prediction_detail(over: &super::prediction::Over, dimension: &str, using: &str) -> String {
    let ticks = if over.ticks == 1 { "tick" } else { "ticks" };
    let worst = over.at_worst.map_or(String::new(), |p| {
        format!("; {}, dim {dimension}, using {using}", p.describe())
    });
    format!(
        "moved up to {:.3} blocks off what its keys allow ({} {ticks}{worst})",
        over.worst, over.ticks
    )
}

/// What `/anticheat` reads and sets, shared with the anticheats of the resident regions.
#[derive(Default)]
struct FlagBook {
    /// Moderators who turned their chat alerts off (`/anticheat alerts off`) until they leave.
    muted: HashSet<u128>,
    /// Every logged flag, oldest first: when, the player, the check and its level.
    recent: VecDeque<(Instant, String, &'static str, f32)>,
}

pub struct Anticheat {
    pub config: Config,
    book: Arc<Mutex<FlagBook>>,
    /// The thread writing `log`, started at the first flag: the tick only hands it the lines.
    /// Shared with the anticheats of the server's resident regions ([`Anticheat::for_region`]).
    log: Arc<Mutex<Option<LogWriter>>>,
    /// Number of log entries dropped because the bounded log channel was full.
    dropped_logs: Arc<AtomicU64>,
    /// The backlog credit of players who left, with the hub tick they left on.
    lag_credits: Arc<Mutex<HashMap<u128, (LagCredit, u64)>>>,
    /// When the previous server tick started, for the timer's balance and wall-clock VL decay.
    pub(super) last_tick: Option<Instant>,
    #[cfg(any(test, feature = "test-anticheat-clock"))]
    pub(super) test_now_ms: Option<f64>,
    /// Monotonic wall-clock time in milliseconds since this hub's anticheat started.
    clock_ms: f64,
    /// Most recently recorded server tick execution duration in milliseconds.
    last_tick_ms: f32,
    /// Number of ticks this hub's anticheat has observed via [`Hub::anticheat_tick`].
    ticks: u64,
    /// The anticheat tick up to which the timer flags nothing and restrictions are suppressed.
    stalled_until: u64,
    /// Rolling window of recent tick execution durations (ms) for lag-based suppression.
    tick_ms_samples: [f64; MSPT_WINDOW],
    tick_ms_len: usize,
    tick_ms_cursor: usize,
    tick_rate: f32,
    /// Per-tick replay budget tracking so anticheat never stalls the main tick.
    replayed_ticks_this_tick: u32,
    tick_budget_start: Instant,
    /// Total replay turns skipped due to per-tick CPU budget exhaustion.
    pub budget_skips: u64,
    /// Shared per-check FP circuit breaker (locked only on slow-path flags).
    pub breaker: Arc<Mutex<CircuitBreaker>>,
    /// Data-reliability / skip counters.
    pub skips: SkipMetrics,
    /// Shared moderator review case store (locked only on slow-path flags / commands).
    pub cases: Arc<Mutex<CaseStore>>,
    /// Shared versioned JSONL exporter & hook dispatcher.
    pub exporter: Arc<Mutex<Exporter>>,
    /// Lock-free sender for async export dispatch off the tick path (declared before `export_writer`).
    export_tx: Arc<std::sync::OnceLock<std::sync::mpsc::SyncSender<ExportEvent>>>,
    /// Background thread draining `ExportEvent`s into `exporter` so disk I/O never stalls ticks.
    export_writer: Arc<Mutex<Option<ExportWriter>>>,
    /// What of the export was lost, shared with its thread.
    export_state: Arc<ExportState>,
    /// `[anticheat.recorder]`, when it is on.
    pub recorder: Option<Box<super::recorder::Recorder>>,
}

// Only log bounded, single-token labels. Client-supplied values are never authoritative.
fn client_context(guest: &Guest) -> String {
    fn label(value: &str) -> String {
        if value.is_empty() {
            return "unknown".into();
        }
        value
            .chars()
            .take(80)
            .map(|c| {
                if c.is_ascii_alphanumeric() || matches!(c, '.' | '-' | '_' | '+') {
                    c
                } else {
                    '_'
                }
            })
            .collect()
    }
    let version = guest
        .sender
        .client_release()
        .unwrap_or(horizon_protocol::adapter::ServerVersion::Current);
    format!(
        "brand={} version={} build={}",
        label(&guest.brand),
        version.name(),
        label(guest.sender.client_build().unwrap_or_default())
    )
}

/// How often the export's old files are looked for.
const EXPORT_CLEAN_UP: Duration = Duration::from_secs(60 * 60);

#[derive(Default)]
struct ExportState {
    /// The last record could not be written.
    failing: AtomicBool,
    /// Events the export lacks: the queue was full, or they could not be written.
    lost: AtomicU64,
    /// Those of `lost` the export has a record about.
    told: AtomicU64,
}

/// Writes `event` to the export, and behind it how many were lost since the last such record.
/// Tells the console once when writing starts to fail and when it works again.
fn export(exporter: &mut Exporter, event: ExportEvent, state: &ExportState) {
    exporter.emit(event);
    if exporter.failure().is_some() {
        state.lost.fetch_add(1, Ordering::Relaxed);
    }
    let lost = state.lost.load(Ordering::Relaxed);
    let count = lost - state.told.load(Ordering::Relaxed);
    if count > 0 && exporter.failure().is_none() {
        exporter.emit(ExportEvent::EventsLost { count });
        if exporter.failure().is_none() {
            state.told.store(lost, Ordering::Relaxed);
        }
    }
    tell_export_failure(exporter, state);
}

fn tell_export_failure(exporter: &Exporter, state: &ExportState) {
    let failure = exporter.failure();
    if state.failing.swap(failure.is_some(), Ordering::Relaxed) == failure.is_some() {
        return;
    }
    match failure {
        Some(why) => log::warn!("[Anticheat] events are not exported: {why}"),
        None => log::info!("[Anticheat] events are exported again"),
    }
}

impl Anticheat {
    pub fn new(config: Config) -> Self {
        let recorder = config.recorder.enabled.then(|| {
            let mut settings = config.clone();
            (settings.log, settings.recorder.dir) = (String::new(), String::new());
            let settings = format!("{settings:#?}");
            let mut recorder = super::recorder::Recorder::new(config.recorder.clone(), settings);
            recorder.start_writer();
            Box::new(recorder)
        });
        let exporter = Exporter::new(config.export.clone());
        let cases = CaseStore::numbered_from(horizon_anticheat::unix_ms(), exporter.last_case_id());
        let anticheat = Self {
            recorder,
            config,
            book: Arc::default(),
            log: Arc::default(),
            dropped_logs: Arc::default(),
            lag_credits: Arc::default(),
            last_tick: None,
            #[cfg(any(test, feature = "test-anticheat-clock"))]
            test_now_ms: None,
            clock_ms: 0.0,
            last_tick_ms: 0.0,
            ticks: 0,
            stalled_until: 0,
            tick_ms_samples: [0.0; MSPT_WINDOW],
            tick_ms_len: 0,
            tick_ms_cursor: 0,
            tick_rate: 20.0,
            replayed_ticks_this_tick: 0,
            tick_budget_start: Instant::now(),
            budget_skips: 0,
            breaker: Arc::default(),
            skips: SkipMetrics::default(),
            cases: Arc::new(Mutex::new(cases)),
            exporter: Arc::new(Mutex::new(exporter)),
            export_tx: Arc::default(),
            export_writer: Arc::default(),
            export_state: Arc::default(),
        };
        if anticheat.config.export.enabled {
            // Also without an event: old files are deleted on time.
            anticheat.export_sender();
        }
        anticheat
    }

    /// The anticheat of a resident region's hub (`game/runtime/regions.rs`).
    pub fn for_region(&self) -> Self {
        Self {
            config: self.config.clone(),
            book: Arc::clone(&self.book),
            log: Arc::clone(&self.log),
            dropped_logs: Arc::clone(&self.dropped_logs),
            tick_rate: self.tick_rate,
            lag_credits: Arc::clone(&self.lag_credits),
            last_tick: None,
            #[cfg(any(test, feature = "test-anticheat-clock"))]
            test_now_ms: self.test_now_ms,
            clock_ms: self.clock_ms,
            last_tick_ms: 0.0,
            ticks: 0,
            stalled_until: 0,
            tick_ms_samples: [0.0; MSPT_WINDOW],
            tick_ms_len: 0,
            tick_ms_cursor: 0,
            replayed_ticks_this_tick: 0,
            tick_budget_start: Instant::now(),
            budget_skips: 0,
            breaker: Arc::clone(&self.breaker),
            skips: SkipMetrics::default(),
            cases: Arc::clone(&self.cases),
            exporter: Arc::clone(&self.exporter),
            export_tx: Arc::clone(&self.export_tx),
            export_writer: Arc::clone(&self.export_writer),
            export_state: Arc::clone(&self.export_state),
            recorder: self.recorder.as_deref().map(|r| Box::new(r.for_region())),
        }
    }

    fn book(&self) -> std::sync::MutexGuard<'_, FlagBook> {
        self.book.lock().unwrap_or_else(PoisonError::into_inner)
    }

    fn record_flag(&self, name: &str, check: &'static str, vl: f32) {
        let now = Instant::now();
        let mut book = self.book();
        while book.recent.len() >= RECENT_CAP
            || book
                .recent
                .front()
                .is_some_and(|f| now.duration_since(f.0) > RECENT_KEEP)
        {
            book.recent.pop_front();
        }
        book.recent.push_back((now, name.to_owned(), check, vl));
    }

    /// Whether `uuid` gets the chat alerts (every moderator does until they turn them off).
    pub fn alerts_on_for(&self, uuid: u128) -> bool {
        !self.book().muted.contains(&uuid)
    }

    pub fn set_alerts_for(&self, uuid: u128, on: bool) {
        let mut book = self.book();
        if on {
            book.muted.remove(&uuid);
        } else {
            book.muted.insert(uuid);
        }
    }

    /// The players with the most flags in the last `window`, most first: one line each, with the
    /// checks they failed and their highest level.
    pub fn top_flags(&self, window: Duration, limit: usize) -> Vec<String> {
        let now = Instant::now();
        let book = self.book();
        // (flags, highest level, flags per check in order of first failure)
        let mut by_player: HashMap<&str, (u32, f32, Vec<(&str, u32)>)> = HashMap::new();
        for (at, name, check, vl) in &book.recent {
            if now.duration_since(*at) > window {
                continue;
            }
            let entry = by_player.entry(name).or_default();
            entry.0 += 1;
            entry.1 = entry.1.max(*vl);
            match entry.2.iter_mut().find(|(c, _)| c == check) {
                Some((_, n)) => *n += 1,
                None => entry.2.push((check, 1)),
            }
        }
        let mut ranked: Vec<_> = by_player.into_iter().collect();
        ranked.sort_by(|a, b| b.1.0.cmp(&a.1.0).then(a.0.cmp(b.0)));
        ranked
            .into_iter()
            .take(limit)
            .map(|(name, (flags, vl, checks))| {
                let checks: Vec<String> = checks.iter().map(|(c, n)| format!("{c} x{n}")).collect();
                format!(
                    "{name}: {flags} flags, max VL {vl:.1} ({})",
                    checks.join(", ")
                )
            })
            .collect()
    }

    /// Monotonic wall-clock time (ms) for VL decay and restriction expiration.
    /// Falls back to `ticks * 50.0` in tests that call `flag()` without `anticheat_tick()`.
    pub fn now_ms(&self, hub_ticks: u64) -> f64 {
        #[cfg(any(test, feature = "test-anticheat-clock"))]
        if let Some(now) = self.test_now_ms {
            return now;
        }
        if self.clock_ms > 0.0 {
            self.clock_ms
        } else {
            hub_ticks as f64 * 50.0
        }
    }

    /// Supply the elapsed time used by flags and violation-level reads in a test fixture.
    #[cfg(any(test, feature = "test-anticheat-clock"))]
    pub fn set_test_clock_ms(&mut self, now: f64) {
        self.test_now_ms = Some(now);
    }

    /// Records the execution duration of a completed server or region tick.
    pub(super) fn record_tick_duration(&mut self, duration: Duration) {
        let ms = duration.as_secs_f64() * 1000.0;
        self.last_tick_ms = ms as f32;
        self.tick_ms_samples[self.tick_ms_cursor] = ms;
        self.tick_ms_cursor = (self.tick_ms_cursor + 1) % MSPT_WINDOW;
        if self.tick_ms_len < MSPT_WINDOW {
            self.tick_ms_len += 1;
        }
        if duration > STALL {
            self.stalled_until = self
                .stalled_until
                .max(self.ticks.saturating_add(AFTER_STALL));
        }
    }

    /// Rolling average tick execution time in milliseconds over the last [`MSPT_WINDOW`] ticks,
    /// or `0.0` before any tick duration has been recorded.
    pub(super) fn mspt_ms(&self) -> f64 {
        if self.tick_ms_len == 0 {
            return 0.0;
        }
        let sum: f64 = self.tick_ms_samples[..self.tick_ms_len].iter().sum();
        sum / self.tick_ms_len as f64
    }

    /// Whether this hub is currently stalled (`> 250 ms`) or inside the post-stall grace window.
    pub(super) fn is_stalled(&self) -> bool {
        self.ticks < self.stalled_until || self.last_tick.is_some_and(|t| t.elapsed() > STALL)
    }

    /// Whether this hub is lagging enough to suppress temporary restrictions
    /// (`MSPT > 40.0 ms`, an active `> 250 ms` stall, or the post-stall grace window).
    pub(super) fn is_lagging(&self) -> bool {
        self.is_stalled() || self.mspt_ms() > LAG_MSPT_THRESHOLD_MS
    }

    /// Effective check mode after applying any active FP circuit-breaker downgrade.
    pub(super) fn effective_mode(&self, check: Check, now_ms: f64) -> horizon_anticheat::CheckMode {
        let configured = self.config.actions(check).mode;
        let breaker = self.breaker.lock().unwrap_or_else(PoisonError::into_inner);
        breaker.effective_mode(check, configured, &self.config.circuit_breaker, now_ms)
    }

    /// Enqueues an `ExportEvent` for off-tick JSONL writing & hook dispatch. False when it was
    /// lost: the queue is full, or there is no thread. `/anticheat status` has the count, and the
    /// export a record of it once writing goes on.
    pub fn enqueue_export(&self, event: ExportEvent) -> bool {
        let queued = (self.export_sender()).is_some_and(|tx| tx.try_send(event).is_ok());
        if !queued && self.config.export.enabled {
            self.export_state.lost.fetch_add(1, Ordering::Relaxed);
        }
        queued
    }

    /// The queue of the export's thread, which starts with the first call.
    fn export_sender(&self) -> Option<&std::sync::mpsc::SyncSender<ExportEvent>> {
        if let Some(tx) = self.export_tx.get() {
            return Some(tx);
        }
        let mut guard = self
            .export_writer
            .lock()
            .unwrap_or_else(PoisonError::into_inner);
        if guard.is_none() {
            let (send, rx) = std::sync::mpsc::sync_channel::<ExportEvent>(LOG_CHANNEL_CAP);
            let exporter = Arc::clone(&self.exporter);
            let state = Arc::clone(&self.export_state);
            let thread = std::thread::Builder::new()
                .name("horizon-anticheat-export".into())
                .spawn(move || {
                    use std::sync::mpsc::RecvTimeoutError;
                    let mut cleaned = Instant::now();
                    loop {
                        let wait = EXPORT_CLEAN_UP.saturating_sub(cleaned.elapsed());
                        let event = match rx.recv_timeout(wait) {
                            Ok(event) => Some(event),
                            Err(RecvTimeoutError::Timeout) => None,
                            Err(RecvTimeoutError::Disconnected) => return,
                        };
                        let mut exporter = exporter.lock().unwrap_or_else(PoisonError::into_inner);
                        for event in event.into_iter().chain(rx.try_iter()) {
                            export(&mut exporter, event, &state);
                        }
                        if cleaned.elapsed() >= EXPORT_CLEAN_UP {
                            exporter.clean_up();
                            tell_export_failure(&exporter, &state);
                            cleaned = Instant::now();
                        }
                    }
                })
                .ok()?;
            let _ = self.export_tx.set(send.clone());
            *guard = Some(ExportWriter {
                send: Some(send),
                thread: Some(thread),
            });
        }
        self.export_tx.get()
    }

    /// Whether the export lost its last record (the console says why); the next one tries again.
    pub fn export_failing(&self) -> bool {
        self.export_state.failing.load(Ordering::Relaxed)
    }

    /// Events of this run the export lacks: its queue was full, or they could not be written.
    pub fn export_lost(&self) -> u64 {
        self.export_state.lost.load(Ordering::Relaxed)
    }

    /// Total log entries dropped due to bounded channel saturation.
    pub fn dropped_logs(&self) -> u64 {
        self.dropped_logs.load(Ordering::Relaxed)
    }

    /// A guest admitted at hub tick `now`.
    pub(super) fn admitted(&mut self, g: &mut Guest, now: u64) {
        let now_ms = self.now_ms(now);
        g.anticheat
            .grace
            .grant(GraceReason::Join, now_ms, &self.config.grace);
        if let Some(lag) = self.returning_lag_credit(g.uuid, now) {
            g.record.get_or_insert_default().set_lag(lag);
        }
    }

    /// Keeps the backlog credit of guest `g`, leaving at hub tick `now`, for its reconnect.
    pub(super) fn keep_lag_credit(&mut self, g: &Guest, now: u64) {
        let mut credits = self
            .lag_credits
            .lock()
            .unwrap_or_else(PoisonError::into_inner);
        credits.retain(|_, &mut (_, left)| now.saturating_sub(left) < prediction::LAG_FLOOR_EVERY);
        let lag = LagCredit::of(g.replay.as_deref(), g.record.as_deref());
        if lag != LagCredit::default() {
            credits.insert(g.uuid, (lag, now));
        }
    }

    /// The backlog credit player `uuid` comes back with at hub tick `now`, topped up.
    fn returning_lag_credit(&mut self, uuid: u128, now: u64) -> Option<LagCredit> {
        let mut credits = self
            .lag_credits
            .lock()
            .unwrap_or_else(PoisonError::into_inner);
        let (mut lag, left) = credits.remove(&uuid)?;
        (now.saturating_sub(left) < prediction::LAG_FLOOR_EVERY).then(|| {
            lag.top_up(now);
            lag
        })
    }

    fn write_log(&mut self, line: &str) {
        if self.config.log.is_empty() {
            return;
        }
        let mut log = self.log.lock().unwrap_or_else(PoisonError::into_inner);
        if log.is_none() {
            let path = std::path::PathBuf::from(&self.config.log);
            if let Some(dir) = path.parent() {
                let _ = std::fs::create_dir_all(dir);
            }
            let Ok(file) = std::fs::OpenOptions::new()
                .create(true)
                .append(true)
                .open(&path)
            else {
                return;
            };
            let (send, lines) = std::sync::mpsc::sync_channel::<String>(LOG_CHANNEL_CAP);
            let Ok(thread) = std::thread::Builder::new()
                .name("anticheat-log".into())
                .spawn(move || {
                    write_log_loop(path, file, lines, ANTICHEAT_LOG_MAX_BYTES);
                })
            else {
                return;
            };
            *log = Some(LogWriter {
                send: Some(send),
                thread: Some(thread),
            });
        }
        if let Some(send) = log.as_ref().and_then(|log| log.send.as_ref()) {
            let time = chrono::Local::now().format("%Y-%m-%d %H:%M:%S");
            if send.try_send(format!("[{time}] {line}\n")).is_err() {
                self.dropped_logs.fetch_add(1, Ordering::Relaxed);
            }
        }
    }
}

/// The flag log's writer thread. Dropped with the anticheat, it closes the channel and waits for
/// the thread to flush queued entries.
struct LogWriter {
    send: Option<std::sync::mpsc::SyncSender<String>>,
    thread: Option<std::thread::JoinHandle<()>>,
}

impl Drop for LogWriter {
    fn drop(&mut self) {
        self.send = None;
        if let Some(thread) = self.thread.take() {
            let _ = thread.join();
        }
    }
}

/// How `ground` refused a claim of the ground ([`Hub::anticheat_ground`]).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum GroundRefusal {
    /// Flagged and dropped.
    Dropped,
    /// Dropped without a flag: the same claim again, standing still where one was dropped, or one
    /// made before the client could hear the blocks under it (`Hub::ghost_grace`).
    Again,
}

/// Whether an entity of `kind` at `at` may carry a player standing at `player`.
fn carries_player(kind: &str, at: [f64; 3], player: [f64; 3]) -> bool {
    let carrier = kind.ends_with("boat")
        || kind.ends_with("raft")
        || kind.contains("minecart")
        || kind == "minecraft:shulker"
        || kind == "minecraft:happy_ghast";
    let up = player[1] - at[1];
    carrier
        && (at[0] - player[0]).abs() < 4.0
        && (at[2] - player[2]).abs() < 4.0
        && (-1.0..=4.5).contains(&up)
}

/// Whether a moving piston is within reach of `player`.
fn near_moving_piston<T>(pistons: &[([i32; 3], T)], player: [f64; 3]) -> bool {
    pistons.iter().any(|(p, _)| {
        (f64::from(p[0]) + 0.5 - player[0]).abs() <= 2.5
            && (f64::from(p[2]) + 0.5 - player[2]).abs() <= 2.5
            && (player[1] - (f64::from(p[1]) + 0.5)).abs() <= 2.5
    })
}

/// The chat alert: one short line rendered via [`MessageCatalog`], with full detail in its hover text.
fn alert_component(short_line: &str, hover: &str) -> Tag {
    let body = Tag::compound([
        ("text", Tag::String(JavaString::from(short_line))),
        ("color", Tag::String(JavaString::from("gray"))),
        (
            "hover_event",
            Tag::compound([
                ("action", Tag::String(JavaString::from("show_text"))),
                ("value", Tag::String(JavaString::from(hover))),
            ]),
        ),
    ]);
    Tag::compound([
        ("text", Tag::String(JavaString::from("[AC] "))),
        ("color", Tag::String(JavaString::from("red"))),
        ("extra", Tag::List(vec![body])),
    ])
}

impl Hub {
    /// The permission level that may use `/anticheat`, when the anticheat is on.
    pub fn anticheat_command_level(&self) -> Option<u8> {
        self.anticheat
            .as_ref()
            .map(|ac| ac.config.alert_level.max(1))
    }

    /// Turn the anticheat on with these settings, or off (`config.enabled` false).
    pub fn set_anticheat(&mut self, config: Config) {
        // Guest state outlives a settings reload: the elapsed clock it was stamped on carries over.
        let clock = self.anticheat.as_ref().map(|ac| {
            (
                ac.clock_ms,
                #[cfg(any(test, feature = "test-anticheat-clock"))]
                ac.test_now_ms,
            )
        });
        if self.anticheat.is_some() && !config.runs(Check::Ground) {
            self.clear_lifts();
        }
        self.anticheat = config.enabled.then(|| Box::new(Anticheat::new(config)));
        if let (Some(ac), Some(clock)) = (self.anticheat.as_mut(), clock) {
            ac.clock_ms = clock.0;
            #[cfg(any(test, feature = "test-anticheat-clock"))]
            {
                ac.test_now_ms = clock.1;
            }
        }
    }

    /// Keeps the case numbers of this server apart over restarts, by a file in `folder`, whether or
    /// not the export is on.
    pub fn keep_anticheat_case_numbers(&mut self, folder: &Path) -> std::io::Result<()> {
        let Some(ac) = self.anticheat.as_ref() else {
            return Ok(());
        };
        let mut cases = ac.cases.lock().unwrap_or_else(PoisonError::into_inner);
        cases.keep_numbers(&folder.join(CASE_NUMBERS_FILE))
    }

    /// The start of a server tick (or of a resident region's): updates wall-clock time and
    /// fills each player's timer balance.
    pub fn anticheat_tick(&mut self, tick_rate: f32) {
        let Some(ac) = self.anticheat.as_deref_mut() else {
            return;
        };
        ac.ticks = ac.ticks.saturating_add(1);
        let now = Instant::now();
        ac.replayed_ticks_this_tick = 0;
        ac.tick_budget_start = now;
        let elapsed = ac.last_tick.replace(now).map(|t| now - t);
        if let Some(e) = elapsed {
            ac.clock_ms += e.as_secs_f64() * 1000.0;
            if e > STALL {
                ac.stalled_until = ac.stalled_until.max(ac.ticks.saturating_add(AFTER_STALL));
            }
        }
        let runs_timer = ac.config.runs(Check::Timer);
        let restart = ac.tick_rate != tick_rate;
        if runs_timer {
            ac.tick_rate = tick_rate;
        }
        let ground = ac.config.runs(Check::Ground);
        let timer_cfg = &ac.config.timer;
        self.guests.update_all(|g| {
            if let Some(lift) = &mut g.lift
                && (!ground || !lift.advance())
            {
                g.lift = None;
            }
            let lat = g.latency.load(Ordering::Relaxed).max(0);
            let diff = (lat - g.last_latency_ms).unsigned_abs();
            g.last_latency_ms = lat;
            let ewma = (u32::from(g.jitter_ms) * 3 + diff) / 4;
            g.jitter_ms = ewma.min(u32::from(u16::MAX)) as u16;

            if runs_timer {
                let ms = g
                    .anticheat
                    .timer_at
                    .replace(now)
                    .map_or(0.0, |t| (now - t).as_secs_f64() * 1000.0);
                if restart {
                    g.anticheat.timer.reset();
                }
                g.anticheat.timer.elapse(ms, timer_cfg);
            }
        });
    }

    /// Whether the per-tick anticheat replay budget still has headroom.
    pub fn anticheat_has_budget(&self) -> bool {
        let Some(ac) = self.anticheat.as_deref() else {
            return false;
        };
        let b = &ac.config.budget;
        if b.max_replay_ticks_per_server_tick > 0
            && ac.replayed_ticks_this_tick >= b.max_replay_ticks_per_server_tick
        {
            return false;
        }
        if b.max_tick_budget_us > 0
            && ac.tick_budget_start.elapsed().as_micros() >= u128::from(b.max_tick_budget_us)
        {
            return false;
        }
        true
    }

    /// Records replayed client ticks against this tick's budget.
    pub fn anticheat_record_replay_ticks(&mut self, count: u32) {
        if let Some(ac) = self.anticheat.as_deref_mut() {
            ac.replayed_ticks_this_tick = ac.replayed_ticks_this_tick.saturating_add(count);
        }
    }

    /// Increments the skipped-replay counter when budget is exhausted.
    pub fn anticheat_note_budget_skip(&mut self) {
        if let Some(ac) = self.anticheat.as_deref_mut() {
            ac.budget_skips = ac.budget_skips.saturating_add(1);
            ac.skips.budget_exceeded = ac.skips.budget_exceeded.saturating_add(1);
        }
    }

    /// Grants a per-player transition grace window to guest `i`.
    pub(super) fn anticheat_grace(&mut self, i: usize, reason: GraceReason) {
        let ticks = self.ticks;
        let Some(ac) = self.anticheat.as_deref() else {
            return;
        };
        let now_ms = ac.now_ms(ticks);
        let grace_cfg = ac.config.grace;
        self.guests.update(i, |g| {
            g.anticheat.grace.grant(reason, now_ms, &grace_cfg);
        });
    }

    /// Records how long this hub's server or region tick took to execute, for lag-based
    /// restriction suppression and structured moderator context.
    pub fn anticheat_record_tick_duration(&mut self, duration: Duration) {
        if let Some(ac) = self.anticheat.as_deref_mut() {
            ac.record_tick_duration(duration);
        }
    }

    /// ServerboundClientTickEndPacket: one client tick spent.
    pub(super) fn anticheat_tick_end(&mut self, i: usize, events: &mut Vec<HostEvent>) {
        self.anticheat_clicks(i, events);
        let Some(ac) = self.anticheat.as_deref() else {
            return;
        };
        let combat_grace = ac.config.combat.swing_grace_ticks;
        if ac.config.runs(Check::Combat)
            && let Some(foul) = self
                .guests
                .update(i, |g| g.anticheat.attacks.tick_end_with_grace(combat_grace))
        {
            self.combat_foul(i, foul, events);
        }
        let Some(ac) = self.anticheat.as_deref() else {
            return;
        };
        let runs_pred = ac.config.runs(Check::Prediction);
        if runs_pred || ac.config.runs(Check::Blatant) {
            let overdue = self.guests.update(i, |g| {
                let (input, sprinting) = (g.input, g.client_sprinting);
                let record = g.record.get_or_insert_default();
                record.tick_end(input, sprinting);
                record
                    .overdue()
                    .filter(|_| record.ended().is_multiple_of(20))
            });
            if runs_pred && let Some(pings) = overdue {
                let detail = format!("left the server's last {pings} pings unanswered");
                // Never issue a teleport setback into an already-stalled downlink:
                // Record::tick_end already bounds unseen history at UNANSWERED ticks,
                // so logging/alerting without a setback avoids trapping lagging players
                // in `awaiting_teleport`.
                if !ac.config.prediction.log_only_unanswered {
                    self.flag_with_obs(
                        i,
                        Check::Prediction,
                        5.0,
                        &detail,
                        pings as f64,
                        super::prediction::record::UNANSWERED as f64,
                        None,
                        events,
                        Setback::Skip,
                    );
                } else if let Some(ac) = self.anticheat.as_deref_mut() {
                    let guest = &self.guests[i];
                    ac.write_log(&format!(
                        "{} {detail}; log only {}",
                        guest.name,
                        client_context(guest)
                    ));
                }
            }
        }
        let Some(ac) = self.anticheat.as_deref() else {
            return;
        };
        if !ac.config.runs(Check::Timer) {
            return;
        }
        let (rate, config, server_tick_ms) =
            (ac.tick_rate, &ac.config.timer, f64::from(ac.last_tick_ms));
        let stalled = ac.is_stalled();
        if let Some((ahead, eff_tol)) = self
            .guests
            .update(i, |g| {
                let jitter = f64::from(g.jitter_ms);
                g.anticheat
                    .timer
                    .tick_end_with_context(rate, jitter, server_tick_ms, config)
            })
            .filter(|_| !stalled)
            && self
                .guests
                .update(i, |g| g.anticheat.timer.take_flag_window())
        {
            self.flag_with_obs(
                i,
                Check::Timer,
                2.0,
                &format!("{ahead:.0} ms ahead"),
                ahead,
                eff_tol,
                Some(horizon_anticheat::SignalKind::TimerPace),
                events,
                Setback::Allow(None),
            );
        }
    }

    /// ServerboundAttackPacket on entity `target`: `combat` and `reach`. Returns whether the attack is dropped.
    pub(super) fn anticheat_attack(
        &mut self,
        i: usize,
        target: i32,
        ctx: &TickCtx,
        events: &mut Vec<HostEvent>,
    ) -> bool {
        let Some(ac) = self.anticheat.as_deref() else {
            return false;
        };
        let runs_reach = ac.config.runs(Check::Reach);
        let runs_combat = ac.config.runs(Check::Combat);
        let runs_criticals = ac.config.runs(Check::Criticals);
        let runs_rotation = ac.config.runs(Check::Rotation);
        if !runs_reach && !runs_combat && !runs_criticals && !runs_rotation {
            return false;
        }
        let now_ms = ac.now_ms(self.ticks);
        self.guests
            .update(i, |g| g.anticheat.last_attack_ms = now_ms);
        if runs_reach {
            let now_ticks = self.ticks;
            let attacker = &self.guests[i];
            let attacker_creative = attacker.creative();
            let attacker_reach = attacker.entity_interaction_range();
            let attacker_yaw = attacker.yaw;
            let attacker_pitch = attacker.pitch;
            let eye_h = f64::from(attacker.dimensions().eye_height);
            let attacker_eye = [
                attacker.position[0],
                attacker.position[1] + eye_h,
                attacker.position[2],
            ];
            let ping_ms = attacker
                .latency
                .load(Ordering::Relaxed)
                .clamp(0, i32::from(u16::MAX)) as u16;
            if let Some(victim) = self
                .guests
                .iter()
                .find(|g| g.entity_id == target && g.placed && g.dimension == attacker.dimension)
            {
                let dims = victim.dimensions();
                let reach_foul = victim.anticheat.target_history.check_reach_lag_comp(
                    attacker_eye,
                    horizon_anticheat::combat::TargetPosSample {
                        tick: now_ticks,
                        pos: victim.position,
                        half_width: f64::from(dims.width) * 0.5,
                        height: f64::from(dims.height),
                    },
                    ping_ms,
                    attacker_creative,
                    Some(attacker_reach),
                    &ac.config.reach,
                );
                if let Some(foul) = reach_foul {
                    let hitbox_miss =
                        foul.hitbox_ray(attacker_eye, attacker_yaw, attacker_pitch, 0.45);
                    let sig = if hitbox_miss.is_some() {
                        horizon_anticheat::SignalKind::HitboxAngle
                    } else {
                        horizon_anticheat::SignalKind::ReachDistance
                    };
                    let detail = if let Some(hb) = hitbox_miss {
                        format!(
                            "attacked target {target} at {:.2}b (allowed {:.2}b, ray miss {:.2}b)",
                            foul.observed, foul.allowed, hb.ray_miss_blocks
                        )
                    } else {
                        format!(
                            "attacked target {target} at {:.2} blocks (allowed {:.2})",
                            foul.observed, foul.allowed
                        )
                    };
                    if self.flag_with_evidence(
                        i,
                        Check::Reach,
                        1.0,
                        &detail,
                        foul.observed,
                        foul.allowed,
                        Some(sig),
                        Some(CheckEvidence::Reach {
                            observed_blocks: foul.observed,
                            allowed_blocks: foul.allowed,
                            eye_height: eye_h as f32,
                            target_half_width: foul.target_half_width as f32,
                        }),
                        events,
                        Setback::Allow(None),
                    ) {
                        return true;
                    }
                }
            }
        }
        let Some(ac) = self.anticheat.as_deref() else {
            return false;
        };
        if runs_criticals {
            let g = &self.guests[i];
            let max_hop = ac.config.criticals.max_hop;
            let hop = (!g.on_ground && g.vehicle.is_none() && !g.fall_flying)
                .then(|| g.anticheat.hop.faked(max_hop))
                .flatten()
                .filter(|_| !self.hop_has_a_reason(g, ctx));
            if let Some(rise) = hop {
                self.flag_with_evidence(
                    i,
                    Check::Criticals,
                    1.0,
                    &format!("hit claimed in the air after a hop of {rise:.4} blocks"),
                    rise,
                    max_hop,
                    Some(horizon_anticheat::SignalKind::FakeCritical),
                    Some(CheckEvidence::Combat {
                        detail_code: 1,
                        observed: rise,
                        expected: max_hop,
                    }),
                    events,
                    Setback::Allow(None),
                );
            }
        }
        let Some(ac) = self.anticheat.as_deref() else {
            return false;
        };
        if !runs_combat {
            return false;
        }
        let now_ms = ac.now_ms(self.ticks);
        if let Some(foul) = self
            .guests
            .update(i, |g| g.anticheat.attacks.attack(target))
            && self.combat_foul(i, foul, events)
        {
            return true;
        }
        let Some(ac) = self.anticheat.as_deref() else {
            return false;
        };
        let combat_mode = ac.effective_mode(Check::Combat, now_ms);
        combat_mode.allows_restrictions()
            && self
                .guests
                .get(i)
                .is_some_and(|g| g.anticheat.is_restricted(&ac.config, Check::Combat, now_ms))
    }

    /// Whether what is around `g` can make a real hop as low as a faked one: a block or fluid it is
    /// in or that is close over its head, a piston, or an entity that carries it.
    fn hop_has_a_reason(&self, g: &Guest, ctx: &TickCtx) -> bool {
        let [x, y, z] = g.position;
        let dims = g.dimensions();
        let half = f64::from(dims.width) / 2.0;
        // The rise a jump's first tick has with nothing over the head.
        let top = y + f64::from(dims.height) + 0.42;
        let lo = [x - half, y, z - half].map(|v| v.floor() as i32);
        let hi = [x + half, top, z + half].map(|v| v.floor() as i32);
        let blocked = (lo[0]..=hi[0]).any(|x| {
            (lo[2]..=hi[2]).any(|z| {
                !ctx.world.loaded(x, z)
                    || (lo[1]..=hi[1]).any(|y| !self.encoder.is_air(ctx.world.block(x, y, z).0))
            })
        });
        blocked
            || near_moving_piston(&ctx.world.moving_pistons, g.position)
            || (ctx.entities.iter()).any(|e| carries_player(&e.kind, e.position, g.position))
    }

    /// Records `(yaw, pitch)` rotation deltas for `rotation` when in combat.
    pub(super) fn anticheat_rotation(
        &mut self,
        i: usize,
        rot: Option<(f32, f32)>,
        events: &mut Vec<HostEvent>,
    ) {
        let Some((yaw, pitch)) = rot else {
            return;
        };
        let Some(ac) = self.anticheat.as_deref() else {
            return;
        };
        if !ac.config.runs(Check::Rotation) {
            return;
        }
        let now_ms = ac.now_ms(self.ticks);
        let cfg = ac.config.rotation.clone();
        let in_combat = now_ms - self.guests[i].anticheat.last_attack_ms <= 2000.0;
        let foul = self.guests.update(i, |g| {
            g.anticheat
                .rotation
                .record(yaw - g.yaw, pitch - g.pitch, now_ms, in_combat, &cfg)
        });
        if let Some(foul) = foul {
            let detail = format!(
                "rotation anomaly (mean dyaw {:.1}deg, max snap {:.1}deg, gcd {:.2})",
                foul.mean_dyaw, foul.max_snap_deg, foul.gcd_anomaly
            );
            self.flag_with_evidence(
                i,
                Check::Rotation,
                1.5,
                &detail,
                foul.max_snap_deg,
                cfg.snap_deg,
                Some(horizon_anticheat::SignalKind::RotationPattern),
                Some(CheckEvidence::Rotation {
                    mean_dyaw: foul.mean_dyaw,
                    max_snap_deg: foul.max_snap_deg,
                    gcd_anomaly: foul.gcd_anomaly,
                }),
                events,
                Setback::Allow(None),
            );
        }
    }

    /// ServerboundPunchPacket: the arm swung, for `combat` and `autoclicker`.
    pub(super) fn anticheat_swing(&mut self, i: usize) {
        let Some(ac) = self.anticheat.as_deref() else {
            return;
        };
        let run_auto = ac.config.runs(Check::Autoclicker);
        self.guests.update(i, |g| {
            g.anticheat.attacks.swing();
            // Attack held on a block swings every tick: no click to count.
            if run_auto && !g.anticheat.digs.mining() {
                g.anticheat.autoclicker.click();
            }
        });
    }

    /// ServerboundClientTickEndPacket for `autoclicker`: the client tick's clicks are all heard.
    fn anticheat_clicks(&mut self, i: usize, events: &mut Vec<HostEvent>) {
        let Some(ac) = self.anticheat.as_deref() else {
            return;
        };
        if !ac.config.runs(Check::Autoclicker) {
            return;
        }
        let config = &ac.config.autoclicker;
        let max_drift = config.max_drift_clicks;
        let foul = (self.guests).update(i, |g| g.anticheat.autoclicker.tick_end(config));
        if let Some(foul) = foul {
            let detail = format!(
                "clicked {:.1} times a second for 10 s, never more than {:.2} clicks off that rate",
                foul.clicks_per_second, foul.drift_clicks
            );
            self.flag_with_evidence(
                i,
                Check::Autoclicker,
                2.0,
                &detail,
                foul.drift_clicks,
                max_drift,
                Some(horizon_anticheat::SignalKind::ClickCadence),
                Some(CheckEvidence::Autoclicker {
                    clicks_per_second: foul.clicks_per_second,
                    drift_clicks: foul.drift_clicks,
                }),
                events,
                Setback::Allow(None),
            );
        }
    }

    /// A `ServerboundPlayerActionPacket` as it arrives: what the client's own ticks say of its digs.
    pub fn anticheat_dig_packet(&mut self, i: usize, action: i32, pos: [i32; 3]) {
        self.guests.update(i, |g| match action {
            0 => g.anticheat.digs.start(pos),
            2 => g.anticheat.digs.released(),
            3 => g.anticheat.digs.stop(pos),
            _ => {}
        });
    }

    /// The START on `pos` broke its block at once, so no STOP or ABORT will end that dig.
    pub fn anticheat_dig_broke_at_once(&mut self, conn: u32, pos: [i32; 3]) {
        let _ = self.update_guest(conn, |g| g.anticheat.digs.broke_at_once(pos));
    }

    /// Records the progress a tick of the dig on `pos` makes now.
    pub fn anticheat_dig_progress(&mut self, conn: u32, pos: [i32; 3], per_tick_progress: f32) {
        if self
            .anticheat
            .as_deref()
            .is_some_and(|ac| ac.config.runs(Check::WorldInteraction))
        {
            let _ = self.update_guest(conn, |g| {
                g.anticheat
                    .world_tracker
                    .on_dig_progress(pos, per_tick_progress);
            });
        }
    }

    /// Records a survival block dig start for `world_interaction`.
    pub fn anticheat_dig_start(&mut self, conn: u32, pos: [i32; 3]) {
        let Some(ac) = self.anticheat.as_deref() else {
            return;
        };
        if !ac.config.runs(Check::WorldInteraction) {
            return;
        }
        let ticks = self.ticks;
        let _ = self.update_guest(conn, |g| {
            g.anticheat.world_tracker.on_dig_start(ticks, pos);
            g.anticheat.world_tracker.started = g.anticheat.action_tick(ticks);
        });
    }

    /// Judges a survival STOP on the block its START named for `world_interaction`: `fast_break`,
    /// whatever the server makes of the STOP.
    pub fn anticheat_dig_stop(
        &mut self,
        conn: u32,
        pos: [i32; 3],
        per_tick_progress: f32,
    ) -> Vec<HostEvent> {
        let mut events = Vec::new();
        let Some(ac) = self.anticheat.as_deref() else {
            return events;
        };
        if !ac.config.runs(Check::WorldInteraction) {
            return events;
        }
        let Some(i) = self.guests.connection_index(conn) else {
            return events;
        };
        if self.guests[i].creative() || self.guests[i].spectator() {
            return events;
        }
        let ticks = self.ticks;
        let cfg = ac.config.world_interaction.clone();
        let ping_ms = self.guests[i]
            .latency
            .load(Ordering::Relaxed)
            .clamp(0, i32::from(u16::MAX)) as u16;
        let foul = self.guests.update(i, |g| {
            let client_ticks = g.anticheat.digs.take_stop(pos);
            let tracker = &mut g.anticheat.world_tracker;
            tracker.on_dig_stop(ticks, pos, per_tick_progress, client_ticks, ping_ms, &cfg)
        });
        if let Some(horizon_anticheat::world::WorldFoul::FastBreak {
            observed_ticks,
            expected_ticks,
        }) = foul
        {
            let detail = format!(
                "fast-break at {pos:?}: {observed_ticks:.0} ticks (min expected {expected_ticks:.0})"
            );
            self.flag_with_evidence(
                i,
                Check::WorldInteraction,
                2.0,
                &detail,
                observed_ticks,
                expected_ticks,
                Some(horizon_anticheat::SignalKind::WorldBreak),
                Some(CheckEvidence::WorldInteraction {
                    observed_ticks,
                    expected_ticks,
                    same_tick_actions: 1,
                }),
                &mut events,
                Setback::Allow(None),
            );
        }
        events
    }

    /// Counts a survival block the digging of `conn` removed, for `world_interaction` (`nuker`).
    /// `at_once`: its START broke it, which the server does after the packets of its tick.
    pub fn anticheat_block_broken(&mut self, conn: u32, at_once: bool) -> Vec<HostEvent> {
        let mut events = Vec::new();
        let Some(ac) = self.anticheat.as_deref() else {
            return events;
        };
        if !ac.config.runs(Check::WorldInteraction) {
            return events;
        }
        let Some(i) = self.guests.connection_index(conn) else {
            return events;
        };
        if self.guests[i].creative() || self.guests[i].spectator() {
            return events;
        }
        let ticks = self.ticks;
        let cfg = ac.config.world_interaction.clone();
        let foul = self.guests.update(i, |g| {
            let tick = g.anticheat.action_tick(ticks);
            let tracker = &mut g.anticheat.world_tracker;
            let tick = if at_once { tracker.started } else { tick };
            tracker.on_block_broken(tick, &cfg)
        });
        if let Some(horizon_anticheat::world::WorldFoul::Nuker { same_tick_breaks }) = foul {
            self.flag_with_evidence(
                i,
                Check::WorldInteraction,
                3.0,
                &format!("broke {same_tick_breaks} blocks in a single tick"),
                f64::from(same_tick_breaks),
                f64::from(cfg.max_breaks_per_tick),
                Some(horizon_anticheat::SignalKind::WorldBreak),
                Some(CheckEvidence::WorldInteraction {
                    observed_ticks: 0.0,
                    expected_ticks: 0.0,
                    same_tick_actions: same_tick_breaks,
                }),
                &mut events,
                Setback::Allow(None),
            );
        }
        events
    }

    /// Records a block placement for `world_interaction` (`scaffold` / `fast_place`).
    pub fn anticheat_block_place(&mut self, conn: u32) -> Vec<HostEvent> {
        let mut events = Vec::new();
        let Some(ac) = self.anticheat.as_deref() else {
            return events;
        };
        if !ac.config.runs(Check::WorldInteraction) {
            return events;
        }
        let Some(i) = self.guests.connection_index(conn) else {
            return events;
        };
        if self.guests[i].creative() || self.guests[i].spectator() {
            return events;
        }
        let ticks = self.ticks;
        let cfg = ac.config.world_interaction.clone();
        if let Some(horizon_anticheat::world::WorldFoul::Scaffold { places_in_window }) =
            self.guests.update(i, |g| {
                let tick = g.anticheat.action_tick(ticks);
                g.anticheat.world_tracker.on_block_place(tick, &cfg)
            })
        {
            let detail = format!(
                "placed {places_in_window} blocks within 1s (max {})",
                cfg.max_places_per_second
            );
            self.flag_with_evidence(
                i,
                Check::WorldInteraction,
                2.0,
                &detail,
                f64::from(places_in_window),
                f64::from(cfg.max_places_per_second),
                Some(horizon_anticheat::SignalKind::WorldPlace),
                Some(CheckEvidence::WorldInteraction {
                    observed_ticks: 0.0,
                    expected_ticks: 20.0,
                    same_tick_actions: places_in_window,
                }),
                &mut events,
                Setback::Allow(None),
            );
        }
        events
    }

    /// Records a container click for `inventory` (`sprinting while clicking` / `burst`).
    /// Called before the click changes a slot.
    pub fn anticheat_container_click(
        &mut self,
        conn: u32,
        p: &horizon_protocol::packets::play::ContainerClick,
    ) -> Vec<HostEvent> {
        let mut events = Vec::new();
        let Some(ac) = self.anticheat.as_deref() else {
            return events;
        };
        if !ac.config.runs(Check::Inventory) {
            return events;
        }
        let Some(i) = self.guests.connection_index(conn) else {
            return events;
        };
        if self.guests[i].creative() || self.guests[i].spectator() {
            return events;
        }
        let ticks = self.ticks;
        let cfg = ac.config.inventory.clone();
        if let Some(foul) = self.guests.update(i, |g| {
            let item = usize::try_from(p.slot).ok().and_then(|slot| {
                // The slot as the player saw it: one of the open menu's, else of the inventory's.
                let sent = match &g.menu {
                    Some(m) if m.window == p.container => &m.sent,
                    _ => &g.menu_sent,
                };
                Some(sent.get(slot)?.as_ref()?.item.clone())
            });
            let click = horizon_anticheat::inventory::ContainerClick {
                slot: p.slot,
                button: p.button,
                input: p.input,
                item: item.as_deref(),
            };
            let tick = g.anticheat.action_tick(ticks);
            g.anticheat.inventory_tracker.on_packet(tick, click, &cfg)
        }) {
            let detail = if foul.moving_while_open {
                "sprinted on between two container clicks".to_owned()
            } else {
                format!(
                    "{} container clicks within 1s (max {})",
                    foul.clicks_in_window, cfg.max_clicks_per_second
                )
            };
            self.flag_with_evidence(
                i,
                Check::Inventory,
                1.5,
                &detail,
                f64::from(foul.clicks_in_window),
                f64::from(cfg.max_clicks_per_second),
                Some(horizon_anticheat::SignalKind::InventoryAction),
                Some(CheckEvidence::Inventory {
                    clicks_in_window: foul.clicks_in_window,
                    moving_while_open: foul.moving_while_open,
                }),
                &mut events,
                Setback::Allow(None),
            );
        }
        events
    }

    fn combat_foul(
        &mut self,
        i: usize,
        foul: horizon_anticheat::combat::Foul,
        events: &mut Vec<HostEvent>,
    ) -> bool {
        use horizon_anticheat::combat::Foul;
        let (detail, obs, exp, sig) = match foul {
            Foul::NoSwing(n) => (
                format!("attacked without swinging ({n} more attacks than swings in a tick)"),
                f64::from(n),
                0.0,
                horizon_anticheat::SignalKind::NoSwing,
            ),
            Foul::TwoTargets(first, then) => (
                format!("attacked entities {first} and {then} in one tick"),
                2.0,
                1.0,
                horizon_anticheat::SignalKind::MultiTarget,
            ),
        };
        self.flag_with_obs(
            i,
            Check::Combat,
            1.0,
            &detail,
            obs,
            exp,
            Some(sig),
            events,
            Setback::Allow(None),
        )
    }

    /// `packets`: every serverbound packet guest `i` sent, before the hub acts on it.
    pub(super) fn anticheat_packets_heard(
        &mut self,
        i: usize,
        packet: &horizon_protocol::packets::play::Serverbound,
        events: &mut Vec<HostEvent>,
    ) {
        use horizon_anticheat::packets::Move;
        use horizon_protocol::packets::play::Serverbound as S;
        let Some(ac) = self.anticheat.as_deref() else {
            return;
        };
        if !ac.config.runs(Check::Packets) {
            return;
        }
        let riding = self.riding.vehicle.contains_key(&self.guests[i].entity_id);
        let fouls = self.guests.update(i, |g| {
            let own = g.entity_id;
            // A pitch beyond the range the server set itself is the server's, until the client turns:
            // not one the client sent (a passenger's turn is stored as sent).
            let server_pitch = g.pitch.abs() > 90.0 && !g.anticheat.packets.sent_pitch(g.pitch);
            let reset = g.new_player.swap(false, Ordering::Relaxed);
            let a = &mut g.anticheat.packets;
            if reset {
                a.reset();
            }
            let fouls = match packet {
                S::MovePlayerPos(p) => a.moved(
                    Move::Pos,
                    Some([p.x, p.y, p.z]),
                    None,
                    p.flags,
                    server_pitch,
                    riding,
                ),
                S::MovePlayerPosRot(p) => a.moved(
                    Move::PosRot,
                    Some([p.x, p.y, p.z]),
                    Some(p.pitch),
                    p.flags,
                    server_pitch,
                    riding,
                ),
                S::MovePlayerRot(p) => a.moved(
                    Move::Rot,
                    None,
                    Some(p.pitch),
                    p.flags,
                    server_pitch,
                    riding,
                ),
                S::MovePlayerStatus(p) => {
                    a.moved(Move::Status, None, None, p.flags, server_pitch, riding)
                }
                S::MoveVehicle(p) => a.vehicle(p.position).into_iter().collect(),
                S::AcceptTeleportation(p) => a.accept_teleport(p.id, g.teleport_counter, p.x, p.z),
                S::SetCarriedItem(p) => a.carried(p.slot),
                S::Attack(_) => a.attack(),
                S::Interact(_) => a.interact(),
                S::UseItem(p) => a.use_item(p.sequence, p.pitch, server_pitch),
                S::UseItemOn(p) => a.use_item_on(p.sequence),
                S::PlayerAction(p) => a.action(p.action, p.pos, p.direction, p.sequence),
                S::PlayerCommand(p) => a.command(p.id, own, p.action, p.data, riding),
                S::PlayerInput(p) => a.input(p.flags),
                S::RenameItem(p) => a.rename(&p.name).into_iter().collect(),
                S::ClientTickEnd(_) => a.tick_end().into_iter().collect(),
                S::Pong(p) => {
                    let (at, forgot) = g
                        .pings
                        .lock()
                        .unwrap_or_else(std::sync::PoisonError::into_inner)
                        .place(p.id, std::time::Instant::now());
                    horizon_anticheat::packets::pong(p.id, at, forgot)
                        .into_iter()
                        .collect()
                }
                _ => Vec::new(),
            };
            let sent = match packet {
                S::MovePlayerPosRot(p) => Some(p.pitch),
                S::MovePlayerRot(p) => Some(p.pitch),
                S::UseItem(p) => Some(p.pitch),
                _ => None,
            };
            if let Some(pitch) = sent {
                g.anticheat.packets.remember_pitch(pitch);
            }
            fouls
        });
        for foul in fouls {
            self.packets_foul(i, foul, events);
        }
    }

    /// `packets`: a packet a vanilla client cannot send.
    fn packets_foul(
        &mut self,
        i: usize,
        foul: horizon_anticheat::packets::Foul,
        events: &mut Vec<HostEvent>,
    ) {
        use horizon_anticheat::packets::Foul;
        let (detail, obs, exp) = match foul {
            Foul::Pitch(v) => (format!("pitch {v} is beyond 90"), f64::from(v.abs()), 90.0),
            Foul::UsePitch(v) => (
                format!("used an item with pitch {v}, beyond 90"),
                f64::from(v.abs()),
                90.0,
            ),
            Foul::SlotOutOfRange(s) => {
                (format!("hotbar slot {s} is not 0 to 8"), f64::from(s), 8.0)
            }
            Foul::SlotRepeated(s) => (
                format!("hotbar slot {s} sent again"),
                f64::from(s),
                f64::from(s),
            ),
            Foul::Position(v) | Foul::VehiclePosition(v) => (
                format!("position {v} is beyond the world's limit"),
                v.abs(),
                30_000_000.0,
            ),
            Foul::MoveFlags(f) => (
                format!("move flags {f:#04x} have bits a client never sets"),
                f64::from(f),
                3.0,
            ),
            Foul::SprintRepeated(start) => (
                format!(
                    "{} sprinting twice in a row",
                    if start { "started" } else { "stopped" }
                ),
                1.0,
                0.0,
            ),
            Foul::InputRepeated(k) => (
                format!("keys {k:#04x} sent again unchanged"),
                f64::from(k),
                0.0,
            ),
            Foul::TwoInputs => ("two key packets in one client tick".into(), 2.0, 1.0),
            Foul::Sequence { got, last } => (
                format!("block action sequence {got} is not above {last}"),
                f64::from(got),
                f64::from(last) + 1.0,
            ),
            Foul::SequenceNotZero(s) => (
                format!("an unpredicted action with sequence {s}"),
                f64::from(s),
                0.0,
            ),
            Foul::FixedFields => (
                "a drop, release or swap with a position or direction".into(),
                1.0,
                0.0,
            ),
            Foul::StopWithoutDig => ("stopped a dig that was not under way".into(), 1.0, 0.0),
            Foul::DigElsewhere => (
                "stopped or aborted a dig at another block than the one being dug".into(),
                1.0,
                0.0,
            ),
            Foul::AfterMove => (
                "sent a keybind packet after the tick's move".into(),
                1.0,
                0.0,
            ),
            Foul::AttackAfterUse => ("attacked after using an item in one tick".into(), 1.0, 0.0),
            Foul::DropAfterUse => (
                "dropped or swapped after an attack or use in one tick".into(),
                1.0,
                0.0,
            ),
            Foul::UseAfterRelease => (
                "used an item right after releasing the use key in one tick".into(),
                1.0,
                0.0,
            ),
            Foul::GlideWithoutJump => ("started gliding without pressing jump".into(), 1.0, 0.0),
            Foul::GlideJumpHeld => ("started gliding with jump already held".into(), 1.0, 0.0),
            Foul::GlideTwice => ("started gliding twice in one tick".into(), 2.0, 1.0),
            Foul::GlideOnGround => (
                "started gliding right after a move claiming the ground".into(),
                1.0,
                0.0,
            ),
            Foul::CommandEntity { got, own } => (
                format!("player command for entity {got}, not its own {own}"),
                f64::from(got),
                f64::from(own),
            ),
            Foul::RidingJump(d) => (
                format!("riding jump strength {d} is not 0 to 100"),
                f64::from(d),
                100.0,
            ),
            Foul::CommandData(d) => (format!("player command with data {d}"), f64::from(d), 0.0),
            Foul::AnvilName(n) => (format!("anvil name of {n} characters"), n as f64, 50.0),
            Foul::PongUnasked(id) => (
                format!("pong {id} answers no ping the server sent"),
                f64::from(id),
                0.0,
            ),
            Foul::PongOutOfOrder(id) => (
                format!("pong {id} skips an earlier ping"),
                f64::from(id),
                0.0,
            ),
            Foul::TeleportUnasked(id) => (
                format!("accepted teleport {id}, which the server never sent"),
                f64::from(id),
                0.0,
            ),
        };
        self.flag_with_obs(
            i,
            Check::Packets,
            1.0,
            &detail,
            obs,
            exp,
            None,
            events,
            Setback::Allow(None),
        );
    }

    /// `ground`, for a move from guest `i` that says it ends on the ground at `to`.
    /// Drops the false ground claim only when `Check::Ground` actually restricts (never at VL=1).
    pub(super) fn anticheat_ground(
        &mut self,
        i: usize,
        to: [f64; 3],
        stands: bool,
        ctx: &TickCtx,
        events: &mut Vec<HostEvent>,
    ) -> Option<GroundRefusal> {
        let ac = self.anticheat.as_deref()?;
        if !ac.config.runs(Check::Ground) {
            return None;
        }
        let now_ms = ac.now_ms(self.ticks);
        let allows_restrict = ac
            .effective_mode(Check::Ground, now_ms)
            .allows_restrictions();
        if stands {
            self.guests
                .update(i, |g| g.anticheat.ground = Some((self.ticks, to[1])));
            return None;
        }
        // What a mod holds the player up on is ground too, though nothing here can see it. Not
        // kept as ground seen: that would excuse claims after the mod lets go.
        if self.held_up(&self.guests[i]) {
            return None;
        }
        let g = &self.guests[i];
        if g.creative() || g.spectator() || g.fall_flying {
            return None;
        }
        let still = g.position == to;
        if still && !self.falling(i) {
            return None;
        }
        let ticks = self.ticks;
        let from = g.position;
        let ping_ms = g.latency.load(Ordering::Relaxed).max(0) as f64;
        let ping_grace = ((ping_ms / 50.0) * ac.config.ground.ping_grace_scale).round() as u64;
        let grace = ac.config.ground.grace_ticks.saturating_add(ping_grace);
        let held_at_start = || self.ground_holds(i, [from[0], to[1], from[2]], ctx) != Some(false);
        if self.ground_holds(i, to, ctx)? || held_at_start() {
            self.guests
                .update(i, |g| g.anticheat.ground = Some((ticks, to[1])));
            return None;
        }
        if self.guests[i]
            .anticheat
            .ground
            .is_some_and(|(t, y)| ticks.saturating_sub(t) <= grace && (y - to[1]).abs() < 1.0E-3)
        {
            return None;
        }
        // The lift supports only this landing. Don't save it as stationary ground.
        if self.on_lift(i, to, ctx) {
            return None;
        }
        if self.ghost_grace(i, to) {
            if allows_restrict
                && self.guests[i]
                    .anticheat
                    .is_restricted(&ac.config, Check::Ground, now_ms)
            {
                return Some(GroundRefusal::Again);
            }
            return None;
        }
        if still
            && self.guests[i].anticheat.ground_refused == Some(to)
            && allows_restrict
            && self.guests[i]
                .anticheat
                .is_restricted(&ac.config, Check::Ground, now_ms)
        {
            return Some(GroundRefusal::Again);
        }
        let (fx, fz) = (to[0].floor() as i32, to[2].floor() as i32);
        let below = if self
            .encoder
            .has_fluid(ctx.world.block(fx, to[1].floor() as i32 - 1, fz).0)
        {
            "on a fluid"
        } else {
            "in the air"
        };
        let detail = format!(
            "claims the ground {below} at {:.1} {:.1} {:.1}",
            to[0], to[1], to[2]
        );
        let restricted = self.flag(i, Check::Ground, 1.0, &detail, events);
        if !restricted {
            return None;
        }
        self.guests
            .update(i, |g| g.anticheat.ground_refused = Some(to));
        Some(GroundRefusal::Dropped)
    }

    /// Whether the server has guest `i` falling.
    fn falling(&self, i: usize) -> bool {
        let g = &self.guests[i];
        !g.on_ground
            && (g.motion.as_ref().is_some_and(|m| m.fall_distance > 0.0)
                || g.moves.iter().any(|m| m.to[1] < m.from[1]))
    }

    /// Whether something at `to` can hold guest `i` up; None: not judged.
    fn ground_holds(&self, i: usize, to: [f64; 3], ctx: &TickCtx) -> Option<bool> {
        let g = &self.guests[i];
        if g.creative() || g.spectator() || g.fall_flying {
            return None;
        }
        let binding = ctx.collision?;
        if self.mod_box_supports(g, to) {
            return Some(true);
        }
        let half = f64::from(g.dimensions().width) / 2.0;
        let lo =
            [to[0] - half - 0.0625, to[1] - 0.6, to[2] - half - 0.0625].map(|v| v.floor() as i32);
        let hi = [to[0] + half + 0.0625, to[1], to[2] + half + 0.0625].map(|v| v.floor() as i32);
        // Check all 4 corners of the probe box so chunk-boundary unloaded blocks never false-flag.
        for (cx, cz) in [
            (lo[0], lo[2]),
            (lo[0], hi[2]),
            (hi[0], lo[2]),
            (hi[0], hi[2]),
        ] {
            if !ctx.world.loaded(cx, cz) {
                return None;
            }
        }
        let empty = |x: i32, y: i32, z: i32| {
            let state = ctx.world.block(x, y, z).0;
            self.encoder.is_air(state) || self.encoder.has_fluid(state)
        };
        let over = |at: f64, cell: i32| {
            at - half + 1.0e-4 < f64::from(cell + 1) && at + half - 1.0e-4 > f64::from(cell)
        };
        for x in lo[0]..=hi[0] {
            for z in lo[2]..=hi[2] {
                let beside = !(over(to[0], x) && over(to[2], z));
                for y in lo[1]..=hi[1] {
                    if !empty(x, y, z) && !(beside && !empty(x, y + 1, z)) {
                        return None;
                    }
                }
            }
        }
        if ctx
            .entities
            .iter()
            .any(|e| carries_player(&e.kind, e.position, to))
            || near_moving_piston(&ctx.world.moving_pistons, to)
        {
            return None;
        }
        let height = f64::from(g.dimensions().height);
        let feet = Aabb::new(
            Vec3::new(to[0] - half, to[1], to[2] - half),
            Vec3::new(to[0] + half, to[1] + height, to[2] + half),
        );
        let mut scene = SceneCollisions {
            world: ctx.world,
            binding,
            subject: None,
        };
        let down = Vec3::new(0.0, -0.1, 0.0);
        #[allow(clippy::disallowed_methods)]
        let held = g.with_client_collisions(|| {
            scene
                .resolve(feet, down, 0.0, false)
                .is_ok_and(|done| done.y > down.y)
        });
        Some(held)
    }

    /// `check` failed for guest `i`: raise its level, log structured context, alert moderators
    /// if configured, and return whether a temporary restriction applies.
    pub(super) fn flag(
        &mut self,
        i: usize,
        check: Check,
        weight: f32,
        detail: &str,
        events: &mut Vec<HostEvent>,
    ) -> bool {
        let sig = (check == Check::Ground).then_some(horizon_anticheat::SignalKind::GroundSupport);
        self.flag_with_obs(
            i,
            check,
            weight,
            detail,
            f64::from(weight),
            0.0,
            sig,
            events,
            Setback::Allow(None),
        )
    }

    /// `prediction`: guest `conn`'s ticks that landed off the replay.
    pub fn anticheat_prediction(
        &mut self,
        conn: u32,
        over: &super::prediction::Over,
        agreed: [f64; 3],
        blatant_boundary: Option<super::prediction::MoveBoundary>,
        dimension: &str,
        using: &str,
    ) -> Vec<HostEvent> {
        self.anticheat_prediction_with_thresholds(
            conn,
            over,
            agreed,
            blatant_boundary,
            dimension,
            using,
            f64::INFINITY,
            f64::INFINITY,
        )
    }

    /// `prediction`: guest `conn`'s ticks that landed off the replay, with effective thresholds.
    pub fn anticheat_prediction_with_thresholds(
        &mut self,
        conn: u32,
        over: &super::prediction::Over,
        agreed: [f64; 3],
        blatant_boundary: Option<super::prediction::MoveBoundary>,
        dimension: &str,
        using: &str,
        eff_tolerance: f64,
        eff_blatant_speed: f64,
    ) -> Vec<HostEvent> {
        let mut events = Vec::new();
        let Some(ac) = self.anticheat.as_deref() else {
            return events;
        };
        let runs_blatant = ac.config.runs(Check::Blatant);
        let runs_prediction = ac.config.runs(Check::Prediction);
        if (over.gross == 0 || !runs_blatant) && (over.ticks == 0 || !runs_prediction) {
            return events;
        }
        let Some(i) = self.guests.iter().position(|g| g.conn == conn) else {
            return events;
        };
        // With the client's own word on it: a use it never let go of may be one it lost.
        let using = &format!("{using}{}", self.guests[i].use_heard_text(self.ticks));
        if over.gross > 0 && runs_blatant {
            let gdetail = blatant_detail(over, dimension, using);
            let exp_speed = if eff_blatant_speed.is_finite() {
                eff_blatant_speed
            } else {
                self.anticheat
                    .as_deref()
                    .map_or(0.25, |ac| ac.config.blatant.speed)
            };
            self.flag_with_obs(
                i,
                Check::Blatant,
                over.gross as f32,
                &gdetail,
                over.gross_worst.map_or(f64::from(over.gross), |p| p.offset),
                exp_speed,
                Some(horizon_anticheat::SignalKind::BlatantSpeed),
                &mut events,
                Setback::Allow(Some((over.gross_from.unwrap_or(agreed), blatant_boundary))),
            );
            self.blatant_shadow(i, over.gross, over.gross_weight);
        }
        if over.ticks > 0 && runs_prediction {
            let detail = prediction_detail(over, dimension, using);
            let exp = if eff_tolerance.is_finite() {
                eff_tolerance
            } else {
                self.anticheat
                    .as_deref()
                    .map_or(0.03, |ac| ac.config.prediction.tolerance)
            };
            self.flag_with_obs(
                i,
                Check::Prediction,
                over.weight,
                &detail,
                over.worst,
                exp,
                Some(horizon_anticheat::SignalKind::MovementReplay),
                &mut events,
                Setback::Allow(Some((agreed, None))),
            );
        }
        events
    }

    /// A glide's turn that landed off ([`Judged::Glide`]): a log line and a flag in the
    /// recorder's window (`glide_prediction`, `glide_blatant`), whatever the checks' modes, each
    /// check at most once in [`GLIDE_LOG_GAP`]: its next line tells of the turns held back. No
    /// violation level, case, alert, shadow score, restriction, setback or kick.
    ///
    /// [`Judged::Glide`]: super::prediction::excuse::Judged::Glide
    pub fn anticheat_glide(
        &mut self,
        conn: u32,
        over: &super::prediction::Over,
        dimension: &str,
        using: &str,
    ) {
        let tick = self.ticks;
        let Some(i) = self.guests.iter().position(|g| g.conn == conn) else {
            return;
        };
        let Some(ac) = self.anticheat.as_deref_mut() else {
            return;
        };
        if !self.guests[i].left_reason.is_empty() {
            return;
        }
        let now = ac.now_ms(tick);
        let failed = [
            (
                Check::Blatant,
                "glide_blatant",
                over.gross,
                over.gross as f32,
                over.gross_worst.map_or(0.0, |p| p.offset),
            ),
            (
                Check::Prediction,
                "glide_prediction",
                over.ticks,
                over.weight,
                over.worst,
            ),
        ];
        for (n, (check, flag, ticks, weight, worst)) in failed.into_iter().enumerate() {
            let grace = &self.guests[i].anticheat.grace;
            if ticks == 0 || !ac.config.runs(check) || grace.active_for(check, now).is_some() {
                continue;
            }
            let mut log = self.guests[i].anticheat.glides[n];
            if log
                .at
                .is_some_and(|at| tick.saturating_sub(at) < GLIDE_LOG_GAP)
            {
                log.held = log.held.saturating_add(1);
                log.worst = log.worst.max(worst);
                self.guests.update(i, |g| g.anticheat.glides[n] = log);
                continue;
            }
            let held = if log.held > 0 {
                format!(
                    " {} more turns not logged, up to {:.3} blocks off;",
                    log.held, log.worst
                )
            } else {
                String::new()
            };
            let detail = if check == Check::Blatant {
                blatant_detail(over, dimension, using)
            } else {
                prediction_detail(over, dimension, using)
            };
            let guest = &self.guests[i];
            ac.write_log(&format!(
                "{} gliding, would fail {}: {detail};{held} log only {}",
                guest.name,
                check.name(),
                client_context(guest)
            ));
            if let Some(recorder) = ac.recorder.as_deref_mut() {
                recorder.flag(conn, flag, weight, 0.0, false, false, tick, false);
            }
            self.guests.update(i, |g| {
                g.anticheat.glides[n] = GlideLog {
                    at: Some(tick),
                    ..GlideLog::default()
                };
            });
        }
    }

    /// Blatant's shadow score ([`horizon_anticheat::shadow`]).
    pub(super) fn blatant_shadow(&mut self, i: usize, ticks: u32, weight: f32) {
        let ticks_now = self.ticks;
        let Some(ac) = self.anticheat.as_deref_mut() else {
            return;
        };
        if !self.guests[i].left_reason.is_empty() {
            return;
        }
        let now = ac.now_ms(ticks_now);
        let config = &ac.config.blatant;
        let Some((would, name)) = self.guests.update(i, |g| {
            let would = g.anticheat.shadow.add_at(config, ticks, weight, now);
            would.map(|would| (would, g.name.clone()))
        }) else {
            return;
        };
        let (kick, window) = (config.shadow_kick, config.shadow_window_s);
        let why = match (would.by_level, would.by_count) {
            (true, true) => format!(
                "level {:.1} of {kick}, and {} gross ticks in {window} s",
                would.level, would.recent
            ),
            (true, false) => format!("level {:.1} of {kick}", would.level),
            _ => format!("{} gross ticks in {window} s", would.recent),
        };
        ac.write_log(&format!(
            "{name} would exceed blatant shadow threshold ({why}); log only"
        ));
    }

    fn flag_with_obs(
        &mut self,
        i: usize,
        check: Check,
        weight: f32,
        detail: &str,
        observed: f64,
        expected: f64,
        signal: Option<horizon_anticheat::SignalKind>,
        events: &mut Vec<HostEvent>,
        setback: Setback,
    ) -> bool {
        self.flag_with_evidence(
            i, check, weight, detail, observed, expected, signal, None, events, setback,
        )
    }

    fn flag_with_evidence(
        &mut self,
        i: usize,
        check: Check,
        weight: f32,
        detail: &str,
        observed: f64,
        expected: f64,
        signal: Option<horizon_anticheat::SignalKind>,
        custom_evidence: Option<CheckEvidence>,
        events: &mut Vec<HostEvent>,
        setback: Setback,
    ) -> bool {
        let (allow_setback, back) = match setback {
            Setback::Allow(back) => (true, back),
            Setback::Skip => (false, None),
        };
        let ticks = self.ticks;
        let Some(ac) = self.anticheat.as_deref_mut() else {
            return false;
        };
        if !self.guests[i].left_reason.is_empty() {
            return false;
        }
        let now_ms = ac.now_ms(ticks);
        let configured_mode = ac.config.actions(check).mode;
        let effective_mode = {
            let breaker = ac.breaker.lock().unwrap_or_else(PoisonError::into_inner);
            breaker.effective_mode(check, configured_mode, &ac.config.circuit_breaker, now_ms)
        };
        let mut eff_cfg = Cow::Borrowed(&ac.config);
        if effective_mode != configured_mode {
            let eff_cfg = eff_cfg.to_mut();
            match check {
                Check::Timer => eff_cfg.timer.mode = effective_mode,
                Check::Ground => eff_cfg.ground.mode = effective_mode,
                Check::Prediction => eff_cfg.prediction.mode = effective_mode,
                Check::Blatant => eff_cfg.blatant.mode = effective_mode,
                Check::Combat => eff_cfg.combat.mode = effective_mode,
                Check::Reach => eff_cfg.reach.mode = effective_mode,
                Check::Packets => eff_cfg.packets.mode = effective_mode,
                Check::Rotation => eff_cfg.rotation.mode = effective_mode,
                Check::Autoclicker => eff_cfg.autoclicker.mode = effective_mode,
                Check::Criticals => eff_cfg.criticals.mode = effective_mode,
                Check::WorldInteraction => eff_cfg.world_interaction.mode = effective_mode,
                Check::Inventory => eff_cfg.inventory.mode = effective_mode,
            }
        }
        let (v, uuid, name, ping_ms, jitter_ms, flag_pos, dim, samples) =
            self.guests.update(i, |g| {
                let ping = g
                    .latency
                    .load(Ordering::Relaxed)
                    .clamp(0, i32::from(u16::MAX)) as u16;
                let verdict = match signal {
                    Some(sig) => g
                        .anticheat
                        .flag_with_signal(&eff_cfg, check, weight, now_ms, sig),
                    None => g.anticheat.flag_at(&eff_cfg, check, weight, now_ms),
                };
                let samples = if verdict.log && effective_mode.records_case() {
                    g.anticheat.history.snapshot()
                } else {
                    Vec::new()
                };
                (
                    verdict,
                    g.uuid,
                    g.name.clone(),
                    ping,
                    g.jitter_ms,
                    g.position,
                    g.dimension,
                    samples,
                )
            });
        if !v.log {
            return false;
        }
        let catalog = EnglishCatalog;
        let breaker_trip = {
            let mut breaker = ac.breaker.lock().unwrap_or_else(PoisonError::into_inner);
            breaker.record_flag(check, uuid, now_ms, &ac.config.circuit_breaker)
        };
        if let Some(trip) = &breaker_trip {
            let msg = catalog.render(&MessageKey::CircuitBreakerTripped {
                check: trip.check,
                downgraded_to: trip.downgraded_to,
                cooldown_s: (trip.cooldown_ms / 1000.0).round() as u64,
                distinct_players: trip.distinct_players,
                total_flags: trip.total_flags,
            });
            ac.write_log(&msg);
            events.push(HostEvent::Warn(format!("[Anticheat] {msg}")));
            ac.enqueue_export(ExportEvent::from_breaker(trip));
        }
        let is_lagging = ac.is_lagging();
        let lag_suppressed = v.restrict && allow_setback && is_lagging;
        let kick_lag_suppressed = v.kick && is_lagging;
        // A packet foul is log-only: it never restricts or sets the player back.
        let restricted = v.restrict && allow_setback && !lag_suppressed && check != Check::Packets;
        // The flag that trips the breaker is one of those that show the check itself is wrong.
        let kicked = v.kick && !kick_lag_suppressed && breaker_trip.is_none();
        let kick_reason = kicked.then(|| ac.config.punishment.kick_reason.clone());
        let sends_setback = restricted
            && !matches!(check, Check::Combat | Check::Ground)
            && self.guests[i].awaiting_teleport.is_none();
        if let Some(recorder) = ac.recorder.as_deref_mut() {
            let conn = self.guests[i].conn;
            recorder.flag(
                conn,
                check.name(),
                weight,
                v.vl,
                restricted,
                kicked,
                ticks,
                v.alert,
            );
        }
        let ctx = FlagContext {
            player_id: uuid,
            check,
            timestamp_ms: now_ms,
            vl: v.vl,
            confidence: v.confidence,
            severity: v.severity,
            ping_ms,
            jitter_ms,
            server_tick_ms: ac.last_tick_ms,
            observed,
            expected,
            temp_restriction_applied: restricted,
        };
        let mut ruled_out = RuledOutFactors::default();
        if !ac.is_lagging() {
            ruled_out = ruled_out.with(RuledOutFactors::TPS_NORMAL);
        }
        if !ac.config.jitter.should_skip(jitter_ms) {
            ruled_out = ruled_out.with(RuledOutFactors::PING_WITHIN_TOL);
        }
        let evidence = if let Some(ev) = custom_evidence {
            ev
        } else {
            match check {
                Check::Reach => CheckEvidence::Reach {
                    observed_blocks: observed,
                    allowed_blocks: expected,
                    eye_height: 1.62,
                    target_half_width: 0.3,
                },
                Check::Timer => CheckEvidence::Timer {
                    ahead_ms: observed,
                    tolerance_ms: expected,
                },
                Check::Prediction | Check::Blatant => CheckEvidence::Movement {
                    observed_offset: observed,
                    expected_limit: expected,
                    ruled_out: ruled_out.0,
                },
                Check::Combat | Check::Criticals => CheckEvidence::Combat {
                    detail_code: 0,
                    observed,
                    expected,
                },
                Check::Rotation => CheckEvidence::Rotation {
                    mean_dyaw: observed,
                    max_snap_deg: observed,
                    gcd_anomaly: expected,
                },
                Check::Autoclicker => CheckEvidence::Autoclicker {
                    clicks_per_second: 0.0,
                    drift_clicks: observed,
                },
                Check::WorldInteraction => CheckEvidence::WorldInteraction {
                    observed_ticks: observed,
                    expected_ticks: expected,
                    same_tick_actions: observed as u16,
                },
                Check::Inventory => CheckEvidence::Inventory {
                    clicks_in_window: observed as u16,
                    moving_while_open: expected == 0.0,
                },
                Check::Ground | Check::Packets => CheckEvidence::Generic { observed, expected },
            }
        };
        let (case_id, alert_decision) = if effective_mode.records_case() {
            let mut cases = ac.cases.lock().unwrap_or_else(PoisonError::into_inner);
            let recorded = cases.record_flag(FlagReport {
                player_id: uuid,
                player_name: &name,
                check,
                now_ms,
                vl: v.vl,
                confidence: v.confidence,
                severity: v.severity,
                alert: v.alert && ac.config.alerts,
                ping_ms,
                jitter_ms,
                server_tick_ms: ac.last_tick_ms,
                why: detail,
                ruled_out,
                data_reliability: if ac.skips.missing_data == 0 {
                    "all required signals available"
                } else {
                    "some skipped checks recorded"
                },
                flag_pos,
                dimension: &dim,
                evidence,
                samples,
            });
            if let Some(error) = cases.take_number_failure() {
                events.push(HostEvent::Warn(format!(
                    "[Anticheat] a restart may use case numbers again: {error}"
                )));
            }
            recorded
        } else {
            (0, AlertDecision::First)
        };
        ac.enqueue_export(ExportEvent::from_flag(&ctx, &name, case_id, detail));
        let action = if lag_suppressed {
            ", restriction suppressed (server lag)"
        } else if restricted && check == Check::Combat {
            ", attacks restricted"
        } else if restricted && check == Check::Ground {
            ", claim dropped"
        } else if sends_setback {
            ", sent back"
        } else {
            ""
        };
        let outcome = if lag_suppressed {
            "restriction suppressed (server lag)"
        } else {
            action.trim_start_matches(", ")
        };
        let log_line = format!(
            "{name} failed {} ({ctx}, case #{case_id}): {detail}{action}",
            check.name()
        );
        ac.write_log(&format!("{log_line} {}", client_context(&self.guests[i])));
        ac.record_flag(&name, check.name(), v.vl);

        let send_alerts = ac.config.alerts;
        let alert_level = ac.config.alert_level;
        let muted = ac.book().muted.clone();
        if v.alert && v.confidence >= 0.5 {
            let mod_summary = format!(
                "{name} failed {} (VL {:.1}, {}, conf {:.0}%, ping {}ms, case #{case_id}): {detail}{action}",
                check.name(),
                v.vl,
                v.severity.as_str(),
                v.confidence * 100.0,
                ping_ms,
            );
            events.push(HostEvent::Warn(format!("[Anticheat] {mod_summary}")));
            if send_alerts && alert_decision != AlertDecision::Suppressed {
                let short = match alert_decision {
                    AlertDecision::Summary { count, peak_vl } => {
                        catalog.render(&MessageKey::AlertAggregated {
                            player: &name,
                            check,
                            count,
                            window_s: 20,
                            peak_vl,
                        })
                    }
                    AlertDecision::First | AlertDecision::Suppressed => {
                        catalog.render(&MessageKey::AlertShort {
                            player: &name,
                            check,
                            vl: v.vl,
                            outcome,
                        })
                    }
                };
                let ruled_str = ruled_out.summary();
                let hover = catalog.render(&MessageKey::AlertHover {
                    player: &name,
                    check,
                    vl: v.vl,
                    severity: v.severity,
                    confidence: v.confidence,
                    ping_ms,
                    jitter_ms,
                    server_tick_ms: ac.last_tick_ms,
                    why: detail,
                    ruled_out: &ruled_str,
                    reliability: "all required signals available",
                    outcome,
                });
                let content = alert_component(&short, &hover);
                self.system_message_to_guests(
                    content,
                    |o| {
                        o.participates_online()
                            && o.permission >= alert_level
                            && !muted.contains(&o.uuid)
                    },
                    |e| {
                        e.permission >= alert_level
                            && e.chat_visibility != 2
                            && !muted.contains(&e.uuid)
                    },
                );
            }
        }
        if sends_setback {
            if check == Check::Blatant
                && let Some((back, boundary)) = back
            {
                self.guests.update(i, |g| {
                    let stationary = g.moves.is_empty()
                        && g.position == back
                        && boundary.is_some_and(|id| g.movement.boundary == Some((id, back)));
                    let boundary =
                        boundary.filter(|_| g.movement.origin.teleport == g.teleport_counter);
                    let at_start = boundary
                        .is_some_and(|id| g.movement.origin.boundary == Some(id))
                        && g.moves.first().is_some_and(|m| m.from == back);
                    let keep = boundary
                        .and_then(|id| g.moves.iter().rposition(|m| m.boundary == Some(id)))
                        .filter(|&i| g.moves[i].to == back)
                        .map_or(0, |i| i + 1);
                    g.moves.truncate(keep);
                    if let Some(last) = g.moves.last() {
                        g.on_ground = last.on_ground;
                        g.horizontal_collision = last.horizontal_collision;
                        g.vertical_collision = last.vertical_collision;
                        g.vertical_collision_below = last.vertical_collision_below;
                        g.rests_on_ground = last.rests_on_ground;
                        let moved = last.delta();
                        g.set_known_movement(moved, false);
                    } else {
                        g.on_ground = at_start && g.moves_from_ground || stationary && g.on_ground;
                        g.horizontal_collision = at_start && g.movement.origin.horizontal_collision
                            || stationary && g.horizontal_collision;
                        g.vertical_collision = at_start && g.movement.origin.vertical_collision
                            || stationary && g.vertical_collision;
                        g.vertical_collision_below = at_start
                            && g.movement.origin.vertical_collision_below
                            || stationary && g.vertical_collision_below;
                        g.rests_on_ground = at_start && g.movement.origin.rests_on_ground
                            || stationary && g.rests_on_ground;
                        g.set_known_movement([0.0; 3], false);
                    }
                    g.client_is_floating = false;
                });
            }
            self.resend_teleport(i, back.map(|(at, _)| at));
        }
        if let Some(reason) = kick_reason {
            let conn = self.guests[i].conn;
            let text = if reason.is_empty() {
                horizon_protocol::text::translatable("multiplayer.disconnect.kicked", &[])
            } else {
                horizon_protocol::text::literal(&reason)
            };
            self.kick(conn, text);
        }
        restricted
    }
}

struct ExportWriter {
    send: Option<std::sync::mpsc::SyncSender<ExportEvent>>,
    thread: Option<std::thread::JoinHandle<()>>,
}

impl Drop for ExportWriter {
    fn drop(&mut self) {
        self.send.take();
        if let Some(thread) = self.thread.take() {
            let _ = thread.join();
        }
    }
}

/// The last case number the server may have used ([`CaseStore::keep_numbers`]).
const CASE_NUMBERS_FILE: &str = "anticheat-last-case.txt";

/// Maximum size of `anticheat.log` before rotating to `anticheat.log.1` (50 MiB).
const ANTICHEAT_LOG_MAX_BYTES: u64 = 50 * 1024 * 1024;

fn rotated_log_path(path: &Path) -> std::path::PathBuf {
    let mut name = path.as_os_str().to_os_string();
    name.push(".1");
    std::path::PathBuf::from(name)
}

fn write_log_loop(
    path: std::path::PathBuf,
    file: std::fs::File,
    lines: std::sync::mpsc::Receiver<String>,
    max_bytes: u64,
) {
    let mut written = file.metadata().map_or(0, |m| m.len());
    let mut file = std::io::BufWriter::new(file);
    let rotate_if_needed = |file: &mut std::io::BufWriter<std::fs::File>, written: &mut u64| {
        if *written < max_bytes {
            return;
        }
        let _ = file.flush();
        let backup = rotated_log_path(&path);
        let _ = std::fs::rename(&path, &backup);
        if let Ok(fresh) = std::fs::OpenOptions::new()
            .create(true)
            .write(true)
            .truncate(true)
            .open(&path)
        {
            *file = std::io::BufWriter::new(fresh);
            *written = 0;
        }
    };
    while let Ok(entry) = lines.recv() {
        rotate_if_needed(&mut file, &mut written);
        let bytes = entry.as_bytes();
        if file.write_all(bytes).is_ok() {
            written = written.saturating_add(bytes.len() as u64);
        }
        for entry in lines.try_iter() {
            rotate_if_needed(&mut file, &mut written);
            let bytes = entry.as_bytes();
            if file.write_all(bytes).is_ok() {
                written = written.saturating_add(bytes.len() as u64);
            }
        }
        let _ = file.flush();
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use horizon_anticheat::CheckMode;

    mod fuzz;

    #[test]
    fn the_log_keeps_every_line_in_order_up_to_the_drop() {
        let dir =
            std::env::temp_dir().join(format!("horizon-anticheat-log-{}", std::process::id()));
        let path = dir.join("logs").join("anticheat.log");
        let mut anticheat = Anticheat::new(Config {
            log: path.to_string_lossy().into_owned(),
            ..Config::default()
        });
        for i in 0..1000 {
            anticheat.write_log(&format!("flag {i}"));
        }
        drop(anticheat);
        let written = std::fs::read_to_string(&path).expect("the log was written");
        let _ = std::fs::remove_dir_all(&dir);
        let flags: Vec<&str> = written
            .lines()
            .map(|line| line.split_once("] ").expect("a timestamp").1)
            .collect();
        assert_eq!(flags.len(), 1000);
        assert!(
            flags
                .iter()
                .enumerate()
                .all(|(i, f)| *f == format!("flag {i}"))
        );
    }

    #[test]
    fn dropping_the_writer_waits_for_its_lines() {
        let written = std::sync::Arc::new(std::sync::Mutex::new(Vec::new()));
        let (send, lines) = std::sync::mpsc::sync_channel::<String>(16);
        let out = std::sync::Arc::clone(&written);
        let thread = std::thread::spawn(move || {
            for line in lines {
                std::thread::sleep(std::time::Duration::from_millis(20));
                out.lock().unwrap().push(line);
            }
        });
        let writer = LogWriter {
            send: Some(send),
            thread: Some(thread),
        };
        for i in 0..5 {
            writer
                .send
                .as_ref()
                .unwrap()
                .send(format!("flag {i}"))
                .unwrap();
        }
        drop(writer);
        let expected: Vec<String> = (0..5).map(|i| format!("flag {i}")).collect();
        assert_eq!(*written.lock().unwrap(), expected);
    }

    #[test]
    fn a_happy_ghasts_rider_and_a_boats_are_carried() {
        assert!(carries_player(
            "minecraft:happy_ghast",
            [0.0, 70.0, 0.0],
            [1.5, 74.0, -1.0]
        ));
        assert!(carries_player(
            "minecraft:oak_boat",
            [0.0, 62.0, 0.0],
            [0.0, 62.5625, 0.0]
        ));
        assert!(!carries_player(
            "minecraft:zombie",
            [0.0, 70.0, 0.0],
            [0.0, 71.0, 0.0]
        ));
        assert!(!carries_player(
            "minecraft:happy_ghast",
            [0.0, 70.0, 0.0],
            [0.0, 80.0, 0.0]
        ));
    }

    #[test]
    fn anticheat_log_rotates_once_it_reaches_the_size_cap() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("anticheat.log");
        let file = std::fs::OpenOptions::new()
            .create(true)
            .append(true)
            .open(&path)
            .unwrap();
        let (tx, rx) = std::sync::mpsc::sync_channel(16);
        tx.send("first-entry-over-cap\n".to_owned()).unwrap();
        tx.send("second-entry-fresh\n".to_owned()).unwrap();
        drop(tx);
        write_log_loop(path.clone(), file, rx, 16);
        assert_eq!(
            std::fs::read_to_string(&path).unwrap(),
            "second-entry-fresh\n"
        );
        assert_eq!(
            std::fs::read_to_string(rotated_log_path(&path)).unwrap(),
            "first-entry-over-cap\n"
        );
    }

    #[test]
    fn flag_never_kicks_and_alerts_include_structured_context() {
        let (mut hub, _cheater_rx) = crate::lan::hub::tests::hub_with_a_guest();
        let op_rx = crate::lan::hub::tests::add_broadcast_test_guest(&mut hub, 2);
        hub.guests.update(1, |g| g.permission = 2);

        let mut config = Config {
            log: String::new(),
            alerts: true,
            alert_level: 2,
            ..Config::default()
        };
        config.combat.mode = CheckMode::FlagAndTemporaryRestriction;
        config.combat.restrict = 2.0;
        config.combat.alert = 2.0;
        config.combat.min_samples = 1;
        hub.set_anticheat(config);

        let mut events = Vec::new();
        let restricted = hub.flag(0, Check::Combat, 5.0, "test violation", &mut events);
        assert!(restricted);
        assert!(
            hub.guests[0].left_reason.is_empty(),
            "anticheat must never auto-kick"
        );
        assert!(events.iter().any(|e| matches!(
            e,
            HostEvent::Warn(msg)
                if msg.contains("[Anticheat]") && msg.contains("conf") && msg.contains("ping")
        )));
        drop(op_rx);
    }

    #[test]
    fn top_flags_counts_each_players_flags_and_alerts_can_be_muted() {
        let ac = Anticheat::new(Config::default());
        ac.record_flag("Steve", "timer", 3.0);
        ac.record_flag("Steve", "timer", 5.5);
        ac.record_flag("Alex", "combat", 9.0);
        ac.record_flag("Steve", "ground", 1.0);
        assert_eq!(
            ac.top_flags(Duration::from_secs(900), 10),
            [
                "Steve: 3 flags, max VL 5.5 (timer x2, ground x1)",
                "Alex: 1 flags, max VL 9.0 (combat x1)",
            ]
        );
        assert_eq!(ac.top_flags(Duration::from_secs(900), 1).len(), 1);
        assert!(ac.alerts_on_for(7));
        ac.set_alerts_for(7, false);
        assert!(!ac.alerts_on_for(7));
        ac.set_alerts_for(7, true);
        assert!(ac.alerts_on_for(7));
    }

    /// The breaker's flags are worth more than the queue holds while the file can't be written:
    /// what is lost shows in the count, and in the export once writing goes on.
    #[test]
    fn a_full_export_queue_leaves_a_record_of_what_was_lost() {
        let dir = std::env::temp_dir().join(format!("horizon-export-full-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        let path = dir.join("events.jsonl");
        let mut config = Config::default();
        config.export.enabled = true;
        config.export.path = path.to_str().unwrap().into();
        let ac = Anticheat::new(config);
        let region = ac.for_region();
        let trip = || ExportEvent::CircuitBreaker {
            check: "reach".into(),
            distinct_players: 5,
            total_flags: 5,
            cooldown_ms: 1.0,
        };
        let sent = LOG_CHANNEL_CAP as u64 + 50;
        let lost = {
            // The thread waits for the exporter, as behind a slow disk.
            let _writing = ac.exporter.lock().unwrap();
            let lost = (0..sent).filter(|_| !region.enqueue_export(trip())).count() as u64;
            // The thread has at most one event in hand.
            assert!((49..=50).contains(&lost), "{lost}");
            assert_eq!(ac.export_lost(), lost);
            lost
        };
        drop((region, ac)); // Waits for the thread to write the queue.
        let text = std::fs::read_to_string(&path).unwrap();
        let _ = std::fs::remove_dir_all(&dir);
        assert!(horizon_anticheat::export::verify_chain(&text));
        let told: u64 = (text.lines())
            .map(|l| serde_json::from_str::<horizon_anticheat::ExportEnvelope>(l).unwrap())
            .filter_map(|e| match e.payload {
                ExportEvent::EventsLost { count } => Some(count),
                _ => None,
            })
            .sum();
        assert_eq!(told, lost);
        assert_eq!(text.lines().count() as u64, sent - lost + 1);
    }

    #[test]
    fn alert_is_one_short_line_with_the_detail_on_hover() {
        let hover = "Steve failed prediction\nVL 7.0\nmoved up to 0.110 blocks off";
        let alert = alert_component("Steve failed prediction (VL 7.0), sent back", hover);
        let Some(Tag::List(extra)) = alert.get("extra") else {
            panic!("alert has extra");
        };
        let string = |t: Option<&Tag>| match t {
            Some(Tag::String(s)) => s.to_string_lossy(),
            other => panic!("not a string: {other:?}"),
        };
        assert_eq!(
            string(extra[0].get("text")),
            "Steve failed prediction (VL 7.0), sent back"
        );
        let hover_event = extra[0].get("hover_event").expect("hover event");
        assert_eq!(string(hover_event.get("action")), "show_text");
        assert_eq!(string(hover_event.get("value")), hover);
    }

    #[test]
    fn moving_piston_near_player_excuses_ground_claim() {
        assert!(near_moving_piston(
            &[([10, 70, -5], ())],
            [10.5, 71.8, -4.5]
        ));
        assert!(!near_moving_piston(
            &[([10, 70, -5], ())],
            [20.5, 71.8, -4.5]
        ));
    }
}
