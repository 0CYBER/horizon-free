//! Where the server thread's time goes when regions are resident: a cheap per-step clock for each tick, summed
//! over 200 ticks and logged. Always on (a handful of `Instant`s a tick); the steps also carry spans of their
//! own for `horizon-report`.
use std::sync::Mutex;
use std::time::{Duration, Instant};

/// One worker's CPU clock. Measure phases on the executing thread so time
/// waiting for a core or a lock is excluded. No allocation or lock per phase.
#[derive(Clone, Copy)]
pub(super) enum Phase {
    Setup,
    Stream,
    Network,
    Blocks,
    Entities,
    Spawning,
    Mobs,
    BlockEntities,
    Hooks,
    Finish,
    Inbox,
    Handoff,
    Save,
    Topology,
    Report,
}
const PHASES: [&str; 15] = [
    "setup",
    "stream",
    "network",
    "blocks",
    "entities",
    "spawning",
    "mobs",
    "block_entities",
    "hooks",
    "finish",
    "inbox",
    "handoff",
    "save",
    "topology",
    "report",
];

#[derive(Default)]
struct Worker {
    wall_start: Option<Instant>,
    wall: [Duration; PHASES.len()],
    scanned: usize,
    rebuilt: bool,
    last: Option<Duration>,
    cpu: [Duration; PHASES.len()],
}

thread_local! {
    static WORKER: std::cell::RefCell<Worker> = std::cell::RefCell::default();
}

// Extra clock reads and topology counters are opt-in. Keep the usual CPU
// samples and their phase boundaries unchanged outside a detailed run.
static DETAIL: std::sync::LazyLock<bool> =
    std::sync::LazyLock::new(|| std::env::var("HORIZON_REGION_PROFILE").as_deref() == Ok("1"));

pub(super) fn begin_worker() {
    WORKER.with_borrow_mut(|w| {
        w.wall_start = (*DETAIL).then(Instant::now);
        w.last = horizon_client::spans::thread_cpu();
    });
}

pub(super) fn detail_lap(phase: Phase) {
    if *DETAIL {
        lap(phase);
    }
}

pub(super) fn topology_scan(chunks: usize, rebuilt: bool) {
    if *DETAIL {
        WORKER.with_borrow_mut(|w| {
            w.scanned = chunks;
            w.rebuilt = rebuilt;
        });
    }
}

pub(super) fn lap(phase: Phase) {
    WORKER.with_borrow_mut(|w| {
        if let Some(start) = w.wall_start {
            let now = Instant::now();
            w.wall[phase as usize] += now.duration_since(start);
            w.wall_start = Some(now);
        }
        if let Some(last) = w.last {
            w.last = horizon_client::spans::thread_cpu();
            if let Some(now) = w.last {
                w.cpu[phase as usize] += now.saturating_sub(last);
            }
        }
    });
}

#[derive(Default)]
struct WorkerWindow {
    detailed: usize,
    phase_wall: [Duration; PHASES.len()],
    late: Duration,
    max_late: Duration,
    missed: usize,
    scheduled: usize,
    scanned: usize,
    rebuilds: usize,
    wall: Vec<f32>,
    measured: usize,
    cpu: [Duration; PHASES.len()],
}
impl WorkerWindow {
    fn schedule(&mut self, late: Duration, took: Duration, interval: Duration) {
        // A sprint has no deadline. Start lag includes previous overruns
        // and time parked for the server, as well as OS scheduling delays.
        if !interval.is_zero() {
            self.scheduled += 1;
            self.late += late;
            self.max_late = self.max_late.max(late);
            self.missed += usize::from(late + took > interval);
        }
    }
}

static REGION_TICKS: std::sync::LazyLock<Mutex<WorkerWindow>> =
    std::sync::LazyLock::new(Mutex::default);

/// Merge the completed tick once, under the existing wall-time lock.
pub(super) fn record_region_tick(
    took: Duration,
    completed: bool,
    late: Duration,
    interval: Duration,
) {
    lap(Phase::Finish);
    let worker = WORKER.take();
    let mut window = REGION_TICKS
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner);
    if window.wall.len() < 1 << 20 {
        window.wall.push(took.as_secs_f32() * 1000.0);
        if completed && worker.wall_start.is_some() {
            window.detailed += 1;
            for (sum, elapsed) in window.phase_wall.iter_mut().zip(worker.wall) {
                *sum += elapsed;
            }
            window.scanned += worker.scanned;
            window.rebuilds += usize::from(worker.rebuilt);
            window.schedule(late, took, interval);
        }
        if completed && worker.last.is_some() {
            window.measured += 1;
            for (sum, elapsed) in window.cpu.iter_mut().zip(worker.cpu) {
                *sum += elapsed;
            }
        }
    }
}

/// The region ticks since the last window: how many, average, p95, p99 and max (ms).
fn region_tick_stats() -> (usize, f32, f32, f32, f32) {
    let window = std::mem::take(
        &mut *REGION_TICKS
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner),
    );
    let mut t = window.wall;
    for (clock, measured, times) in [
        ("CPU", window.measured, window.cpu),
        ("wall", window.detailed, window.phase_wall),
    ] {
        if measured == 0 {
            continue;
        }
        let scale = 1000.0 / measured as f64;
        let phases = PHASES
            .iter()
            .zip(times)
            .take(if window.detailed > 0 {
                PHASES.len()
            } else {
                Phase::Inbox as usize
            })
            .map(|(name, time)| format!("{name} {:.3}", time.as_secs_f64() * scale))
            .collect::<Vec<_>>();
        log::info!(
            "regions: worker {clock} {:.3} ms/tick over {measured} ticks: {}",
            times.iter().sum::<Duration>().as_secs_f64() * scale,
            phases.join(", ")
        );
    }
    if window.detailed > 0 {
        log::info!(
            "regions: worker detail ticks {} scheduled {} missed {} lag_sum_ms {:.3} lag_max_ms {:.3} scanned {} rebuilds {}",
            window.detailed,
            window.scheduled,
            window.missed,
            window.late.as_secs_f64() * 1000.0,
            window.max_late.as_secs_f64() * 1000.0,
            window.scanned,
            window.rebuilds,
        );
    }
    if t.is_empty() {
        return (0, 0.0, 0.0, 0.0, 0.0);
    }
    t.sort_by(f32::total_cmp);
    let at = |p: f32| t[((t.len() as f32 * p) as usize).min(t.len() - 1)];
    let avg = t.iter().sum::<f32>() / t.len() as f32;
    (t.len(), avg, at(0.95), at(0.99), t[t.len() - 1])
}

/// The steps of a server tick, in the order they run.
#[derive(Clone, Copy)]
pub(super) enum Step {
    /// The server tick's start: the window player's update, before the world tick.
    Prelude,
    /// The level entered and its streaming and world update run, before the world tick.
    Stream,
    /// Inside the stream step: the chunk streaming's own update (generated chunks taken in, the unloaded sent out).
    StreamUpdate,
    /// Inside the stream step: the unloaded chunks' entities saved.
    StreamEntities,
    /// The world tick's start: tickets, effects, postprocess, before the network.
    Pre,
    /// The network: the hub's packets read at the start of the world tick.
    Net,
    /// Working out the regions, splitting the level into them and merging them.
    Split,
    /// The regions' turn: what they reported read, settings and work for their next ticks given to them.
    Copy,
    /// What no region owns, ticked serially: with no regions, the whole level.
    Leftover,
    /// The server hub's own tick: its players' updates and packets out.
    Lan,
    /// The world tick's later phases: sculk, sleep, the End, particles, bossbars.
    Late,
}
const STEPS: usize = 11;
const NAMES: [&str; STEPS] = [
    "prelude",
    "stream",
    "stream_update",
    "stream_entities",
    "pre",
    "net",
    "split",
    "copy",
    "leftover",
    "lan",
    "late",
];
const WINDOW: u32 = 200;

#[derive(Default)]
pub(super) struct TickProfile {
    /// This tick's steps (ms).
    cur: [f32; STEPS],
    ticks: u32,
    sum: [f32; STEPS],
    /// Every tick's total (ms) and whether it split or merged regions.
    totals: Vec<(f32, bool)>,
    /// Whether regions were resident at any point of the window.
    resident: bool,
    /// Why regions came home, by reason, this window.
    reasons: Vec<(&'static str, u32)>,
    started: Option<Instant>,
    /// Regions that ended with nothing left in them, since the server started.
    ended: u32,
    /// Players who joined straight into a region, since the server started.
    joined: u32,
}

impl TickProfile {
    /// Adds the time since `since` to `step`; returns now, for the next step.
    pub fn add(&mut self, step: Step, since: Instant) -> Instant {
        let now = Instant::now();
        self.cur[step as usize] += now.duration_since(since).as_secs_f32() * 1000.0;
        now
    }

    pub fn begin(&mut self) {
        self.started = Some(Instant::now());
    }

    /// Notes why regions come home this tick.
    pub fn landed_because(&mut self, why: &'static str) {
        match self.reasons.iter_mut().find(|r| r.0 == why) {
            Some(r) => r.1 += 1,
            None => self.reasons.push((why, 1)),
        }
    }

    /// A region ended with nothing left in it: no landing.
    pub fn ended_empty(&mut self) {
        self.ended += 1;
    }

    /// A player who joined was given to the region that owns their place.
    pub fn joined_into_region(&mut self) {
        self.joined += 1;
    }

    /// How many players joined straight into a region since the server started.
    #[cfg(test)]
    pub fn joined(&self) -> u32 {
        self.joined
    }

    /// How many regions ended with nothing left in them since the server started.
    #[cfg(test)]
    pub fn ended(&self) -> u32 {
        self.ended
    }

    /// Notes that regions are resident this tick.
    pub fn note_resident(&mut self) {
        self.resident = true;
    }

    /// The tick is over: sums it in, and logs the window every 200 ticks.
    pub fn end(&mut self) {
        let Some(started) = self.started.take() else {
            return;
        };
        let total = started.elapsed().as_secs_f32() * 1000.0;
        let split = self.cur[Step::Split as usize] > 0.0;
        for (s, c) in self.sum.iter_mut().zip(self.cur.iter_mut()) {
            *s += *c;
            *c = 0.0;
        }
        self.totals.push((total, split));
        self.ticks += 1;
        if self.ticks >= WINDOW {
            self.report();
        }
    }

    fn report(&mut self) {
        let n = self.ticks.max(1) as f32;
        let totals = std::mem::take(&mut self.totals);
        let resident = std::mem::take(&mut self.resident);
        let sum = std::mem::take(&mut self.sum);
        let reasons = std::mem::take(&mut self.reasons);
        self.ticks = 0;
        let (rn, ravg, rp95, rp99, rmax) = region_tick_stats();
        if !resident {
            return;
        }
        let mut sorted: Vec<f32> = totals.iter().map(|t| t.0).collect();
        sorted.sort_by(f32::total_cmp);
        let at = |p: f32| sorted[((sorted.len() as f32 * p) as usize).min(sorted.len() - 1)];
        let tick_total: f32 = totals.iter().map(|t| t.0).sum();
        let split: Vec<f32> = totals.iter().filter(|t| t.1).map(|t| t.0).collect();
        let split_max = split.iter().copied().fold(0.0, f32::max);
        let split_avg = split.iter().sum::<f32>() / split.len().max(1) as f32;
        let steps: Vec<String> = NAMES
            .iter()
            .zip(sum)
            .map(|(name, ms)| format!("{name} {:.1}", ms / n))
            .collect();
        // The two stream steps are inside `stream`.
        let measured: f32 = sum.iter().sum::<f32>()
            - sum[Step::StreamUpdate as usize]
            - sum[Step::StreamEntities as usize];
        let global =
            (sum[Step::Leftover as usize] + sum[Step::Lan as usize] + sum[Step::Late as usize]) / n;
        log::info!(
            "regions: region ticks {rn} (avg {ravg:.1} p95 {rp95:.1} p99 {rp99:.1} max {rmax:.1} ms), global {global:.1} ms, regions {:.1} ms (avg), split ticks {} (avg {split_avg:.1} ms, {split_max:.1} ms max); \
             tick avg {:.1} p50 {:.1} p95 {:.1} p99 {:.1} max {:.1} ms; per tick: {}, other {:.1}; landed for: {}",
            (sum[Step::Split as usize] + sum[Step::Copy as usize]) / n,
            split.len(),
            tick_total / n,
            at(0.5),
            at(0.95),
            at(0.99),
            sorted[sorted.len() - 1],
            steps.join(", "),
            (tick_total - measured) / n,
            reasons
                .iter()
                .map(|(why, n)| format!("{why} {n}"))
                .collect::<Vec<_>>()
                .join(", "),
        );
    }
}

/// A server-thread split that takes longer than this (ms) is logged with where its time went.
pub(super) const SLOW_SPLIT_MS: f32 = 50.0;

/// The parts of one split or merge on the server's thread, timed one after the other: `finish` logs a
/// line naming each part when the whole took longer than [`SLOW_SPLIT_MS`], so the cost of a slow one is named.
pub(super) struct SplitLaps {
    kind: &'static str,
    last: Instant,
    laps: Vec<(&'static str, f32)>,
}

impl SplitLaps {
    pub(super) fn new(kind: &'static str) -> Self {
        Self {
            kind,
            last: Instant::now(),
            laps: Vec::new(),
        }
    }

    /// The time since the last lap (or the start) goes to `what`; the same name again adds to it.
    pub(super) fn lap(&mut self, what: &'static str) {
        let now = Instant::now();
        let ms = now.duration_since(self.last).as_secs_f32() * 1000.0;
        self.last = now;
        self.add(what, ms);
    }

    fn add(&mut self, what: &'static str, ms: f32) {
        match self.laps.iter_mut().find(|l| l.0 == what) {
            Some(l) => l.1 += ms,
            None => self.laps.push((what, ms)),
        }
    }

    /// The line for a split over `limit` ms, longest part first; `None` for a quick one.
    fn slow_line(&self, limit: f32) -> Option<String> {
        let total: f32 = self.laps.iter().map(|l| l.1).sum();
        if total <= limit {
            return None;
        }
        let mut laps = self.laps.clone();
        laps.sort_by(|a, b| b.1.total_cmp(&a.1));
        let parts: Vec<String> = laps
            .iter()
            .map(|(what, ms)| format!("{what} {ms:.1}"))
            .collect();
        Some(format!(
            "regions: a {} took {total:.0} ms on the server thread: {} ms",
            self.kind,
            parts.join(", ")
        ))
    }

    pub(super) fn finish(self) {
        if let Some(line) = self.slow_line(SLOW_SPLIT_MS) {
            log::warn!("{line}");
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn deadlines_count_start_lag_and_exclude_sprints() {
        let mut window = WorkerWindow::default();
        let ms = Duration::from_millis;
        window.schedule(ms(20), ms(30), ms(50));
        window.schedule(ms(5), ms(46), ms(50));
        window.schedule(ms(0), ms(26), ms(25));
        window.schedule(ms(90), ms(70), Duration::ZERO);
        assert_eq!((window.scheduled, window.missed), (3, 2));
        assert_eq!((window.late, window.max_late), (ms(25), ms(20)));
    }

    #[test]
    fn a_slow_split_is_logged_with_its_longest_part_first_and_a_quick_one_is_not() {
        let mut laps = SplitLaps::new("merge");
        laps.add("absorb", 300.0);
        laps.add("map", 2.0);
        laps.add("absorb", 100.0);
        laps.add("fork", 30.0);
        assert_eq!(
            laps.slow_line(SLOW_SPLIT_MS).as_deref(),
            Some(
                "regions: a merge took 432 ms on the server thread: absorb 400.0, fork 30.0, map 2.0 ms"
            )
        );
        let mut quick = SplitLaps::new("merge");
        quick.add("absorb", 20.0);
        quick.add("map", 29.0);
        assert_eq!(quick.slow_line(SLOW_SPLIT_MS), None);
    }
}
