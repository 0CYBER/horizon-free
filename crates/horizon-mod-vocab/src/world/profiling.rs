//! A timed profiler session on the running server and the event trace of one player: what a
//! mod starts, reads and what comes back (`profiler_start`, `profiler_report`, `event_trace_start`).

/// How much a profiler session keeps. A level adds to the one before it.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
#[non_exhaustive]
#[derive(horizon_mod_api_macros::Wire)]
pub enum ProfileLevel {
    /// Mod hooks, the tick's named steps, mob types and block entity types.
    Basic,
    /// `Basic` plus the time each chunk's block entities took.
    Chunks,
}

/// What `profiler_start` samples and for how long.
#[derive(Clone, Debug, PartialEq, Eq)]
#[non_exhaustive]
#[derive(horizon_mod_api_macros::Wire)]
pub struct ProfileScope {
    /// How much to keep.
    pub level: ProfileLevel,
    /// Server ticks the session runs, 1 to 72000; the engine ends it then.
    pub duration_ticks: u32,
    /// Keeps only rows whose name (mod id, hook, step, mob or block entity type) contains this
    /// text, case-insensitively. None keeps all.
    pub filter: Option<String>,
}

impl ProfileScope {
    /// A session at `level` for `duration_ticks` ticks keeping the rows that match `filter`.
    pub fn new(level: ProfileLevel, duration_ticks: u32, filter: Option<String>) -> Self {
        Self {
            level,
            duration_ticks,
            filter,
        }
    }
}

/// A running or finished session, as `profiler_start` hands it back.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
#[non_exhaustive]
#[derive(horizon_mod_api_macros::Wire)]
pub struct ProfileHandle {
    /// The session's number; a new session never reuses it.
    pub id: u32,
}

impl ProfileHandle {
    /// The handle of session `id`.
    pub fn new(id: u32) -> Self {
        Self { id }
    }
}

/// Why `profiler_start` started nothing.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
#[non_exhaustive]
#[derive(horizon_mod_api_macros::Wire)]
pub enum ProfileRefusal {
    /// Not a server, or no world is open.
    NotServer,
    /// A session already runs; one at a time.
    Running,
    /// The mod profiler (`/modprofile`) or a trace already runs and owns the mod timings.
    ModProfilerBusy,
    /// The duration is 0 or above 72000 ticks.
    BadDuration,
}

impl crate::NoBackend for ProfileRefusal {
    fn no_backend() -> Self {
        Self::NotServer
    }
}

/// One mod hook's calls in a session.
#[derive(Clone, Debug, PartialEq, Eq)]
#[non_exhaustive]
#[derive(horizon_mod_api_macros::Wire)]
pub struct ModHookCost {
    /// The mod's id.
    pub mod_id: String,
    /// The hook's name.
    pub hook: String,
    /// How many calls were timed.
    pub calls: u64,
    /// Their inclusive nanoseconds: a hook a mod calls inside another counts in both.
    pub nanos: u64,
}

impl ModHookCost {
    /// `calls` calls of `hook` in `mod_id` that took `nanos`.
    pub fn new(mod_id: String, hook: String, calls: u64, nanos: u64) -> Self {
        Self {
            mod_id,
            hook,
            calls,
            nanos,
        }
    }
}

/// One named part of the tick (a step, a mob type, a block entity type) and what it took.
#[derive(Clone, Debug, PartialEq, Eq)]
#[non_exhaustive]
#[derive(horizon_mod_api_macros::Wire)]
pub struct ProfileCost {
    /// The step's name or the type's id (`tick_mobs`, `minecraft:zombie`, `minecraft:hopper`).
    pub name: String,
    /// How many times it ran (mob ticks, block entity ticks, spans).
    pub calls: u64,
    /// Their nanoseconds.
    pub nanos: u64,
}

impl ProfileCost {
    /// `name` ran `calls` times for `nanos`.
    pub fn new(name: String, calls: u64, nanos: u64) -> Self {
        Self { name, calls, nanos }
    }
}

/// The block entities of one chunk and what their ticks took.
#[derive(Clone, Debug, PartialEq, Eq)]
#[non_exhaustive]
#[derive(horizon_mod_api_macros::Wire)]
pub struct ChunkCost {
    /// The level (`minecraft:overworld`).
    pub dimension: String,
    /// The chunk's x and z.
    pub chunk: [i32; 2],
    /// Block entity ticks timed there.
    pub calls: u64,
    /// Their nanoseconds.
    pub nanos: u64,
}

impl ChunkCost {
    /// `calls` block entity ticks in the chunk of `dimension` that took `nanos`.
    pub fn new(dimension: String, chunk: [i32; 2], calls: u64, nanos: u64) -> Self {
        Self {
            dimension,
            chunk,
            calls,
            nanos,
        }
    }
}

/// What a session measured so far, each list costliest first and cut to the 64 costliest.
#[derive(Clone, Debug, PartialEq, Eq)]
#[non_exhaustive]
#[derive(horizon_mod_api_macros::Wire)]
pub struct ProfileReport {
    /// Whether the session still runs.
    pub running: bool,
    /// Server ticks it has covered.
    pub ticks: u32,
    /// Calls of the mod hooks it could not keep for want of room (a very busy server): the
    /// `mods` rows are then a lower bound.
    pub mod_calls_dropped: u64,
    /// Each mod hook's calls.
    pub mods: Vec<ModHookCost>,
    /// The tick's named steps (`tick_mobs`, `tick_items`, `tick_boats`): what each whole pass of
    /// entities of a kind took.
    pub systems: Vec<ProfileCost>,
    /// Mob types: their own ticks, riders inside.
    pub entity_types: Vec<ProfileCost>,
    /// Block entity types.
    pub block_entity_types: Vec<ProfileCost>,
    /// Chunks by their block entities' ticks; empty below `ProfileLevel::Chunks`.
    pub chunks: Vec<ChunkCost>,
}

impl ProfileReport {
    /// A report of `ticks` ticks; the lists are set by field.
    pub fn new(running: bool, ticks: u32, mod_calls_dropped: u64) -> Self {
        Self {
            running,
            ticks,
            mod_calls_dropped,
            mods: Vec::new(),
            systems: Vec::new(),
            entity_types: Vec::new(),
            block_entity_types: Vec::new(),
            chunks: Vec::new(),
        }
    }
}

/// One mod listener's call in an event trace.
#[derive(Clone, Debug, PartialEq, Eq)]
#[non_exhaustive]
#[derive(horizon_mod_api_macros::Wire)]
pub struct EventTraceEntry {
    /// The hook's name.
    pub hook_name: String,
    /// The mod whose listener ran.
    pub mod_id: String,
    /// Its inclusive nanoseconds.
    pub nanos: u64,
}

impl EventTraceEntry {
    /// `mod_id`'s listener of `hook_name` took `nanos`.
    pub fn new(hook_name: String, mod_id: String, nanos: u64) -> Self {
        Self {
            hook_name,
            mod_id,
            nanos,
        }
    }
}

/// Why `event_trace_start` traced nothing.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
#[non_exhaustive]
#[derive(horizon_mod_api_macros::Wire)]
pub enum EventTraceRefusal {
    /// Not a server, or no world is open.
    NotServer,
    /// The mod profiler (`/modprofile`) or a session already runs and owns the mod timings.
    ModProfilerBusy,
    /// The limit is 0.
    NoLimit,
}

impl crate::NoBackend for EventTraceRefusal {
    fn no_backend() -> Self {
        Self::NotServer
    }
}

/// A player's outgoing packets waiting to leave (`player_outbound_queue`).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
#[non_exhaustive]
#[derive(horizon_mod_api_macros::Wire)]
pub struct OutboundQueue {
    /// Packets queued for the network thread or held by the tick.
    pub packets: u32,
    /// The bytes the connection is charged for them.
    pub bytes: u64,
    /// Whether the tick holds packets it has not handed to the network thread yet.
    pub flush_pending: bool,
}

impl OutboundQueue {
    /// A queue of `packets` packets and `bytes` bytes.
    pub fn new(packets: u32, bytes: u64, flush_pending: bool) -> Self {
        Self {
            packets,
            bytes,
            flush_pending,
        }
    }
}
