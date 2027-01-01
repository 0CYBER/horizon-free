//! Worker job types, priority queues, mesh pool, mailbox, and pool execution.
use super::*;
use crate::{
    chunk::Chunk,
    fast_hash::FxHashSet,
    ghost_blocks::DrawnRegion,
    graphics::LeafCullingMode,
    light::light_chunk,
    mesher::{MeshScratch, ModelData, Region, SectionMesh, borrow},
};
use horizon_core::biome::BiomeZoom;
use horizon_threads::jobs::{Class, PerWorker, Rank, Source};
use std::{
    collections::{BinaryHeap, VecDeque},
    sync::{Arc, Condvar, Mutex, MutexGuard, PoisonError, RwLock, TryLockError},
    time::Instant,
};

/// Per-job mesher inputs that change with the dimension or the options.
#[derive(Clone)]
pub(super) struct MeshSettings {
    pub(super) nether: bool,
    pub(super) shader_pack_lighting: bool,
    pub(super) separate_ao: bool,
    pub(super) shader_pack: bool,
    pub(super) looks: bool,
    pub(super) ray_looks: bool,
    pub(super) zoom: BiomeZoom,
    pub(super) blend_radius: i32,
    pub(super) smooth_lighting: bool,
    pub(super) cutout_leaves: bool,
    pub(super) better_grass_mode: horizon_optifine::better_grass::Mode,
    pub(super) opaque_ice: bool,
    pub(super) translucent_layers: Arc<[bool]>,
    pub(super) block_layers: Arc<crate::mesher::BlockLayerTable>,
    pub(super) leaf_culling: LeafCullingMode,
    /// The job may answer with the section's visibility alone (`deferred`).
    pub(super) defer: bool,
    /// Meshed with less detail ([`DistantDetail`]).
    pub(super) distant: bool,
    /// Distant sections may be merged: every reader of the mesh takes merged quads.
    pub(super) merge_distant: bool,
    /// Lit flat and merged (Simplify Lighting Past).
    pub(super) flat_light: bool,
}
pub(super) enum Job {
    /// A chunk to read or generate, and the [`Tenure::since`] it is read under.
    Generate(i32, i32, Option<u64>),
    /// A region to decorate, with the final chunks in it (region index and
    /// the chunk as it is): their slots hold nothing until the worker makes
    /// their proto chunks.
    Decorate(i32, i32, Box<[Proto; 9]>, Vec<(usize, Chunk)>),
    /// A proto chunk to finish, its position, and the [`Tenure::since`] it is finished under.
    /// With the flag, another streamer may have finished and saved the chunk since the proto was made: a saved
    /// one is taken instead.
    Finish(Proto, (i32, i32), Option<u64>, bool),
    /// A generated chunk that changed hands since its job was submitted, and the [`Tenure::since`] it is looked
    /// for in the save under: the saved one is taken instead, if there is one.
    Recheck(Chunk, Option<u64>),
    Light(i32, i32, Box<Region>, u64, bool),
    /// Four columns to light, each with its sequence, and the square around them.
    LightFour([((i32, i32), u64); 4], Box<light_four::Square>, bool),
    Mesh(
        i32,
        i32,
        i32,
        Arc<DrawnRegion>,
        Arc<ModelData>,
        u64,
        MeshSettings,
    ),
    /// Proto chunks checked out to be saved (`ChunkGenerator::save_protos`),
    /// off the main thread like vanilla's IOWorker.
    Save(Vec<ProtoSave>),
    /// A proto chunk checked out for its light view (`light_region`).
    LightView(i32, i32, Proto),
    /// Meshes the renderer is done with (`Streaming::free`): their memory
    /// is given back here, not in the frame.
    Free(Vec<((i32, i32, i32), SectionMesh)>),
}
impl Job {
    /// Whether a worker runs it after `abort_generation`: a save, and what holds a column no
    /// proto chunk brings back. A generated chunk to check, and a proto chunk to finish that
    /// another streamer may have saved over, which only a worker can look for.
    pub(super) fn runs_after_abort(&self) -> bool {
        matches!(
            self,
            Job::Save(..) | Job::Recheck(..) | Job::Finish(.., true)
        )
    }
}
/// What decoration wrote into the final chunks of its region.
#[derive(Default)]
pub struct FinalWrites {
    /// A temporary neighbour failed, so the region could not be decorated.
    pub(super) incomplete: bool,
    pub(super) blocks: Vec<([i32; 3], u32)>,
    pub(super) block_entities: Vec<((i32, i32, i32), crate::chunk::block_entity::BlockEntity)>,
}
pub enum Done {
    /// A finished chunk, and the [`Tenure::since`] its job was submitted under.
    Generated(Chunk, Option<u64>),
    /// A proto chunk, and whether it was decorated (loaded so from the save).
    Proto(i32, i32, Proto, bool),
    /// A decorated region, the region indices of its final chunks and what
    /// decoration wrote into them.
    Decorated(i32, i32, Box<[Proto; 9]>, Vec<usize>, FinalWrites),
    Lit(i32, i32, Vec<crate::chunk::Light>, u64),
    /// `Job::LightFour`'s columns and the light of each.
    LitFour([((i32, i32), u64); 4], Box<light_four::LitFour>),
    Meshed(i32, i32, i32, SectionMesh, u64),
    Saved(Vec<((i32, i32), Proto)>),
    /// A proto chunk back from `Job::LightView`, with its view.
    LightView(i32, i32, Proto, Option<Chunk>),
}
pub(super) struct Queued {
    pub(super) priority: i64,
    /// The column the job is for and what it adds to the column's distance
    /// (`Streaming::submit`): the priority is computed again from them when
    /// the centre moves (`Streaming::requeue`). None for saves, which go first.
    pub(super) at: Option<(i32, i32)>,
    pub(super) bias: i64,
    pub(super) order: u64,
    pub(super) job: Job,
}
impl PartialEq for Queued {
    fn eq(&self, o: &Self) -> bool {
        self.priority == o.priority && self.order == o.order
    }
}
impl Eq for Queued {}
impl PartialOrd for Queued {
    fn partial_cmp(&self, o: &Self) -> Option<std::cmp::Ordering> {
        Some(self.cmp(o))
    }
}
impl Ord for Queued {
    fn cmp(&self, o: &Self) -> std::cmp::Ordering {
        // BinaryHeap is a max-heap: lower priority value = more urgent.
        o.priority
            .cmp(&self.priority)
            .then(o.order.cmp(&self.order))
    }
}
#[derive(Default)]
pub(super) struct JobQueue {
    pub(super) pending: BinaryHeap<Queued>,
    /// Superseded sequences that may still be queued. Removed when a worker
    /// takes the job, the queue drops it, or an already-running job reports back.
    pub(super) cancelled_meshes: FxHashSet<u64>,
}

impl JobQueue {
    pub(super) fn pop(&mut self) -> Option<(Queued, bool)> {
        let job = self.pending.pop()?;
        let cancelled = !self.cancelled_meshes.is_empty()
            && matches!(&job.job, Job::Mesh(.., seq, _) if self.cancelled_meshes.remove(seq));
        Some((job, cancelled))
    }

    pub(super) fn retain(&mut self, mut keep: impl FnMut(&Queued) -> bool) {
        self.pending.retain(|job| {
            if keep(job) {
                return true;
            }
            if let Job::Mesh(.., seq, _) = &job.job {
                self.cancelled_meshes.remove(seq);
            }
            false
        });
    }
}

pub(super) struct Shared {
    pub(super) queue: Mutex<JobQueue>,
    /// What meshing reads (block models and sprites), swapped when resource
    /// packs reload; each mesh job takes the current one.
    pub(super) context: RwLock<Arc<WorkerContext>>,
    pub(super) done: Mailbox,
    /// Only workers use this pool; frames never wait for its lock. Retaining
    /// cleared buffers avoids racing the renderer for the process heap.
    pub(super) meshes: Mutex<MeshPool>,
    pub(super) aborted: std::sync::atomic::AtomicBool,
    /// The crash stop's abort (`abort_generation_for_a_crash`): the save gives
    /// up on the jobs out too, whose worker may be the one that panicked.
    pub(super) crashed: std::sync::atomic::AtomicBool,
    /// The panic hook's emergency signal, set before the server teardown
    /// reaches `abort_generation`. The load and save waits check this so a
    /// worker panic does not leave them blocked until the server notices.
    pub(super) emergency: std::sync::OnceLock<Arc<std::sync::atomic::AtomicBool>>,
}

impl Shared {
    pub(super) fn new(context: Arc<WorkerContext>) -> Self {
        Self {
            queue: Mutex::default(),
            context: RwLock::new(context),
            done: Mailbox::default(),
            meshes: Mutex::default(),
            aborted: std::sync::atomic::AtomicBool::new(false),
            crashed: std::sync::atomic::AtomicBool::new(false),
            emergency: std::sync::OnceLock::new(),
        }
    }
}

#[derive(Default)]
pub(super) struct MeshPool {
    pub(super) meshes: Vec<SectionMesh>,
    pub(super) bytes: usize,
}
impl MeshPool {
    pub(super) const BYTES: usize = 16 << 20;
    pub(super) const COUNT: usize = 128;
    pub(super) fn take(&mut self) -> SectionMesh {
        let mesh = self.meshes.pop().unwrap_or_default();
        self.bytes -= mesh.capacity_bytes();
        mesh
    }
    /// A rejected mesh is dropped by the caller, after releasing the lock.
    pub(super) fn put(&mut self, mut mesh: SectionMesh) -> Option<SectionMesh> {
        let bytes = mesh.capacity_bytes();
        if bytes == 0 || self.meshes.len() == Self::COUNT || bytes > Self::BYTES - self.bytes {
            return Some(mesh);
        }
        mesh.clear();
        self.bytes += bytes;
        self.meshes.push(mesh);
        None
    }
}

/// Recycle a batch of spent section meshes under a single `MeshPool` lock,
/// dropping any rejected or overflow meshes outside the mutex.
pub(super) fn free_meshes(pool: &Mutex<MeshPool>, meshes: Vec<((i32, i32, i32), SectionMesh)>) {
    let mut iter = meshes.into_iter();
    let mut rejected = Vec::new();
    {
        let mut guard = pool.lock().unwrap();
        while guard.meshes.len() < MeshPool::COUNT && guard.bytes < MeshPool::BYTES {
            let Some((_, mesh)) = iter.next() else {
                break;
            };
            if let Some(mesh) = guard.put(mesh) {
                rejected.push(mesh);
            }
        }
    }
    drop(rejected);
    drop(iter);
}

/// Finished jobs, from the workers to the game thread, in the order they
/// finished. Not an `mpsc` channel: its receiver waits for a sender it finds
/// half way through a send, and a worker descheduled there on a busy machine
/// held the frame for a scheduler quantum (10 to 30 ms, the RD 32 ocean
/// flight's 1% lows). The frame takes what is there without waiting; while a
/// worker holds the lock, it takes it the next frame.
#[derive(Default)]
pub(super) struct Mailbox {
    pub(super) done: Mutex<VecDeque<Done>>,
    pub(super) arrived: Condvar,
}
impl Mailbox {
    pub(super) fn send(&self, done: Done) {
        self.done.lock().unwrap().push_back(done);
        self.arrived.notify_one();
    }
    pub(super) fn try_lock(&self) -> Option<MutexGuard<'_, VecDeque<Done>>> {
        match self.done.try_lock() {
            Ok(done) => Some(done),
            Err(TryLockError::WouldBlock) => None,
            Err(TryLockError::Poisoned(e)) => panic!("{e}"),
        }
    }
    /// Swap every finished job into `dst`, reusing both queues' heap buffers across frames.
    pub(super) fn take_into(&self, dst: &mut VecDeque<Done>) {
        dst.clear();
        if let Some(mut done) = self.try_lock()
            && !done.is_empty()
        {
            std::mem::swap(&mut *done, dst);
        }
    }
    pub(super) fn try_recv(&self) -> Option<Done> {
        self.try_lock()?.pop_front()
    }
    pub(super) fn has_pending(&self) -> bool {
        !self.done.lock().unwrap().is_empty()
    }
    pub(super) fn recv_timeout(&self, timeout: std::time::Duration) -> Option<Done> {
        let done = self.done.lock().unwrap();
        let (mut done, _) = self
            .arrived
            .wait_timeout_while(done, timeout, |done| done.is_empty())
            .unwrap();
        done.pop_front()
    }
}

/// The generator's worker of each pool worker: one set for a streamer and its forks, so
/// a level split into regions does not make one per region (each holds megabytes of
/// sampling buffers, caches and the compiled surface rule).
pub(super) struct GeneratorWorkers<W> {
    /// Each with when its last job ended.
    pub(super) slots: Box<[Mutex<Option<(W, Instant)>>]>,
}
impl<W> GeneratorWorkers<W> {
    pub(super) fn new(workers: usize) -> Self {
        Self {
            slots: (0..workers.max(1)).map(|_| Mutex::new(None)).collect(),
        }
    }
    /// `f` with pool worker `worker`'s generator worker, made by `init` the first time.
    pub(super) fn with<R>(
        &self,
        worker: usize,
        init: impl FnOnce() -> W,
        f: impl FnOnce(&mut W) -> R,
    ) -> R {
        let mut slot = self.slots[worker % self.slots.len()]
            .lock()
            .unwrap_or_else(PoisonError::into_inner);
        let (state, used) = slot.get_or_insert_with(|| (init(), Instant::now()));
        let done = f(state);
        *used = Instant::now();
        done
    }
    /// `release` on pool worker `worker`'s generator worker if no streamer sharing it has
    /// had a job on it for [`IDLE_RELEASE`]: one quiet region must not take the buffers
    /// from under the busy ones.
    pub(super) fn release_idle(&self, worker: usize, release: impl FnOnce(&mut W)) {
        let mut slot = match self.slots[worker % self.slots.len()].try_lock() {
            Ok(slot) => slot,
            // A job that panicked while holding it, which `with` recovers from too.
            Err(TryLockError::Poisoned(poisoned)) => poisoned.into_inner(),
            // A job is running on it.
            Err(TryLockError::WouldBlock) => return,
        };
        if let Some((state, used)) = slot.as_mut()
            && used.elapsed() >= IDLE_RELEASE
        {
            release(state);
        }
    }
}
/// What a pool worker keeps for one streamer between its jobs: the face visibility table and its occlusion
/// cache (like vanilla's per-thread cache: cloning it per job copied every
/// state and face shape), and the mesher's scratch.
pub(super) struct WorkerLocal {
    pub(super) faces: Faces,
    pub(super) mesh_scratch: MeshScratch,
}
/// A streamer's jobs, run by the process's shared pool (`horizon_threads::jobs`).
pub(super) struct Jobs<G: ChunkGenerator> {
    pub(super) shared: Arc<Shared>,
    pub(super) generator: Arc<G>,
    pub(super) light: Arc<LightTables>,
    pub(super) locals: PerWorker<WorkerLocal>,
    pub(super) workers: Arc<GeneratorWorkers<G::Worker>>,
}
impl<G: ChunkGenerator> Source for Jobs<G> {
    fn next(&self) -> Option<Rank> {
        let guard = self.shared.queue.lock().unwrap();
        let queue = &guard.pending;
        if self
            .shared
            .aborted
            .load(std::sync::atomic::Ordering::Relaxed)
        {
            for q in queue.iter() {
                if q.job.runs_after_abort() {
                    return Some(Rank::new(Class::Urgent, q.priority));
                }
            }
            return None;
        }
        queue.peek().map(|q| {
            // Jobs without a column (saves, meshes to free) go first.
            let class = if q.at.is_none() {
                Class::Urgent
            } else {
                Class::Near
            };
            Rank::new(class, q.priority)
        })
    }
    fn queued(&self) -> usize {
        if self
            .shared
            .aborted
            .load(std::sync::atomic::Ordering::Relaxed)
        {
            // Only saves and what a save waits for run while aborted, one
            // worker per job: reporting two when two are pending lets the
            // first one's worker wake a peer instead of running both in
            // series.
            return self
                .shared
                .queue
                .lock()
                .unwrap()
                .pending
                .iter()
                .filter(|q| q.job.runs_after_abort())
                .take(2)
                .count();
        }
        self.shared.queue.lock().unwrap().pending.len()
    }
    fn run(&self, worker: usize) -> bool {
        // `aborted` is read under the queue's lock, so a job taken before
        // `abort_generation` is run: the save waits for it.
        let (job, cancelled, aborted) = {
            let mut queue = self.shared.queue.lock().unwrap();
            let Some((job, cancelled)) = queue.pop() else {
                return false;
            };
            let aborted = self
                .shared
                .aborted
                .load(std::sync::atomic::Ordering::Relaxed);
            (job, cancelled, aborted)
        };
        // A cancelled job spends no mesh worker time. Return to the pool so
        // the next job is ranked against every other source as usual.
        if cancelled || (aborted && !job.job.runs_after_abort()) {
            return true;
        }
        let started = (job_stats::enabled() || matches!(job.job, Job::Mesh(..))).then(|| {
            let kind = match &job.job {
                Job::Generate(..) => 1,
                Job::Decorate(..) => 2,
                Job::Finish(..) | Job::Recheck(..) => 3,
                Job::Light(..) | Job::LightFour(..) => 4,
                Job::Mesh(..) => 5,
                _ => 6,
            };
            // The other jobs (saves, light views, freed meshes) are many and short: counted, not
            // timed, so the clock reads don't cost more than they do.
            let cpu = if kind == 6 {
                std::time::Duration::ZERO
            } else {
                crate::spans::thread_cpu().unwrap_or_default()
            };
            (kind, cpu)
        });
        let _tag = horizon_threads::heap_tag(match &job.job {
            Job::Generate(..) => "stream.generate",
            Job::Decorate(..) => "stream.decorate",
            Job::Finish(..) | Job::Recheck(..) => "stream.finish",
            Job::Light(..) | Job::LightFour(..) => "stream.light",
            Job::Mesh(..) => "stream.mesh",
            _ => "stream.other",
        });
        let done = self.locals.with(
            worker,
            || {
                let _tag = horizon_threads::heap_tag("stream.worker_state");
                WorkerLocal {
                    faces: None,
                    mesh_scratch: MeshScratch::default(),
                }
            },
            |local| {
                self.workers.with(
                    worker,
                    || self.generator.worker(),
                    |shared| self.run_job(job.job, shared, local),
                )
            },
        );
        if let Some((kind, started)) = started {
            // A generation job that found the column saved loaded it.
            let kind = if kind == 1 && matches!(done, Some(Done::Generated(..))) {
                0
            } else {
                kind
            };
            let nanos = if kind == 6 {
                0
            } else {
                let cpu = crate::spans::thread_cpu().unwrap_or_default();
                cpu.saturating_sub(started).as_nanos() as u64
            };
            job_stats::add(kind, nanos);
        }
        if let Some(done) = done {
            self.shared.done.send(done);
        }
        true
    }
    fn idle(&self, worker: usize) {
        // A server nobody is on, a client standing still: free the
        // generator's buffers (and the mesher's face cache and scratch) until
        // the next job needs them. `all_idle` frees the lighting scratch.
        self.workers
            .release_idle(worker, |generator| self.generator.idle(generator));
        self.locals.with_existing(worker, |local| {
            local.faces = None;
            local.mesh_scratch = MeshScratch::default();
        });
    }
    fn all_idle(&self) {
        // No worker needs its kept meshes or light scratch: freed outside the pool lock.
        let meshes = std::mem::take(&mut *self.shared.meshes.lock().unwrap());
        drop(meshes);
        crate::light::release_scratch();
        self.generator.all_idle();
    }
}
impl<G: ChunkGenerator> Jobs<G> {
    pub(super) fn run_job(
        &self,
        job: Job,
        worker: &mut G::Worker,
        local: &mut WorkerLocal,
    ) -> Option<Done> {
        let (generator, shared, light) = (&self.generator, &self.shared, &self.light);
        let WorkerLocal {
            faces,
            mesh_scratch,
        } = local;
        let done = match job {
            Job::Generate(x, z, read) => match generator.load(x, z) {
                Some(chunk) => {
                    generator.prepare_loaded(&mut *worker, &chunk);
                    Done::Generated(chunk, read)
                }
                None => {
                    let proto = generator.proto(&mut *worker, x, z);
                    let decorated = generator.is_decorated(&proto);
                    Done::Proto(x, z, proto, decorated)
                }
            },
            Job::Decorate(x, z, mut region, finals) => {
                // The final chunks' proto chunks, made here: a
                // generated proto chunk holding their blocks.
                let ready = finals.iter().all(|(i, snapshot)| {
                    let Some(proto) = generator.proto_beside_final(worker, snapshot) else {
                        return false;
                    };
                    region[*i] = proto;
                    generator.generated(&region[*i])
                });
                // The temporary chunks go away below. Report a failed stand-in before
                // losing the only evidence that decoration was skipped.
                if !ready {
                    log::error!(
                        "Horizon: cannot decorate chunk ({x}, {z}) because a saved neighbour could not be prepared; the chunk stays unloaded"
                    );
                    let finals = finals.into_iter().map(|(i, _)| i).collect();
                    return Some(Done::Decorated(
                        x,
                        z,
                        region,
                        finals,
                        FinalWrites {
                            incomplete: true,
                            ..FinalWrites::default()
                        },
                    ));
                }
                generator.decorate(worker, &mut region);
                let mut writes = FinalWrites::default();
                let blocks: [Vec<_>; 9] = std::array::from_fn(|n| {
                    finals.get(n).map_or_else(Vec::new, |(i, snapshot)| {
                        generator.final_writes(snapshot, &region[*i])
                    })
                });
                let entries: Vec<_> = finals
                    .iter()
                    .zip(&blocks)
                    .map(|((i, _), blocks)| (&region[*i], blocks.as_slice()))
                    .collect();
                writes.block_entities = generator.final_block_entities(&entries);
                writes.blocks.extend(blocks.into_iter().flatten());
                for (i, _) in &finals {
                    region[*i] = Box::new(());
                }
                let finals = finals.into_iter().map(|(i, _)| i).collect();
                Done::Decorated(x, z, region, finals, writes)
            }
            Job::Finish(proto, (x, z), read, shared) => {
                let (saved, unread) = if shared {
                    generator.load_again(x, z)
                } else {
                    (None, false)
                };
                let chunk = if let Some(chunk) = saved {
                    generator.prepare_loaded(&mut *worker, &chunk);
                    chunk
                } else {
                    let mut chunk = generator.finish(proto);
                    chunk.generated = true;
                    chunk.generated_entities = chunk.entities.len();
                    chunk.stand_in |= unread;
                    add_stored_entities(generator.as_ref(), &mut chunk);
                    chunk
                };
                Done::Generated(chunk, read)
            }
            Job::Recheck(mut chunk, read) => {
                let (saved, unread) = generator.load_again(chunk.x, chunk.z);
                let chunk = if let Some(saved) = saved {
                    generator.prepare_loaded(&mut *worker, &saved);
                    saved
                } else {
                    chunk.stand_in |= unread;
                    // Another holder may have saved entities here without the terrain.
                    add_stored_entities(generator.as_ref(), &mut chunk);
                    chunk
                };
                Done::Generated(chunk, read)
            }
            Job::Save(protos) => {
                let refs: Vec<&Proto> = protos.iter().map(|p| &p.proto).collect();
                generator.save_protos(&refs);
                Done::Saved(protos.into_iter().map(|p| (p.pos, p.proto)).collect())
            }
            Job::LightView(x, z, proto) => {
                let view = generator.light_view(&proto);
                Done::LightView(x, z, proto, view)
            }
            Job::Free(meshes) => {
                free_meshes(&shared.meshes, meshes);
                return None;
            }
            Job::Light(x, z, region, seq, sky) => {
                Done::Lit(x, z, light_chunk(&borrow(&region), light, sky), seq)
            }
            Job::LightFour(columns, region, sky) => {
                Done::LitFour(columns, light_four::light_four(&region, light, sky))
            }
            Job::Mesh(x, sy, z, region, model_data, seq, settings) => {
                let context = shared.context.read().unwrap().clone();
                let recycled = shared.meshes.lock().unwrap().take();
                let mesh = mesh_section(
                    &context,
                    &settings,
                    faces,
                    mesh_scratch,
                    region.drawn(),
                    &model_data,
                    sy,
                    recycled,
                );
                Done::Meshed(x, sy, z, mesh, seq)
            }
        };
        Some(done)
    }
}
/// Give a generated chunk the entities saved for it, after the ones its generation placed, in
/// place of any an earlier read gave it. `PersistentEntitySectionManager.updateChunkStatus` asks
/// for the stored entities of every chunk that becomes accessible, whether its terrain was read
/// or generated: an entity can be saved in a chunk that has never been generated.
///
/// A stand-in ([`Chunk::stand_in`]) places none of its own: the saved chunk's are stored already, and
/// these would be saved beside them on every visit.
pub(super) fn add_stored_entities<G: ChunkGenerator>(generator: &G, chunk: &mut Chunk) {
    if chunk.stand_in {
        chunk.generated_entities = 0;
    }
    chunk.entities.truncate(chunk.generated_entities);
    generator.read_entities(chunk);
}

/// Frees the shared light scratch pool when a streamer is gone. Nobody calls
/// `all_idle` for it again, so the pool would keep its full height buffers
/// into the title screen (#19332); the next world's jobs build them again.
pub(super) struct ReleaseLightScratch;
impl Drop for ReleaseLightScratch {
    fn drop(&mut self) {
        crate::light::release_scratch();
    }
}
/// Let the integrated server generate and light the view's edge before the
/// extra meshes on the shared workers. Keep each job's original bias and ask
/// for a re-rank next update so the extra work cannot starve while stationary.
pub(super) fn lower_extra_mesh_priority(batch: &mut [Queued], usual: usize) -> bool {
    if batch.len() <= usual {
        return false;
    }
    for job in &mut batch[usual..] {
        job.priority = job.priority.saturating_add(AFTER_PLAYERS);
    }
    true
}

/// The queued jobs' priorities computed again from each one's column
/// `distance` (`Streaming::submit`).
pub(super) fn rank_again(queue: &mut BinaryHeap<Queued>, distance: impl Fn(i32, i32) -> i64) {
    if queue.is_empty() {
        return;
    }
    let mut jobs = std::mem::take(queue).into_vec();
    for job in &mut jobs {
        if let Some(nearest) = job.columns().map(|(x, z)| distance(x, z)).min() {
            job.priority = queued_priority(nearest, job.bias, &job.job);
        }
    }
    *queue = BinaryHeap::from(jobs);
}
/// `ChunkTaskPriorityQueue.release(pos, clearQueue=true)`: the jobs queued for the
/// `gone` columns are dropped, so a view that moved or shrank does not wait behind the
/// generation of the chunks it left. A job without a column (a save, meshes to free)
/// stays, as vanilla keeps the tasks of a chunk that is still loaded. Returns how many
/// jobs went.
pub(super) fn release_columns(queue: &mut JobQueue, gone: &FxHashSet<(i32, i32)>) -> usize {
    if gone.is_empty() {
        return 0;
    }
    let before = queue.pending.len();
    queue.retain(|job| job.at.is_none() || job.columns().any(|at| !gone.contains(&at)));
    before - queue.pending.len()
}
