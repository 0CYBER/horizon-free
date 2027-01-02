//! Worker sizing, sharded chunk snapshots, reduced column cache, and job queues.
use super::columns::{CellSpans, FlatSpans};
use super::*;
use crate::{
    fast_hash::{FxHashMap, FxHashSet},
    mesher::SectionMesh,
    streaming::LodSampler,
};
use std::{
    collections::VecDeque,
    sync::{
        Arc, Condvar, Mutex,
        atomic::{AtomicBool, Ordering},
    },
};

pub(super) const SAMPLE_JOBS: usize = 4;
/// Sample jobs queued per sampling thread once the near terrain is in.
/// Results are taken and jobs started once a frame: with four in flight, a
/// tile taking milliseconds left the threads idle for most of a slow frame
/// (2-3 fps on a CPU renderer, with far terrain a few tiles a frame).
pub(super) const QUEUED_PER_SAMPLER: usize = 32;
/// Sample jobs per sampler that waits for a server's reply
/// (`LodSource::waiting_samplers`): its own request and two more behind it,
/// which keeps it busy between two frames.
pub(super) const QUEUED_PER_WAITING_SAMPLER: usize = 2;

/// Threads that sample far tiles beside the mesher. Sampling is the cold-load
/// bottleneck (each task evaluates a shared density lattice for 256 columns),
/// so medium machines use two thirds of their cores, not half.
///
/// The mesher has little to do until tiles are sampled, so its threads sit
/// idle through the part of a cold build that waits on sampling. Measured on
/// a 12-thread machine building 4336 tiles at LOD distance 256, from the game
/// answering the control socket until every target tile is sampled, four runs
/// a configuration:
///
/// | samplers / meshers | sampling | whole build |
/// |---|---|---|
/// | 6 / 5 (before) | 15.0 s | 23.9 s |
/// | 8 / 3 | 11.8 s | 18.6 s |
/// | 9 / 2 | 10.6 s | 19.1 s |
///
/// Nine samplers finish sampling sooner still, but leave the mesher two
/// threads and the whole build ends later. The cap keeps a large machine
/// from starving its mesher, and `meshing_threads` keeps the frame and the
/// ticks a core either way.
pub(super) fn sampling_threads(cores: usize) -> usize {
    let threads = if cores >= 8 {
        (cores * 2 / 3).min(8)
    } else {
        (cores / 4).clamp(1, 3)
    };
    capped(threads, far_cap())
}
/// [`horizon_threads::far_thread_cap`], left out of this crate's unit tests so
/// the sizing they expect does not change with the platform or the environment.
pub(super) fn far_cap() -> Option<usize> {
    if cfg!(test) {
        None
    } else {
        horizon_threads::far_thread_cap()
    }
}
/// A pool's threads under a far thread cap.
pub(super) fn capped(threads: usize, cap: Option<usize>) -> usize {
    cap.map_or(threads, |cap| threads.min(cap.max(1)))
}
/// The sampling threads a source gets: what it asks for
/// (`LodSource::waiting_samplers`), else [`sampling_threads`] of the cores.
pub(super) fn sampler_threads(cores: usize, waiting: Option<usize>) -> usize {
    waiting.unwrap_or_else(|| sampling_threads(cores))
}
/// The sample jobs `Lod` keeps queued, those running included: a queue per
/// thread of the cores, or for a source whose samplers wait for a server,
/// that many requests and [`QUEUED_PER_WAITING_SAMPLER`] behind each, if more.
pub(super) fn queued_samples(cores: usize, waiting: Option<usize>) -> usize {
    (sampling_threads(cores) * QUEUED_PER_SAMPLER)
        .max(waiting.map_or(0, |n| n * (1 + QUEUED_PER_WAITING_SAMPLER)))
}
/// Tile meshing used to be one worker with a whole selection batch at a time.
/// It now has its own pool, sized so ticks and the frame keep a core.
pub(super) fn meshing_threads(cores: usize) -> usize {
    let threads = cores
        .saturating_sub(sampling_threads(cores) + 1)
        .clamp(1, 16);
    capped(threads, far_cap())
}
/// While the near terrain loads on a machine with four threads or fewer, far
/// terrain starts one sample job at most this often and no detail: it would
/// otherwise take the cores the near chunks and the frame need.
pub(super) const HELD_SAMPLE_STEP: std::time::Duration = std::time::Duration::from_millis(500);
/// A world entry's first near load limits far work to about one thread
/// (`Lod::limited`, [`FirstLoad`]). The game arms it explicitly on world or
/// dimension entry (`Lod::arm_first_load`), so rebuilding far terrain after a
/// shader pack change or toggling it on in an already-loaded world does not
/// arm it; if near loading does not start within this window, it expires.
pub(super) const FIRST_LOAD_START: std::time::Duration = std::time::Duration::from_secs(2);
/// How long the near terrain must stay in before the first load counts as
/// over: it can stop and start loading again from one frame to the next.
pub(super) const FIRST_LOAD_SETTLE: std::time::Duration = std::time::Duration::from_secs(1);
/// The longest the first load limits far work: a player who keeps moving into
/// new terrain keeps the near terrain loading for good.
pub(super) const FIRST_LOAD_MAX: std::time::Duration = std::time::Duration::from_secs(300);
/// A world entry's first near load, while far terrain keeps a small share.
///
/// Measured on a 12-thread machine at render distance 128 and far terrain
/// 256: with far terrain off, a new world's 52,653 near chunks were all in
/// 104 s sooner (347 s to 243 s), the far threads taking 5 to 6 threads from
/// the near chunk workers in the last tenth. Lowering the far threads'
/// priority instead does not reach that: on Linux they and the near chunk
/// workers are both 10 nice levels behind the process (`behind_server`), and
/// the idle class, the only lower step, can't be left again by an
/// unprivileged thread, so a machine that stays busy would starve far terrain
/// for good. Limiting the queues ends when the near terrain is in.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum FirstLoad {
    /// Far terrain was made at this instant; the near terrain is not loading yet.
    Waiting(std::time::Instant),
    /// Loading since `since`; `quiet`: not loading since then.
    Loading {
        since: std::time::Instant,
        quiet: Option<std::time::Instant>,
    },
    Over,
}
impl FirstLoad {
    pub(super) fn step(self, loading: bool, now: std::time::Instant) -> Self {
        match self {
            Self::Waiting(made) if now.saturating_duration_since(made) >= FIRST_LOAD_START => {
                Self::Over
            }
            Self::Waiting(_) if loading => Self::Loading {
                since: now,
                quiet: None,
            },
            Self::Loading { since, .. }
                if now.saturating_duration_since(since) >= FIRST_LOAD_MAX =>
            {
                Self::Over
            }
            Self::Loading { since, quiet } => match quiet {
                _ if loading => Self::Loading { since, quiet: None },
                Some(at) if now.saturating_duration_since(at) >= FIRST_LOAD_SETTLE => Self::Over,
                _ => Self::Loading {
                    since,
                    quiet: Some(quiet.unwrap_or(now)),
                },
            },
            other => other,
        }
    }
    pub(super) fn holding(self) -> bool {
        matches!(self, Self::Loading { .. })
    }
}
/// How long a tile whose sampling failed (`LodSampler::grid` gave no
/// columns: a server refused or lost it) waits before it is asked again.
pub(super) const RETRY: std::time::Duration = std::time::Duration::from_secs(2);

/// Visited chunks' summaries (`Lod::saved`) and their reductions, kept in
/// 8 by 8 chunk shards behind `Arc`s (matching `samples::Samples`):
/// a batch's snapshot clones only the shard handles (~16 `Arc`s at
/// `MAX_SAVED`), and an insert or eviction copies only its shard while a
/// mesh job still reads it.
pub(super) type ChunkShard<V> = FxHashMap<(i32, i32), V>;
pub(super) struct ShardedChunks<V> {
    pub(super) shards: FxHashMap<(i32, i32), Arc<ChunkShard<V>>>,
    pub(super) len: usize,
}
impl<V> Default for ShardedChunks<V> {
    fn default() -> Self {
        Self {
            shards: FxHashMap::default(),
            len: 0,
        }
    }
}
impl<V> Clone for ShardedChunks<V> {
    fn clone(&self) -> Self {
        Self {
            shards: self.shards.clone(),
            len: self.len,
        }
    }
}
impl<V> ShardedChunks<V> {
    pub(super) fn shard_of((x, z): (i32, i32)) -> (i32, i32) {
        (x >> 3, z >> 3)
    }
    pub(super) fn len(&self) -> usize {
        self.len
    }
    pub(super) fn get(&self, key: &(i32, i32)) -> Option<&V> {
        self.shards.get(&Self::shard_of(*key))?.get(key)
    }
    pub(super) fn contains_key(&self, key: &(i32, i32)) -> bool {
        self.get(key).is_some()
    }
}
impl<V: Clone> ShardedChunks<V> {
    pub(super) fn insert(&mut self, key: (i32, i32), value: V) -> Option<V> {
        let shard = self.shards.entry(Self::shard_of(key)).or_default();
        let prev = Arc::make_mut(shard).insert(key, value);
        if prev.is_none() {
            self.len += 1;
        }
        prev
    }
    pub(super) fn remove(&mut self, key: &(i32, i32)) -> Option<V> {
        let at = Self::shard_of(*key);
        let shard = self.shards.get_mut(&at)?;
        if !shard.contains_key(key) {
            return None;
        }
        let prev = Arc::make_mut(shard).remove(key);
        if prev.is_some() {
            self.len -= 1;
            if shard.is_empty() {
                self.shards.remove(&at);
            }
        }
        prev
    }
}
impl<V> std::ops::Index<&(i32, i32)> for ShardedChunks<V> {
    type Output = V;
    fn index(&self, key: &(i32, i32)) -> &Self::Output {
        self.get(key).expect("chunk entry present")
    }
}
pub(super) type Saved = ShardedChunks<Arc<TileColumns>>;
pub(super) type Reduced = ShardedChunks<Arc<ReducedColumns>>;
/// What a mesh job reads, as it was when the job began: the worker gathers
/// every tile's inputs from it (gathering on the render thread stalled the
/// frame, tens of milliseconds for a large job on a 4-thread machine).
pub(super) struct Snapshot {
    pub(super) samples: samples::Samples,
    pub(super) saved: Saved,
    pub(super) reduced: Reduced,
    /// The plan's tiles, to tell terrain not drawn yet from terrain out of
    /// range (`Snapshot::planned_leaf`).
    pub(super) nodes: Arc<FxHashSet<TileKey>>,
    pub(super) split: Arc<FxHashSet<TileKey>>,
}
/// One column of a mesh input, by reference into the snapshot. Mesh jobs used
/// to clone all 256 columns of a tile (each with its own span allocation);
/// now an input is a base tile plus a handful of overrides.
pub(super) enum ColumnSource {
    Tile(Arc<TileColumns>, u16),
    Saved(Arc<TileColumns>, u16),
    Reduced(Arc<ReducedColumns>, u8, u16, u16),
    Empty,
}
impl ColumnSource {
    pub(super) fn cell(&self) -> CellSpans<'_> {
        match self {
            Self::Tile(columns, index) => columns.cell(*index as usize),
            Self::Saved(columns, index) => columns.cell(*index as usize),
            Self::Reduced(columns, width, x, z) => {
                columns.cell(*x as usize, *z as usize, *width as usize)
            }
            Self::Empty => CellSpans::default(),
        }
    }
}
pub(super) struct EdgeSource {
    pub(super) start: i32,
    pub(super) end: i32,
    pub(super) column: ColumnSource,
    /// Planned but not drawn yet (`mesh::EdgeColumn::unknown`).
    pub(super) unknown: bool,
}
pub(super) struct MeshInput {
    /// The tile's samples, with `overrides` replacing some of them.
    pub(super) base: Arc<TileColumns>,
    pub(super) overrides: [Option<ColumnSource>; CELLS * CELLS],
    pub(super) neighbors: [Vec<EdgeSource>; 4],
    pub(super) finer: Vec<TileKey>,
}
pub(super) struct ReducedColumns {
    pub(super) columns: Arc<TileColumns>,
    /// The chunk reduced to cells 2, 4, 8 and 16 blocks wide, each built the
    /// first time a tile of that width asks for it.
    ///
    /// One chunk is covered by one far tile, so one of the four is what gets
    /// read, and a chunk whose detail arrives while full-detail terrain still
    /// draws it reads none. Building all four up front cost 405 us of a far
    /// terrain thread for every chunk the world sent (`Column::reduced` walks
    /// every span of the footprint four times over), and held 85 columns
    /// beside the chunk's 256.
    pub(super) levels: [std::sync::OnceLock<TileColumns>; 4],
}
impl MeshInput {
    /// The spans of every cell, the tile's own samples unless the snapshot
    /// has actual visited detail there, then those of every edge.
    pub(super) fn unpack(&self, into: &mut FlatSpans) {
        let cells = self.overrides.iter().enumerate();
        let cells = cells.map(|(index, over)| match over {
            Some(source) => source.cell(),
            None => self.base.cell(index),
        });
        let edges = self.neighbors.iter().flatten();
        into.fill(cells.chain(edges.map(|edge| edge.column.cell())));
    }
    pub(super) fn columns<'a>(&self, spans: &'a FlatSpans) -> [&'a [Span]; CELLS * CELLS] {
        std::array::from_fn(|index| spans.get(index))
    }
    pub(super) fn edges<'a>(&self, spans: &'a FlatSpans) -> [Vec<mesh::EdgeColumn<'a>>; 4] {
        let mut next = CELLS * CELLS..;
        std::array::from_fn(|side| {
            self.neighbors[side]
                .iter()
                .map(|edge| mesh::EdgeColumn {
                    start: edge.start,
                    end: edge.end,
                    spans: spans.get(next.next().expect("one for each edge")),
                    unknown: edge.unknown,
                })
                .collect()
        })
    }
}
impl ReducedColumns {
    pub(super) fn new(columns: Arc<[Column; 256]>) -> Self {
        Self::from_tile(Arc::new(TileColumns::from_columns(columns.as_slice())))
    }
    pub(super) fn from_tile(columns: Arc<TileColumns>) -> Self {
        Self {
            columns,
            levels: std::array::from_fn(|_| std::sync::OnceLock::new()),
        }
    }
    /// Builds the reduction levels whose bit is set in `levels`
    /// (`Shared::detail_widths`), off the render thread.
    pub(super) fn warm(self, levels: u8) -> Self {
        if levels != 0 {
            self.unpacked(|columns| {
                for (level, reduced) in self.levels.iter().enumerate() {
                    if levels & (1 << level) != 0 {
                        reduced.get_or_init(|| Self::reduce(columns, level));
                    }
                }
            });
        }
        self
    }
    fn unpacked<R>(&self, read: impl FnOnce(&FlatSpans) -> R) -> R {
        thread_local! {
            static UNPACKED: std::cell::RefCell<FlatSpans> = std::cell::RefCell::default();
        }
        UNPACKED.with_borrow_mut(|flat| {
            flat.fill((0..self.columns.len()).map(|index| self.columns.cell(index)));
            read(flat)
        })
    }
    /// The chunk reduced to cells `2 << level` blocks wide, built once.
    pub(super) fn level(&self, level: usize) -> &TileColumns {
        self.levels[level].get_or_init(|| self.unpacked(|columns| Self::reduce(columns, level)))
    }
    fn reduce(columns: &FlatSpans, level: usize) -> TileColumns {
        let width = 2 << level;
        // Timed on whichever thread first asks for this width, so the
        // frame profile tells a reduction apart from the column copying
        // around it (`Lod::apply_detail` does both).
        crate::spans::time("lod_reduce", || {
            let side = 16 / width;
            let count = side * side;
            let mut offsets = Vec::with_capacity(count + 1);
            offsets.push(0u32);
            REDUCE.with_borrow_mut(|scratch| {
                scratch.spans.clear();
                for z in 0..side {
                    for x in 0..side {
                        reduce_spans_into(
                            |dx, dz| columns.get(dz * 16 + dx),
                            x * width,
                            z * width,
                            width,
                            &mut scratch.events,
                            &mut scratch.sorted,
                            &mut scratch.votes,
                            &mut scratch.coverage,
                            &mut scratch.spans,
                        );
                        offsets.push(scratch.spans.len() as u32);
                    }
                }
                TileColumns::from_cells(count, |i| {
                    let cell = offsets[i] as usize..offsets[i + 1] as usize;
                    (scratch.spans.as_slice()[cell].iter().copied(), None)
                })
            })
        })
    }
    #[cfg(test)]
    pub(super) fn get(&self, x: usize, z: usize, width: usize) -> Vec<Span> {
        self.cell(x, z, width).collect()
    }
    pub(super) fn cell(&self, x: usize, z: usize, width: usize) -> CellSpans<'_> {
        if width == 1 {
            return self.columns.cell(z * 16 + x);
        }
        let level = width.trailing_zeros() as usize - 1;
        self.level(level)
            .cell((z / width) * (16 / width) + x / width)
    }
}
pub(super) enum Job {
    Sample(TileKey),
    /// Summarize the chunk `Shared::observed` holds for this column.
    Observe((i32, i32)),
    /// A sampling thread took the snapshot work. Keep its place so the
    /// coordinator still stores edits and answers detail requests in order.
    Preparing((i32, i32), mpsc::Receiver<Observation>),
    RequestDetail {
        chunks: Vec<(i32, i32)>,
        center: [i32; 2],
        /// `Lod::refreshes` when asked: what was read before a later
        /// `refresh` may be older than what it announced.
        refreshes: u64,
    },
}
/// A chunk's columns on their way to the tiles over it: what `Lod::receive`
/// defers when a frame's [`DETAIL_BUDGET`] is spent.
pub(super) enum Summary {
    /// Reapply the current observed reduction to newly ready tiles.
    Cached((i32, i32)),
    /// A chunk's detail, and the `refreshes` of the request it answers.
    Detail((i32, i32), ReducedColumns, u64),
    /// A visited chunk's summary.
    Observed((i32, i32), ReducedColumns),
}
pub(super) enum Done {
    /// A chunk's detail, and the `refreshes` of the request it answers.
    Detail((i32, i32), ReducedColumns, u64),
    /// A visited chunk's summary (`Job::Observe`).
    Observed((i32, i32), ReducedColumns),
    DetailRequested,
    Sample {
        key: TileKey,
        tile: Option<TileColumns>,
    },
    Mesh {
        key: TileKey,
        version: u64,
        mesh: SectionMesh,
        canceled: Arc<AtomicBool>,
    },
    MeshCanceled {
        key: TileKey,
        version: u64,
    },
}
/// One tile's mesh job. Every job of a batch shares one immutable snapshot,
/// so tiles are meshed in parallel without cloning columns or maps.
pub(super) struct MeshJob {
    pub(super) snapshot: Arc<Snapshot>,
    pub(super) key: TileKey,
    pub(super) version: u64,
    pub(super) finer: Vec<TileKey>,
    pub(super) covered: Arc<FxHashSet<(i32, i32)>>,
    pub(super) bounds: Option<[i32; 4]>,
    pub(super) canceled: Arc<AtomicBool>,
}
pub(super) struct MeshQueued {
    /// Lower is more urgent: near tiles first.
    pub(super) priority: i64,
    pub(super) order: u64,
    pub(super) job: MeshJob,
}
impl PartialEq for MeshQueued {
    fn eq(&self, other: &Self) -> bool {
        self.priority == other.priority && self.order == other.order
    }
}
impl Eq for MeshQueued {}
impl PartialOrd for MeshQueued {
    fn partial_cmp(&self, other: &Self) -> Option<std::cmp::Ordering> {
        Some(self.cmp(other))
    }
}
impl Ord for MeshQueued {
    fn cmp(&self, other: &Self) -> std::cmp::Ordering {
        // `BinaryHeap` is a max-heap: lower priority values pop first.
        other
            .priority
            .cmp(&self.priority)
            .then(other.order.cmp(&self.order))
    }
}
/// A tile the sampler should produce next: by `class`
/// (`wanted_tiles`), then nearest first.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord)]
pub(super) struct Wanted {
    pub(super) class: u8,
    pub(super) distance: i64,
    pub(super) x: i32,
    pub(super) z: i32,
    pub(super) level: u8,
}
pub(super) struct Shared {
    /// The bounded sample queue first, then observations and detail requests.
    /// Each group is FIFO. Samplers can check for a tile in constant time
    /// even when a distance change queues tens of thousands of observations.
    pub(super) jobs: Mutex<VecDeque<Job>>,
    /// Tile meshes, nearest and most urgent first.
    pub(super) mesh_jobs: Mutex<std::collections::BinaryHeap<MeshQueued>>,
    /// The latest chunk to summarize per column, queued as `Job::Observe`
    /// once: edits made before the worker gets to it are summarized once.
    pub(super) observed: Mutex<FxHashMap<(i32, i32), ObservedChunk>>,
    /// `state_kinds`, from the first observed chunk's facts.
    pub(super) kinds: std::sync::OnceLock<Vec<u8>>,
    pub(super) wake: Condvar,
    pub(super) mesh_wake: Condvar,
    /// The far terrain is going away. The samplers hold it too (`LodSampler::set_stop`).
    pub(super) stop: Arc<AtomicBool>,
    /// Reduced far detail: samplers approximate wide cells.
    pub(super) approximate: AtomicBool,
    /// The near view's biome blend radius in blocks.
    pub(super) biome_blend: std::sync::atomic::AtomicU8,
    /// Tiles' quads get their looks: `mesh::Mesher::looks`.
    pub(super) looks: std::sync::atomic::AtomicU8,
    /// A `shaders/` pack draws the terrain: `mesh::Mesher::shader_pack`.
    pub(super) shader_pack: AtomicBool,
    /// Effective leaf setting for all workers meshing this view.
    pub(super) leaf_faces: std::sync::atomic::AtomicU8,
    /// The reduction levels `Lod::apply_detail` reads, one bit each (level
    /// `i` is a cell `2 << i` blocks wide), so the far terrain thread builds
    /// them before it sends a chunk's columns on.
    ///
    /// Learned rather than derived from the plan: a chunk's ancestors are
    /// read only where they were sampled, which the plan alone does not say.
    /// `apply_detail` sets a bit the first time it reads that width, so the
    /// first chunk of a width still reduces on the render thread and every
    /// chunk after it finds the work done. Bits are never cleared: a width
    /// the view has stopped using costs the worker a reduction nothing
    /// reads, and holding all four is exactly the eager behaviour this
    /// replaces.
    pub(super) detail_widths: std::sync::atomic::AtomicU8,
    /// On small machines, hold queued far meshing while near terrain loads.
    pub(super) mesh_held: AtomicBool,
    /// The near terrain is loading: the far threads step behind it
    /// (`horizon_threads::far_terrain_behind`) and, on macOS, come back once
    /// it is in.
    pub(super) near_loading: AtomicBool,
    /// Let the frame catch up before helping with more unloaded columns.
    pub(super) summaries_backlogged: AtomicBool,
}
/// Pops the next far-terrain mesh job from `shared.mesh_jobs`, waiting up to
/// `poll` when none is ready or meshing is held, and calling `release` only
/// after dropping the queue lock so `Lod` callers on the render thread never
/// wait on a worker's heap collection (#19332).
pub(super) fn take_mesh_job(
    shared: &Shared,
    poll: std::time::Duration,
    mut release: impl FnMut() -> bool,
) -> Option<MeshJob> {
    let mut jobs = shared.mesh_jobs.lock().unwrap();
    loop {
        if shared.stop.load(Ordering::Relaxed) {
            return None;
        }
        if shared.mesh_held.load(Ordering::Relaxed) {
            let guard = shared.mesh_wake.wait_timeout(jobs, poll).unwrap().0;
            drop(guard);
            release();
            jobs = shared.mesh_jobs.lock().unwrap();
            continue;
        }
        if let Some(job) = jobs.pop() {
            return Some(job.job);
        }
        let guard = shared.mesh_wake.wait_timeout(jobs, poll).unwrap().0;
        drop(guard);
        release();
        jobs = shared.mesh_jobs.lock().unwrap();
    }
}

impl Shared {
    pub(super) fn can_help_observe(&self) -> bool {
        !self.near_loading.load(Ordering::Relaxed)
            && !self.summaries_backlogged.load(Ordering::Relaxed)
    }
}

pub(super) enum SampleJob {
    Tile(TileKey),
    Observe((i32, i32), mpsc::SyncSender<Observation>),
}

/// A large render distance drop can leave tens of thousands of full-detail
/// columns drawn until their summaries reach the far tiles. Idle samplers
/// help the coordinator with the next few, never overtaking a grid sample.
/// Limit the lookahead even if a slow store holds up the coordinator.
pub(super) fn help_observe(jobs: &mut VecDeque<Job>) -> Option<SampleJob> {
    if jobs.len() <= OBSERVE_AHEAD {
        return None;
    }
    for job in jobs.iter_mut().take(OBSERVE_AHEAD) {
        if let Job::Observe(key) = *job {
            let (send, receive) = mpsc::sync_channel(1);
            *job = Job::Preparing(key, receive);
            return Some(SampleJob::Observe(key, send));
        }
    }
    None
}

/// Rests `sampler` once when it has had no job since `idle` for
/// [`horizon_threads::RELEASE_POLL`]. Threads also wake for jobs they don't get, so the time
/// decides and not the wake.
pub(super) fn rest_when_idle(idle: &mut Option<std::time::Instant>, sampler: &mut dyn LodSampler) {
    if idle.is_some_and(|since| since.elapsed() >= horizon_threads::RELEASE_POLL) {
        *idle = None;
        sampler.rest();
        horizon_threads::release_free_memory();
    }
}

/// Pops the next sample job from `shared.jobs`, releasing the queue lock
/// before calling `release` on a wait return (#19332).
pub(super) fn take_sample_job(
    shared: &Shared,
    poll: std::time::Duration,
    mut release: impl FnMut() -> bool,
) -> Option<SampleJob> {
    let mut jobs = shared.jobs.lock().unwrap();
    loop {
        if shared.stop.load(Ordering::Relaxed) {
            return None;
        }
        if let Some(&Job::Sample(key)) = jobs.front() {
            jobs.pop_front();
            return Some(SampleJob::Tile(key));
        }
        if shared.can_help_observe()
            && let Some(job) = help_observe(&mut jobs)
        {
            return Some(job);
        }
        let guard = shared.wake.wait_timeout(jobs, poll).unwrap().0;
        drop(guard);
        release();
        jobs = shared.jobs.lock().unwrap();
    }
}

/// Pops the next coordinator job from `shared.jobs` (summaries and detail
/// requests first, or sample jobs when `has_samplers` is false), waiting up to
/// `poll` when nothing is eligible and calling `release` outside the lock (#19332).
/// Returns `Err(())` when `shared.stop` is set.
pub(super) fn take_worker_job(
    shared: &Shared,
    has_samplers: bool,
    poll: std::time::Duration,
    mut release: impl FnMut() -> bool,
) -> std::result::Result<Option<Job>, ()> {
    let mut jobs = shared.jobs.lock().unwrap();
    if (jobs.is_empty() || (has_samplers && jobs.iter().all(|job| matches!(job, Job::Sample(_)))))
        && !shared.stop.load(Ordering::Relaxed)
    {
        let guard = shared.wake.wait_timeout(jobs, poll).unwrap().0;
        drop(guard);
        release();
        jobs = shared.jobs.lock().unwrap();
    }
    if shared.stop.load(Ordering::Relaxed) {
        return Err(());
    }
    // Summaries and detail requests first: they would otherwise wait behind a
    // whole queue of samples where no sampling threads take them.
    let other = jobs.iter().position(|job| !matches!(job, Job::Sample(_)));
    Ok(if let Some(index) = other {
        let job = jobs.remove(index);
        if jobs.len() > OBSERVE_AHEAD
            && matches!(job, Some(Job::Preparing(..) | Job::Observe(..)))
            && shared.can_help_observe()
        {
            // A slot opened, or sampling can resume after a backlog. Without
            // a wake here idle samplers can wait a full release poll (5 s).
            shared.wake.notify_one();
        }
        job
    } else if !has_samplers {
        jobs.pop_front()
    } else {
        None
    })
}

/// Puts the calling far terrain thread behind the near terrain while it
/// loads, and back once it is in. `behind`: where the thread is now.
pub(super) fn step_behind(shared: &Shared, behind: &mut bool) {
    let loading = shared.near_loading.load(Ordering::Relaxed);
    if loading != *behind {
        horizon_threads::far_terrain_behind(loading);
        *behind = loading;
    }
}

pub(super) struct Observation {
    pub(super) columns: Arc<[Column; 256]>,
    pub(super) reduced: ReducedColumns,
}

impl Observation {
    pub(super) fn prepare(shared: &Shared, key: (i32, i32)) -> Option<Self> {
        let observed = shared.observed.lock().unwrap().remove(&key)?;
        let kinds = shared.kinds.get()?;
        // Release the snapshot's section handles before reduction or storage.
        let columns = summarize_sections(observed.min_y, &observed.sections, kinds);
        drop(observed);
        let reduced =
            ReducedColumns::new(columns.clone()).warm(shared.detail_widths.load(Ordering::Relaxed));
        Some(Self { columns, reduced })
    }

    pub(super) fn finish(self, sampler: &mut dyn LodSampler, key: (i32, i32)) -> Done {
        sampler.observed(key, &self.columns);
        Done::Observed(key, self.reduced)
    }
}

impl Snapshot {
    /// Actual visited columns at this cell, when a saved/observed chunk has
    /// them. Sampled stand-ins are coarser.
    pub(super) fn visited_source(&self, wx: i32, wz: i32, width: i32) -> Option<ColumnSource> {
        let key = (wx.div_euclid(16), wz.div_euclid(16));
        if width == 1 {
            self.saved.get(&key).map(|columns| {
                ColumnSource::Saved(
                    columns.clone(),
                    (wz.rem_euclid(16) * 16 + wx.rem_euclid(16)) as u16,
                )
            })
        } else if width <= 16 {
            self.reduced.get(&key).map(|columns| {
                ColumnSource::Reduced(
                    columns.clone(),
                    width as u8,
                    wx.rem_euclid(16) as u16,
                    wz.rem_euclid(16) as u16,
                )
            })
        } else {
            None
        }
    }
    pub(super) fn neighbor_source(&self, wx: i32, wz: i32) -> Option<(ColumnSource, i32)> {
        for level in 0..=MAX_LEVEL {
            let size = 16 << level;
            let key = TileKey {
                x: wx.div_euclid(size),
                z: wz.div_euclid(size),
                level,
            };
            // `samples` holds exactly the active tiles.
            let Some(columns) = self.samples.get(&key) else {
                continue;
            };
            let stride = 1 << level;
            let [ox, _, oz] = key.origin();
            let x = (wx - ox) / stride;
            let z = (wz - oz) / stride;
            let (sx, sz) = (ox + x * stride, oz + z * stride);
            if let Some(column) = self.visited_source(sx, sz, stride) {
                return Some((column, stride));
            }
            return Some((
                ColumnSource::Tile(columns.clone(), (z * CELLS as i32 + x) as u16),
                stride,
            ));
        }
        None
    }
    /// Whether block column (wx, wz) lies in a planned tile that is not
    /// split, whatever drew it (nothing, here): the finest planned tile
    /// there. Past a split tile's out-of-range children, or past the plan,
    /// there is no terrain to wait for.
    pub(super) fn planned_leaf(&self, wx: i32, wz: i32) -> bool {
        (0..=MAX_LEVEL)
            .map(|level| {
                let size = 16 << level;
                TileKey {
                    x: wx.div_euclid(size),
                    z: wz.div_euclid(size),
                    level,
                }
            })
            .find(|key| self.nodes.contains(key))
            .is_some_and(|key| !self.split.contains(&key))
    }
    pub(super) fn mesh_input(&self, key: TileKey, finer: Vec<TileKey>) -> MeshInput {
        let stride = key.size() / CELLS as i32;
        let [ox, _, oz] = key.origin();
        let base = self
            .samples
            .get(&key)
            .cloned()
            .unwrap_or_else(TileColumns::empty);
        let overrides = std::array::from_fn(|index| {
            let x = index % CELLS;
            let z = index / CELLS;
            self.visited_source(ox + x as i32 * stride, oz + z as i32 * stride, stride)
        });
        let neighbors = std::array::from_fn(|direction| {
            let mut edge = Vec::new();
            let mut offset = 0;
            while offset < key.size() {
                let (wx, wz) = match direction {
                    0 => (ox - 1, oz + offset),
                    1 => (ox + key.size(), oz + offset),
                    2 => (ox + offset, oz - 1),
                    _ => (ox + offset, oz + key.size()),
                };
                // Nothing drawn across the edge: still to come when planned,
                // so no wall is drawn against it; empty past the plan.
                let (column, neighbor_stride, unknown) = match self.neighbor_source(wx, wz) {
                    Some((column, stride)) => (column, stride, false),
                    None => (ColumnSource::Empty, stride, self.planned_leaf(wx, wz)),
                };
                let coordinate = if direction < 2 { wz } else { wx };
                let width = (neighbor_stride - coordinate.rem_euclid(neighbor_stride))
                    .min(key.size() - offset);
                edge.push(EdgeSource {
                    start: offset,
                    end: offset + width,
                    column,
                    unknown,
                });
                offset += width;
            }
            edge
        });
        MeshInput {
            base,
            overrides,
            neighbors,
            finer,
        }
    }
}

/// Removes the queued sample jobs `keep` rejects (in queue order, best
/// first) and frees their slots; the tiles removed.
pub(super) fn drop_queued_samples(
    shared: &Shared,
    pending: &mut FxHashSet<TileKey>,
    mut keep: impl FnMut(&TileKey) -> bool,
) -> Vec<TileKey> {
    let mut dropped = Vec::new();
    shared.jobs.lock().unwrap().retain(|job| match job {
        Job::Sample(key) if !keep(key) => {
            pending.remove(key);
            dropped.push(*key);
            false
        }
        _ => true,
    });
    dropped
}
