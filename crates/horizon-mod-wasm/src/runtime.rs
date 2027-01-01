//! Sandboxed core-wasm transport. One lock, memory and poison flag per dependency group.
//! Ordinary refusals leave the group running. Faults, native unwinds and a failed
//! prepared release poison it, since the guest may still own retained state.
//! The preallocated call path adds an Arc increment/decrement per call, without
//! allocating on success. Diagnostic keys are built and checked only on refusal.
#[cfg(all(test, feature = "test-copy-probe"))]
#[path = "equip_scope_tests.rs"]
mod equip_scope_tests;
#[cfg(test)]
#[path = "runtime_tests.rs"]
mod runtime_tests;
#[cfg(test)]
#[path = "threads_tests.rs"]
mod threads_tests;
use crate::{
    Refusal,
    boundary::{Cx, Frame, serve},
    link::{Group, Layout, Member},
};
use mod_api::{
    HookId,
    wire::{Id, Reader, WireError, Writer},
};
use std::{
    cell::Cell,
    sync::{
        Arc, Condvar, Mutex, Weak,
        atomic::{AtomicBool, AtomicUsize, Ordering},
    },
    time::{Duration, Instant},
};
use wasmtime::{
    AsContextMut, Caller, Engine, Extern, Func, Memory, Store, StoreContextMut, TypedFunc,
};

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum CallClass {
    Load,
    Hook,
    Worker,
    Callback,
}

/// A group's linear memory when none of its mods declares one (`wasm_memory_mib`): 1 GiB.
pub(crate) const DEFAULT_GROUP_MEMORY_MIB: u32 = 1024;
/// What the host copies of a guest's log line, its level byte and length prefix included: the
/// rest is dropped, so a guest cannot make the host copy and log its whole memory.
const MAX_LOG_INPUT: usize = 5 + 4096;

/// The guest's reason for a refusal, from its reply at the start of `reply` (a length and the
/// text). Cut like a log line: the length is the guest's, so it could name its whole memory. A
/// cut reason ends at a whole character and says so with `…`.
fn refusal_reason(reply: &[u8]) -> String {
    const MOST: usize = MAX_LOG_INPUT - 5;
    let Some((length, text)) = reply.split_first_chunk::<4>() else {
        return "refused".into();
    };
    let length = u32::from_le_bytes(*length) as usize;
    let length = length.min(text.len());
    // Malformed bytes grow into longer replacement characters: the limit is on the text they make.
    let mut said = String::from_utf8_lossy(&text[..length.min(MOST + 1)]).into_owned();
    if said.len() > MOST {
        said.truncate(said.floor_char_boundary(MOST - '…'.len_utf8()));
        said.push('…');
    }
    said
}

/// Decodes a `HOST_LOG` payload into its level and text: a leading level byte (1..=5) marks
/// this game's guests'; a bare string is what they sent before it, logged at error. A length
/// field matching the payload confirms the level byte, so a legacy string whose length low
/// byte happens to be 1..=5 is not mistaken for one. A truncated line keeps its head as
/// best-effort text at error level.
pub(crate) fn host_log_line(
    input: &[u8],
    truncated: bool,
) -> Result<(log::Level, String), wasmtime::Error> {
    let levelled = input.first().is_some_and(|b| (1..=5).contains(b))
        && (truncated
            || input.len() >= 5
                && u32::from_le_bytes(input[1..5].try_into().expect("a fixed-size slice"))
                    as usize
                    == input.len() - 5);
    let (level, head) = if levelled {
        (input[0], &input[1..])
    } else {
        (1, input)
    };
    if truncated {
        // Only the head was copied: keep what of it is text, as the line is best-effort.
        let text = head.get(4..).unwrap_or_default();
        let text = String::from_utf8_lossy(text);
        return Ok((
            log::Level::Error,
            format!("{} ... (truncated)", text.trim_end_matches('\u{FFFD}')),
        ));
    }
    let mut reader = Reader::new(head);
    let message: String = reader.take()?;
    if !reader.rest().is_empty() {
        return Err(WireError::Trailing.into());
    }
    Ok((
        match level {
            1 => log::Level::Error,
            2 => log::Level::Warn,
            3 => log::Level::Info,
            4 => log::Level::Debug,
            _ => log::Level::Trace,
        },
        message,
    ))
}
/// The function table's ceiling: references, a pointer each.
const TABLE_ELEMENTS: usize = 1 << 20;

/// A group's ceilings. The memory limit is a ceiling, not committed memory: past it, or past what
/// the system gives, `memory.grow` answers -1 inside the guest and the call goes on.
pub(crate) struct Limits {
    /// The group's mods, for the log.
    group: Arc<str>,
    memory: usize,
    /// The size the last allowed `memory.grow` asked for, until the system grants or refuses it.
    allowed_growth: usize,
    /// The size the last refused `memory.grow` asked for, and whether the system (not the limit)
    /// refused it, for the reason of a call that then failed.
    refused_growth: Option<(usize, bool)>,
    /// Whether the log already named this group's limit, so a guest at its limit logs once.
    warned: bool,
}
impl Limits {
    pub(crate) fn new(group: Arc<str>, memory_mib: u32) -> Self {
        Self {
            group,
            memory: usize::try_from(u64::from(memory_mib) << 20).unwrap_or(usize::MAX),
            allowed_growth: 0,
            refused_growth: None,
            warned: false,
        }
    }
}
impl wasmtime::ResourceLimiter for Limits {
    fn memory_growing(
        &mut self,
        _current: usize,
        desired: usize,
        maximum: Option<usize>,
    ) -> wasmtime::Result<bool> {
        if desired <= self.memory && maximum.is_none_or(|maximum| desired <= maximum) {
            self.allowed_growth = desired;
            return Ok(true);
        }
        self.refused_growth = Some((desired, false));
        if !std::mem::replace(&mut self.warned, true) {
            log::warn!(
                "wasm group {}: memory.grow to {} MiB refused at the group's limit of {} MiB",
                self.group,
                desired >> 20,
                self.memory >> 20
            );
        }
        Ok(false)
    }
    fn memory_grow_failed(&mut self, error: wasmtime::Error) -> wasmtime::Result<()> {
        self.refused_growth = Some((self.allowed_growth, true));
        log::warn!(
            "wasm group {}: the system refused memory.grow below the group's limit of {} MiB: {error:#}",
            self.group,
            self.memory >> 20
        );
        Ok(())
    }
    fn table_growing(
        &mut self,
        _current: usize,
        desired: usize,
        maximum: Option<usize>,
    ) -> wasmtime::Result<bool> {
        Ok(desired <= TABLE_ELEMENTS && maximum.is_none_or(|maximum| desired <= maximum))
    }
}

pub(crate) struct State {
    limits: Limits,
    cx: Box<Cx>,
    memory: Option<Memory>,
    replies: Vec<Writer>,
    inputs: Vec<Writer>,
    outputs: Vec<Vec<u8>>,
    imports: Vec<Vec<u8>>,
    depth: usize,
    path: Vec<(Arc<str>, u32)>,
    refusals: std::collections::HashSet<String>,
    /// The revision of the wire form (`mod_api::wire::REVISION`) the group was built with.
    revision: u32,
    epoch_budget: u64,
    call_cpu_start: Option<std::time::Duration>,
    call_wall_start: Option<std::time::Instant>,
    group: usize,
    lending: Arc<AtomicUsize>,
}
// SAFETY: frames contain borrowed native objects only while the group mutex is held.
// They are pushed and popped synchronously on that thread; callbacks borrow the same
// locked store through a thread-local loan. The module pointer borrows call()'s self
// under the same scope. Between threads the frame stack is empty and module is null.
unsafe impl Send for State {}
impl State {
    pub(crate) fn new(limits: Limits) -> Self {
        Self {
            limits,
            cx: Box::default(),
            memory: None,
            replies: Vec::new(),
            inputs: Vec::new(),
            outputs: Vec::new(),
            imports: Vec::new(),
            depth: 0,
            path: Vec::with_capacity(64),
            refusals: Default::default(),
            revision: mod_api::wire::REVISION,
            epoch_budget: 0,
            call_cpu_start: None,
            call_wall_start: None,
            group: 0,
            lending: Arc::default(),
        }
    }
}

/// Explicit engine settings; the remaining defaults are covered by Wasmtime compatibility.
pub(crate) const ENGINE_CONFIG: (&str, bool) = ("epoch_interruption", true);

/// Wasm threads stay off: Wasmtime's `threads` feature is compiled in, which turns the proposal on
/// by default, but no mod may define or import shared memory or run an atomic instruction. Pulley
/// has no shared memory either way.
pub(crate) const THREADS: [(&str, bool); 2] = [("wasm_threads", false), ("shared_memory", false)];

/// Every engine that compiles or runs mod code, tests included, takes [`THREADS`] from here.
pub(crate) fn without_threads(config: &mut wasmtime::Config) -> &mut wasmtime::Config {
    config
        .wasm_threads(THREADS[0].1)
        .shared_memory(THREADS[1].1)
}

/// Wasmtime's other defaults with [`THREADS`]: for tests that need no epoch deadlines.
#[cfg(test)]
pub(crate) fn test_engine() -> Engine {
    Engine::new(without_threads(&mut wasmtime::Config::new())).unwrap()
}

/// The settings of the engine mods run on, without its epoch ticker.
pub(crate) fn engine_config() -> wasmtime::Config {
    let mut config = wasmtime::Config::new();
    without_threads(&mut config);
    // iOS forbids runtime executable code generation (W^X / JIT) on physical
    // devices; target Pulley bytecode (already compiled into wasmtime).
    // Physical iOS also rejects Wasmtime's default 4 GiB virtual memory
    // reservation per linear memory with ENOMEM (os error 12), and Pulley's
    // interpreter eagerly allocates `max_wasm_stack` per Store (128 MiB x 49
    // mods OOMs `Store::new`).
    #[cfg(target_os = "ios")]
    let max_wasm_stack = 2 * 1024 * 1024;
    #[cfg(not(target_os = "ios"))]
    let max_wasm_stack = horizon_guest_stack::GUEST_STACK_BYTES;
    #[cfg(target_os = "ios")]
    {
        config
            .target("pulley64")
            .expect("wasmtime pulley64 target is enabled");
        config.signals_based_traps(false);
        config.memory_reservation(0);
        config.memory_guard_size(0);
        config.memory_reservation_for_growth(1 << 20);
        config.memory_may_move(true);
    }
    config.epoch_interruption(ENGINE_CONFIG.1);
    config.max_wasm_stack(max_wasm_stack);
    // Wasmtime validates this bound even for synchronous engines. No async
    // support or fiber execution is enabled by setting its size.
    config.async_stack_size(max_wasm_stack + horizon_guest_stack::HOST_HEADROOM);
    config
}

struct EpochState {
    started: bool,
    #[cfg(test)]
    stopped: bool,
    engines: Vec<wasmtime::EngineWeak>,
    active_calls: usize,
    /// Whether the ticker waits for [`EpochTicker::enter`] to wake it.
    parked: bool,
    #[cfg(test)]
    ticks: u64,
}

/// Shared epoch ticker for all Wasm engines: ticks every 1 ms, only while at least one
/// [`EpochCallGuard`] is live, and parks on a condvar once none was for [`IDLE_TICKS`]. Calls come
/// by the hundred per tick and frame and last microseconds: waking the ticker at the start and end
/// of each cost more than many of the calls.
struct EpochTicker {
    state: Mutex<EpochState>,
    wake: Condvar,
}

/// How many 1 ms rounds without a guest call the ticker stays up for before it parks.
const IDLE_TICKS: u32 = 50;

static EPOCH_TICKER: EpochTicker = EpochTicker::new();

impl EpochTicker {
    const fn new() -> Self {
        Self {
            state: Mutex::new(EpochState {
                started: false,
                #[cfg(test)]
                stopped: false,
                engines: Vec::new(),
                active_calls: 0,
                parked: false,
                #[cfg(test)]
                ticks: 0,
            }),
            wake: Condvar::new(),
        }
    }

    fn register(&'static self, engine: &Engine) -> std::io::Result<()> {
        let mut state = self.state.lock().unwrap_or_else(|e| e.into_inner());
        state.engines.retain(|weak| weak.upgrade().is_some());
        state.engines.push(engine.weak());
        if !state.started {
            std::thread::Builder::new()
                .name("wasm epoch".into())
                .spawn(move || self.run())?;
            state.started = true;
        }
        Ok(())
    }

    fn run(&self) {
        let mut state = self.state.lock().unwrap_or_else(|e| e.into_inner());
        let mut idle = 0;
        loop {
            if state.active_calls > 0 {
                idle = 0;
            } else if idle < IDLE_TICKS {
                idle += 1;
            } else {
                state.parked = true;
                while state.active_calls == 0 {
                    #[cfg(test)]
                    if state.stopped {
                        return;
                    }
                    state = self.wake.wait(state).unwrap_or_else(|e| e.into_inner());
                }
                state.parked = false;
                idle = 0;
            }
            let deadline = Instant::now() + Duration::from_millis(1);
            while let Some(remaining) = deadline.checked_duration_since(Instant::now()) {
                #[cfg(test)]
                if state.stopped {
                    return;
                }
                if remaining.is_zero() {
                    break;
                }
                state = self
                    .wake
                    .wait_timeout(state, remaining)
                    .unwrap_or_else(|e| e.into_inner())
                    .0;
            }
            #[cfg(test)]
            if state.stopped {
                return;
            }
            if state.active_calls == 0 {
                continue;
            }
            state.engines.retain(|weak| {
                let Some(engine) = weak.upgrade() else {
                    return false;
                };
                engine.increment_epoch();
                true
            });
            #[cfg(test)]
            {
                state.ticks = state.ticks.wrapping_add(1);
            }
        }
    }

    fn enter(&self) -> EpochCallGuard<'_> {
        let mut state = self.state.lock().unwrap_or_else(|e| e.into_inner());
        state.active_calls += 1;
        if state.parked {
            self.wake.notify_one();
        }
        EpochCallGuard { ticker: self }
    }

    #[cfg(test)]
    fn ticks(&self) -> u64 {
        self.state.lock().unwrap_or_else(|e| e.into_inner()).ticks
    }

    #[cfg(test)]
    fn stop(&self) {
        let mut state = self.state.lock().unwrap_or_else(|e| e.into_inner());
        state.stopped = true;
        self.wake.notify_one();
    }
}

struct EpochCallGuard<'a> {
    ticker: &'a EpochTicker,
}

impl Drop for EpochCallGuard<'_> {
    fn drop(&mut self) {
        let mut state = self.ticker.state.lock().unwrap_or_else(|e| e.into_inner());
        state.active_calls -= 1;
    }
}

pub(crate) fn engine() -> wasmtime::Result<Engine> {
    let config = engine_config();
    let engine = Engine::new(&config)?;
    EPOCH_TICKER.register(&engine)?;
    Ok(engine)
}

struct Releases<T> {
    pending: AtomicBool,
    entries: Mutex<Vec<T>>,
}
impl<T> Default for Releases<T> {
    fn default() -> Self {
        Self {
            pending: AtomicBool::new(false),
            entries: Mutex::new(Vec::new()),
        }
    }
}
impl<T> Releases<T> {
    fn push(&self, entry: T) {
        let mut entries = self.entries.lock().unwrap_or_else(|e| e.into_inner());
        entries.push(entry);
        self.pending.store(true, Ordering::Release);
    }
    fn take(&self) -> Vec<T> {
        // A plain load first: the uncontended call path stays read-only.
        if !self.pending.load(Ordering::Acquire) || !self.pending.swap(false, Ordering::AcqRel) {
            return Vec::new();
        }
        // A racing push either joins this drain or leaves pending set for the next
        // call. At worst the next call locks an empty queue; no release is lost.
        std::mem::take(&mut *self.entries.lock().unwrap_or_else(|e| e.into_inner()))
    }
}

enum Busy {
    Refused,
    Payload(mod_api::PayloadBusy),
}

enum CallMode {
    Ordinary(CallClass),
    Payload,
}

// Names are resolved once, outside dispatch. A contended payload only clones Arcs.
static EXPORT_NAMES: std::sync::LazyLock<std::collections::HashMap<u32, Arc<str>>> =
    std::sync::LazyLock::new(|| {
        crate::boundary::EXPORT_NAMES
            .iter()
            .map(|&(id, name)| (id, Arc::from(name)))
            .collect()
    });
static OUTSIDE_GUEST: std::sync::LazyLock<mod_api::PayloadBusy> =
    std::sync::LazyLock::new(|| mod_api::PayloadBusy {
        owner: Arc::from("<outside guest>"),
        export: Arc::from("<unknown export>"),
        thread: Arc::from("<unknown thread>"),
        held_millis: 0,
    });

/// Waits a moment for another thread's call to leave a group; `since` is when the wait began.
/// The server's tick and the frame share a mod's group and most calls last microseconds, so a
/// sleep of a whole millisecond, once per contended call, stretched both many times over. Only a
/// call that turns out long is slept on.
fn await_turn(since: Instant) {
    let waited = since.elapsed();
    if waited < Duration::from_micros(20) {
        for _ in 0..32 {
            std::hint::spin_loop();
        }
    } else if waited < Duration::from_micros(200) {
        std::thread::yield_now();
    } else if waited < Duration::from_millis(5) {
        std::thread::sleep(Duration::from_micros(100));
    } else {
        std::thread::sleep(Duration::from_millis(1));
    }
}

struct Running {
    group: Mutex<Group<State>>,
    poisoned: AtomicBool,
    lending: Arc<AtomicUsize>,
    /// The last top-level call to take `group`: who a refused caller waited on.
    holder: Mutex<Option<Holder>>,
}

/// A top-level call holding a group: its mod, export, thread and when it took the lock.
struct Holder {
    module: Arc<str>,
    export: u32,
    name: Arc<str>,
    thread: Arc<str>,
    since: Instant,
}

impl Holder {
    fn snapshot(&self) -> mod_api::PayloadBusy {
        mod_api::PayloadBusy {
            owner: self.module.clone(),
            export: self.name.clone(),
            thread: self.thread.clone(),
            held_millis: self.since.elapsed().as_millis().min(u128::from(u64::MAX)) as u64,
        }
    }
}

impl Running {
    /// Why a caller that waited `waited` for this group is refused, naming the call holding it.
    fn busy(holder: Option<&Holder>, waited: Duration) -> String {
        match holder {
            Some(h) => format!(
                "{}: held by mod {} export {} on thread {} for {} ms; this call waited {} ms",
                Refusal::Busy,
                h.module,
                h.export,
                h.thread,
                h.since.elapsed().as_millis(),
                waited.as_millis()
            ),
            None => format!(
                "{}: held outside a guest call; this call waited {} ms",
                Refusal::Busy,
                waited.as_millis()
            ),
        }
    }
}
thread_local! {
    /// Why this thread's last guest call answered nothing, for the caller's typed error.
    static LAST_REFUSAL: std::cell::RefCell<Option<String>> = const { std::cell::RefCell::new(None) };
    /// Cache the printable identity once per calling thread, not once per retry or entry.
    static THREAD_NAME: Arc<str> = {
        let thread = std::thread::current();
        thread.name().map_or_else(
            || format!("{:?}", thread.id()),
            |name| format!("'{name}'"),
        ).into()
    };
}
/// A test's budget for non-load calls in this process, in epoch ticks (about 1 ms each); 0 keeps
/// a hook's 100. Process-wide: the calls it covers run on the game's own threads.
pub(crate) static CALL_BUDGET: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(0);
const WALL_BACKSTOP: std::time::Duration = std::time::Duration::from_secs(5);
fn thread_cpu() -> Option<std::time::Duration> {
    #[cfg(unix)]
    {
        let ts = rustix::time::clock_gettime(rustix::time::ClockId::ThreadCPUTime);
        Some(std::time::Duration::new(
            ts.tv_sec.max(0) as u64,
            ts.tv_nsec.max(0) as u32,
        ))
    }
    #[cfg(windows)]
    {
        horizon_threads::thread_cpu()
    }
    #[cfg(not(any(unix, windows)))]
    {
        None
    }
}
/// Whether a call past its epoch deadline may continue: hook budgets count
/// thread CPU time, so a descheduled thread does not spend its budget, with a
/// wall-clock backstop that interrupts at the next guest epoch check after a
/// host call returns; it cannot end a synchronous host call while it is blocked.
/// Load budgets and platforms without a thread CPU clock keep wall-time semantics.
fn deadline_continue(
    budget: u64,
    cpu: Option<std::time::Duration>,
    wall: std::time::Duration,
) -> bool {
    let budget_ms = std::time::Duration::from_millis(budget);
    if budget == horizon_mod_runtime::MAX_GUEST_CALL_BUDGET_MILLIS {
        return wall < budget_ms;
    }
    match cpu {
        Some(cpu) => cpu < budget_ms && wall < budget_ms.max(WALL_BACKSTOP),
        None => wall < budget_ms,
    }
}
fn note(reason: String) {
    LAST_REFUSAL.with(|last| *last.borrow_mut() = Some(reason));
}
/// Why this thread's last guest call answered nothing: an epoch deadline, a trap with its
/// code, a refusal by the stack guard, the group's state or the guest's own refusal.
pub(crate) fn take_refusal() -> String {
    LAST_REFUSAL
        .with(|last| last.borrow_mut().take())
        .unwrap_or_else(|| "refused".into())
}
fn fault_reason(error: &wasmtime::Error, budget: u64, limits: &mut Limits) -> String {
    let reason = match error.downcast_ref::<wasmtime::Trap>() {
        Some(wasmtime::Trap::Interrupt) => {
            if budget == horizon_mod_runtime::MAX_GUEST_CALL_BUDGET_MILLIS {
                format!(
                    "epoch deadline: the call ran past its load budget of {budget} ms of wall time"
                )
            } else {
                format!(
                    "epoch deadline: the call ran past its budget of {budget} ms of thread CPU time or the wall-clock backstop"
                )
            }
        }
        Some(trap) => format!("{trap}"),
        None => format!("fault: {error:#}"),
    };
    match limits.refused_growth.take() {
        Some((desired, by_system)) => format!(
            "{reason}, after memory.grow to {} MiB was refused {} group {}'s limit of {} MiB",
            desired >> 20,
            if by_system {
                "by the system below"
            } else {
                "at"
            },
            limits.group,
            limits.memory >> 20
        ),
        None => reason,
    }
}
/// Logs, once a mod and case, that a list went to `module` without its values of `what`.
fn left_out(state: &mut State, module: &str, what: &str) {
    if state.refusals.insert(format!("{module} without {what}")) {
        log::warn!(
            "wasm mod {module}: `{what}` is newer than the mod, so it gets lists without it: rebuild it"
        );
    }
}

/// Only faults may leave guest state half-updated. Refusals returned normally.
#[derive(Debug)]
enum CallError {
    Refused(wasmtime::Error),
    Fault(wasmtime::Error),
    /// The call ran and answered, but its answer could not be decoded as the
    /// type the caller asked for. Kept apart from a refused call so a load
    /// refusal can describe the answer as broken, not the call as failed.
    Undecodable(WireError),
}
impl CallError {
    fn into_error(self) -> wasmtime::Error {
        match self {
            Self::Refused(error) | Self::Fault(error) => error,
            Self::Undecodable(error) => error.into(),
        }
    }
}
impl std::fmt::Display for CallError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::Refused(error) | Self::Fault(error) => write!(f, "{error:#}"),
            Self::Undecodable(error) => write!(f, "{error}"),
        }
    }
}

/// Why a load-time call produced no answer, for the refusal that names it.
/// `call` flattens both into `None` for runtime dispatch; loading keeps the
/// category so it does not tell a broken mod to rebuild as if it were outdated.
#[derive(Debug, PartialEq, Eq)]
pub(crate) enum LoadCallFailure {
    /// The call itself trapped, was refused, busy or absent. The message is why.
    Failed(String),
    /// The call answered, but the answer failed to decode. The message is the decode error.
    Undecodable(String),
}

/// How a call ended, before `call` flattens every failure to `None`.
enum CallOutcome<R> {
    Answered(R),
    Failed(String),
    Undecodable(String),
}
impl<R> CallOutcome<R> {
    fn into_option(self) -> Option<R> {
        match self {
            Self::Answered(value) => Some(value),
            Self::Failed(_) | Self::Undecodable(_) => None,
        }
    }
}
impl From<WireError> for CallError {
    fn from(error: WireError) -> Self {
        Self::Refused(error.into())
    }
}
struct PoisonOnPanic<'a>(&'a AtomicBool);
impl Drop for PoisonOnPanic<'_> {
    fn drop(&mut self) {
        if std::thread::panicking() {
            self.0.store(true, Ordering::Relaxed);
        }
    }
}
struct FrameScope {
    state: *mut State,
    previous_module: *const WasmMod,
    running: Arc<Running>,
}
impl Drop for FrameScope {
    fn drop(&mut self) {
        // SAFETY: the store is exclusively locked or lent on this thread, and its
        // boxed state remains in place until this synchronous call scope ends.
        let state = unsafe { &mut *self.state };
        state.cx.frames.pop();
        state.path.pop();
        state.cx.module = self.previous_module;
        state.depth -= 1;
        if std::thread::panicking() {
            self.running.poisoned.store(true, Ordering::Relaxed);
        }
        if state.depth == 0 && self.running.poisoned.load(Ordering::Relaxed) {
            // Detach before dropping: native destructors may call a proxy again.
            drop(std::mem::take(&mut state.cx.held));
        }
    }
}
#[derive(Clone)]
pub struct WasmMod {
    id: Arc<str>,
    running: Arc<Running>,
    input: TypedFunc<u32, u32>,
    hook: TypedFunc<u32, u64>,
    pub subscribed: &'static [Option<HookId>],
    pub(crate) listeners: &'static [mod_api::Listener],
    resources: ModuleResources,
}

#[derive(Clone)]
struct ModuleResources {
    /// Load-time subscription metadata for this member, shared with its proxies.
    client_packets: Option<Arc<[String]>>,
    /// Also available to a proxy before it borrows the group's store so it
    /// can lend only the host that this revision received.
    revision: u32,
    released: Arc<Releases<Id>>,
    prepared_releases: Arc<Releases<(u32, u32)>>,
    prepared: Arc<Mutex<crate::prepared::Slots>>,
    prepared_entries: Arc<std::collections::HashMap<u32, TypedFunc<(), u64>>>,
    subscriptions: Arc<Mutex<std::collections::HashMap<(Id, u32), &'static [Option<HookId>]>>>,
    /// The game's exports added after the mod was built, sorted: a call of one is answered
    /// as the mod not having it. Read only once the mod refused a call.
    missing: Arc<[u32]>,
    /// The mod's exports the game has since changed: never called.
    changed: Arc<ChangedExports>,
}

impl ModuleResources {
    fn slots(&self) -> std::sync::MutexGuard<'_, crate::prepared::Slots> {
        self.prepared.lock().unwrap_or_else(|e| e.into_inner())
    }
}

/// The exports of a mod built against an earlier API that the game has since changed.
#[derive(Default)]
struct ChangedExports {
    ids: Vec<u32>,
    keys: std::collections::BTreeSet<String>,
}
/// A guest object never owns the store that may itself retain that object.
#[derive(Clone)]
pub(crate) struct WeakWasmMod {
    id: Arc<str>,
    running: Weak<Running>,
    input: TypedFunc<u32, u32>,
    hook: TypedFunc<u32, u64>,
    subscribed: &'static [Option<HookId>],
    pub(crate) listeners: &'static [mod_api::Listener],
    resources: ModuleResources,
}
impl WeakWasmMod {
    pub(crate) fn wire_revision(&self) -> u32 {
        self.resources.revision
    }

    pub(crate) fn equip_instance(&self) -> usize {
        Arc::as_ptr(&self.resources.prepared) as usize
    }
    pub(crate) fn prepare(&self, bytes: &[u8]) -> Option<(u32, u32)> {
        if self
            .running
            .upgrade()
            .is_none_or(|running| running.poisoned.load(Ordering::Relaxed))
        {
            note("its group has stopped or was unloaded".into());
            return None;
        }
        if self.resources.prepared_entries.len() != 3 {
            note(
                "can_equip requires prepare_can_equip, ask_can_equip and release_can_equip exports"
                    .into(),
            );
            return None;
        }
        let token = self.resources.slots().prepare()?;
        struct Pending<'a> {
            module: &'a WeakWasmMod,
            token: (u32, u32),
            committed: bool,
        }
        impl Drop for Pending<'_> {
            fn drop(&mut self) {
                if !self.committed {
                    self.module.release(self.token.0, self.token.1);
                }
            }
        }
        let mut pending = Pending {
            module: self,
            token,
            committed: false,
        };
        let module = self.upgrade()?;
        let result = module.try_call(
            CallMode::Ordinary(CallClass::Hook),
            Frame::default(),
            crate::prepared::PREPARE,
            None,
            |w| {
                w.put(&token.0);
                w.put(&token.1);
                w.put_bytes(bytes);
            },
            |r| {
                let echoed: (u32, u32) = r.take()?;
                if echoed != token {
                    return Err(WireError::Invalid("prepared token mismatch"));
                }
                Ok(())
            },
        );
        match result {
            Ok(CallOutcome::Answered(())) => {}
            Err(_) => {
                // The guest never received the preparation.
                let mut slots = self.resources.slots();
                slots.release(token.0, token.1);
                slots.finish_release(token.0);
                pending.committed = true;
                return None;
            }
            Ok(CallOutcome::Failed(_) | CallOutcome::Undecodable(_)) => return None,
        }
        pending.committed = true;
        Some(token)
    }
    pub(crate) fn check(&self, slot: u32, generation: u32) -> bool {
        self.running
            .upgrade()
            .is_some_and(|r| !r.poisoned.load(Ordering::Relaxed))
            && self.resources.slots().check(slot, generation)
    }
    pub(crate) fn release(&self, slot: u32, generation: u32) {
        let released = self.resources.slots().release(slot, generation);
        if !released {
            return;
        }
        let Some(module) = self.upgrade() else {
            return;
        };
        if std::thread::panicking() {
            module.disable();
            return;
        }
        match module.try_call(
            CallMode::Ordinary(CallClass::Hook),
            Frame::default(),
            crate::prepared::RELEASE,
            None,
            |w| {
                w.put(&slot);
                w.put(&generation);
            },
            |r| r.take::<()>(),
        ) {
            Ok(CallOutcome::Answered(())) => module.resources.slots().finish_release(slot),
            Err(_) => self.resources.prepared_releases.push((slot, generation)),
            Ok(CallOutcome::Failed(_) | CallOutcome::Undecodable(_)) => module.disable(),
        }
    }
    /// Refusals answer unavailable without stopping the group; faults stop all members.
    pub(crate) fn call<R>(
        &self,
        class: CallClass,
        frame: Frame,
        id: u32,
        handler: Option<Id>,
        args: impl FnOnce(&mut Writer),
        reply: impl FnOnce(&mut Reader<'_>) -> Result<R, WireError>,
    ) -> Option<R> {
        self.upgrade()?.call(class, frame, id, handler, args, reply)
    }
    /// Payload ingress must retain ownership instead of waiting for a busy group.
    pub(crate) fn call_payload<R>(
        &self,
        frame: Frame,
        id: u32,
        handler: Option<Id>,
        args: impl FnOnce(&mut Writer),
        reply: impl FnOnce(&mut Reader<'_>) -> Result<R, WireError>,
    ) -> Result<Option<R>, mod_api::PayloadBusy> {
        let Some(module) = self.upgrade() else {
            return Ok(None);
        };
        match module.try_call(CallMode::Payload, frame, id, handler, args, reply) {
            Err(Busy::Payload(holder)) => Err(holder),
            Err(Busy::Refused) => Ok(None),
            Ok(outcome) => Ok(outcome.into_option()),
        }
    }

    fn upgrade(&self) -> Option<WasmMod> {
        let Some(running) = self.running.upgrade() else {
            note("the module was dropped".into());
            return None;
        };
        Some(WasmMod {
            id: self.id.clone(),
            running,
            input: self.input.clone(),
            hook: self.hook.clone(),
            subscribed: self.subscribed,
            listeners: self.listeners,
            resources: self.resources.clone(),
        })
    }
}
pub struct WasmHandler {
    pub index: Id,
    pub(crate) module: WeakWasmMod,
}
impl std::fmt::Debug for WasmHandler {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("WasmHandler")
            .field("index", &self.index)
            .finish_non_exhaustive()
    }
}
impl WasmHandler {
    pub fn new(module: &WasmMod, index: Id) -> Self {
        Self {
            index,
            module: module.downgrade(),
        }
    }
    pub fn belongs_to(&self, module: &WasmMod) -> bool {
        self.module.running.ptr_eq(&Arc::downgrade(&module.running))
    }
    pub fn subscriptions(&self, owner: &'static str, export_id: u32) -> &'static [Option<HookId>] {
        if let Some(value) = self
            .module
            .resources
            .subscriptions
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .get(&(self.index, export_id))
            .copied()
        {
            return value;
        }
        let Some(names): Option<mod_api::wire::SubscriptionAnswer> = self.module.call(
            CallClass::Callback,
            Frame::default(),
            export_id,
            Some(self.index),
            |_| {},
            |r| r.take(),
        ) else {
            return &[];
        };
        if let Some(call) = self
            .module
            .upgrade()
            .and_then(|module| module.refuse_changed(owner, &names))
        {
            note(call);
            return &[];
        }
        let value =
            crate::published_hooks::subscriptions(owner, names, self.module.wire_revision());
        self.module
            .resources
            .subscriptions
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .insert((self.index, export_id), value);
        value
    }
}
impl Drop for WasmHandler {
    fn drop(&mut self) {
        self.module
            .resources
            .subscriptions
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .retain(|(id, _), _| *id != self.index);
        self.module.resources.released.push(self.index);
    }
}

// An import lends its context only while native code runs. Removing the pointer while
// guest code executes prevents double borrowing; a nested import installs a fresh node.
thread_local! { static LENT: Cell<*const Loan> = const { Cell::new(std::ptr::null()) }; }
struct Loan {
    group: usize,
    lending: Arc<AtomicUsize>,
    context: Cell<*mut StoreContextMut<'static, State>>,
    previous: *const Loan,
}
impl Drop for Loan {
    fn drop(&mut self) {
        self.lending.fetch_sub(1, Ordering::Relaxed);
        LENT.set(self.previous);
    }
}
struct Resumed {
    loan: *const Loan,
    context: *mut StoreContextMut<'static, State>,
}
impl Resumed {
    fn take(group: usize) -> Option<Self> {
        let mut ptr = LENT.get();
        while !ptr.is_null() {
            // SAFETY: nodes live on synchronous import stacks on this thread.
            let loan = unsafe { &*ptr };
            if loan.group == group {
                let context = loan.context.replace(std::ptr::null_mut());
                return (!context.is_null()).then_some(Self { loan: ptr, context });
            }
            ptr = loan.previous;
        }
        None
    }
    fn context(&mut self) -> StoreContextMut<'_, State> {
        // SAFETY: this loan removed the context exclusively until Drop restores it.
        unsafe { &mut *self.context }.as_context_mut()
    }
}
impl Drop for Resumed {
    fn drop(&mut self) {
        unsafe { &*self.loan }.context.set(self.context);
    }
}

/// `horizon::host`: the transport's own calls, by their reserved ids. Every API call has its
/// own import, linked by name.
fn control(
    caller: Caller<'_, State>,
    id: u32,
    ptr: u32,
    len: u32,
    out: u32,
    cap: u32,
) -> wasmtime::Result<u32> {
    if id != mod_api::wire::HOST_RELEASE && id != mod_api::wire::HOST_LOG {
        return Err(wasmtime::Error::msg(format!(
            "horizon.host carries the reserved ids only, not {id}"
        )));
    }
    host(caller, id, ptr, len, out, cap)
}

/// A mod's table of the calls it was built with (`CALLS`), asked before anything else runs in it.
fn calls_of(
    store: &mut Store<State>,
    memory: Memory,
    input: &TypedFunc<u32, u32>,
    hook: &TypedFunc<u32, u64>,
) -> wasmtime::Result<crate::calls::Table> {
    input.call(&mut *store, 0)?;
    let answer = hook.call(&mut *store, mod_api::wire::CALLS)?;
    let ptr = (answer >> 32) as usize;
    let len = answer as u32;
    let data = memory.data(&*store);
    if len == mod_api::wire::REFUSED {
        return Err(wasmtime::Error::msg(refusal_reason(
            data.get(ptr..).unwrap_or_default(),
        )));
    }
    let bytes = ptr
        .checked_add(len as usize)
        .and_then(|end| data.get(ptr..end))
        .ok_or_else(|| wasmtime::Error::msg("reply outside memory"))?;
    Ok(Reader::decode(bytes)?)
}

fn host(
    mut caller: Caller<'_, State>,
    id: u32,
    ptr: u32,
    len: u32,
    out: u32,
    cap: u32,
) -> wasmtime::Result<u32> {
    let memory = caller
        .data()
        .memory
        .ok_or_else(|| wasmtime::Error::msg("host import during instantiation"))?;
    let end = (ptr as usize)
        .checked_add(len as usize)
        .ok_or_else(|| wasmtime::Error::msg("input range overflow"))?;
    let depth = caller.data().depth;
    if depth == 0 {
        return Err(wasmtime::Error::msg("host import outside a call"));
    }
    let mut input = std::mem::take(&mut caller.data_mut().imports[depth]);
    input.clear();
    let whole = memory
        .data(&caller)
        .get(ptr as usize..end)
        .ok_or_else(|| wasmtime::Error::msg("input outside memory"))?;
    let truncated = id == mod_api::wire::HOST_LOG && whole.len() > MAX_LOG_INPUT;
    input.extend_from_slice(if truncated {
        &whole[..MAX_LOG_INPUT]
    } else {
        whole
    });
    #[cfg(feature = "test-copy-probe")]
    crate::copy_probe::record(false, input.len());
    let mut reply = std::mem::take(&mut caller.data_mut().replies[depth]);
    reply.clear();
    let cx = &mut *caller.data_mut().cx as *mut Cx;
    // SAFETY: this import holds the locked/lent store; Cx stays boxed until the
    // synchronous native dispatch and any nested callbacks have returned.
    let resources = unsafe { crate::boundary::resource_scope(cx, false) };
    let mut context = caller.as_context_mut();
    let lending = context.data().lending.clone();
    lending.fetch_add(1, Ordering::Relaxed);
    let loan = Loan {
        lending,
        group: context.data().group,
        context: Cell::new((&mut context as *mut StoreContextMut<'_, State>).cast()),
        previous: LENT.get(),
    };
    LENT.set(&loan);
    let result = if id == mod_api::wire::HOST_RELEASE {
        let mut reader = Reader::new(&input);
        let id = reader.take::<Id>()?;
        if !reader.rest().is_empty() {
            return Err(WireError::Trailing.into());
        }
        unsafe { &mut *cx }
            .held
            .remove(id)
            .map(|_| ())
            .map_err(|e| wasmtime::Error::msg(format!("{e:?}")))
    } else if id == mod_api::wire::HOST_LOG {
        let (level, message) = host_log_line(&input, truncated)?;
        // Release the Cx borrow before entering a possibly reentrant logger.
        let module = unsafe { (&*cx).module.as_ref().map(|module| module.id.clone()) }
            .ok_or_else(|| wasmtime::Error::msg("no calling module"))?;
        log::log!(level, "wasm mod {module}: {message}");
        Ok(())
    } else {
        let _serving = horizon_mod_runtime::guest_wire::serve(
            mod_api::content::crash::current_native_mod(),
            reply.revision(),
        );
        // SAFETY: Cx is boxed and stable; serve must release its frame borrows before
        // invoking native code that can synchronously reenter the guest.
        unsafe { serve(id, cx, &input, &mut reply) }
            .map_err(|e| wasmtime::Error::msg(format!("{e:?}")))
    };
    drop(loan);
    drop(resources);
    caller.data_mut().imports[depth] = input;
    result?;
    if let Some(what) = reply.take_left_out() {
        // SAFETY: as above, the module pointer is the calling module's.
        let module = unsafe { caller.data().cx.module.as_ref() }.map(|module| module.id.clone());
        left_out(caller.data_mut(), module.as_deref().unwrap_or("?"), what);
    }
    if let Some(error) = reply.error() {
        return Err(error.into());
    }
    let size = u32::try_from(reply.bytes().len())?;
    if size != 0 && size <= cap {
        memory.write(&mut caller, out as usize, reply.bytes())?;
        #[cfg(feature = "test-copy-probe")]
        crate::copy_probe::record(true, reply.bytes().len());
    }
    caller.data_mut().replies[depth] = reply;
    Ok(size)
}
/// Why a call the game changed since the mod was built stops the mod.
fn stale_call(call: &str) -> wasmtime::Error {
    wasmtime::Error::msg(format!(
        "it calls `{call}`, which this game changed since the mod was built: rebuild it"
    ))
}
fn host_reply(mut caller: Caller<'_, State>, ptr: u32) -> wasmtime::Result<()> {
    let state = caller.data();
    let memory = state
        .memory
        .ok_or_else(|| wasmtime::Error::msg("no group memory"))?;
    let depth = state.depth;
    if depth == 0 {
        return Err(wasmtime::Error::msg("host reply outside a call"));
    }
    let reply = std::mem::take(&mut caller.data_mut().replies[depth]);
    let result = memory.write(&mut caller, ptr as usize, reply.bytes());
    caller.data_mut().replies[depth] = reply;
    result?;
    #[cfg(feature = "test-copy-probe")]
    crate::copy_probe::record(true, caller.data().replies[depth].bytes().len());
    Ok(())
}

impl WasmMod {
    pub(crate) fn wire_revision(&self) -> u32 {
        self.resources.revision
    }

    pub(crate) fn selected_client_packets(&self) -> Option<&[String]> {
        self.resources.client_packets.as_deref()
    }

    pub(crate) fn set_client_packets(&mut self, packets: Option<Arc<[String]>>) {
        self.resources.client_packets = packets;
    }

    pub(crate) fn check_prepared_hooks(&self, hooks: &[Option<HookId>]) -> Result<(), String> {
        // Asking a handler for its subscriptions can stop the mod (`refuse_changed`).
        if self.is_stopped() {
            return Err(format!(
                "wasm mod {} has stopped: its log line says why",
                self.id
            ));
        }
        for (hook, entries) in crate::boundary::PREPARED_EXPORTS {
            if !hooks.iter().flatten().any(|id| {
                crate::boundary::hook_id(hook).is_some_and(|wanted| wanted as usize == *id as usize)
            }) {
                continue;
            }
            for (name, id) in entries {
                if !self.resources.prepared_entries.contains_key(id) {
                    return Err(format!(
                        "{hook} requires prepared wasm export {name}; no fallback is available"
                    ));
                }
            }
        }
        Ok(())
    }
    pub(crate) fn downgrade(&self) -> WeakWasmMod {
        WeakWasmMod {
            id: self.id.clone(),
            running: Arc::downgrade(&self.running),
            input: self.input.clone(),
            hook: self.hook.clone(),
            subscribed: self.subscribed,
            listeners: self.listeners,
            resources: self.resources.clone(),
        }
    }
    /// Why the game does not call export `id`, which it changed since the mod was built. A trait
    /// that lists what it subscribes to was asked before ([`Self::refuse_changed`]), which a mod
    /// always answers ([`crate::calls::check`]), so the mod has no such callback. Any other trait's
    /// callback is one the mod gave: it stops the mod.
    fn changed_export(&self, id: u32) -> String {
        let name = EXPORT_NAMES.get(&id).unwrap_or(&OUTSIDE_GUEST.export);
        let why = format!(
            "{}: `{name}` was built against another version of the mod API: rebuild it",
            self.id
        );
        let owner = name.split("::").next().unwrap_or(name);
        if !crate::boundary::SUBSCRIBING.contains(&owner) {
            log::error!("wasm mod {why}");
            self.disable();
        }
        note(why.clone());
        why
    }
    /// The first of `names`, the methods an `owner` of this mod subscribes to, that the game has
    /// changed since the mod was built.
    pub(crate) fn changed_subscription(&self, owner: &str, names: &[String]) -> Option<String> {
        names
            .iter()
            .map(|name| format!("{owner}::{name}"))
            .find(|key| self.resources.changed.keys.contains(key))
    }
    /// Stops the mod when a handler of its subscribes to a method the game has changed, and says
    /// which: skipping the method instead would run the rest of the handler without it.
    fn refuse_changed(&self, owner: &str, names: &[String]) -> Option<String> {
        let call = self.changed_subscription(owner, names)?;
        log::error!(
            "wasm mod {}: it answers `{call}`, which this game changed since the mod was built: rebuild it",
            self.id
        );
        self.disable();
        Some(call)
    }
    pub(crate) fn mod_id(&self) -> &str {
        &self.id
    }
    pub(crate) fn is_stopped(&self) -> bool {
        self.running.poisoned.load(Ordering::Relaxed)
    }
    pub(crate) fn disable(&self) {
        // Publish stop before destroying native resources. Never wait on a store
        // loaned to native code: the outermost FrameScope clears it on return.
        self.running.poisoned.store(true, Ordering::Relaxed);
        if let Some(mut resumed) = Resumed::take(Arc::as_ptr(&self.running) as usize) {
            let mut store = resumed.context();
            if store.data().depth == 0 {
                drop(std::mem::take(&mut store.data_mut().cx.held));
            }
        } else if let Ok(mut group) = self.running.group.try_lock() {
            drop(std::mem::take(&mut group.store.data_mut().cx.held));
        }
    }
    #[cfg(any(test, feature = "runtime-fixture"))]
    pub(crate) fn instantiate(
        engine: &Engine,
        memory_mib: u32,
        members: &[Member<'_>],
        cache: Option<&crate::module_cache::ModuleCache>,
    ) -> Result<Vec<Self>, Refusal> {
        let layouts = Layout::read_together(engine, members, cache)
            .into_iter()
            .collect::<Result<_, _>>()
            .map_err(Refusal::from_link)?;
        Self::instantiate_using(engine, memory_mib, members, layouts, None)
    }

    /// Links `members`, read as `layouts`, into one group. `uses` names every call their sources use
    /// ([`crate::calls::check`]); without it any changed call refuses them.
    pub(crate) fn instantiate_using(
        engine: &Engine,
        memory_mib: u32,
        members: &[Member<'_>],
        layouts: Vec<Layout>,
        uses: Option<&horizon_mod_package::manifest::UsedCalls>,
    ) -> Result<Vec<Self>, Refusal> {
        horizon_guest_stack::check_current().map_err(|error| Refusal::Runtime(error.into()))?;
        std::sync::LazyLock::force(&EXPORT_NAMES);
        std::sync::LazyLock::force(&OUTSIDE_GUEST);
        let group: Vec<_> = members
            .iter()
            .filter(|member| member.name != "libstd.so")
            .map(|member| {
                let name = member.name.strip_suffix(".so").unwrap_or(member.name);
                name.strip_prefix("lib").unwrap_or(name)
            })
            .collect();
        let limits = Limits::new(group.join("+").into(), memory_mib);
        let mut store = Store::new(engine, State::new(limits));
        store.limiter(|state| &mut state.limits);
        store.set_epoch_deadline(horizon_mod_runtime::MAX_GUEST_CALL_BUDGET_MILLIS);
        store.data_mut().epoch_budget = horizon_mod_runtime::MAX_GUEST_CALL_BUDGET_MILLIS;
        store.data_mut().call_cpu_start = thread_cpu();
        store.data_mut().call_wall_start = Some(std::time::Instant::now());
        store.epoch_deadline_callback(|state| {
            let budget = state.data().epoch_budget;
            let Some(wall_start) = state.data().call_wall_start else {
                return Ok(wasmtime::UpdateDeadline::Interrupt);
            };
            let cpu = match (state.data().call_cpu_start, thread_cpu()) {
                (Some(start), Some(now)) => Some(now.saturating_sub(start)),
                _ => None,
            };
            let in_budget = deadline_continue(budget, cpu, wall_start.elapsed());
            Ok(if in_budget {
                wasmtime::UpdateDeadline::Continue(1)
            } else {
                wasmtime::UpdateDeadline::Interrupt
            })
        });
        let mut epoch_guard = None;
        // Each API call is its own import, linked by name: what the group imports, the imports
        // this game changed or doesn't have, and the first one wasm mods may not make. Each
        // import has a switch, set below once the mod's table shows that its layout changed.
        let mut imported = std::collections::BTreeMap::<String, Arc<AtomicBool>>::new();
        let mut unlinked = std::collections::BTreeMap::new();
        let mut denied = None;
        let compiled = |store: &mut Store<State>| {
            // Compilation is not guest execution. Arm before instantiation so even
            // an import-less group's constructors run under the load deadline.
            store.set_epoch_deadline(horizon_mod_runtime::MAX_GUEST_CALL_BUDGET_MILLIS);
            store.data_mut().epoch_budget = horizon_mod_runtime::MAX_GUEST_CALL_BUDGET_MILLIS;
            store.data_mut().call_cpu_start = thread_cpu();
            store.data_mut().call_wall_start = Some(std::time::Instant::now());
            epoch_guard = Some(EPOCH_TICKER.enter());
        };
        let resolve = |store: &mut Store<State>, module: &str, name: &str| {
            if module != "horizon" {
                return None;
            }
            match name {
                "host" => Some(Extern::Func(Func::wrap(store, control))),
                "host_reply" => Some(Extern::Func(Func::wrap(store, host_reply))),
                name => {
                    let key = crate::calls::key(name);
                    if horizon_mod_package::manifest::WASM_DENIED_CALLS.contains(&key) {
                        // No wasm mod reaches the clipboard. Older SDKs link these calls into
                        // every mod, so one that never names them loads, and using them through an
                        // old widget stops it: answering "denied" instead would let that widget's
                        // Cut, which ignores the answer, delete the selection.
                        if !crate::calls::unused(key, uses) {
                            denied.get_or_insert(Refusal::Denied {
                                call: key.to_owned(),
                            });
                            return None;
                        }
                        let call: Arc<str> = key.into();
                        return Some(Extern::Func(Func::wrap(
                            store,
                            move |_: u32, _: u32, _: u32, _: u32| -> wasmtime::Result<u32> {
                                Err(wasmtime::Error::msg(format!(
                                    "it calls `{call}`, which wasm mods may not use"
                                )))
                            },
                        )));
                    }
                    match crate::boundary::import_by_name(name) {
                        Ok(id) => {
                            let stale = imported.entry(key.to_owned()).or_default().clone();
                            let call: Arc<str> = key.into();
                            Some(Extern::Func(Func::wrap(
                                store,
                                move |caller: Caller<'_, State>, ptr, len, out, cap| {
                                    if stale.load(Ordering::Relaxed) {
                                        return Err(stale_call(&call));
                                    }
                                    host(caller, id, ptr, len, out, cap)
                                },
                            )))
                        }
                        Err(changed) => {
                            unlinked.insert(key.to_owned(), changed);
                            let call: Arc<str> = key.into();
                            Some(Extern::Func(Func::wrap(
                                store,
                                move |_: u32, _: u32, _: u32, _: u32| -> wasmtime::Result<u32> {
                                    Err(stale_call(&call))
                                },
                            )))
                        }
                    }
                }
            }
        };
        let mut group = Group::link_read_with(store, members, layouts, compiled, resolve)
            .map_err(|error| denied.take().unwrap_or_else(|| Refusal::from_link(error)))?;
        let _epoch_guard = epoch_guard;
        group.store.data_mut().memory = Some(group.memory);
        let mut exports = Vec::new();
        let calls = imported.keys().cloned().collect();
        // Every mod of a group shares its memory and std: they must agree exactly.
        let mut first: Option<(String, crate::calls::Table)> = None;
        for (name, instance) in group.members.clone() {
            // The std member is a library, not a mod.
            if instance
                .get_func(&mut group.store, "horizon_layout")
                .is_none()
            {
                continue;
            }
            let load = |e: wasmtime::Error| Refusal::Runtime(format!("{e:#}"));
            let layout = instance
                .get_typed_func::<(), u64>(&mut group.store, "horizon_layout")
                .map_err(load)?
                .call(&mut group.store, ())
                .map_err(load)?;
            let (hashing, newest) = crate::calls::of_core(layout).ok_or(Refusal::Layout {
                built: layout,
                game: *mod_api::wire::LAYOUT,
            })?;
            let input = instance
                .get_typed_func(&mut group.store, "horizon_in")
                .map_err(load)?;
            let hook = instance
                .get_typed_func(&mut group.store, "horizon_hook")
                .map_err(load)?;
            let mut table = calls_of(&mut group.store, group.memory, &input, &hook)
                .map_err(|e| Refusal::Runtime(format!("{name}: its calls: {e:#}")))?;
            table.sort();
            let (revision, game) = hashing.revision_of(&table, newest);
            group.store.data_mut().revision = revision;
            let older = crate::calls::check(game, &table, &calls, &unlinked, uses)?;
            for call in &older.stale {
                imported[call].store(true, Ordering::Relaxed);
            }
            match &first {
                Some((other, calls)) if *calls != table => {
                    return Err(Refusal::MixedGroup {
                        first: other.clone(),
                        second: name.clone(),
                    });
                }
                Some(_) => {}
                None => first = Some((name.clone(), table)),
            }
            let mut prepared_entries = std::collections::HashMap::new();
            for (_, entries) in crate::boundary::PREPARED_EXPORTS {
                for (name, id) in entries {
                    if let Ok(entry) = instance.get_typed_func::<(), u64>(&mut group.store, name) {
                        prepared_entries.insert(*id, entry);
                    }
                }
            }
            exports.push((name, input, hook, Arc::new(prepared_entries), older));
        }
        let revision = group.store.data().revision;
        let lending = group.store.data().lending.clone();
        let running = Arc::new(Running {
            lending,
            group: Mutex::new(group),
            poisoned: AtomicBool::new(false),
            holder: Mutex::new(None),
        });
        running
            .group
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .store
            .data_mut()
            .group = Arc::as_ptr(&running) as usize;
        Ok(exports
            .into_iter()
            .map(|(name, input, hook, prepared_entries, older)| Self {
                id: name.into(),
                running: running.clone(),
                input,
                hook,
                subscribed: &[],
                listeners: &[],
                resources: ModuleResources {
                    client_packets: None,
                    revision,
                    released: Arc::default(),
                    prepared_releases: Arc::default(),
                    prepared: Arc::default(),
                    prepared_entries,
                    subscriptions: Arc::default(),
                    missing: older.missing.into(),
                    changed: Arc::new(ChangedExports {
                        ids: older.changed,
                        keys: older.changed_keys,
                    }),
                },
            })
            .collect())
    }
    /// Refusals answer unavailable without stopping the group; faults stop all members.
    pub(crate) fn call<R>(
        &self,
        class: CallClass,
        frame: Frame,
        id: u32,
        handler: Option<Id>,
        args: impl FnOnce(&mut Writer),
        reply: impl FnOnce(&mut Reader<'_>) -> Result<R, WireError>,
    ) -> Option<R> {
        self.try_call(CallMode::Ordinary(class), frame, id, handler, args, reply)
            .ok()
            .and_then(CallOutcome::into_option)
    }

    /// A load-time call (`CallClass::Load`) that keeps why it produced no answer:
    /// a trapped or refused call apart from an answer that fails to decode.
    pub(crate) fn call_at_load<R>(
        &self,
        frame: Frame,
        id: u32,
        args: impl FnOnce(&mut Writer),
        reply: impl FnOnce(&mut Reader<'_>) -> Result<R, WireError>,
    ) -> Result<R, LoadCallFailure> {
        match self.try_call(
            CallMode::Ordinary(CallClass::Load),
            frame,
            id,
            None,
            args,
            reply,
        ) {
            Ok(CallOutcome::Answered(value)) => Ok(value),
            Ok(CallOutcome::Failed(why)) => Err(LoadCallFailure::Failed(why)),
            Ok(CallOutcome::Undecodable(why)) => Err(LoadCallFailure::Undecodable(why)),
            Err(Busy::Refused) => Err(LoadCallFailure::Failed(take_refusal())),
            Err(Busy::Payload(holder)) => Err(LoadCallFailure::Failed(format!(
                "its group is busy: held by mod {} export {} on thread {} for {} ms",
                holder.owner, holder.export, holder.thread, holder.held_millis
            ))),
        }
    }

    fn try_call<R>(
        &self,
        mode: CallMode,
        frame: Frame,
        id: u32,
        handler: Option<Id>,
        args: impl FnOnce(&mut Writer),
        reply: impl FnOnce(&mut Reader<'_>) -> Result<R, WireError>,
    ) -> Result<CallOutcome<R>, Busy> {
        let (class, payload) = match mode {
            CallMode::Ordinary(class) => (class, false),
            CallMode::Payload => (CallClass::Callback, true),
        };
        // Dispatch-owned native receivers can unwind before our outer call
        // guards. Their destructors must not reenter the still-lent guest.
        if std::thread::panicking() {
            self.disable();
            let why = "called while the thread unwinds".to_owned();
            note(why.clone());
            return Ok(CallOutcome::Failed(why));
        }
        if let Err(error) = horizon_guest_stack::check_current() {
            log::error!("wasm mod {}: {error}", self.mod_id());
            let why: String = error.into();
            note(why.clone());
            return Ok(CallOutcome::Failed(why));
        }
        if self.running.poisoned.load(Ordering::Relaxed) {
            let why = "its group has stopped after an earlier fault".to_owned();
            note(why.clone());
            return Ok(CallOutcome::Failed(why));
        }
        if self.resources.changed.ids.binary_search(&id).is_ok() {
            return Ok(CallOutcome::Failed(self.changed_export(id)));
        }
        let key = Arc::as_ptr(&self.running) as usize;
        // A synchronous import can call any provider/handler, not just a named
        // callback trait. Such reentry shares the enclosing call's remaining budget.
        let mut resumed = Resumed::take(key);
        let mut locked = None;
        if resumed.is_none() {
            // Start the busy timeout on contention, not on the uncontended hot path.
            let mut start: Option<Instant> = None;
            let mut contended: Option<Instant> = None;
            loop {
                // Publish the holder under the same mutex used by contention snapshots.
                // This closes the gap between taking the group and naming its current call.
                let mut holder = self
                    .running
                    .holder
                    .lock()
                    .unwrap_or_else(|e| e.into_inner());
                match self.running.group.try_lock() {
                    Ok(group) => locked = Some(group),
                    Err(std::sync::TryLockError::Poisoned(e)) => {
                        locked = Some(e.into_inner());
                    }
                    Err(std::sync::TryLockError::WouldBlock) => {
                        // A nested cross-group caller may never wait or become retryable:
                        // doing either can retain the enclosing group's loan indefinitely.
                        let nested = !LENT.get().is_null();
                        if payload && !nested {
                            return Err(Busy::Payload(
                                holder
                                    .as_ref()
                                    .map_or_else(|| OUTSIDE_GUEST.clone(), Holder::snapshot),
                            ));
                        }
                        if (nested
                            && (payload || self.running.lending.load(Ordering::Relaxed) != 0))
                            || (class != CallClass::Worker
                                && (id == crate::prepared::RELEASE
                                    || start.get_or_insert_with(Instant::now).elapsed()
                                        >= Duration::from_secs(5)))
                        {
                            if id != crate::prepared::RELEASE {
                                let why = Running::busy(
                                    holder.as_ref(),
                                    start.map_or(Duration::ZERO, |start| start.elapsed()),
                                );
                                log::warn!("wasm mod {} export {id}: {why}", self.id);
                                note(why);
                            }
                            return Err(Busy::Refused);
                        }
                    }
                }
                if locked.is_some() {
                    *holder = Some(Holder {
                        module: self.id.clone(),
                        export: id,
                        name: EXPORT_NAMES
                            .get(&id)
                            .unwrap_or(&OUTSIDE_GUEST.export)
                            .clone(),
                        thread: THREAD_NAME.with(Arc::clone),
                        since: Instant::now(),
                    });
                    break;
                }
                drop(holder);
                await_turn(*contended.get_or_insert_with(Instant::now));
            }
        }
        // Deferred releases run only on a top-level call: a resumed nested call is still
        // inside another export of the guest.
        let top = resumed.is_none();
        let mut store = match resumed.as_mut() {
            Some(resumed) => resumed.context(),
            None => {
                let store = &mut locked.as_mut().expect("group locked without a loan").store;
                let budget = if class == CallClass::Load {
                    horizon_mod_runtime::MAX_GUEST_CALL_BUDGET_MILLIS
                } else {
                    match CALL_BUDGET.load(Ordering::Relaxed) {
                        0 => 100,
                        budget => budget,
                    }
                };
                store.set_epoch_deadline(budget);
                store.data_mut().epoch_budget = budget;
                if top {
                    store.data_mut().call_cpu_start = thread_cpu();
                    store.data_mut().call_wall_start = Some(Instant::now());
                }
                store.as_context_mut()
            }
        };
        if self.running.poisoned.load(Ordering::Relaxed) {
            if store.data().depth == 0 {
                drop(std::mem::take(&mut store.data_mut().cx.held));
            }
            let why = "its group has stopped after an earlier fault".to_owned();
            note(why.clone());
            return Ok(CallOutcome::Failed(why));
        }
        let budget = store.data().epoch_budget;
        let depth = store.data().depth + 1;
        if depth > 64 {
            let path = format!("{:?} -> ({}, {id}), limit 64", store.data().path, self.id);
            if store.data_mut().refusals.insert(path.clone()) {
                log::warn!("wasm depth refusal: {path}");
            }
            let why = format!("nested past depth 64: {path}");
            note(why.clone());
            return Ok(CallOutcome::Failed(why));
        }
        store.data_mut().depth = depth;
        if store.data().replies.len() <= depth {
            let revision = store.data().revision;
            let writer = || Writer::for_revision(revision);
            store.data_mut().replies.resize_with(depth + 1, writer);
            store.data_mut().inputs.resize_with(depth + 1, writer);
            store
                .data_mut()
                .outputs
                .resize_with(depth + 1, || Vec::with_capacity(64));
            store.data_mut().imports.resize_with(depth + 1, Vec::new);
        }
        store.data_mut().cx.frames.push(Frame::default());
        store.data_mut().path.push((self.id.clone(), id));
        // self remains borrowed until this call returns. FrameScope restores the
        // enclosing module before this borrow ends, including on error or unwind.
        let previous_module =
            std::mem::replace(&mut store.data_mut().cx.module, self as *const Self);
        let scope = FrameScope {
            previous_module,
            state: store.data_mut(),
            running: self.running.clone(),
        };
        // SAFETY: FrameScope keeps the active module installed and the group
        // remains exclusively locked/lent until this resource scope is dropped.
        let resources = unsafe { crate::boundary::resource_scope(&mut *store.data_mut().cx, true) };
        let mut w = std::mem::take(&mut store.data_mut().inputs[depth]);
        let mut output = std::mem::take(&mut store.data_mut().outputs[depth]);
        // This guard unwinds before the resource scope, whose native destructors
        // must already see the group stopped.
        let panic_stop = PoisonOnPanic(&self.running.poisoned);
        let epoch_guard = EPOCH_TICKER.enter();
        let result = (|| -> Result<R, CallError> {
            if top {
                for (slot, generation) in self.resources.prepared_releases.take() {
                    w.clear();
                    w.put(&slot);
                    w.put(&generation);
                    self.invoke(&mut store, crate::prepared::RELEASE, &w, &mut output)
                        .map_err(|error| {
                            CallError::Fault(
                                error.into_error().context("deferred prepared release"),
                            )
                        })?;
                    if !output.is_empty() {
                        return Err(CallError::Fault(
                            wasmtime::Error::from(WireError::Trailing)
                                .context("deferred prepared release"),
                        ));
                    }
                    self.resources.slots().finish_release(slot);
                }
            }
            // Deferred releases have the same empty frame as a direct release.
            let frame = frame.for_revision(store.data().revision);
            *store.data_mut().cx.frames.last_mut().unwrap() = frame;
            let released = self.resources.released.take();
            if !released.is_empty() {
                w.clear();
                w.put(&released);
                self.invoke(&mut store, mod_api::wire::RELEASE, &w, &mut output)?;
                if !output.is_empty() {
                    return Err(WireError::Trailing.into());
                }
            }
            w.clear();
            if let Some(handler) = handler {
                w.put(&handler);
            }
            args(&mut w);
            // A call that can't be encoded never reaches the mod, so it gets no list at all.
            let dropped = w.take_left_out();
            if let Some(what) = dropped
                && w.error().is_none()
            {
                left_out(store.data_mut(), &self.id, what);
            }
            self.invoke(&mut store, id, &w, &mut output)?;
            let mut r = Reader::for_revision(&output, store.data().revision);
            let value = reply(&mut r).map_err(CallError::Undecodable)?;
            if !r.rest().is_empty() {
                return Err(CallError::Undecodable(WireError::Trailing));
            }
            Ok(value)
        })();
        drop(epoch_guard);
        store.data_mut().inputs[depth] = w;
        store.data_mut().outputs[depth] = output;
        // A failed guest release may leave retained state in the slot.
        let result = if id == crate::prepared::RELEASE {
            result.map_err(|error| CallError::Fault(error.into_error()))
        } else {
            result
        };
        let fault = match &result {
            Err(CallError::Fault(e)) => Some(fault_reason(e, budget, &mut store.data_mut().limits)),
            // A top-level call that ended without a fault handled any refused growth itself: a
            // later, unrelated fault must not be blamed on it.
            _ if depth == 1 => {
                store.data_mut().limits.refused_growth = None;
                None
            }
            _ => None,
        };
        // An export added after the mod was built: the mod has none. An argument holding a case
        // added after it was built (`WireError::Newer`): the mod can't be told of this call,
        // which never reaches it. Neither is a failure.
        let skipped = match &result {
            Err(CallError::Refused(_)) if self.resources.missing.binary_search(&id).is_ok() => {
                Some(format!("{} was built before export {id}", self.id))
            }
            Err(CallError::Refused(error)) => match error.downcast_ref::<WireError>() {
                Some(newer @ WireError::Newer(_)) => {
                    Some(format!("{} hook {id}: {newer}", self.id))
                }
                _ => None,
            },
            _ => None,
        };
        if let Some(why) = skipped {
            drop(panic_stop);
            drop(resources);
            drop(scope);
            note(why.clone());
            return Ok(CallOutcome::Failed(why));
        }
        if result.is_err() {
            horizon_mod_runtime::dispatch_failures::record_dispatch_failure();
        }
        let first_failure = matches!(result, Err(CallError::Fault(_)))
            && !self.running.poisoned.swap(true, Ordering::Relaxed);
        let refused = match &result {
            Err(CallError::Refused(error)) => Some(format!("{error:#}")),
            Err(CallError::Undecodable(error)) => Some(error.to_string()),
            _ => None,
        };
        if let Some(error) = refused {
            let reason = format!("{} hook {id}: {error}", self.id);
            if store
                .data_mut()
                .refusals
                .insert(format!("{} hook {id}", self.id))
            {
                log::warn!("wasm refusal: {reason}");
            }
        }
        drop(panic_stop);
        drop(resources);
        drop(scope);
        match result {
            Ok(value) => Ok(CallOutcome::Answered(value)),
            Err(CallError::Refused(e)) => {
                let why = format!("refused: {e:#}");
                note(why.clone());
                Ok(CallOutcome::Failed(why))
            }
            Err(CallError::Undecodable(e)) => {
                note(format!("refused: {e}"));
                Ok(CallOutcome::Undecodable(e.to_string()))
            }
            Err(CallError::Fault(e)) => {
                let reason = fault.unwrap_or_default();
                if first_failure {
                    log::error!(
                        "wasm mod {} stopped its group: {class:?}, depth {depth}, active epoch budget {budget}: {reason}: {e:#}",
                        self.id
                    );
                }
                note(reason.clone());
                Ok(CallOutcome::Failed(reason))
            }
        }
    }

    fn invoke(
        &self,
        store: &mut StoreContextMut<'_, State>,
        id: u32,
        input: &Writer,
        output: &mut Vec<u8>,
    ) -> Result<(), CallError> {
        if let Some(error) = input.error() {
            return Err(error.into());
        }
        let len = u32::try_from(input.bytes().len()).map_err(|e| CallError::Refused(e.into()))?;
        let ptr = self
            .input
            .call(&mut *store, len)
            .map_err(CallError::Fault)?;
        let memory = store
            .data()
            .memory
            .ok_or_else(|| CallError::Fault(wasmtime::Error::msg("no memory")))?;
        memory
            .write(&mut *store, ptr as usize, input.bytes())
            .map_err(|e| CallError::Fault(e.into()))?;
        #[cfg(feature = "test-copy-probe")]
        crate::copy_probe::record(true, input.bytes().len());
        let result = if let Some(entry) = self.resources.prepared_entries.get(&id) {
            entry.call(&mut *store, ()).map_err(CallError::Fault)?
        } else {
            self.hook.call(&mut *store, id).map_err(CallError::Fault)?
        };
        let ptr = (result >> 32) as usize;
        let len = result as u32;
        if len == mod_api::wire::REFUSED {
            let bytes = memory.data(&*store).get(ptr..).ok_or_else(|| {
                CallError::Refused(wasmtime::Error::msg("error reply outside memory"))
            })?;
            return Err(CallError::Refused(wasmtime::Error::msg(refusal_reason(
                bytes,
            ))));
        }
        let end = ptr
            .checked_add(len as usize)
            .ok_or_else(|| CallError::Refused(wasmtime::Error::msg("reply overflow")))?;
        output.clear();
        output.extend_from_slice(
            memory
                .data(&*store)
                .get(ptr..end)
                .ok_or_else(|| CallError::Refused(wasmtime::Error::msg("reply outside memory")))?,
        );
        #[cfg(feature = "test-copy-probe")]
        crate::copy_probe::record(false, output.len());
        Ok(())
    }
}

#[cfg(test)]
mod refusal_tests {
    use super::*;

    fn reply(text: &str) -> Vec<u8> {
        [&(text.len() as u32).to_le_bytes()[..], text.as_bytes()].concat()
    }

    #[test]
    fn a_long_refusal_is_cut_at_a_whole_character() {
        assert_eq!(refusal_reason(&reply("no room")), "no room");
        let most = "a".repeat(4096);
        assert_eq!(refusal_reason(&reply(&most)), most);
        // Three-byte characters across the limit.
        let long = "€".repeat(1400);
        assert_eq!(
            refusal_reason(&reply(&long)),
            format!("{}…", "€".repeat(1364))
        );
    }
}
