//! Bounded voxel-column terrain for distances beyond the resident chunk area.
//! Far tiles never enter World, lighting, simulation or the section cave graph.
use crate::{
    fast_hash::{FxHashMap, FxHashSet},
    mesher::SectionMesh,
    streaming::{LodSource, WorkerContext},
};
pub mod bake;
pub mod cache;
mod columns;
mod detail;
mod invalidation;
mod kept;
mod mesh;
#[cfg(test)]
pub(crate) use mesh::{far_look, far_top_vertex};
pub mod packed;
pub mod packed_columns;
mod plan;
mod samples;
mod scheduling;
mod summarize;
mod workers;

pub(crate) use columns::TileColumns;
use columns::*;
pub use columns::{Column, SNOW_ON_TOP, Span, Spans, Surface};
use invalidation::ALL_SIDES;
#[cfg(test)]
use invalidation::border_sides;
pub(crate) use plan::MAX_LEVEL;
use plan::*;
pub use plan::{MAX_CHUNKS, TileKey, ZoomAim};
use summarize::*;
pub(crate) use summarize::{state_kinds, summarize};
use workers::*;

use horizon_world::registry::BlockStateId;
use std::{
    collections::VecDeque,
    sync::{
        Arc, Condvar, Mutex,
        atomic::{AtomicBool, Ordering},
        mpsc,
    },
    thread,
};

const CELLS: usize = 16;
const MAX_SAVED: usize = 1024;
/// What `MAX_SAVED` shrinks to when the machine is short of memory (`horizon_threads::memory_budget`).
const MIN_SAVED: usize = 128;
/// How many resident chunks may wait for the worker's summary at once
/// (`Lod::observing`).
pub const OBSERVE_AHEAD: usize = 8;
/// The last `refresh`es `Lod::refreshed_since` tells apart by area.
const MAX_REFRESHED: usize = 64;

/// The coarsest tile level whose chunks are generated in full (trees,
/// structures) rather than sampled: cells of up to 4 blocks, out to about
/// 1024 blocks at Full far detail.
const DETAIL_LEVEL: u8 = 2;
/// Kept tiles come back a level at a time (`Lod::bring_back`) while at most
/// this many drawn tiles wait for their meshes.
const RETURN_BACKLOG: usize = 32;
/// Kept tiles of cells a chunk wide or less (levels up to this) come back once
/// the near terrain is in and the seam with it sampled, or this long after the
/// return: their thousands of meshes held up the near chunks' and the seam's,
/// showing caves through unmeshed ground meanwhile.
const RETURN_FINE_LEVEL: u8 = 4;
const RETURN_SEAM_WAIT: std::time::Duration = std::time::Duration::from_secs(10);
/// The most chunks one detail request asks for, one request each 250 ms:
/// generated ones arrive at the decoration threads' pace, cached ones at once.
const DETAIL_REQUEST: usize = 512;
/// How long one frame spends applying far detail and visited summaries
/// (`Lod::receive`).
///
/// Cached chunks answer a `DETAIL_REQUEST` all at once, and applying one
/// copies the columns of every tile over it (`Arc::make_mut` on a snapshot a
/// mesh job shares) and reduces the chunk to that tile's cell width. A whole
/// burst in one frame cost 273 ms of it on the render thread, flying over far
/// terrain at `lodDistance` 256: 18 FPS average, 482 ms at the 99th
/// percentile, where the median frame was 6 ms. What the budget leaves waits
/// in `Lod::detail_backlog` for the frames after it.
const DETAIL_BUDGET: std::time::Duration = std::time::Duration::from_millis(3);
/// How long a drawn tile whose columns arriving chunk detail changed waits
/// after its last mesh before the next one. Decoration delivers a batch a
/// chunk at a time: meshed at once, a tile was meshed and uploaded again for
/// nearly every chunk, 17 meshes a tile over a build at distance 128, a third
/// of them for nothing. Anything else that changes a tile, or a tile covered
/// by an active [`ZoomAim`] cone, meshes it at once.
const REFINE_REMESH: std::time::Duration = std::time::Duration::from_millis(500);

/// A background worker, sampling and meshing threads, and a bounded queue of
/// sample jobs (`sample_jobs`). Only the current view's quadtree and a
/// bounded set of visited summaries are retained.
pub struct Lod {
    shared: Arc<Shared>,
    source: Option<Arc<dyn LodSource>>,
    thread: Option<thread::JoinHandle<()>>,
    mesh_threads: Vec<thread::JoinHandle<()>>,
    results: mpsc::Receiver<Done>,
    #[cfg(test)]
    context: Option<Arc<WorkerContext>>,
    /// A finished mesh job may have changed the selection of its ancestors.
    reselect: bool,
    area: Option<([i32; 2], i32, u32, i32, bool, Option<(ZoomAim, i32)>)>,
    plan: Plan,
    /// Reduced far detail (`set_reduced_detail`).
    reduced_detail: bool,
    pending: FxHashSet<TileKey>,
    detail_masks: FxHashMap<TileKey, [u64; 4]>,
    detail_request_pending: bool,
    /// Detail and visited summaries past a frame's [`DETAIL_BUDGET`], applied
    /// on the frames after it. Bounded by what the worker sends: a detail
    /// request is one per 250 ms and only for chunks whose detail is missing,
    /// so this drains between bursts rather than growing with the view.
    detail_backlog: std::collections::VecDeque<Summary>,
    /// `refresh`es so far (`Job::RequestDetail`), and the areas of the last
    /// ones, each with its number.
    refreshes: u64,
    refreshed: VecDeque<(u64, [i32; 4])>,
    detail_request_at: std::time::Instant,
    /// Four threads or fewer: far work waits for the near terrain (`hold`).
    small: bool,
    /// Sample jobs that may be queued or running at once.
    sample_jobs: usize,
    /// The near terrain is loading (`set_near_loading`).
    near_loading: bool,
    /// The world entry's first near load limits far work (`limited`).
    first_load: FirstLoad,
    /// While `limited`: a sample went last, so a dirty tile is meshed next.
    mesh_turn: bool,
    /// When `request_samples` last started a job while held.
    held_sample_at: std::time::Instant,
    /// Tiles whose sampling failed, and when they may be asked again.
    retry: FxHashMap<TileKey, std::time::Instant>,
    /// Each tile's samples, shared with mesh jobs in flight.
    ready: FxHashMap<TileKey, Arc<TileColumns>>,
    /// Fully covered subtrees, by tile.
    complete: FxHashMap<TileKey, bool>,
    /// Sampled tiles whose source has more since (`refresh`): sampled again,
    /// their old samples drawn meanwhile.
    stale: FxHashSet<TileKey>,
    /// Stale tiles `refresh`ed again while sampled: that sample may be older.
    restale: FxHashSet<TileKey>,
    active: FxHashSet<TileKey>,
    /// The active tiles' `ready` samples, as mesh jobs read them (`sync_sample`).
    mesh_samples: samples::Samples,
    /// Tiles needing a mesh, with the revision their job must carry.
    dirty: FxHashMap<TileKey, u64>,
    /// The newest revision of each active tile's mesh.
    mesh_version: FxHashMap<TileKey, u64>,
    /// The newest revision accepted by the renderer for each active tile.
    /// Older in-flight results can still fill a hole while a newer job waits.
    shown_version: FxHashMap<TileKey, u64>,
    /// Cancellation tokens for queued or running jobs of active tiles.
    mesh_cancel: FxHashMap<TileKey, Arc<AtomicBool>>,
    next_version: u64,
    /// Mesh jobs queued or running; the cutout waits for all of them.
    outstanding_meshes: usize,
    /// Workers in the mesh pool (dispatch coalesces above four each).
    mesh_workers: usize,
    /// Tiles whose active replacement mesh has been returned and applied.
    meshed: FxHashSet<TileKey>,
    /// Dirty tiles waiting out [`REFINE_REMESH`]: only detail changed them. With
    /// the revision last sent for meshing, which already covers what the tile
    /// covers: neither a removal nor the cutout waits for the detail.
    refining: FxHashMap<TileKey, u64>,
    /// Arriving detail is being applied: what `mark_mesh` marks may wait.
    marking_detail: bool,
    /// The tiles meshed within the last [`REFINE_REMESH`], and when.
    recent_meshes: FxHashMap<TileKey, std::time::Instant>,
    /// Active tiles whose current revision has no mesh yet.
    unmeshed: FxHashSet<TileKey>,
    /// Tiles that left the selection. The renderer may only fade them out
    /// once every active tile overlapping them has its mesh, or a hole opens.
    removed_pending: FxHashSet<TileKey>,
    /// Released removals, returned to the renderer this update.
    removed: Vec<TileKey>,
    /// The columns left out: `full` and `retiring`.
    covered: Arc<FxHashSet<(i32, i32)>>,
    covered_bounds: Option<[i32; 4]>,
    /// The full-detail columns `update` was last given.
    full: FxHashSet<(i32, i32)>,
    /// Columns that left the full-detail area, still left out (their
    /// full-detail meshes still drawn) until the tile planned there is ready
    /// (`Plan::replaces`). Tiles inside that area are never sampled: when the
    /// render distance shrinks, their coarsest ancestors would otherwise
    /// stand in for it for minutes.
    retiring: FxHashSet<(i32, i32)>,
    /// Columns that started retiring since the game last took them
    /// (`take_summary_asks`): a resident chunk there is summarized now, not
    /// when it arrived (`summarizes_arrivals`).
    summary_asks: FxHashSet<(i32, i32)>,
    /// Summaries queued (`observe`) and not applied yet, by column: a
    /// retiring column waits for its own instead of asking the source for
    /// detail, which could be drawn for a few frames before it.
    summarizing: FxHashMap<(i32, i32), u32>,
    /// The covered columns the active meshes leave out, when a mesh job
    /// has finished since the last `take_cutout`.
    cutout: Option<Arc<FxHashSet<(i32, i32)>>>,
    /// Covered columns changed while meshes were in flight: the renderer must
    /// not drop full-detail sections before every replacement is uploaded.
    cutout_pending: Option<Arc<FxHashSet<(i32, i32)>>>,
    /// Active tiles whose mesh must be accepted before the cutout publishes.
    cutout_waiting: FxHashSet<TileKey>,
    /// Unsample final tiles, nearest first. Rebuilt when the view changes,
    /// not scanned every frame.
    wanted: std::collections::BinaryHeap<std::cmp::Reverse<Wanted>>,
    wanted_at: Option<[i32; 2]>,
    wanted_stale: bool,
    saved: Saved,
    reduced: Reduced,
    saved_order: VecDeque<(i32, i32)>,
    /// Tiles the plan let go, taken back on a return instead of sampled again.
    kept: kept::KeptTiles,
    /// Kept tiles the plan wants again, not taken back yet (`bring_back`).
    returning: Vec<TileKey>,
    /// When the plan last asked kept tiles back (`RETURN_SEAM_WAIT`).
    returned_at: std::time::Instant,
    /// `LodSource::keeps_observed`: tiles sampled without an observed chunk
    /// are sampled again (`resample_over`).
    keeps_observed: bool,
    counters: Counters,
    /// `HORIZON_LOD_MESH_DIGEST=1`: a hash of each accepted tile mesh, for
    /// `Lod::mesh_digest` (tests of changes that must not change a mesh).
    mesh_hashes: Option<FxHashMap<TileKey, u64>>,
}

fn digest_mesh(mesh: &SectionMesh) -> u64 {
    use std::hash::{Hash, Hasher};
    let mut h = std::collections::hash_map::DefaultHasher::new();
    bytemuck::cast_slice::<_, u8>(&mesh.solid).hash(&mut h);
    bytemuck::cast_slice::<_, u8>(&mesh.translucent).hash(&mut h);
    mesh.packed.hash(&mut h);
    bytemuck::cast_slice::<_, u8>(&mesh.solid_looks).hash(&mut h);
    bytemuck::cast_slice::<_, u8>(&mesh.translucent_looks).hash(&mut h);
    h.finish()
}
/// Work the far pipeline has done, for `status` (`Lod::counters`).
#[derive(Clone, Copy, Debug, Default)]
pub struct Counters {
    pub tile_samples: u64,
    pub detail_chunks: u64,
    pub mesh_jobs: u64,
}
impl Lod {
    /// Set before the first update. A graphics reload replaces both mesh pools.
    pub fn set_biome_blend(&self, radius: i32) {
        self.shared
            .biome_blend
            .store(radius.clamp(0, 7) as u8, Ordering::Relaxed);
    }
    /// Tiles meshed from now on carry their quads' looks for a shader pack that reads them
    /// (`Mesher::looks`), with the Nether's face shades where `nether`.
    pub fn set_looks(&self, looks: bool, nether: bool) {
        let mode = if looks { 1 + u8::from(nether) } else { 0 };
        self.shared.looks.store(mode, Ordering::Relaxed);
    }
    /// Tiles meshed from now on are for a `shaders/` pack (`Mesher::shader_pack`).
    pub fn set_shader_pack(&self, on: bool) {
        self.shared.shader_pack.store(on, Ordering::Relaxed);
    }
    /// Use the resident sections' leaf settings. Changing either rebuilds the view.
    pub fn set_leaf_faces(&self, cutouts: bool, mode: crate::graphics::LeafCullingMode) {
        let faces = mesh::LeafFaces::for_view(cutouts, mode);
        self.shared.leaf_faces.store(faces as u8, Ordering::Relaxed);
    }
    pub fn new(source: Arc<dyn LodSource>, context: Arc<WorkerContext>) -> Self {
        Self::assemble(Some(source), Some(context), true)
    }
    pub fn source_invalidated(&self) -> bool {
        self.source
            .as_ref()
            .is_some_and(|source| source.invalidated())
    }
    pub fn source_validation_accepted(&self) -> bool {
        self.source
            .as_ref()
            .is_some_and(|source| source.validation_accepted())
    }
    /// Scheduler-only instance for tests: no worker threads, so a test can
    /// pop the jobs it queued and finish samples itself.
    #[cfg(test)]
    fn scheduler_for_test() -> Self {
        Self::assemble(None, None, false)
    }
    fn assemble(
        source: Option<Arc<dyn LodSource>>,
        context: Option<Arc<WorkerContext>>,
        workers: bool,
    ) -> Self {
        let keeps_observed = source
            .as_ref()
            .is_some_and(|source| source.keeps_observed());
        let source_for_status = source.clone();
        let cores = horizon_threads::worker_count();
        let waiting = source.as_ref().and_then(|source| source.waiting_samplers());
        let sampler_threads = sampler_threads(cores, waiting);
        let shared = Arc::new(Shared {
            jobs: Mutex::new(VecDeque::new()),
            mesh_jobs: Mutex::new(std::collections::BinaryHeap::new()),
            observed: Mutex::new(FxHashMap::default()),
            kinds: std::sync::OnceLock::new(),
            wake: Condvar::new(),
            mesh_wake: Condvar::new(),
            stop: Arc::default(),
            approximate: AtomicBool::new(false),
            biome_blend: Default::default(),
            looks: Default::default(),
            shader_pack: AtomicBool::new(false),
            leaf_faces: Default::default(),
            detail_widths: std::sync::atomic::AtomicU8::new(0),
            mesh_held: AtomicBool::new(false),
            near_loading: AtomicBool::new(false),
            summaries_backlogged: AtomicBool::new(false),
        });
        let worker = shared.clone();
        let (tx, results) = mpsc::channel();
        #[cfg(test)]
        let lod_context = context.clone();
        // Meshing runs on its own pool: one worker serialized every dirty
        // tile of a batch, however many cores the machine had.
        let mut mesh_threads = Vec::new();
        let mut handle = None;
        if workers {
            let source = source.expect("workers need a terrain source");
            for _ in 0..meshing_threads(cores) {
                let shared = shared.clone();
                let tx = tx.clone();
                let context = context.clone().expect("mesh workers need a context");
                mesh_threads.push(
                    thread::Builder::new()
                        .name("Far meshing".into())
                        .spawn(move || {
                            horizon_threads::far_terrain_current();
                            let mut behind = true;
                            let mut mesher = mesh::Mesher::default();
                            let mut spans = columns::FlatSpans::default();
                            loop {
                                let Some(job) = take_mesh_job(
                                    &shared,
                                    horizon_threads::RELEASE_POLL,
                                    horizon_threads::release_if_asked,
                                ) else {
                                    return;
                                };
                                if job.canceled.load(Ordering::Acquire) {
                                    if tx
                                        .send(Done::MeshCanceled {
                                            key: job.key,
                                            version: job.version,
                                        })
                                        .is_err()
                                    {
                                        return;
                                    }
                                    continue;
                                }
                                step_behind(&shared, &mut behind);
                                let keep_finer = !job.finer.is_empty();
                                let input = job.snapshot.mesh_input(job.key, job.finer);
                                input.unpack(&mut spans);
                                let columns = input.columns(&spans);
                                let edges = input.edges(&spans);
                                mesher.biome_blend = shared.biome_blend.load(Ordering::Relaxed);
                                mesher.looks = shared.looks.load(Ordering::Relaxed);
                                mesher.shader_pack = shared.shader_pack.load(Ordering::Relaxed);
                                mesher.leaf_faces = match shared.leaf_faces.load(Ordering::Relaxed)
                                {
                                    3 => mesh::LeafFaces::Hidden,
                                    2 => mesh::LeafFaces::All,
                                    1 => mesh::LeafFaces::Shell,
                                    _ => mesh::LeafFaces::Opaque,
                                };
                                let mut mesh = mesher.mesh(
                                    job.key,
                                    &columns,
                                    &job.covered,
                                    job.bounds,
                                    &context,
                                    &edges,
                                    &input.finer,
                                );
                                // Sorts the quads by facing side without
                                // building near-section compact records or
                                // unused meshlets: `Renderer::upload_lod`
                                // never consumes `mesh.meshlets`, and far-tile
                                // compact records (`lod::packed`) are laid out
                                // immediately below.
                                mesh.sort_solid_for_lod();
                                crate::lod::packed::lay_out(&mut mesh);
                                mesh.keep = keep_finer
                                    || tile_overlaps_covered(job.key, &job.covered, job.bounds);
                                if job.canceled.load(Ordering::Acquire) {
                                    if tx
                                        .send(Done::MeshCanceled {
                                            key: job.key,
                                            version: job.version,
                                        })
                                        .is_err()
                                    {
                                        return;
                                    }
                                    continue;
                                }
                                if tx
                                    .send(Done::Mesh {
                                        key: job.key,
                                        version: job.version,
                                        mesh,
                                        canceled: job.canceled,
                                    })
                                    .is_err()
                                {
                                    return;
                                }
                                // The mesher keeps its scratch between tiles, and a tile's
                                // buffers are large: an ask between two of them is when this
                                // worker can give the peak's pages back (#19332).
                                horizon_threads::release_if_asked();
                            }
                        })
                        .expect("far meshing worker"),
                );
            }
            handle = Some(
                thread::Builder::new()
                    .name("Far terrain".into())
                    .spawn(move || {
                        // Ticks and frames come first (horizon_threads).
                        horizon_threads::far_terrain_current();
                        let mut behind = true;
                        let mut sampler = source.sampler();
                        sampler.set_stop(&worker.stop);
                        let count = sampler_threads;
                        let mut sampling = Vec::new();
                        for _ in 0..count {
                            let Some(mut sample) = sampler.fork() else {
                                break;
                            };
                            let shared = worker.clone();
                            let tx = tx.clone();
                            sampling.push(
                                thread::Builder::new()
                                    .name("Far sampling".into())
                                    .spawn(move || {
                                        horizon_threads::far_terrain_current();
                                        let mut behind = true;
                                        loop {
                                            let mut idle = Some(std::time::Instant::now());
                                            let Some(job) = take_sample_job(
                                                &shared,
                                                horizon_threads::RELEASE_POLL,
                                                || {
                                                    rest_when_idle(&mut idle, sample.as_mut());
                                                    horizon_threads::release_if_asked()
                                                },
                                            ) else {
                                                return;
                                            };
                                            step_behind(&shared, &mut behind);
                                            let key = match job {
                                                SampleJob::Tile(key) => key,
                                                SampleJob::Observe(key, send) => {
                                                    if let Some(observation) =
                                                        Observation::prepare(&shared, key)
                                                    {
                                                        let _ = send.send(observation);
                                                    }
                                                    horizon_threads::release_if_asked();
                                                    continue;
                                                }
                                            };
                                            let [x, _, z] = key.origin();
                                            sample.set_approximate(
                                                shared.approximate.load(Ordering::Relaxed),
                                            );
                                            let samples =
                                                sample.grid(x, z, key.size() / CELLS as i32, CELLS);
                                            if shared.stop.load(Ordering::Relaxed) {
                                                return;
                                            }
                                            let tile = (samples.len() == CELLS * CELLS)
                                                .then(|| TileColumns::from_columns(&samples));
                                            if tx.send(Done::Sample { key, tile }).is_err() {
                                                return;
                                            }
                                            horizon_threads::release_if_asked();
                                        }
                                    })
                                    .expect("far sampling worker"),
                            );
                        }
                        let mut asked = 0;
                        let mut idle = Some(std::time::Instant::now());
                        'work: loop {
                            for (key, columns) in sampler.drain_details() {
                                // Draining reads saved chunks too.
                                idle = Some(std::time::Instant::now());
                                // A batch takes long to reduce, and `Lod`'s drop waits for it.
                                if worker.stop.load(Ordering::Relaxed) {
                                    break 'work;
                                }
                                if tx
                                    .send(Done::Detail(
                                        key,
                                        ReducedColumns::new(columns)
                                            .warm(worker.detail_widths.load(Ordering::Relaxed)),
                                        asked,
                                    ))
                                    .is_err()
                                {
                                    break 'work;
                                }
                            }
                            let Ok(job) = take_worker_job(
                                &worker,
                                !sampling.is_empty(),
                                std::time::Duration::from_millis(100),
                                horizon_threads::release_if_asked,
                            ) else {
                                break;
                            };
                            let Some(job) = job else {
                                rest_when_idle(&mut idle, sampler.as_mut());
                                continue;
                            };
                            idle = Some(std::time::Instant::now());
                            step_behind(&worker, &mut behind);
                            let done = match job {
                                Job::Observe(key) => {
                                    let Some(observation) = Observation::prepare(&worker, key)
                                    else {
                                        continue;
                                    };
                                    observation.finish(sampler.as_mut(), key)
                                }
                                Job::Preparing(key, receive) => {
                                    let Ok(observation) = receive.recv() else {
                                        continue;
                                    };
                                    observation.finish(sampler.as_mut(), key)
                                }
                                Job::RequestDetail {
                                    chunks,
                                    center,
                                    refreshes,
                                } => {
                                    asked = refreshes;
                                    sampler.request_detail(&chunks, center);
                                    Done::DetailRequested
                                }
                                Job::Sample(key) => {
                                    let [x, _, z] = key.origin();
                                    sampler.set_approximate(
                                        worker.approximate.load(Ordering::Relaxed),
                                    );
                                    let samples =
                                        sampler.grid(x, z, key.size() / CELLS as i32, CELLS);
                                    let tile = (samples.len() == CELLS * CELLS)
                                        .then(|| TileColumns::from_columns(&samples));
                                    Done::Sample { key, tile }
                                }
                            };
                            if tx.send(done).is_err() {
                                break;
                            }
                            horizon_threads::release_if_asked();
                        }
                        let jobs = worker.jobs.lock();
                        worker.stop.store(true, Ordering::Relaxed);
                        drop(jobs);
                        worker.wake.notify_all();
                        for handle in sampling {
                            let _ = handle.join();
                        }
                    })
                    .expect("far terrain worker"),
            );
        }

        let ram = horizon_threads::memory_budget::cache_ram_bytes(horizon_system::ram_bytes());
        Self {
            shared,
            source: source_for_status,
            thread: handle,
            mesh_threads,
            results,
            #[cfg(test)]
            context: lod_context,
            reselect: true,
            area: None,
            reduced_detail: false,
            plan: Plan::default(),
            pending: FxHashSet::default(),
            detail_masks: FxHashMap::default(),
            detail_request_pending: false,
            detail_backlog: std::collections::VecDeque::new(),
            refreshes: 0,
            refreshed: VecDeque::new(),
            detail_request_at: std::time::Instant::now(),
            small: cores <= 4,
            sample_jobs: queued_samples(cores, waiting),
            near_loading: false,
            // Armed explicitly on world entry (`arm_first_load`), so rebuilds
            // (shader pack changes, resource reloads, settings toggles) in an
            // already-loaded world never start a new first-load hold.
            first_load: FirstLoad::Over,
            mesh_turn: false,
            held_sample_at: std::time::Instant::now(),
            retry: FxHashMap::default(),
            ready: FxHashMap::default(),
            complete: FxHashMap::default(),
            active: FxHashSet::default(),
            mesh_samples: samples::Samples::default(),
            dirty: FxHashMap::default(),
            mesh_version: FxHashMap::default(),
            shown_version: FxHashMap::default(),
            mesh_cancel: FxHashMap::default(),
            next_version: 1,
            outstanding_meshes: 0,
            mesh_workers: meshing_threads(cores),
            meshed: FxHashSet::default(),
            refining: FxHashMap::default(),
            marking_detail: false,
            recent_meshes: FxHashMap::default(),
            unmeshed: FxHashSet::default(),
            removed_pending: FxHashSet::default(),
            stale: FxHashSet::default(),
            restale: FxHashSet::default(),
            removed: Vec::new(),
            covered: Arc::default(),
            covered_bounds: None,
            full: FxHashSet::default(),
            retiring: FxHashSet::default(),
            summary_asks: FxHashSet::default(),
            summarizing: FxHashMap::default(),
            cutout: None,
            cutout_pending: None,
            cutout_waiting: FxHashSet::default(),
            wanted: std::collections::BinaryHeap::new(),
            wanted_at: None,
            wanted_stale: true,
            saved: Saved::default(),
            reduced: Reduced::default(),
            saved_order: VecDeque::new(),
            kept: kept::KeptTiles::new(kept::KEPT_FOR, kept::kept_bytes_for_ram(ram)),
            returning: Vec::new(),
            returned_at: std::time::Instant::now(),
            keeps_observed,
            counters: Counters::default(),
            mesh_hashes: std::env::var_os("HORIZON_LOD_MESH_DIGEST").map(|_| FxHashMap::default()),
        }
    }
    /// The solid ground at block column (x, z): its top face's height and
    /// its block, from the finest tile sampled there. For aiming past the
    /// resident chunks (`game.raycast`); water is passed, as the view's ray
    /// passes it.
    pub fn ground(&self, x: i32, z: i32) -> Option<(i32, BlockStateId)> {
        self.surface(x, z).map(|s| (s.height, s.state))
    }
    /// The surface at block column (x, z) as the far terrain draws it: from
    /// the finest tile sampled there whose cell holds one, whether or not the
    /// chunk is loaded (a client mod's map past the loaded chunks).
    pub fn surface(&self, x: i32, z: i32) -> Option<Surface> {
        surface_in(&self.ready, x, z)
    }
    /// The highest retained material run in each cell of this exact ready tile,
    /// in row-major order. Detailed tiles can hold runs without surface metadata.
    /// No fallback to another level and no work scheduled for a missing tile.
    pub fn tile_top_spans(
        &self,
        key: TileKey,
    ) -> Option<impl ExactSizeIterator<Item = Option<Span>> + '_> {
        let tile = self
            .ready
            .get(&key)
            .filter(|tile| tile.len() == CELLS * CELLS)?;
        Some((0..CELLS * CELLS).map(|index| tile.cell(index).last()))
    }

    /// A tile's samples as though its source had returned them, for a test
    /// outside this crate reading the far terrain.
    #[cfg(feature = "test-support")]
    pub fn insert_ready_for_test(&mut self, key: TileKey, columns: Vec<Column>) {
        self.ready
            .insert(key, Arc::new(TileColumns::from_columns(&columns)));
    }
    pub fn stats(&self) -> (usize, usize) {
        (self.active.len(), self.ready.len())
    }
    /// How many entries each of the far terrain's collections holds, for `horizon-ctl memory`:
    /// a collection that grows with the distance travelled, not with the view, shows here.
    pub fn collections(&self) -> Vec<(&'static str, usize)> {
        vec![
            ("pending", self.pending.len()),
            ("detail_masks", self.detail_masks.len()),
            ("retry", self.retry.len()),
            ("ready", self.ready.len()),
            ("complete", self.complete.len()),
            ("stale", self.stale.len()),
            ("active", self.active.len()),
            ("dirty", self.dirty.len()),
            ("mesh_version", self.mesh_version.len()),
            ("shown_version", self.shown_version.len()),
            ("mesh_cancel", self.mesh_cancel.len()),
            ("meshed", self.meshed.len()),
            ("unmeshed", self.unmeshed.len()),
            ("removed_pending", self.removed_pending.len()),
            ("covered", self.covered.len()),
            ("full", self.full.len()),
            ("retiring", self.retiring.len()),
            ("summary_asks", self.summary_asks.len()),
            ("summarizing", self.summarizing.len()),
            ("wanted", self.wanted.len()),
            ("saved", self.saved.len()),
            ("reduced", self.reduced.len()),
            ("saved_order", self.saved_order.len()),
            ("detail_backlog", self.detail_backlog.len()),
            ("observed", self.shared.observed.lock().unwrap().len()),
            ("jobs", self.shared.jobs.lock().unwrap().len()),
            ("mesh_jobs", self.shared.mesh_jobs.lock().unwrap().len()),
            ("outstanding_meshes", self.outstanding_meshes),
            ("plan_nodes", self.plan.nodes.len()),
        ]
    }
    /// The tiles kept for a return, and about how many bytes they hold.
    pub fn kept(&self) -> (usize, usize) {
        (self.kept.len(), self.kept.bytes())
    }
    pub fn progress(&self) -> (usize, usize) {
        let mut desired = 0;
        let mut sampled = 0;
        for key in self.plan.nodes.iter() {
            if !self.plan.split.contains(key) {
                desired += 1;
                sampled += usize::from(self.ready.contains_key(key));
            }
        }
        (desired, sampled)
    }
    /// Drawn columns that take their chunk's generated detail (trees,
    /// structures; `request_detail`), and how many of them have it.
    /// `refined_samples` counts the detail of every drawn tile instead.
    pub fn detail_progress(&self) -> (usize, usize) {
        self.active
            .iter()
            .filter(|key| self.wants_detail(key))
            .fold((0, 0), |(wanted, refined), key| {
                let mask = self.detail_masks.get(key).map_or(0, detail_count);
                (wanted + CELLS * CELLS, refined + mask)
            })
    }
    pub fn counters(&self) -> Counters {
        self.counters
    }
    /// Order-free hash of the newest accepted mesh of every active tile
    /// (`HORIZON_LOD_MESH_DIGEST=1`), with the tile count; None when off.
    pub fn mesh_digest(&self) -> Option<(u64, usize)> {
        let hashes = self.mesh_hashes.as_ref()?;
        if let Some(path) = std::env::var_os("HORIZON_LOD_MESH_DUMP") {
            let mut lines: Vec<_> = self
                .active
                .iter()
                .filter_map(|key| Some((key.level, key.x, key.z, hashes.get(key)?)))
                .collect();
            lines.sort_unstable();
            let text: String = lines
                .iter()
                .map(|(level, x, z, hash)| format!("{level} {x} {z} {hash:016x}\n"))
                .collect();
            let _ = std::fs::write(path, text);
        }
        let mut digest = 0u64;
        let mut tiles = 0;
        for key in &self.active {
            if let Some(hash) = hashes.get(key) {
                let mut h = std::collections::hash_map::DefaultHasher::new();
                std::hash::Hash::hash(&(key.x, key.z, key.level, hash), &mut h);
                digest = digest.wrapping_add(std::hash::Hasher::finish(&h));
                tiles += 1;
            }
        }
        Some((digest, tiles))
    }
    pub fn refined_samples(&self) -> usize {
        self.active
            .iter()
            .filter_map(|key| self.detail_masks.get(key))
            .map(detail_count)
            .sum()
    }
    /// An active tile whose columns take generated chunks' detail.
    fn wants_detail(&self, key: &TileKey) -> bool {
        key.level <= DETAIL_LEVEL
            && !self.plan.split.contains(key)
            && !(key.level == 0 && self.covered.contains(&(key.x, key.z)))
    }
    /// Whether an active [`ZoomAim`] cone covers `key`.
    fn in_zoom_aim(&self, key: TileKey, camera: [i32; 2]) -> bool {
        self.plan
            .aim
            .is_some_and(|(aim, camera_y)| aim.covers(key, [camera[0], camera_y, camera[1]]))
    }
    pub fn removed(&mut self) -> Vec<TileKey> {
        std::mem::take(&mut self.removed)
    }
    /// The full-detail columns the active meshes leave out, once per finished
    /// mesh job. Until a column leaves this set, nothing distant stands in for
    /// it: its full-detail terrain must still be drawn, in or past the render
    /// distance, or a hole opens there.
    pub fn take_cutout(&mut self) -> Option<FxHashSet<(i32, i32)>> {
        self.cutout.take().map(Arc::unwrap_or_clone)
    }
}
impl Drop for Lod {
    fn drop(&mut self) {
        // Under each pool's own lock: a worker between its stop check and its
        // wait must not miss the wake, or join() hangs.
        let jobs = self.shared.jobs.lock();
        let mesh_jobs = self.shared.mesh_jobs.lock();
        self.shared.stop.store(true, Ordering::Relaxed);
        drop(mesh_jobs);
        drop(jobs);
        self.shared.wake.notify_all();
        self.shared.mesh_wake.notify_all();
        if let Some(thread) = self.thread.take() {
            let _ = thread.join();
        }
        for thread in self.mesh_threads.drain(..) {
            let _ = thread.join();
        }
    }
}

#[cfg(test)]
mod tests;
