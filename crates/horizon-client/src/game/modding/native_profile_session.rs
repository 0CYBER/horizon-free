//! A timed profiler session and the event trace of one player, for server mods
//! (`profiler_start`, `profiler_report`, `event_trace_start`).
//!
//! A session sums, for its ticks, the mod hooks (the mod profiler's pool, emptied every
//! [`ROTATE_EVERY`] ticks so a long session does not outgrow it), the tick's named spans, the mob
//! types (`tick_profile`'s third set) and the block entity types and chunks (timed in the block
//! entity pass). Nothing is timed while no session runs: each hot site reads one thread-local.
use super::{Game, tick_profile};
use horizon_client::{fast_hash::FxHashMap, spans::Span};
use mod_api::{
    ChunkCost, EventTraceEntry, EventTraceRefusal, ModHookCost, ProfileCost, ProfileHandle,
    ProfileLevel, ProfileRefusal, ProfileReport, ProfileScope,
};
use std::{
    cell::{Cell, RefCell},
    sync::atomic::{AtomicBool, Ordering},
    time::Instant,
};

/// The longest session, in ticks (one hour).
const MAX_TICKS: u32 = 72_000;
/// Rows a report lists per kind.
const TOP: usize = 64;
/// Ticks between two emptyings of the mod profiler's pool.
const ROTATE_EVERY: u32 = 10;
/// The mod timings' users: the session and the trace.
const LEASE_SESSION: u8 = 1;
const TRACE: u8 = 2;

/// Calls and nanoseconds.
type Sum = (u64, u64);

#[derive(Default)]
struct Sums {
    mods: FxHashMap<(String, String), Sum>,
    dropped: u64,
    systems: FxHashMap<&'static str, Sum>,
    entities: FxHashMap<String, Sum>,
    block_entities: FxHashMap<&'static str, Sum>,
    chunks: FxHashMap<(&'static str, i32, i32), Sum>,
}

struct Session {
    id: u32,
    level: ProfileLevel,
    filter: Option<String>,
    left: u32,
    ticks: u32,
    since_rotate: u32,
    running: bool,
    sums: Sums,
}

thread_local! {
    /// The running session, or the last one that ended.
    static SESSION: RefCell<Option<Session>> = const { RefCell::new(None) };
    /// Whether a session runs: what the block entity pass reads.
    static TIMING: Cell<bool> = const { Cell::new(false) };
    /// Who holds the mod timings (`SESSION`, `TRACE` bits).
    static LEASES: Cell<u8> = const { Cell::new(0) };
    static NEXT_ID: Cell<u32> = const { Cell::new(1) };
    /// Ticks since the trace alone last emptied the mod pool.
    static BEAT: Cell<u32> = const { Cell::new(0) };
}
/// Whether a trace runs, for the turn sites on any thread.
static TRACING: AtomicBool = AtomicBool::new(false);

fn add(sum: &mut Sum, calls: u64, nanos: u64) {
    sum.0 += calls;
    sum.1 += nanos;
}

/// Takes the mod timings for `bit`: starts the mod profiler when nobody holds it, and refuses when
/// something else (`/modprofile`) runs it.
fn lease(bit: u8) -> bool {
    let Ok(platform) = horizon_engine_slots::platform() else {
        return false;
    };
    let held = LEASES.get();
    if held == 0 && !(platform.profiler_start)() {
        return false;
    }
    LEASES.set(held | bit);
    true
}

/// Gives the mod timings back; the last one out stops the profiler. What it had is returned.
fn release(bit: u8) -> (Vec<horizon_engine_slots::ProfilerCall>, u64) {
    let held = LEASES.get() & !bit;
    LEASES.set(held);
    match horizon_engine_slots::platform() {
        Ok(platform) if held == 0 => (platform.profiler_rotate)(false),
        _ => (Vec::new(), 0),
    }
}

/// The start of a block entity's tick while a session runs.
#[inline]
pub(in crate::game) fn block_entity_timer() -> Option<Instant> {
    TIMING.get().then(Instant::now)
}

/// A block entity of type `kind` in `chunk` of `dim` ticked since `started`.
pub(in crate::game) fn block_entity_done(
    started: Option<Instant>,
    kind: impl FnOnce() -> &'static str,
    dim: &'static str,
    chunk: (i32, i32),
) {
    let Some(started) = started else { return };
    let nanos = started.elapsed().as_nanos() as u64;
    let kind = kind();
    SESSION.with(|s| {
        if let Some(session) = s.borrow_mut().as_mut().filter(|s| s.running) {
            add(
                session.sums.block_entities.entry(kind).or_default(),
                1,
                nanos,
            );
            if session.level == ProfileLevel::Chunks {
                add(
                    session
                        .sums
                        .chunks
                        .entry((dim, chunk.0, chunk.1))
                        .or_default(),
                    1,
                    nanos,
                );
            }
        }
    });
}

/// Marks the player whose turn runs, for the trace, until dropped.
pub(in crate::game) struct Turn(bool);

/// `player`'s turn starts: the mod calls of it are the player's for a trace that follows them.
#[inline]
pub(in crate::game) fn turn(player: Option<u128>) -> Turn {
    let on = TRACING.load(Ordering::Relaxed);
    if on && let Ok(platform) = horizon_engine_slots::platform() {
        (platform.profiler_set_turn)(player);
    }
    Turn(on)
}

impl Drop for Turn {
    fn drop(&mut self) {
        if self.0
            && let Ok(platform) = horizon_engine_slots::platform()
        {
            (platform.profiler_set_turn)(None);
        }
    }
}

/// One server tick ended (outside any mod call) with `spans` recorded: the session takes them in,
/// empties the mod pool when it is due and ends itself when its ticks are up.
pub(in crate::game) fn tick_end(spans: &[Span]) {
    if LEASES.get() == 0 && !TIMING.get() {
        return;
    }
    let due = SESSION.with(|s| {
        let mut slot = s.borrow_mut();
        let session = slot.as_mut().filter(|s| s.running)?;
        for span in spans {
            let nanos = (f64::from(span.ms) * 1e6) as u64;
            add(session.sums.systems.entry(span.name).or_default(), 1, nanos);
        }
        for cost in tick_profile::take_session() {
            add(
                session.sums.entities.entry(cost.kind).or_default(),
                cost.mob_ticks,
                cost.nanos,
            );
        }
        session.ticks += 1;
        session.since_rotate += 1;
        session.left = session.left.saturating_sub(1);
        Some(session.left == 0)
    });
    let in_mod = mod_api::content::crash::current_native_call().is_some();
    if due == Some(true) {
        end(!in_mod);
    } else if !in_mod && let Ok(platform) = horizon_engine_slots::platform() {
        // The trace alone has no session to count the ticks: it empties the pool on its own beat.
        let rotate = SESSION.with(|s| match s.borrow_mut().as_mut().filter(|s| s.running) {
            Some(session) if session.since_rotate >= ROTATE_EVERY => {
                session.since_rotate = 0;
                true
            }
            Some(_) => false,
            None => {
                BEAT.set(BEAT.get() + 1);
                let due = BEAT.get() >= ROTATE_EVERY;
                if due {
                    BEAT.set(0);
                }
                due
            }
        });
        if rotate {
            let (rows, dropped) = (platform.profiler_rotate)(true);
            merge_mods(rows, dropped);
        }
    }
}

fn merge_mods(rows: Vec<horizon_engine_slots::ProfilerCall>, dropped: u64) {
    SESSION.with(|s| {
        if let Some(session) = s.borrow_mut().as_mut().filter(|s| s.running) {
            for (mod_id, hook, calls, nanos) in rows {
                add(
                    session.sums.mods.entry((mod_id, hook)).or_default(),
                    calls,
                    nanos,
                );
            }
            session.sums.dropped += dropped;
        }
    });
}

/// Ends the running session: its mob and span sampling go off and the mod pool's last calls are
/// added. `drain` is false inside a mod call, where the pool cannot be emptied.
fn end(drain: bool) {
    tick_profile::set_session_sampling(false);
    tick_profile::want_spans(tick_profile::SPANS_SESSION, false);
    TIMING.set(false);
    let (rows, dropped) = if drain {
        release(LEASE_SESSION)
    } else {
        LEASES.set(LEASES.get() & !LEASE_SESSION);
        (Vec::new(), 0)
    };
    merge_mods(rows, dropped);
    SESSION.with(|s| {
        if let Some(session) = s.borrow_mut().as_mut() {
            session.running = false;
        }
    });
}

/// The costliest rows whose name matches the filter, as the report lists them.
fn top<K, T>(
    rows: impl Iterator<Item = (K, Sum)>,
    keep: impl Fn(&K) -> bool,
    make: impl Fn(K, u64, u64) -> T,
) -> Vec<T> {
    let mut rows: Vec<_> = rows.filter(|(key, _)| keep(key)).collect();
    rows.sort_by_key(|(_, sum)| std::cmp::Reverse(sum.1));
    rows.truncate(TOP);
    rows.into_iter()
        .map(|(key, sum)| make(key, sum.0, sum.1))
        .collect()
}

fn report_of(session: &Session) -> ProfileReport {
    let like = |name: &str| {
        session
            .filter
            .as_deref()
            .is_none_or(|f| name.to_ascii_lowercase().contains(f))
    };
    let sums = &session.sums;
    let mut report = ProfileReport::new(session.running, session.ticks, sums.dropped);
    report.mods = top(
        sums.mods.iter().map(|(k, v)| (k.clone(), *v)),
        |(m, h)| like(m) || like(h),
        |(m, h), calls, nanos| ModHookCost::new(m, h, calls, nanos),
    );
    report.systems = top(
        sums.systems.iter().map(|(k, v)| (*k, *v)),
        |k| like(k),
        |k, calls, nanos| ProfileCost::new(k.to_owned(), calls, nanos),
    );
    report.entity_types = top(
        sums.entities.iter().map(|(k, v)| (k.clone(), *v)),
        |k| like(k),
        ProfileCost::new,
    );
    report.block_entity_types = top(
        sums.block_entities.iter().map(|(k, v)| (*k, *v)),
        |k| like(k),
        |k, calls, nanos| ProfileCost::new(k.to_owned(), calls, nanos),
    );
    report.chunks = top(
        sums.chunks.iter().map(|(k, v)| (*k, *v)),
        |_| true,
        |(dim, x, z), calls, nanos| ChunkCost::new(dim.to_owned(), [x, z], calls, nanos),
    );
    report
}

impl Game<'_> {
    /// `profiler_start`: a new session from the next tick on.
    pub(super) fn profiler_start(
        &mut self,
        scope: ProfileScope,
    ) -> Result<ProfileHandle, ProfileRefusal> {
        if !self.is_logical_server() {
            return Err(ProfileRefusal::NotServer);
        }
        if scope.duration_ticks == 0 || scope.duration_ticks > MAX_TICKS {
            return Err(ProfileRefusal::BadDuration);
        }
        if SESSION.with(|s| s.borrow().as_ref().is_some_and(|s| s.running)) {
            return Err(ProfileRefusal::Running);
        }
        if !lease(LEASE_SESSION) {
            return Err(ProfileRefusal::ModProfilerBusy);
        }
        let id = NEXT_ID.get();
        NEXT_ID.set(id.wrapping_add(1).max(1));
        tick_profile::set_session_sampling(true);
        tick_profile::want_spans(tick_profile::SPANS_SESSION, true);
        TIMING.set(true);
        SESSION.set(Some(Session {
            id,
            level: scope.level,
            filter: scope.filter.map(|f| f.to_ascii_lowercase()),
            left: scope.duration_ticks,
            ticks: 0,
            since_rotate: 0,
            running: true,
            sums: Sums::default(),
        }));
        Ok(ProfileHandle::new(id))
    }

    /// `profiler_report`: the last session's rows, filtered and cut to the costliest.
    pub(super) fn profiler_report(&self, handle: ProfileHandle) -> Option<ProfileReport> {
        if !self.is_logical_server() {
            return None;
        }
        SESSION.with(|s| {
            s.borrow()
                .as_ref()
                .filter(|s| s.id == handle.id)
                .map(report_of)
        })
    }

    /// `profiler_stop`: ends the running session now.
    pub(super) fn profiler_stop(&mut self, handle: ProfileHandle) -> bool {
        let running = SESSION.with(|s| {
            s.borrow()
                .as_ref()
                .is_some_and(|s| s.id == handle.id && s.running)
        });
        if running {
            end(mod_api::content::crash::current_native_call().is_none());
        }
        running
    }

    /// `event_trace_start`: records the mod calls of `player`'s turns (all calls for None).
    pub(super) fn event_trace_start(
        &mut self,
        player: Option<u128>,
        limit: u32,
    ) -> Result<(), EventTraceRefusal> {
        if !self.is_logical_server() {
            return Err(EventTraceRefusal::NotServer);
        }
        if limit == 0 {
            return Err(EventTraceRefusal::NoLimit);
        }
        if LEASES.get() & TRACE == 0 && !lease(TRACE) {
            return Err(EventTraceRefusal::ModProfilerBusy);
        }
        let platform =
            horizon_engine_slots::platform().map_err(|_| EventTraceRefusal::NotServer)?;
        (platform.profiler_trace_set)(player, limit as usize);
        TRACING.store(true, Ordering::Relaxed);
        Ok(())
    }

    /// `event_trace_take`: what the trace recorded since the last call.
    pub(super) fn event_trace_take(&mut self) -> Vec<EventTraceEntry> {
        let Ok(platform) = horizon_engine_slots::platform() else {
            return Vec::new();
        };
        if !self.is_logical_server() || !TRACING.load(Ordering::Relaxed) {
            return Vec::new();
        }
        (platform.profiler_trace_take)()
            .into_iter()
            .map(|(mod_id, hook, nanos)| EventTraceEntry::new(hook, mod_id, nanos))
            .collect()
    }

    /// `event_trace_stop`: ends the trace.
    pub(super) fn event_trace_stop(&mut self) -> bool {
        if !self.is_logical_server() || !TRACING.swap(false, Ordering::Relaxed) {
            return false;
        }
        if let Ok(platform) = horizon_engine_slots::platform() {
            (platform.profiler_trace_set)(None, 0);
        }
        if mod_api::content::crash::current_native_call().is_none() {
            merge_mods_dropping(release(TRACE));
        } else {
            LEASES.set(LEASES.get() & !TRACE);
        }
        true
    }

    /// The server stopped: a session and a trace end, so none carries into a later server.
    pub(in crate::game) fn stop_profiling(&mut self) {
        if SESSION.with(|s| s.borrow().as_ref().is_some_and(|s| s.running)) {
            end(mod_api::content::crash::current_native_call().is_none());
        }
        SESSION.set(None);
        self.event_trace_stop();
    }
}

/// What a trace's lease gave back goes to a session still running, if one is.
fn merge_mods_dropping((rows, dropped): (Vec<horizon_engine_slots::ProfilerCall>, u64)) {
    merge_mods(rows, dropped);
}

#[cfg(test)]
mod tests {
    use super::*;

    fn session_with(sums: Sums, filter: Option<&str>) -> Session {
        Session {
            id: 3,
            level: ProfileLevel::Chunks,
            filter: filter.map(str::to_owned),
            left: 0,
            ticks: 40,
            since_rotate: 0,
            running: false,
            sums,
        }
    }

    /// A report lists each kind costliest first, keeps what the filter names (case-insensitive,
    /// on a mod's id or hook) and cuts every list to the top rows.
    #[test]
    fn a_report_is_costliest_first_filtered_and_cut() {
        let mut sums = Sums::default();
        add(
            sums.mods
                .entry(("WorldGuard".into(), "block_break".into()))
                .or_default(),
            5,
            900,
        );
        add(
            sums.mods
                .entry(("tab".into(), "server_tick".into()))
                .or_default(),
            40,
            5000,
        );
        add(
            sums.mods
                .entry(("tab".into(), "block_break".into()))
                .or_default(),
            1,
            10,
        );
        for i in 0..100u64 {
            add(
                sums.entities
                    .entry(format!("minecraft:mob_{i}"))
                    .or_default(),
                1,
                i,
            );
        }
        add(sums.systems.entry("tick_mobs").or_default(), 40, 7000);
        add(
            sums.chunks
                .entry(("minecraft:overworld", 1, -2))
                .or_default(),
            3,
            60,
        );
        let all = report_of(&session_with(Sums::default(), None));
        assert!(all.mods.is_empty() && !all.running && all.ticks == 40);
        let report = report_of(&session_with(sums, Some("worldguard")));
        assert_eq!(report.mods.len(), 1, "{:?}", report.mods);
        assert_eq!(
            (report.mods[0].mod_id.as_str(), report.mods[0].nanos),
            ("WorldGuard", 900)
        );
        assert!(report.systems.is_empty(), "the filter names no step");
        assert!(report.entity_types.is_empty());
        assert_eq!(
            report.chunks[0].chunk,
            [1, -2],
            "chunks are not filtered by name"
        );
    }

    /// The top rows only, biggest first.
    #[test]
    fn a_list_is_cut_to_the_costliest_rows() {
        let mut sums = Sums::default();
        for i in 0..100u64 {
            add(
                sums.entities
                    .entry(format!("minecraft:mob_{i}"))
                    .or_default(),
                1,
                i,
            );
        }
        let report = report_of(&session_with(sums, None));
        assert_eq!(report.entity_types.len(), TOP);
        assert_eq!(report.entity_types[0].nanos, 99);
        assert!(
            report
                .entity_types
                .windows(2)
                .all(|w| w[0].nanos >= w[1].nanos)
        );
    }

    /// Block entity ticks are summed by type and, at the chunk level, by chunk; a session that
    /// is not running keeps nothing.
    #[test]
    fn block_entity_ticks_are_summed_only_while_a_session_runs() {
        let started = Some(Instant::now());
        block_entity_done(
            started,
            || "minecraft:hopper",
            "minecraft:overworld",
            (0, 0),
        );
        assert!(
            SESSION.with(|s| s.borrow().is_none()),
            "no session: nothing kept"
        );
        let mut session = session_with(Sums::default(), None);
        session.running = true;
        SESSION.set(Some(session));
        block_entity_done(
            started,
            || "minecraft:hopper",
            "minecraft:overworld",
            (4, 5),
        );
        block_entity_done(
            started,
            || "minecraft:hopper",
            "minecraft:overworld",
            (4, 5),
        );
        block_entity_done(
            started,
            || "minecraft:furnace",
            "minecraft:the_nether",
            (-1, 0),
        );
        let report = SESSION.with(|s| report_of(s.borrow().as_ref().unwrap()));
        SESSION.set(None);
        let hopper = report
            .block_entity_types
            .iter()
            .find(|c| c.name == "minecraft:hopper")
            .expect("hopper");
        assert_eq!(hopper.calls, 2);
        assert_eq!(report.chunks.len(), 2);
        assert!(
            report
                .chunks
                .iter()
                .any(|c| c.chunk == [4, 5] && c.calls == 2)
        );
    }

    /// A session ends by itself after its ticks, keeps its report for its handle only, and a
    /// second start while one runs is refused; an event trace needs the mod timings and shares
    /// them with a session. It runs alone in a child process: the mod profiler is process-wide.
    #[test]
    #[ignore = "daily"]
    fn a_session_ends_after_its_ticks_and_a_trace_shares_the_mod_timings() {
        const NAME: &str = "game::native_profile_session::tests::a_session_ends_after_its_ticks_and_a_trace_shares_the_mod_timings";
        if std::env::var_os("HORIZON_PROFILE_SESSION_TEST_CHILD").is_none() {
            assert!(
                std::process::Command::new(std::env::current_exe().unwrap())
                    .args(["--include-ignored", "--exact", NAME])
                    .env("HORIZON_PROFILE_SESSION_TEST_CHILD", "1")
                    .status()
                    .unwrap()
                    .success()
            );
            return;
        }
        crate::game::api_values::install_test_platform();
        super::super::native_guest_turn_tests::with_guests(|game| {
            let scope = |ticks| ProfileScope::new(ProfileLevel::Basic, ticks, None);
            assert_eq!(
                game.profiler_start(scope(0)),
                Err(ProfileRefusal::BadDuration)
            );
            let handle = game.profiler_start(scope(2)).expect("starts");
            assert_eq!(game.profiler_start(scope(2)), Err(ProfileRefusal::Running));
            assert_eq!(
                game.event_trace_start(None, 0),
                Err(EventTraceRefusal::NoLimit)
            );
            game.event_trace_start(None, 16)
                .expect("shares the timings");
            let step = |ms| Span {
                name: "tick_boats",
                ms,
                cpu_ms: Some(ms),
                depth: 0,
            };
            tick_end(&[step(1.0)]);
            assert!(game.profiler_report(handle).unwrap().running);
            tick_end(&[step(2.0), step(3.0)]);
            let report = game.profiler_report(handle).unwrap();
            assert!(!report.running);
            assert_eq!(report.ticks, 2);
            let boats = &report.systems[0];
            assert_eq!((boats.name.as_str(), boats.calls), ("tick_boats", 3));
            assert_eq!(boats.nanos, 6_000_000);
            assert!(
                game.profiler_report(ProfileHandle::new(handle.id + 1))
                    .is_none()
            );
            assert!(
                !game.profiler_stop(handle),
                "an ended session cannot be stopped"
            );
            assert!(
                LEASES.get() & TRACE != 0,
                "the trace still holds the timings"
            );
            assert!(game.event_trace_take().is_empty());
            assert!(game.event_trace_stop());
            assert!(!game.event_trace_stop());
            assert_eq!(LEASES.get(), 0);
            let again = game.profiler_start(scope(5)).expect("a new session");
            assert_ne!(again.id, handle.id);
            assert!(game.profiler_stop(again));
        });
    }

    /// Only the timer of a running session reads the clock.
    #[test]
    fn no_session_means_no_timer() {
        TIMING.set(false);
        assert!(block_entity_timer().is_none());
        TIMING.set(true);
        assert!(block_entity_timer().is_some());
        TIMING.set(false);
    }
}
