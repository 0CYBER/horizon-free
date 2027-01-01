//! A resident region's own schedule: the thread that ticks it, its tick count and its 50 ms budget.
//!
//! A resident region's game lives in a [`RegionCell`]. Its thread (one per region, from `region_pool.rs`) takes
//! the game out of the cell when its next tick is due, ticks it, and puts it back with what the tick found for the
//! server's thread (a [`Report`]). The next tick is due one tick length (50 ms at 20 a second) after the start of
//! the last: a region that takes longer starts its next one at once and falls behind alone, as vanilla's server
//! does; more than two seconds behind, it skips ahead (vanilla's `Can't keep up!`), spreading recovery across
//! one tick interval rather than restarting all regions together. Nothing waits for a region: the
//! server's thread never starts one, and a region never waits for another.
//!
//! The server's thread reaches a region in two ways:
//!
//! - **Work for its next tick** ([`RegionCell::post`]): chat lines said elsewhere, a native mod's packet, the night
//!   skip's wake-up. A region's players' packets do not pass through here: they wait per connection in the hubs'
//!   shared `AwayInbox`, and the region takes them at its own tick.
//! - **Its game between two ticks** ([`Slot::home`](super::regions::Slot::home)): to land it, merge it, give it a
//!   player or copy the server's settings into it. A parked game is taken at once; a region in its tick is asked to
//!   park after it ([`CellState::wanted`]), and the server's thread takes it at a later tick. While the server's
//!   thread holds the game the region does not tick.
//!
//! The watchdog ([`Watch`]): a region whose tick panicked, or that has ticked for longer than its limit, is let go
//! alone. Its players are disconnected, its sections freed, and its chunks and entities are read again from disk
//! by whoever needs them next; the game it held is never saved.
use super::Game;
use super::region_tasks::Work;
use super::regions::Report;
use std::collections::VecDeque;
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::{Arc, Condvar, Mutex, MutexGuard};
use std::time::{Duration, Instant};

#[path = "region_cell/deadline.rs"]
mod deadline;

/// How far behind its schedule a region may fall before it skips ahead instead of catching up (vanilla's
/// `MinecraftServer.OVERLOADED_THRESHOLD_NANOS`).
const OVERLOADED: Duration = Duration::from_secs(2);
/// How often a region with chunks loading takes in what the workers finished, between its ticks: at most four
/// more passes a tick, and a chunk's next step starts within this long.
const PUMP_PERIOD: Duration = Duration::from_millis(10);

/// How long a region may run one tick before the watchdog lets it go (`HORIZON_REGION_WATCHDOG_MS`, 60 s as
/// vanilla's `max-tick-time`).
pub(super) fn hang_limit() -> Duration {
    #[cfg(test)]
    if let Some(limit) = HANG_LIMIT.with(std::cell::Cell::get) {
        return limit;
    }
    static MS: std::sync::OnceLock<u64> = std::sync::OnceLock::new();
    Duration::from_millis(*MS.get_or_init(|| {
        std::env::var("HORIZON_REGION_WATCHDOG_MS")
            .ok()
            .and_then(|v| v.trim().parse().ok())
            .unwrap_or(60_000)
    }))
}

#[cfg(test)]
thread_local! {
    /// A test's watchdog limit, for the server's thread it runs on.
    pub(super) static HANG_LIMIT: std::cell::Cell<Option<Duration>> = const { std::cell::Cell::new(None) };
}

/// A fault a test puts in a region's next ticks.
#[cfg(test)]
#[derive(Clone, Debug)]
pub(super) enum Fault {
    /// Each tick takes this much longer.
    Slow(Duration),
    /// The next tick panics.
    Panic,
    /// The next tick sleeps this long.
    Hang(Duration),
    /// The next tick blocks until the flag is set (a hang the test ends itself, so no thread outlives it).
    Block(Arc<AtomicBool>),
}

/// A resident region's game, between its own thread and the server's.
#[derive(Default)]
pub(super) struct RegionCell {
    state: Mutex<CellState>,
    wake: Condvar,
    /// The watchdog let the region go: whatever its game still does is never saved (`Game::region_abandoned`).
    pub(super) abandoned: Arc<AtomicBool>,
    /// The last save round this region completed (`Game::regions.saves.saved`), readable lock-free
    /// while `save-all flush` waits for resident regions.
    pub(super) saved: AtomicU64,
}

#[derive(Default)]
pub(super) struct CellState {
    /// The game, parked between two ticks: `None` while its thread ticks it or the server's thread holds it.
    game: Option<Box<Game<'static>>>,
    /// Its thread is in a tick, since then.
    ticking: Option<Instant>,
    /// The server's thread waits for the game: the region parks after its tick and starts no other until given it
    /// back.
    pub(super) wanted: bool,
    /// The server's thread let the region go for good (landed, merged, ended, let go): its thread ends.
    retired: bool,
    /// Its thread runs.
    thread: bool,
    /// Why its last tick failed: it ticks no more.
    failed: Option<String>,
    /// The latest save round that failed to save (cleared when a save succeeds).
    save_failed: Option<(u64, String)>,
    /// What its ticks found since the server's thread last read it.
    pub(super) report: Report,
    /// Work the server's thread left for its next tick, oldest first.
    inbox: Vec<Work>,
    /// Its own tick count, and when its next tick is due.
    pub(super) ticks: u64,
    next: Option<Instant>,
    /// How long its last tick took (ms).
    pub(super) took: f32,
    /// When its last ticks ended (the last five seconds), for its TPS.
    ends: VecDeque<Instant>,
    /// A test's fault for its next ticks.
    #[cfg(test)]
    pub(super) fault: Option<Fault>,
}

/// What the watchdog found of a region.
pub(super) enum Watch {
    /// How long the current tick has run in ms if it has passed the last tick's duration.
    Fine(Option<f32>),
    /// Its last tick failed (a panic): its game, as the tick left it.
    Failed(String, Option<Box<Game<'static>>>),
    /// It has been in one tick for this long, past the limit.
    Hung(Duration),
}

/// Outcome of polling a `RegionCell` while waiting for a durable save round (`save-all flush`).
pub(super) enum SaveWait {
    /// Reached or passed the requested save round.
    Done(u64),
    /// Failed, retired, abandoned, or has no running thread: will not save further.
    Gone,
    /// Save attempt for at least the requested round returned an error (will not be retried in a
    /// tight wait loop).
    Failed(String),
    /// Still active and has not yet finished the requested round (reports last completed round).
    Pending(u64),
}

impl RegionCell {
    pub(super) fn lock(&self) -> MutexGuard<'_, CellState> {
        self.state
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
    }

    /// Work for the region's next tick, run on its thread before the tick's own (or by the server's thread when it
    /// takes the game home first: [`RegionCell::run_inbox`]).
    pub(super) fn post(&self, work: impl for<'a, 'b> FnOnce(&'a mut Game<'b>) + Send + 'static) {
        self.lock().inbox.push(Box::new(work));
        self.wake.notify_all();
    }

    /// The work left for the region, run on its game `w` now that the server's thread holds it.
    pub(super) fn run_inbox(&self, w: &mut Game<'_>) {
        let work = std::mem::take(&mut self.lock().inbox);
        for job in work {
            job(w);
        }
    }

    /// The game if it is parked (taken out: the region does not tick until it is put back), or `None` while it
    /// ticks. `wait`: until when to wait for its tick to end (`None`: for as long as it takes).
    pub(super) fn take(
        &self,
        wait: Option<Option<Instant>>,
    ) -> std::result::Result<Option<(Box<Game<'static>>, Report)>, String> {
        let mut st = self.lock();
        loop {
            if let Some(e) = st.failed.clone() {
                return Err(e);
            }
            if let Some(game) = st.game.take() {
                st.wanted = false;
                let report = std::mem::take(&mut st.report);
                return Ok(Some((game, report)));
            }
            if st.retired || !st.thread {
                return Ok(None);
            }
            match wait {
                None => return Ok(None),
                Some(None) => {
                    st.wanted = true;
                    st = self
                        .wake
                        .wait(st)
                        .unwrap_or_else(std::sync::PoisonError::into_inner);
                }
                Some(Some(until)) => {
                    let now = Instant::now();
                    if now >= until {
                        return Ok(None);
                    }
                    st.wanted = true;
                    st = self
                        .wake
                        .wait_timeout(st, until - now)
                        .unwrap_or_else(std::sync::PoisonError::into_inner)
                        .0;
                }
            }
        }
    }

    /// What the region's ticks found since the server's thread last read it, without its game.
    pub(super) fn take_report(&self) -> Report {
        std::mem::take(&mut self.lock().report)
    }

    /// Asks the region to park after its tick, for the server's thread to take its game at a later tick.
    pub(super) fn want(&self) {
        self.lock().wanted = true;
    }

    /// Gives the game back to the region, which ticks it when its next tick is due; starts its thread the first
    /// time. False when no thread could start (the game is handed back).
    pub(super) fn put(
        self: &Arc<Self>,
        game: Box<Game<'static>>,
    ) -> std::result::Result<(), Box<Game<'static>>> {
        let start = {
            let mut st = self.lock();
            self.saved
                .store(game.regions.saves.saved, Ordering::Release);
            st.save_failed = game.regions.saves.last_save_error.clone();
            st.game = Some(game);
            st.wanted = false;
            !std::mem::replace(&mut st.thread, true)
        };
        self.wake.notify_all();
        if start {
            let cell = Arc::clone(self);
            if !super::region_pool::run(move || cell.run()) {
                let mut st = self.lock();
                st.thread = false;
                return Err(st.game.take().expect("the game just put"));
            }
        }
        Ok(())
    }

    /// Checks a region cell's progress towards `target_round` during a durable `save-all flush`.
    /// If the region is parked waiting for the server thread (`wanted == true`), runs its inbox
    /// and due save directly (guarded by `catch_unwind` so a panicking region task cannot crash
    /// the server thread) so `save-all flush` never stalls on a parked region.
    pub(super) fn try_parked_save(&self, save: (u64, u64), target_round: u64) -> SaveWait {
        let mut st = self.lock();
        let saved = self.saved.load(Ordering::Acquire);
        if saved >= target_round {
            return SaveWait::Done(saved);
        }
        if self.abandoned.load(Ordering::Acquire) || st.failed.is_some() || st.retired || !st.thread
        {
            return SaveWait::Gone;
        }
        if let Some((round, err)) = &st.save_failed
            && *round >= target_round
        {
            return SaveWait::Failed(err.clone());
        }
        if st.wanted
            && let Some(mut w) = st.game.take()
        {
            let work = std::mem::take(&mut st.inbox);
            drop(st);
            let _phase = mod_api::__private::PhaseOwner::scope(mod_api::__private::ModPhase::World);
            let scope = w.regions.pass_owner.scope();
            let outcome = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
                for job in work {
                    job(&mut w);
                }
                w.take_save_ask(save);
                w.try_save_region_if_due()
            }));
            drop(scope);
            match outcome {
                Ok(step) => {
                    let now_saved = w.regions.saves.saved;
                    self.saved.store(now_saved, Ordering::Release);
                    let mut st = self.lock();
                    st.save_failed = w.regions.saves.last_save_error.clone();
                    st.game = Some(w);
                    drop(st);
                    self.wake.notify_all();
                    return match step {
                        super::region_saves::RegionSaveStep::Abandoned => SaveWait::Gone,
                        super::region_saves::RegionSaveStep::Failed(err) => SaveWait::Failed(err),
                        super::region_saves::RegionSaveStep::Ok => {
                            if now_saved >= target_round {
                                SaveWait::Done(now_saved)
                            } else {
                                SaveWait::Pending(now_saved)
                            }
                        }
                    };
                }
                Err(_) => {
                    let mut st = self.lock();
                    st.failed =
                        Some("a parked region task panicked during save-all flush".to_owned());
                    st.game = Some(w);
                    drop(st);
                    self.wake.notify_all();
                    return SaveWait::Gone;
                }
            }
        }
        SaveWait::Pending(saved)
    }

    /// Waits up to `timeout` for this region to advance its completed save round to at least
    /// `target_round` (or fail / retire / be abandoned).
    pub(super) fn wait_for_save(&self, target_round: u64, timeout: Duration) {
        let st = self.lock();
        if self.saved.load(Ordering::Acquire) >= target_round
            || self.abandoned.load(Ordering::Acquire)
            || st.failed.is_some()
            || st
                .save_failed
                .as_ref()
                .is_some_and(|(r, _)| *r >= target_round)
            || st.retired
            || !st.thread
        {
            return;
        }
        let _ = self
            .wake
            .wait_timeout(st, timeout)
            .unwrap_or_else(std::sync::PoisonError::into_inner);
    }

    /// The server's thread let the region go: its thread ends after the tick it is in, if any.
    pub(super) fn retire(&self) {
        self.lock().retired = true;
        self.wake.notify_all();
    }

    /// Records a failure reason on this cell (e.g. a caught panic during a server-driven parked
    /// save) and wakes any waiters.
    pub(super) fn mark_failed(&self, reason: String) {
        self.lock().failed = Some(reason);
        self.wake.notify_all();
    }

    /// Parks `game` inside this cell as a wanted, running region without spawning a worker thread.
    #[cfg(test)]
    pub(super) fn park_for_test(&self, game: Box<Game<'static>>) {
        let mut st = self.lock();
        st.game = Some(game);
        st.wanted = true;
        st.thread = true;
        st.failed = None;
        st.save_failed = None;
    }

    /// Whether the region has been in one tick for so long that what waits for it waits for no fault of its own.
    pub(super) fn hangs(&self) -> bool {
        (self.lock().ticking).is_some_and(|since| since.elapsed() >= Duration::from_secs(1))
    }

    /// The watchdog's look at the region.
    pub(super) fn watch(&self) -> Watch {
        let mut st = self.lock();
        if let Some(e) = st.failed.clone() {
            return Watch::Failed(e, st.game.take());
        }
        let Some(since) = st.ticking else {
            return Watch::Fine(None);
        };
        let elapsed = since.elapsed();
        if elapsed >= hang_limit() {
            return Watch::Hung(elapsed);
        }
        let ms = elapsed.as_secs_f32() * 1000.0;
        Watch::Fine((ms > st.took).then_some(ms))
    }

    /// The region's own TPS over the last five seconds (at most its tick rate), its tick count and how long its
    /// last tick took, or how long the tick it is in has run so far (ms) with true.
    pub(super) fn health(&self, rate: f32) -> (f32, u64, f32, bool) {
        let st = self.lock();
        let now = Instant::now();
        let window = Duration::from_secs(5);
        // Tick ends are chronological and trimmed on every completion. Only
        // the oldest entries can have aged out since the last tick.
        let expired = st
            .ends
            .iter()
            .take_while(|t| now.duration_since(**t) > window)
            .count();
        let n = st.ends.len() - expired;
        let span = st
            .ends
            .front()
            .map_or(0.0, |t| now.duration_since(*t).as_secs_f32().min(5.0))
            .max(0.05);
        let tps = (n as f32 / span).min(rate.max(1.0));
        match st.ticking {
            Some(since) if since.elapsed().as_secs_f32() * 1000.0 > st.took => {
                (tps, st.ticks, since.elapsed().as_secs_f32() * 1000.0, true)
            }
            _ => (tps, st.ticks, st.took, false),
        }
    }

    /// The chunks the region's workers finished since its last tick, taken in and the next jobs handed out, as
    /// the server's thread does while it waits for its next tick (`Game::pump_chunks`). Once a tick each step of
    /// a chunk (generation, decoration, the final column, light) waited for the next tick.
    fn pump<'a>(
        &'a self,
        mut st: MutexGuard<'a, CellState>,
        block_states: &mut BlockStateScope,
    ) -> MutexGuard<'a, CellState> {
        if st.wanted || st.retired || st.failed.is_some() {
            return st;
        }
        let Some(mut w) = st.game.take_if(|w| w.streaming.has_results()) else {
            return st;
        };
        st.ticking = Some(Instant::now());
        drop(st);
        block_states.sync(&w.pack.assets.registry);
        Game::sync_block_change_causes();
        let scope = w.regions.pass_owner.scope();
        let result = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
            w.pump_region_chunks().map_err(|e| e.to_string())
        }))
        .unwrap_or_else(|_| Err("a region thread panicked".to_owned()));
        drop(scope);
        let mut st = self.lock();
        st.ticking = None;
        if let Err(e) = result {
            st.failed = Some(e);
        }
        if self.abandoned.load(Ordering::Acquire) {
            // Let go while it pumped: as after a tick, nothing of it is saved or kept.
            if let Some(link) = w.regions.link.as_ref() {
                link.shared.map.release_all(link.id);
            }
            std::mem::forget(w);
        } else {
            st.game = Some(w);
        }
        self.wake.notify_all();
        st
    }

    /// The region's thread: a tick whenever one is due and the game is parked, until it is let go.
    fn run(self: Arc<Self>) {
        // The mods' phase and load-bound block-state index are each thread's own: a region ticks
        // an open world, as the server's thread does, so native hooks converting `BlockStateId` or
        // querying `block_state::current()` / `block_listens()` work on every worker thread. Both
        // TLS slots (plus `change_cause::active()`) are restored when the region lets the pool
        // thread go.
        let _phase = mod_api::__private::PhaseOwner::scope(mod_api::__private::ModPhase::World);
        let mut block_states = BlockStateScope::enter();
        horizon_threads::release_if_asked();
        let mut pumped = Instant::now();
        loop {
            let (mut w, work, due_at) = {
                let mut st = self.lock();
                loop {
                    if st.retired || st.failed.is_some() {
                        st.thread = false;
                        return;
                    }
                    if st.game.is_some() && !st.wanted {
                        let now = Instant::now();
                        match st.next {
                            Some(at) if at > now => {
                                let loading = st.game.as_ref().is_some_and(|w| w.streaming.busy());
                                // A notification may wake the wait early: passes stay a period apart.
                                let most = if loading {
                                    PUMP_PERIOD
                                        .saturating_sub(pumped.elapsed())
                                        .max(Duration::from_millis(1))
                                } else {
                                    horizon_threads::RELEASE_POLL
                                };
                                st = self
                                    .wake
                                    .wait_timeout(st, (at - now).min(most))
                                    .unwrap_or_else(std::sync::PoisonError::into_inner)
                                    .0;
                                if loading && pumped.elapsed() >= PUMP_PERIOD && Instant::now() < at
                                {
                                    pumped = Instant::now();
                                    st = self.pump(st, &mut block_states);
                                }
                            }
                            _ => break,
                        }
                    } else {
                        let (guard, timeout) = self
                            .wake
                            .wait_timeout(st, horizon_threads::RELEASE_POLL)
                            .unwrap_or_else(std::sync::PoisonError::into_inner);
                        st = guard;
                        if timeout.timed_out() {
                            drop(st);
                            horizon_threads::release_if_asked();
                            st = self.lock();
                        }
                    }
                }
                let began = Instant::now();
                st.ticking = Some(began);
                // The schedule counts from when the tick was due, not from when it started.
                let due_at = st.next.map_or(began, |at| at.min(began));
                st.next = Some(due_at);
                let game = st.game.take().expect("parked");
                (game, std::mem::take(&mut st.inbox), due_at)
            };
            block_states.sync(&w.pack.assets.registry);
            Game::sync_block_change_causes();
            // A host shell it was given after its slot was made.
            if let Some(host) = w.lan.as_mut()
                && host.hub.abandoned.is_none()
            {
                host.hub.abandoned = Some(Arc::clone(&self.abandoned));
                host.hub.hold_guests();
            }
            #[cfg(test)]
            // A one-shot fault is taken when the tick starts: one set while a tick runs hits the next, not none.
            let fault = {
                let mut st = self.lock();
                match st.fault {
                    Some(Fault::Slow(_)) | None => st.fault.clone(),
                    Some(_) => st.fault.take(),
                }
            };
            let began = Instant::now();
            use super::region_profile::{Phase, detail_lap};
            let capture = w.regions.tasks.profile.begin();
            super::region_profile::begin_worker();
            let mut report = Report::default();
            // The passes its tick takes are its own: its save waits for them, not for another region's.
            let scope = w.regions.pass_owner.scope();
            let result = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
                let mut steps = horizon_client::spans::laps();
                for job in work {
                    job(&mut w);
                }
                steps.lap("region_inbox");
                #[cfg(test)]
                match fault {
                    Some(Fault::Slow(d)) => std::thread::sleep(d),
                    Some(Fault::Hang(d)) => std::thread::sleep(d),
                    Some(Fault::Block(release)) => {
                        while !release.load(Ordering::Relaxed) {
                            std::thread::sleep(Duration::from_millis(10));
                        }
                    }
                    Some(Fault::Panic) => panic!("a region tick panicked (test)"),
                    None => {}
                }
                // Let go while it waited: it ticks no more.
                if w.region_abandoned() {
                    return Ok(());
                }
                detail_lap(Phase::Inbox);
                w.with_residency_tick(|w| w.tick_region_phases())
                    .map_err(|e| e.to_string())?;
                steps.skip();
                // Let go during its tick (a hang that ended): it claims nothing more.
                if w.region_abandoned() {
                    return Ok(());
                }
                // The end of its own tick: the sections it needs, a split, a merge to ask for.
                detail_lap(Phase::Finish);
                report = w.region_topology();
                detail_lap(Phase::Topology);
                steps.lap("region_topology");
                w.fill_region_report(&mut report);
                w.post_level_owned_copies();
                detail_lap(Phase::Report);
                steps.lap("region_report");
                Ok(())
            }))
            .unwrap_or_else(|_| Err("a region thread panicked".to_owned()));
            drop(scope);
            if let Some(capture) = capture {
                capture.finish(result.is_ok() && report.seen.is_some());
            }
            let took = began.elapsed();
            let interval = w.region_tick_interval();
            super::region_profile::record_region_tick(
                took,
                result.is_ok() && report.seen.is_some(),
                began.saturating_duration_since(due_at),
                interval,
            );
            if let Some(host) = w.lan.as_mut() {
                host.hub.anticheat_record_tick_duration(took);
            }
            let mut st = self.lock();
            let now = Instant::now();
            st.ticking = None;
            st.ticks += 1;
            st.took = took.as_secs_f32() * 1000.0;
            st.ends.push_back(now);
            while st
                .ends
                .front()
                .is_some_and(|t| now.duration_since(*t) > Duration::from_secs(5))
            {
                st.ends.pop_front();
            }
            let region_id = w.regions.link.as_ref().map_or(0, |link| link.id);
            st.next = Some(deadline::next(st.next, now, interval, region_id));
            let parks = report.wants.is_some();
            st.report.absorb(report);
            if self.abandoned.load(Ordering::Acquire) {
                // Let go while it ticked: nothing of what it holds is saved or kept, and a section it claimed after
                // the watchdog freed its own is free again, as is the ground of a region it split off.
                let born = std::mem::take(&mut st.report.born);
                if let Some(link) = w.regions.link.as_ref() {
                    for id in born.iter().map(|b| b.id).chain([link.id]) {
                        link.shared.map.release_all(id);
                    }
                }
                std::mem::forget(born);
                std::mem::forget(w);
                st.thread = false;
                drop(st);
                self.wake.notify_all();
                return;
            }
            self.saved.store(w.regions.saves.saved, Ordering::Release);
            st.save_failed = w.regions.saves.last_save_error.clone();
            if let Err(e) = result {
                st.failed = Some(e);
            }
            // A region with no player left waits for the server's thread, which may end it.
            if parks {
                st.wanted = true;
            }
            st.game = Some(w);
            drop(st);
            self.wake.notify_all();
            horizon_threads::release_if_asked();
        }
    }
}

impl Game<'_> {
    /// One pass of the chunk pipeline between this region's ticks.
    pub(super) fn pump_region_chunks(&mut self) -> super::Result<()> {
        if self.region_abandoned() {
            return Ok(());
        }
        self.with_residency_tick(|w| {
            w.streaming.between_ticks = true;
            w.pump_chunk_lifecycle();
            w.streaming.between_ticks = false;
            Ok(())
        })
    }

    /// How long one tick of this region game is: the tick rate's, nothing while it sprints.
    fn region_tick_interval(&self) -> Duration {
        if self.clock.sprinting() {
            return Duration::ZERO;
        }
        Duration::from_secs_f64(1.0 / f64::from(self.clock.rate().max(1.0)))
    }

    /// The watchdog let this region game go: it must write nothing to the world's files.
    pub(super) fn region_abandoned(&self) -> bool {
        self.regions
            .abandoned
            .as_ref()
            .is_some_and(|a| a.load(Ordering::Acquire))
    }
}

/// RAII guard for the worker thread's `api_values::block_state` index and `change_cause::active`
/// flag. Restores the thread's previous values on exit so pool threads and tests never leak TLS.
struct BlockStateScope {
    prev_index: Option<Arc<crate::game::api_values::block_state::Index>>,
    prev_cause_active: bool,
    installed: *const crate::game::api_values::block_state::Index,
}

impl BlockStateScope {
    fn enter() -> Self {
        let prev_index = crate::game::api_values::block_state::current().ok();
        let installed = prev_index.as_ref().map_or(std::ptr::null(), Arc::as_ptr);
        let prev_cause_active = horizon_world::level::change_cause::active();
        Self {
            prev_index,
            prev_cause_active,
            installed,
        }
    }

    /// Ensures the worker thread's `block_state` TLS matches `registry`'s `WorkerResources`
    /// index, doing zero allocations on steady-state ticks when the `Arc<Index>` pointer is
    /// unchanged.
    fn sync(&mut self, registry: &horizon_world::registry::BlockRegistry) {
        if let Ok(worker) = crate::game::native_worldgen::WorkerResources::get(registry) {
            let ptr = Arc::as_ptr(&worker.index);
            if self.installed != ptr {
                crate::game::api_values::block_state::install(Arc::clone(&worker.index));
                self.installed = ptr;
            }
        }
    }
}

impl Drop for BlockStateScope {
    fn drop(&mut self) {
        match self.prev_index.take() {
            Some(index) => crate::game::api_values::block_state::install(index),
            None => crate::game::api_values::block_state::clear(),
        }
        horizon_world::level::change_cause::set_active(self.prev_cause_active);
    }
}

#[cfg(test)]
mod block_state_scope_tests {
    use super::BlockStateScope;
    use crate::game::api_values::block_state;
    use crate::game::native_worldgen::WorkerResources;
    use horizon_world::registry::{BlockRegistry, BlockStateId};
    use std::sync::Arc;

    #[test]
    fn block_state_scope_syncs_and_restores_previous_tls_on_drop() {
        let _phase = mod_api::__private::PhaseOwner::scope(mod_api::__private::ModPhase::World);
        mod_platform::__private::part_tests::install_parts_fixture(&[]).unwrap();
        let facts = r#"{"defaults":{"minecraft:air":0,"minecraft:stone":1},"states":[["a",true,false,"","minecraft:air"],["s",false,false,"","minecraft:stone"]]}"#;
        let registry = Arc::new(BlockRegistry::from_facts_json(facts.as_bytes()).unwrap());
        crate::game::api_values::resolve_block_definitions(&registry).unwrap();
        let expected_index = WorkerResources::get(&registry).unwrap().index.clone();

        // Run on a fresh thread where `block_state::INDEX` starts as `None` and
        // `change_cause::active()` starts as `false`, matching a region worker thread.
        std::thread::spawn(move || {
            assert!(block_state::current().is_err());
            assert!(!horizon_world::level::change_cause::active());
            {
                let mut scope = BlockStateScope::enter();
                scope.sync(&registry);
                let bound = block_state::current().expect("worker TLS bound");
                assert!(Arc::ptr_eq(&bound, &expected_index));
                assert!(
                    crate::game::api_values::TryIntoApi::try_into_api(&BlockStateId(1)).is_ok()
                );
                // Steady-state re-sync keeps the same Arc without panicking or changing pointers.
                scope.sync(&registry);
                assert!(Arc::ptr_eq(
                    &block_state::current().unwrap(),
                    &expected_index
                ));
                horizon_world::level::change_cause::set_active(true);
                assert!(horizon_world::level::change_cause::active());
            }
            assert!(
                block_state::current().is_err(),
                "BlockStateScope drop must restore prior None TLS"
            );
            assert!(
                !horizon_world::level::change_cause::active(),
                "BlockStateScope drop must restore prior change_cause::active()"
            );
        })
        .join()
        .unwrap();
    }
}
