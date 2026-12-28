//! Named timings (wall and thread CPU) of a frame or tick, on with `HORIZON_SPIKES` or while a capture records; the slow ones go to the slow ring, not as span lists to the log.
use std::{
    cell::{Cell, RefCell},
    sync::atomic::{AtomicBool, Ordering},
    time::{Duration, Instant},
};

static ENABLED: AtomicBool = AtomicBool::new(false);
/// Whether spans recorded for every thread also read the thread's CPU clock (two syscalls a span).
/// Off while only the dedicated server's slow ring wants them: wall time is what a lag spike needs.
static CPU: AtomicBool = AtomicBool::new(true);
thread_local! {
    static SPANS: RefCell<Vec<Span>> = const { RefCell::new(Vec::new()) };
    /// Spans recorded on this thread alone, wall time only ([`record_here`]).
    static HERE: Cell<bool> = const { Cell::new(false) };
    /// The profiler's pie chart wants this thread's spans ([`record_for_chart`]): its own
    /// request, so opening or closing the chart never changes a capture's [`record_here`].
    static CHART: Cell<bool> = const { Cell::new(false) };
    /// A resident tick in a server-only capture, including beside an integrated client.
    static WORKER_CPU: Cell<bool> = const { Cell::new(false) };
    /// How many timed spans the thread is inside: the next span's [`Span::depth`].
    static DEPTH: Cell<u8> = const { Cell::new(0) };
    /// What this thread's slowest steps were busy with since it last took them ([`note`]).
    static NOTES: RefCell<Vec<(f32, String)>> = const { RefCell::new(Vec::new()) };
}

/// The most spans a thread holds before they are taken ([`take_raw`]): a worker thread
/// that records spans (`lod_reduce`, `lt_*`) while they are on for every thread is never
/// taken from, so it drops what it held instead of growing for as long as they stay on.
const UNTAKEN_MAX: usize = 1 << 14;

/// The shortest step a [`note`] keeps, in milliseconds.
pub const NOTE_MS: f32 = 10.0;
/// The notes a thread keeps between two [`take_notes`]: its slowest steps.
const NOTES_KEPT: usize = 3;

/// A named timing: wall milliseconds and the thread's CPU milliseconds in it (`None` when unmeasured).
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Span {
    pub name: &'static str,
    pub ms: f32,
    pub cpu_ms: Option<f32>,
    /// How many timed spans it ran inside (0: none): `tick_mobs` is inside `tick`.
    pub depth: u8,
}

pub fn enable(on: bool) {
    enable_with(on, true);
}
/// [`enable`], with the spans' CPU time measured only when `cpu`.
pub fn enable_with(on: bool, cpu: bool) {
    CPU.store(cpu, Ordering::Relaxed);
    ENABLED.store(on, Ordering::Relaxed);
}
/// Whether spans are being recorded.
pub fn enabled() -> bool {
    ENABLED.load(Ordering::Relaxed)
}
/// Record this thread's spans even with spans off, their wall time only (no CPU clock read):
/// what the render thread's slow frames spent their time in. The thread takes them every
/// frame ([`take`]).
pub fn record_here(on: bool) {
    HERE.with(|h| h.set(on));
}
/// [`record_here`] for the profiler's pie chart (F3+1), kept apart from it: each turns off
/// only its own request.
pub fn record_for_chart(on: bool) {
    CHART.with(|c| c.set(on));
}
/// Request both clocks on this worker alone without turning on the render thread.
pub fn record_worker(on: bool) {
    WORKER_CPU.set(on);
}
/// Whether this thread records spans: all of them on, or a local recording.
#[inline]
pub fn recording_here() -> bool {
    ENABLED.load(Ordering::Relaxed)
        || HERE.with(Cell::get)
        || CHART.with(Cell::get)
        || WORKER_CPU.get()
        || timeline::on()
}
/// Whether a [`guard`] here would be seen by anything: this thread records spans, the
/// sampler runs, or a heap-census build tags allocations. A caller that boxes its guard
/// (a mod's profiler scope) skips it when not.
#[inline]
pub fn observed() -> bool {
    recording_here() || horizon_threads::work::sampling() || horizon_threads::HEAP_CENSUS
}
/// The thread's CPU time when spans are on for every thread (`HORIZON_SPIKES`): spans recorded
/// by `record_here` alone keep wall time only.
#[inline]
fn cpu_if_enabled() -> Option<Duration> {
    if (ENABLED.load(Ordering::Relaxed) && CPU.load(Ordering::Relaxed)) || WORKER_CPU.get() {
        thread_cpu()
    } else {
        None
    }
}
/// Run `f`, recording its duration under `name` when spans are enabled.
#[inline]
pub fn time<T>(name: &'static str, f: impl FnOnce() -> T) -> T {
    let _span = guard(name);
    f()
}
/// A span that ends where it is dropped: [`time`] for a step with several ways out (early
/// returns). Nothing is read while spans are off.
#[must_use = "the span ends when the guard is dropped"]
pub struct Guard {
    open: Option<(&'static str, Instant, Option<Duration>, u8)>,
    _heap: Option<horizon_threads::heap_census::Tag>,
    /// The sampler's span before this one; [`NOT_SAMPLED`] when no sampling session ran at the start.
    outer: u16,
}
/// `Guard::outer` of a span entered while no sampling session ran: the thread's span cell
/// (which only the sampler reads) was left alone, so leaving restores nothing.
const NOT_SAMPLED: u16 = u16::MAX;
/// Start a span named `name` that ends when the returned [`Guard`] is dropped.
#[inline]
pub fn guard(name: &'static str) -> Guard {
    let _heap = horizon_threads::heap_tag(name);
    let outer = if horizon_threads::work::sampling() {
        horizon_threads::work::enter_span(name)
    } else {
        NOT_SAMPLED
    };
    if !recording_here() {
        return Guard {
            open: None,
            _heap,
            outer,
        };
    }
    let depth = DEPTH.with(|d| d.replace(d.get().saturating_add(1)));
    Guard {
        open: Some((name, Instant::now(), cpu_if_enabled(), depth)),
        _heap,
        outer,
    }
}
impl Drop for Guard {
    fn drop(&mut self) {
        if self.outer != NOT_SAMPLED {
            horizon_threads::work::leave_span(self.outer);
        }
        let Some((name, started, cpu, depth)) = self.open.take() else {
            return;
        };
        let elapsed = started.elapsed();
        let ms = elapsed.as_secs_f32() * 1000.0;
        let cpu_ms = cpu
            .and_then(|start| Some((thread_cpu()?, start)))
            .map(|(end, start)| end.saturating_sub(start).as_secs_f32() * 1000.0);
        DEPTH.with(|d| d.set(depth));
        timeline::span(name, started, elapsed, depth);
        push(Span {
            name,
            ms,
            cpu_ms,
            depth,
        });
    }
}
/// How many spans this thread holds.
fn recorded() -> usize {
    SPANS.try_with(|s| s.borrow().len()).unwrap_or(0)
}
/// Moves the spans recorded since `mark` one level in: they ran inside the lap now ending.
fn nest_since(mark: usize, depth: u8) {
    let _ = SPANS.try_with(|s| {
        let mut s = s.borrow_mut();
        let start = mark.min(s.len());
        for span in &mut s[start..] {
            if span.depth >= depth {
                span.depth = span.depth.saturating_add(1);
            }
        }
    });
}
/// Keeps a finished span for the thread's next [`take_raw`]. A span that ends while the thread
/// exits, after its buffer is gone (a guard a mod kept in thread-local storage), is dropped.
fn push(span: Span) {
    let _ = SPANS.try_with(|s| {
        let mut s = s.borrow_mut();
        if s.len() >= UNTAKEN_MAX {
            s.clear();
        }
        s.push(span);
    });
}
/// Notes that one step inside a span took `ms` milliseconds doing `what` (one player's
/// packets, say), when this thread records spans and the step took at least [`NOTE_MS`]: a
/// span says where a slow tick went, its notes whose doing it was. Only the slowest few are
/// kept, and `what` is built only for a step that is.
pub fn note(ms: f32, what: impl FnOnce() -> String) {
    if ms < NOTE_MS || !recording_here() {
        return;
    }
    NOTES.with(|n| {
        let mut n = n.borrow_mut();
        if n.len() >= NOTES_KEPT {
            let Some((i, _)) = n
                .iter()
                .enumerate()
                .filter(|(_, (kept, _))| *kept < ms)
                .min_by(|a, b| a.1.0.total_cmp(&b.1.0))
            else {
                return;
            };
            n.swap_remove(i);
        }
        n.push((ms, what()));
    });
}
/// This thread's notes ([`note`]), slowest first; clears them.
pub fn take_notes() -> Vec<(f32, String)> {
    let mut notes = NOTES.with(|n| std::mem::take(&mut *n.borrow_mut()));
    notes.sort_by(|a, b| b.0.total_cmp(&a.0));
    notes
}
/// Consecutive steps of one function timed as spans: each [`Laps::lap`] records the time since
/// the previous one (or since [`laps`]) under its name. Nothing is read while spans are off.
pub struct Laps(Option<(Instant, Option<Duration>, usize)>);
/// Start timing the steps of a function (see [`Laps`]).
#[inline]
pub fn laps() -> Laps {
    Laps(recording_here().then(|| (Instant::now(), cpu_if_enabled(), recorded())))
}
impl Laps {
    /// Record the step that just ended under `name`, and start the next.
    #[inline]
    pub fn lap(&mut self, name: &'static str) {
        let Some((started, cpu, mark)) = &mut self.0 else {
            return;
        };
        let now = Instant::now();
        let now_cpu = cpu.and_then(|_| thread_cpu());
        let elapsed = now - *started;
        let ms = elapsed.as_secs_f32() * 1000.0;
        let cpu_ms = now_cpu
            .zip(*cpu)
            .map(|(end, start)| end.saturating_sub(start).as_secs_f32() * 1000.0);
        let depth = DEPTH.with(Cell::get);
        timeline::span(name, *started, elapsed, depth);
        nest_since(*mark, depth);
        push(Span {
            name,
            ms,
            cpu_ms,
            depth,
        });
        (*started, *cpu, *mark) = (now, now_cpu, recorded());
    }
    /// Leave out the time since the previous lap (a step timed as a span of its own, which
    /// stays where it is) and start the next.
    #[inline]
    pub fn skip(&mut self) {
        let Some((started, cpu, mark)) = &mut self.0 else {
            return;
        };
        let now_cpu = cpu.and_then(|_| thread_cpu());
        (*started, *cpu, *mark) = (Instant::now(), now_cpu, recorded());
    }
}
/// Record a step that is already timed (`ms` wall, `cpu_ms` CPU when measured) as a span inside the span
/// open now, when this thread records spans: the steps of a loop summed by kind, one span
/// for each kind instead of one for each step.
#[inline]
pub fn record_inside(name: &'static str, ms: f32, cpu_ms: Option<f32>) {
    if !recording_here() {
        return;
    }
    let depth = DEPTH.with(Cell::get);
    push(Span {
        name,
        ms,
        cpu_ms,
        depth,
    });
}
/// The CPU time this thread has used, where the platform tells it: a tick
/// with more wall time than CPU time waited (for a lock, or for a core on a
/// busy machine).
pub fn thread_cpu() -> Option<Duration> {
    #[cfg(unix)]
    {
        let t = rustix::time::clock_gettime(rustix::time::ClockId::ThreadCPUTime);
        Some(Duration::new(t.tv_sec as u64, t.tv_nsec as u32))
    }
    #[cfg(not(unix))]
    horizon_threads::thread_cpu()
}

/// The frame's spans as they were recorded, each after the spans inside it; clears them.
pub fn take_raw() -> Vec<Span> {
    SPANS.with(|s| std::mem::take(&mut *s.borrow_mut()))
}
/// The frame's spans, summed by name, slowest first; clears them.
pub fn take() -> Vec<Span> {
    merge(&take_raw())
}
/// What a frame spent its time in, from its spans as recorded ([`take_raw`]): the slowest of
/// the outermost spans (summed by name, as a frame can tick several times), then the slowest
/// span inside it while that one took at least half of it, and so on. The path of names
/// (`tick/tick_mobs`) and the last one's milliseconds; `None` without spans.
pub fn culprit(raw: &[Span]) -> Option<(String, f32)> {
    // The spans directly inside each one: recorded just before it, one level deeper.
    let mut inside: Vec<Vec<usize>> = vec![Vec::new(); raw.len()];
    let mut outer: Vec<usize> = Vec::new();
    for (i, span) in raw.iter().enumerate() {
        while let Some(&j) = outer.last()
            && raw[j].depth > span.depth
        {
            outer.pop();
            inside[i].push(j);
        }
        outer.push(i);
    }
    let slowest = |group: &[usize]| {
        let mut sums: Vec<(&'static str, f32, Vec<usize>)> = Vec::new();
        for &i in group {
            match sums.iter_mut().find(|s| s.0 == raw[i].name) {
                Some(sum) => {
                    sum.1 += raw[i].ms;
                    sum.2.push(i);
                }
                None => sums.push((raw[i].name, raw[i].ms, vec![i])),
            }
        }
        sums.into_iter().max_by(|a, b| a.1.total_cmp(&b.1))
    };
    let (name, mut ms, mut at) = slowest(&outer)?;
    let mut path = name.to_owned();
    loop {
        let next: Vec<usize> = at.iter().flat_map(|&i| inside[i].iter().copied()).collect();
        match slowest(&next) {
            Some((name, inner_ms, spans)) if inner_ms >= ms * 0.5 => {
                path.push('/');
                path.push_str(name);
                (ms, at) = (inner_ms, spans);
            }
            _ => return Some((path, ms)),
        }
    }
}
/// Spans summed by name, slowest first.
pub fn merge(spans: &[Span]) -> Vec<Span> {
    let mut sums: Vec<Span> = Vec::new();
    for &span in spans {
        match sums.iter_mut().find(|s| s.name == span.name) {
            Some(sum) => {
                sum.ms += span.ms;
                if let Some(cpu_ms) = span.cpu_ms {
                    sum.cpu_ms = Some(sum.cpu_ms.unwrap_or(0.0) + cpu_ms);
                }
            }
            None => sums.push(span),
        }
    }
    sums.sort_by(|a, b| b.ms.total_cmp(&a.ms));
    sums
}
/// The run's timeline: every span on every thread, kept in per-thread buffers until a capture drains them as `timeline` chunks.
pub mod timeline {
    use std::{
        cell::RefCell,
        sync::{
            Arc, Mutex, PoisonError,
            atomic::{AtomicBool, AtomicU32, AtomicUsize, Ordering},
        },
        time::{Duration, Instant},
    };

    /// The most spans a thread holds between two drains; a thread that records more drops them.
    const THREAD_EVENTS_MAX: usize = 1 << 18;
    /// The most spans all threads hold together between two drains (32 bytes each: 32 MiB),
    /// however many threads record: past it, spans are dropped whichever thread ends them.
    #[cfg(not(test))]
    pub(super) const RUN_EVENTS_MAX: usize = 1 << 20;
    #[cfg(test)]
    pub(super) const RUN_EVENTS_MAX: usize = 1 << 16;
    /// The most thread buffers one timeline makes; a thread past them records nothing in it
    /// (a buffer of an exited thread of the same name is still taken over).
    pub(super) const RUN_THREADS_MAX: usize = 256;

    static ON: AtomicBool = AtomicBool::new(false);
    /// The spans the threads hold now, against [`RUN_EVENTS_MAX`].
    static HELD: AtomicUsize = AtomicUsize::new(0);
    static GENERATION: AtomicU32 = AtomicU32::new(0);
    static RUN: Mutex<Option<Run>> = Mutex::new(None);

    struct Run {
        origin: Instant,
        threads: Vec<Arc<Mutex<Thread>>>,
    }

    struct Thread {
        name: String,
        label: String,
        events: Vec<Event>,
    }

    /// This thread's buffer in the timeline it last joined: None when the timeline had no room
    /// for another thread.
    struct Mine {
        generation: u32,
        origin: Instant,
        thread: Option<Arc<Mutex<Thread>>>,
    }

    thread_local! {
        static MINE: RefCell<Option<Mine>> = const { RefCell::new(None) };
    }

    /// One finished span.
    #[derive(Clone, Copy, Debug, PartialEq, Eq)]
    pub struct Event {
        pub name: &'static str,
        /// Microseconds from the timeline's start.
        pub start_us: u64,
        pub dur_us: u32,
        /// How many spans it ran inside on its thread.
        pub depth: u8,
    }

    /// The spans one thread finished since the last drain, in the order they finished.
    #[derive(Debug, PartialEq, Eq)]
    pub struct ThreadEvents {
        /// The thread's name; threads alive together under one name get `#2`, `#3`... after it.
        pub thread: String,
        pub events: Vec<Event>,
    }

    /// Whether a timeline is being recorded.
    #[inline]
    pub fn on() -> bool {
        ON.load(Ordering::Relaxed)
    }

    /// Starts recording, timed from `origin`; false when a timeline already runs (the process has one).
    pub fn start(origin: Instant) -> bool {
        let mut run = RUN.lock().unwrap_or_else(PoisonError::into_inner);
        if run.is_some() {
            return false;
        }
        *run = Some(Run {
            origin,
            threads: Vec::new(),
        });
        HELD.store(0, Ordering::Relaxed);
        GENERATION.fetch_add(1, Ordering::Relaxed);
        ON.store(true, Ordering::Relaxed);
        true
    }

    /// Takes what the threads finished since the last call.
    pub fn drain() -> Vec<ThreadEvents> {
        let run = RUN.lock().unwrap_or_else(PoisonError::into_inner);
        run.as_ref().map_or_else(Vec::new, take_all)
    }

    /// Stops recording and returns what the threads finished since the last drain.
    pub fn finish() -> Vec<ThreadEvents> {
        ON.store(false, Ordering::Relaxed);
        let run = RUN.lock().unwrap_or_else(PoisonError::into_inner).take();
        run.as_ref().map_or_else(Vec::new, take_all)
    }

    fn take_all(run: &Run) -> Vec<ThreadEvents> {
        run.threads
            .iter()
            .filter_map(|thread| {
                let mut thread = thread.lock().unwrap_or_else(PoisonError::into_inner);
                let taken = thread.events.len();
                let _ = HELD.try_update(Ordering::Relaxed, Ordering::Relaxed, |held| {
                    Some(held.saturating_sub(taken))
                });
                (taken > 0).then(|| ThreadEvents {
                    thread: thread.label.clone(),
                    events: std::mem::take(&mut thread.events),
                })
            })
            .collect()
    }

    /// Takes a buffer for this thread: the one of an exited thread of the same name, else a new one.
    fn join() -> Option<Mine> {
        let mut slot = RUN.lock().unwrap_or_else(PoisonError::into_inner);
        let run = slot.as_mut()?;
        let name = std::thread::current()
            .name()
            .unwrap_or("unnamed")
            .to_owned();
        let of_name =
            |t: &Arc<Mutex<Thread>>| t.lock().unwrap_or_else(PoisonError::into_inner).name == name;
        let thread = match run
            .threads
            .iter()
            .find(|t| Arc::strong_count(t) == 1 && of_name(t))
        {
            Some(exited) => Some(Arc::clone(exited)),
            None if run.threads.len() >= RUN_THREADS_MAX => None,
            None => {
                let same = run.threads.iter().filter(|t| of_name(t)).count();
                let label = if same == 0 {
                    name.clone()
                } else {
                    format!("{name} #{}", same + 1)
                };
                let thread = Arc::new(Mutex::new(Thread {
                    name,
                    label,
                    events: Vec::new(),
                }));
                run.threads.push(Arc::clone(&thread));
                Some(thread)
            }
        };
        Some(Mine {
            generation: GENERATION.load(Ordering::Relaxed),
            origin: run.origin,
            thread,
        })
    }

    /// A span of this thread from `started`, `elapsed` long, inside `depth` others.
    pub(super) fn span(name: &'static str, started: Instant, elapsed: Duration, depth: u8) {
        if !on() {
            return;
        }
        let generation = GENERATION.load(Ordering::Relaxed);
        let _ = MINE.try_with(|mine| {
            let mut mine = mine.borrow_mut();
            if mine.as_ref().is_none_or(|m| m.generation != generation) {
                *mine = join();
            }
            let Some(Mine {
                origin,
                thread: Some(thread),
                ..
            }) = mine.as_ref()
            else {
                return;
            };
            if HELD.fetch_add(1, Ordering::Relaxed) >= RUN_EVENTS_MAX {
                HELD.fetch_sub(1, Ordering::Relaxed);
                return;
            }
            // The end is cut to whole microseconds as the start is, and the length is what lies
            // between: cutting the length on its own could end a span 1 us before one inside it.
            let start = started.saturating_duration_since(*origin);
            let dur = (start + elapsed).as_micros() - start.as_micros();
            let event = Event {
                name,
                start_us: start.as_micros() as u64,
                dur_us: dur.min(u128::from(u32::MAX)) as u32,
                depth,
            };
            let mut thread = thread.lock().unwrap_or_else(PoisonError::into_inner);
            if thread.events.len() < THREAD_EVENTS_MAX {
                thread.events.push(event);
            } else {
                HELD.fetch_sub(1, Ordering::Relaxed);
            }
        });
    }
}

/// The start's timeline: `HORIZON_STARTUP_TRACE=FILE` writes every named step of
/// the start (resource tables, the renderer, the title, a world's open, a
/// server's join, a dimension change) on whichever thread ran it, one Chrome
/// trace event per line (`tools/startup_trace.py` reads it; wrapped in `[...]`,
/// Perfetto opens it). Times are microseconds since the process started. Off,
/// a step costs one relaxed load.
pub mod startup {
    use std::{
        io::Write as _,
        sync::{
            Mutex, OnceLock,
            atomic::{AtomicBool, AtomicU32, Ordering},
        },
        time::Instant,
    };

    static ON: AtomicBool = AtomicBool::new(false);
    static SINK: OnceLock<Option<Mutex<std::fs::File>>> = OnceLock::new();
    static ORIGIN: OnceLock<Instant> = OnceLock::new();
    static NEXT_THREAD: AtomicU32 = AtomicU32::new(1);
    thread_local! {
        /// This thread's trace id, given (with its name) on its first event.
        static THREAD: std::cell::Cell<u32> = const { std::cell::Cell::new(0) };
    }

    /// Opens the trace named by `HORIZON_STARTUP_TRACE`, timed from `origin`
    /// (the process's start). Call once, first thing.
    pub fn init(origin: Instant) {
        ORIGIN.get_or_init(|| origin);
        let sink = SINK.get_or_init(|| {
            let mut path = std::env::var_os("HORIZON_STARTUP_TRACE")?;
            // `{pid}` in the name: a restarted server does not overwrite the old process's trace.
            if let Some(text) = path.to_str()
                && text.contains("{pid}")
            {
                path = text
                    .replace("{pid}", &std::process::id().to_string())
                    .into();
            }
            std::fs::File::create(&path).ok().map(Mutex::new)
        });
        ON.store(sink.is_some(), Ordering::Relaxed);
        if sink.is_some() {
            // Places this trace's times on the wall clock, beside another process's.
            let unix = std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .unwrap_or_default()
                .saturating_sub(origin.elapsed());
            write(format_args!(
                r#""ph":"i","name":"trace.origin","ts":0,"s":"p","args":{{"unix_us":{}}}"#,
                unix.as_micros()
            ));
        }
    }

    /// Whether a trace is being written.
    #[inline]
    pub fn on() -> bool {
        ON.load(Ordering::Relaxed)
    }

    /// The process's start [`init`] was given, written or not; `None` before it.
    pub fn origin() -> Option<Instant> {
        ORIGIN.get().copied()
    }

    fn micros(at: Instant) -> u128 {
        ORIGIN.get().map_or(0, |origin| {
            at.saturating_duration_since(*origin).as_micros()
        })
    }

    fn write(event: std::fmt::Arguments) {
        let Some(Some(sink)) = SINK.get() else {
            return;
        };
        let tid = THREAD.with(|id| {
            if id.get() == 0 {
                id.set(NEXT_THREAD.fetch_add(1, Ordering::Relaxed));
                let name = std::thread::current()
                    .name()
                    .unwrap_or("unnamed")
                    .replace(['"', '\\'], "_");
                let mut file = sink.lock().unwrap_or_else(std::sync::PoisonError::into_inner);
                let _ = writeln!(
                    file,
                    r#"{{"ph":"M","name":"thread_name","pid":1,"tid":{},"args":{{"name":"{name}"}}}}"#,
                    id.get()
                );
            }
            id.get()
        });
        let mut file = sink
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        let _ = writeln!(file, r#"{{"pid":1,"tid":{tid},{event}}}"#);
    }

    /// A step running until it is dropped.
    #[must_use = "the step ends when this is dropped"]
    pub struct Step {
        name: &'static str,
        started: Instant,
        traced: bool,
        /// A heap-census build's tag for the step's allocations.
        _heap: Option<horizon_threads::heap_census::Tag>,
    }
    impl Drop for Step {
        fn drop(&mut self) {
            if !self.traced {
                return;
            }
            let end = Instant::now();
            write(format_args!(
                r#""ph":"X","name":"{}","ts":{},"dur":{}"#,
                self.name,
                micros(self.started),
                end.saturating_duration_since(self.started).as_micros()
            ));
        }
    }

    /// What a platform runs where the start's long steps begin (see [`set_tick`]).
    static TICK: OnceLock<fn(&'static str)> = OnceLock::new();

    /// Registers the platform's tick, once: called with the name of each [`step`] as it starts
    /// and at the [`tick`]s of the start-up's long single-threaded stretches, on whichever thread
    /// reaches them. A platform whose event loop must be served while the game starts
    /// (Android: the UI thread waits for the thread that polls) serves it there, on that
    /// thread. False when one is set already.
    pub fn set_tick(tick: fn(&'static str)) -> bool {
        TICK.set(tick).is_ok()
    }

    /// A point of the start where a long stretch of work is about to run on this thread, named
    /// `at`: the platform's tick, if one is set; otherwise nothing.
    #[inline]
    pub fn tick(at: &'static str) {
        if let Some(tick) = TICK.get() {
            tick(at);
        }
    }

    /// Starts a step named `name` (a literal: no quotes or backslashes).
    #[inline]
    pub fn step(name: &'static str) -> Option<Step> {
        tick(name);
        let traced = on();
        (traced || horizon_threads::HEAP_CENSUS).then(|| Step {
            name,
            started: Instant::now(),
            traced,
            _heap: horizon_threads::heap_tag(name),
        })
    }

    /// Runs `f` as a step named `name`.
    #[inline]
    pub fn time<T>(name: &'static str, f: impl FnOnce() -> T) -> T {
        let _step = step(name);
        f()
    }

    /// [`step`] without the platform's [`tick`], for play and the stop: there a step only
    /// records, and with tracing off does nothing.
    #[inline]
    pub fn quiet_step(name: &'static str) -> Option<Step> {
        let traced = on();
        (traced || horizon_threads::HEAP_CENSUS).then(|| Step {
            name,
            started: Instant::now(),
            traced,
            _heap: horizon_threads::heap_tag(name),
        })
    }

    /// Runs `f` as a [`quiet_step`] named `name`.
    #[inline]
    pub fn quiet_time<T>(name: &'static str, f: impl FnOnce() -> T) -> T {
        let _step = quiet_step(name);
        f()
    }

    /// A moment of the start: the title drawn, the world in view.
    #[inline]
    pub fn mark(name: &'static str) {
        if on() {
            write(format_args!(
                r#""ph":"i","s":"g","name":"{name}","ts":{}"#,
                micros(Instant::now())
            ));
        }
    }

    /// The first time `name` happens, as a mark. `once` is the caller's flag.
    #[inline]
    pub fn mark_once(once: &AtomicBool, name: &'static str) {
        if on() && !once.swap(true, Ordering::Relaxed) {
            mark(name);
        }
    }

    /// Set while a world opens, a server is joined or the dimension changes,
    /// until the view first fills ([`view_filled`]).
    static FILLING: AtomicBool = AtomicBool::new(false);

    /// A world starts loading: the next full view is marked.
    pub fn arm(name: &'static str) {
        if on() {
            mark(name);
            FILLING.store(true, Ordering::Relaxed);
        }
    }

    /// Whether a world's view is still filling (between [`arm`] and the
    /// `world.view_full` mark).
    #[inline]
    pub fn filling() -> bool {
        on() && FILLING.load(Ordering::Relaxed)
    }

    /// Values at this moment, as a counter track named `name` (Perfetto draws
    /// each value as a line): what the view waits on while it fills.
    pub fn counters(name: &'static str, values: &[(&'static str, usize)]) {
        if !on() {
            return;
        }
        let args: Vec<String> = values
            .iter()
            .map(|(k, v)| format!(r#""{k}":{v}"#))
            .collect();
        write(format_args!(
            r#""ph":"C","name":"{name}","ts":{},"args":{{{}}}"#,
            micros(Instant::now()),
            args.join(",")
        ));
    }

    /// Called each frame in a world: marks `world.view_full` the first frame
    /// after [`arm`] where nothing waits to load, generate, light, mesh or
    /// upload and the resident columns cover perf_bench's share of the view
    /// (0.8 pi r^2: corners are never loaded).
    #[inline]
    pub fn view_filled(resident: usize, pending: usize, radius: u32) {
        if FILLING.load(Ordering::Relaxed)
            && pending == 0
            && resident as f64 >= 0.8 * std::f64::consts::PI * f64::from(radius * radius)
            && FILLING.swap(false, Ordering::Relaxed)
        {
            mark("world.view_full");
        }
    }
}

#[cfg(test)]
mod tests {
    use super::Span;
    use std::sync::{Mutex, MutexGuard};

    thread_local! {
        /// The names this thread's ticks were called with.
        static TICKED: std::cell::RefCell<Vec<&'static str>> = const { std::cell::RefCell::new(Vec::new()) };
    }

    #[test]
    fn a_platform_tick_hears_each_step_and_each_tick_on_the_thread_that_reaches_them() {
        fn record(at: &'static str) {
            TICKED.with(|ticked| ticked.borrow_mut().push(at));
        }
        // One tick per process: another test may have set the same one first.
        let _ = super::startup::set_tick(record);
        assert!(
            !super::startup::set_tick(|_| {}),
            "a second tick is refused"
        );
        TICKED.with(|ticked| ticked.borrow_mut().clear());
        super::startup::tick("mods.verify");
        drop(super::startup::step("core.assets"));
        let here = TICKED.with(|ticked| ticked.borrow().clone());
        assert_eq!(here, ["mods.verify", "core.assets"]);
        // A tick on another thread is not heard here.
        std::thread::spawn(|| super::startup::tick("worker"))
            .join()
            .unwrap();
        assert_eq!(TICKED.with(|ticked| ticked.borrow().len()), 2);
    }

    /// Spans on for every thread ([`super::enable`]) is process-wide: a test that turns them on
    /// would make another, run beside it, record what it expects left out. Those tests take
    /// this lock.
    fn spans_switch() -> MutexGuard<'static, ()> {
        static SWITCH: Mutex<()> = Mutex::new(());
        SWITCH.lock().unwrap_or_else(|e| e.into_inner())
    }

    /// Spans on without CPU time keep their wall time and leave the CPU time unmeasured.
    #[test]
    fn wall_only_spans_leave_cpu_unmeasured() {
        let _switch = spans_switch();
        super::take_raw();
        super::enable_with(true, false);
        super::time("wall_only", || ());
        super::enable(true);
        super::time("with_cpu", || ());
        super::enable(false);
        let spans = super::take_raw();
        assert_eq!(spans.len(), 2);
        assert_eq!(spans[0].cpu_ms, None);
        assert_eq!(spans[1].cpu_ms.is_some(), super::thread_cpu().is_some());
    }

    /// Samples taken inside a named span carry its id, with spans off, and the span is left after it.
    #[cfg(target_os = "linux")]
    #[test]
    fn samples_inside_a_span_carry_its_id() {
        use horizon_threads::{sampler, work};
        let (inside, after) = std::thread::spawn(|| {
            assert!(sampler::sampled_thread("spans-id-test"));
            let config = sampler::Config {
                hz: 1000,
                ..Default::default()
            };
            let mut session = sampler::start(config, |n| n == "spans-id-test").unwrap();
            // Runs until it has its samples: a shared runner loses timer ticks, so a fixed CPU time can bring too few.
            let mut sampled = || {
                let started = std::time::Instant::now();
                let mut spans = Vec::new();
                session.drain(|_, _| {}); // from before this section
                while spans.len() < 8 {
                    let waited = started.elapsed().as_secs();
                    assert!(waited < 60, "{} samples in a minute", spans.len());
                    session.drain(|_, r| spans.push(r.ctx.span));
                }
                spans
            };
            let inside = super::time("spans_id_test_named", &mut sampled);
            assert_eq!(sampler::span(), 0);
            (inside, sampled())
        })
        .join()
        .unwrap();
        let named = |s: &u16| work::name(work::Space::Span, *s) == Some("spans_id_test_named");
        assert!(inside.iter().all(named), "inside the span: {inside:?}");
        assert!(after.iter().all(|s| *s == 0), "after the span: {after:?}");
    }

    /// A slow tick's notes are its slowest steps, slowest first; short steps and steps on a
    /// thread that records no spans leave none.
    #[test]
    fn notes_keep_the_slowest_steps() {
        let _switch = spans_switch();
        super::record_here(false);
        super::note(500.0, || "unrecorded".into());
        assert!(super::take_notes().is_empty());
        super::record_here(true);
        for (ms, what) in [
            (12.0, "a"),
            (900.0, "b"),
            (3.0, "short"),
            (40.0, "c"),
            (11.0, "d"),
            (60.0, "e"),
        ] {
            super::note(ms, || what.into());
        }
        let notes: Vec<(f32, String)> = super::take_notes();
        super::record_here(false);
        let names: Vec<&str> = notes.iter().map(|(_, w)| w.as_str()).collect();
        assert_eq!(names, ["b", "e", "c"]);
        assert!(super::take_notes().is_empty(), "taking them clears them");
    }

    /// Spans of one name add up, the slowest first; a span that waited keeps its small CPU time.
    #[test]
    fn spans_sum_by_name_and_show_waits() {
        super::SPANS.with(|s| {
            s.borrow_mut().extend([
                Span {
                    name: "tick",
                    ms: 2.0,
                    cpu_ms: Some(2.0),
                    depth: 0,
                },
                Span {
                    name: "submit",
                    ms: 30.0,
                    cpu_ms: Some(0.2),
                    depth: 0,
                },
                Span {
                    name: "tick",
                    ms: 3.0,
                    cpu_ms: Some(2.9),
                    depth: 0,
                },
                Span {
                    name: "hud",
                    ms: 0.3,
                    cpu_ms: Some(0.3),
                    depth: 0,
                },
            ]);
        });
        let spans = super::take();
        assert_eq!(
            spans[0],
            Span {
                name: "submit",
                ms: 30.0,
                cpu_ms: Some(0.2),
                depth: 0,
            }
        );
        assert_eq!((spans[1].name, spans[1].ms), ("tick", 5.0));
        assert!(super::take().is_empty());
    }

    /// Unmeasured spans stay `None` through `Guard`, `Laps`, and `merge`, distinct from measured
    /// `0.0`; mixing measured and unmeasured spans sums only the measured values.
    #[test]
    fn unmeasured_cpu_stays_none_and_distinct_from_zero() {
        let _switch = spans_switch();
        super::enable(false);
        std::thread::spawn(|| {
            super::record_here(true);
            super::time("guarded_wait", || {
                std::thread::sleep(std::time::Duration::from_millis(2));
            });
            let mut laps = super::laps();
            std::thread::sleep(std::time::Duration::from_millis(2));
            laps.lap("lap_wait");
            let raw = super::take_raw();
            assert_eq!(raw.len(), 2);
            assert!(raw[0].ms >= 2.0 && raw[0].cpu_ms.is_none(), "{:?}", raw[0]);
            assert!(raw[1].ms >= 2.0 && raw[1].cpu_ms.is_none(), "{:?}", raw[1]);
        })
        .join()
        .unwrap();

        let merged = super::merge(&[
            Span {
                name: "unmeasured",
                ms: 5.0,
                cpu_ms: None,
                depth: 0,
            },
            Span {
                name: "unmeasured",
                ms: 3.0,
                cpu_ms: None,
                depth: 0,
            },
            Span {
                name: "zero_cpu",
                ms: 10.0,
                cpu_ms: Some(0.0),
                depth: 0,
            },
            Span {
                name: "zero_cpu",
                ms: 4.0,
                cpu_ms: Some(0.0),
                depth: 0,
            },
            Span {
                name: "mixed",
                ms: 6.0,
                cpu_ms: None,
                depth: 0,
            },
            Span {
                name: "mixed",
                ms: 4.0,
                cpu_ms: Some(2.5),
                depth: 0,
            },
            Span {
                name: "mixed",
                ms: 2.0,
                cpu_ms: None,
                depth: 0,
            },
        ]);
        let by_name = |name| merged.iter().find(|s| s.name == name).unwrap();
        assert_eq!(
            (by_name("zero_cpu").ms, by_name("zero_cpu").cpu_ms),
            (14.0, Some(0.0))
        );
        assert_eq!(
            (by_name("mixed").ms, by_name("mixed").cpu_ms),
            (12.0, Some(2.5))
        );
        assert_eq!(
            (by_name("unmeasured").ms, by_name("unmeasured").cpu_ms),
            (8.0, None)
        );
    }

    /// A thread that records on its own keeps its spans with spans off, each with how many
    /// spans it ran inside, after them.
    #[test]
    fn a_recording_thread_keeps_its_spans_and_their_nesting() {
        std::thread::spawn(|| {
            super::record_here(true);
            super::time("tick", || {
                super::time("tick_mobs", || ());
                super::time("tick_items", || ());
            });
            super::time("renderer", || ());
            let raw = super::take_raw();
            let seen: Vec<_> = raw.iter().map(|s| (s.name, s.depth)).collect();
            assert_eq!(
                seen,
                [
                    ("tick_mobs", 1),
                    ("tick_items", 1),
                    ("tick", 0),
                    ("renderer", 0)
                ]
            );
        })
        .join()
        .unwrap();
    }

    /// A guarded span ends on every way out of its step, an early return's too, and holds the
    /// spans that ran inside it until then; the next span outside it is back at its depth.
    #[test]
    fn a_guarded_span_ends_where_its_step_returns() {
        fn step(early: bool) -> u32 {
            let _span = super::guard("use_block");
            super::time("open_loot", || ());
            if early {
                return 1;
            }
            super::time("open_maps", || ());
            2
        }
        std::thread::spawn(|| {
            super::record_here(true);
            assert_eq!(step(true), 1);
            assert_eq!(step(false), 2);
            super::time("use_item", || ());
            let raw = super::take_raw();
            let seen: Vec<_> = raw.iter().map(|s| (s.name, s.depth)).collect();
            assert_eq!(
                seen,
                [
                    ("open_loot", 1),
                    ("use_block", 0),
                    ("open_loot", 1),
                    ("open_maps", 1),
                    ("use_block", 0),
                    ("use_item", 0)
                ]
            );
        })
        .join()
        .unwrap();
    }

    /// A slow frame is put down to the slowest outer span, then to the span inside it that took
    /// at least half of it; repeated spans (several ticks a frame) add up.
    #[test]
    fn a_frame_is_put_down_to_the_step_that_took_most_of_it() {
        let span = |name, ms, depth| Span {
            name,
            ms,
            cpu_ms: Some(ms),
            depth,
        };
        let frame = [
            span("tick_mobs", 90.0, 1),
            span("tick_items", 5.0, 1),
            span("tick", 100.0, 0),
            span("tick_mobs", 90.0, 1),
            span("tick", 100.0, 0),
            span("r_uploads", 120.0, 1),
            span("renderer", 150.0, 0),
        ];
        assert_eq!(
            super::culprit(&frame),
            Some(("tick/tick_mobs".to_owned(), 180.0))
        );
        // Spread over many steps: the outer span alone.
        let spread = [
            span("tick_mobs", 40.0, 1),
            span("tick_items", 40.0, 1),
            span("tick", 300.0, 0),
        ];
        assert_eq!(super::culprit(&spread), Some(("tick".to_owned(), 300.0)));
        assert_eq!(super::culprit(&[]), None);
    }

    /// Laps record the steps between them while spans are on, and nothing while off.
    #[test]
    fn laps_time_consecutive_steps() {
        let _switch = spans_switch();
        let _ = super::take();
        let mut off = super::laps();
        off.lap("unseen");
        super::enable(true);
        let mut laps = super::laps();
        std::thread::sleep(std::time::Duration::from_millis(2));
        laps.lap("first");
        laps.lap("second");
        super::enable(false);
        off.lap("still unseen");
        let spans = super::take();
        let names: Vec<_> = spans.iter().map(|s| s.name).collect();
        assert_eq!(names, ["first", "second"]);
        assert!(spans[0].ms >= 2.0);
    }

    /// A span that ran during a lap belongs inside that lap, and not inside the next one.
    #[test]
    fn a_span_during_a_lap_nests_under_that_lap() {
        let _switch = spans_switch();
        let _ = super::take_raw();
        super::enable(true);
        let mut laps = super::laps();
        super::time("inner", || {});
        laps.lap("first");
        laps.lap("second");
        super::enable(false);
        let spans = super::take_raw();
        let depths: Vec<_> = spans.iter().map(|s| (s.name, s.depth)).collect();
        assert_eq!(depths, [("inner", 1), ("first", 0), ("second", 0)]);
    }

    /// A skipped stretch is left out: the span timed in it stays beside the laps, and the next
    /// lap times only what follows it.
    #[test]
    fn a_skip_leaves_out_a_step_timed_on_its_own() {
        let _switch = spans_switch();
        let _ = super::take_raw();
        super::enable(true);
        let mut laps = super::laps();
        laps.lap("before");
        super::time("own", || {
            std::thread::sleep(std::time::Duration::from_millis(5))
        });
        laps.skip();
        laps.lap("after");
        super::enable(false);
        let spans = super::take_raw();
        let depths: Vec<_> = spans.iter().map(|s| (s.name, s.depth)).collect();
        assert_eq!(depths, [("before", 0), ("own", 0), ("after", 0)]);
        assert!(spans[2].ms < 5.0, "{:?}", spans[2]);
        // Off, a skip reads nothing.
        let mut off = super::laps();
        off.skip();
        off.lap("unseen");
        assert!(super::take_raw().is_empty());
    }

    /// A step timed by its caller is recorded inside the span open now, and not at all while
    /// spans are off.
    #[test]
    fn a_recorded_step_sits_inside_the_open_span() {
        let _switch = spans_switch();
        let _ = super::take_raw();
        super::record_inside("unseen", 1.0, Some(1.0));
        super::enable(true);
        super::time("outer", || super::record_inside("Attack", 3.0, Some(2.5)));
        super::enable(false);
        let spans = super::take_raw();
        let rows: Vec<_> = spans.iter().map(|s| (s.name, s.depth)).collect();
        assert_eq!(rows, [("Attack", 1), ("outer", 0)]);
        assert_eq!((spans[0].ms, spans[0].cpu_ms), (3.0, Some(2.5)));
    }

    /// The thread's CPU clock moves with work done on it, not with time
    /// spent asleep.
    #[cfg(any(unix, all(windows, target_arch = "x86_64")))]
    #[test]
    fn thread_cpu_counts_work_not_sleep() {
        let start = super::thread_cpu().unwrap();
        std::thread::sleep(std::time::Duration::from_millis(50));
        let slept = super::thread_cpu().unwrap() - start;
        // Busy until the clock shows 10 ms of work (a loaded machine gives
        // the thread less than its wall time).
        let mut x = 0u64;
        let busy = std::time::Instant::now();
        let worked = loop {
            x = std::hint::black_box(x.wrapping_mul(31).wrapping_add(7));
            let worked = super::thread_cpu().unwrap() - start - slept;
            if worked.as_millis() >= 10 || busy.elapsed().as_secs() >= 10 {
                break worked;
            }
        };
        assert!(slept.as_millis() < 25, "{slept:?} while asleep");
        assert!(worked.as_millis() >= 10, "{worked:?} while busy");
    }

    #[test]
    fn a_span_never_ends_after_the_one_it_ran_inside() {
        use super::timeline;
        use std::time::{Duration, Instant};
        let _switch = spans_switch();
        let origin = Instant::now();
        assert!(timeline::start(origin));
        std::thread::Builder::new()
            .name("tl-round".into())
            .spawn(move || {
                // Parent and child end together, the child starting at every part of a microsecond.
                let at = |ns| origin + Duration::from_nanos(ns);
                for start in 1_000..2_000 {
                    timeline::span("child", at(start), at(6_200) - at(start), 1);
                    timeline::span("parent", at(700), at(6_200) - at(700), 0);
                }
            })
            .unwrap()
            .join()
            .unwrap();
        let mut threads = timeline::finish();
        threads.retain(|t| t.thread == "tl-round");
        let [thread] = &threads[..] else {
            panic!("{} threads", threads.len());
        };
        assert_eq!(thread.events.len(), 2_000);
        for pair in thread.events.chunks(2) {
            let [child, parent] = pair else {
                unreachable!()
            };
            let end = |e: &timeline::Event| e.start_us + u64::from(e.dur_us);
            assert!(end(child) <= end(parent), "{child:?} {parent:?}");
        }
    }

    /// Each thread's finished spans reach the timeline with their depth and nesting in time; threads alive together under one name get labels of their own, ones after another share a lane.
    #[test]
    fn the_timeline_keeps_each_threads_spans_with_their_depth_and_place_in_time() {
        use super::timeline;
        use std::sync::{Arc, Barrier};
        use std::time::{Duration, Instant};
        let _switch = spans_switch();
        assert!(timeline::start(Instant::now()));
        assert!(
            !timeline::start(Instant::now()),
            "the process has one timeline"
        );
        let spawn = |name: &str, alive_with: Option<Arc<Barrier>>| {
            std::thread::Builder::new()
                .name(name.into())
                .spawn(move || {
                    super::time("outer", || {
                        std::thread::sleep(Duration::from_millis(4));
                        super::time("inner", || std::thread::sleep(Duration::from_millis(3)));
                    });
                    if let Some(barrier) = alive_with {
                        barrier.wait();
                    }
                })
                .unwrap()
        };
        spawn("tl-solo", None).join().unwrap();
        let together = Arc::new(Barrier::new(2));
        let twins = [
            spawn("tl-twin", Some(together.clone())),
            spawn("tl-twin", Some(together)),
        ];
        for twin in twins {
            twin.join().unwrap();
        }
        spawn("tl-seq", None).join().unwrap();
        spawn("tl-seq", None).join().unwrap();
        let mut threads = timeline::finish();
        threads.retain(|t| t.thread.starts_with("tl-"));
        threads.sort_by(|a, b| a.thread.cmp(&b.thread));
        let labels: Vec<_> = threads.iter().map(|t| t.thread.as_str()).collect();
        assert_eq!(labels, ["tl-seq", "tl-solo", "tl-twin", "tl-twin #2"]);
        for thread in &threads {
            let runs = if thread.thread == "tl-seq" { 2 } else { 1 };
            assert_eq!(thread.events.len(), 2 * runs, "{thread:?}");
            for pair in thread.events.chunks(2) {
                let [inner, outer] = pair else { unreachable!() };
                assert_eq!((inner.name, inner.depth), ("inner", 1));
                assert_eq!((outer.name, outer.depth), ("outer", 0));
                assert!(
                    inner.dur_us >= 3_000 && outer.dur_us >= 7_000,
                    "{inner:?} {outer:?}"
                );
                assert!(inner.start_us >= outer.start_us + 4_000);
                assert!(
                    inner.start_us + u64::from(inner.dur_us)
                        <= outer.start_us + u64::from(outer.dur_us)
                );
            }
        }
        let seq = threads.iter().find(|t| t.thread == "tl-seq").unwrap();
        assert!(seq.events[2].start_us >= seq.events[1].start_us + u64::from(seq.events[1].dur_us));

        spawn("tl-after", None).join().unwrap();
        assert!(
            timeline::drain().is_empty(),
            "a stopped timeline records nothing"
        );
    }

    /// One budget holds the whole capture, however many threads record: spans past it are
    /// dropped whichever thread ends them, a drain frees it again, and threads past the cap get
    /// no buffer.
    #[test]
    fn a_timeline_holds_one_budget_of_spans_and_threads_for_the_whole_capture() {
        use super::timeline;
        use std::time::Instant;
        let _switch = spans_switch();
        assert!(timeline::start(Instant::now()));
        let record = |name: String, spans: usize| {
            std::thread::Builder::new()
                .name(name)
                .spawn(move || (0..spans).for_each(|_| super::time("budget", || ())))
                .unwrap()
                .join()
                .unwrap()
        };
        let ours = |threads: &[timeline::ThreadEvents], prefix: &str| -> Vec<usize> {
            threads
                .iter()
                .filter(|t| t.thread.starts_with(prefix))
                .map(|t| t.events.len())
                .collect()
        };
        for i in 0..4 {
            record(format!("budget-{i}"), timeline::RUN_EVENTS_MAX / 2);
        }
        let held = ours(&timeline::drain(), "budget-");
        assert!(
            held.iter().sum::<usize>() <= timeline::RUN_EVENTS_MAX,
            "{held:?}"
        );
        assert!(
            held.len() < 4,
            "the last threads found the budget spent: {held:?}"
        );
        record("again-0".into(), 1);
        for i in 0..timeline::RUN_THREADS_MAX {
            record(format!("lane-{i}"), 1);
        }
        let threads = timeline::finish();
        assert_eq!(ours(&threads, "again-"), [1], "the drain freed the budget");
        assert!(threads.len() <= timeline::RUN_THREADS_MAX);
        assert!(ours(&threads, "lane-").len() < timeline::RUN_THREADS_MAX);
    }
}
