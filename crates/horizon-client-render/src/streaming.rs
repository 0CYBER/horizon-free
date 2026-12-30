//! Chunk streaming: a worker pool generates, lights and meshes chunk columns
//! around the player, closest first. The game thread owns the world and only
//! hands immutable `Arc` snapshots to workers; results carry a sequence number
//! so stale work is dropped.
use crate::fast_hash::{FxHashMap, FxHashSet};
use crate::ghost_blocks::DrawnRegion;
use crate::mod_chunk_tickets::{ModTicket, ModTickets};
use crate::section_map::SectionMap;
use crate::section_mask::SectionMask;
use crate::{
    chunk::Chunk,
    chunk::block_entity::BlockEntity,
    chunk_map::ChunkMembershipDelta,
    graphics::LeafCullingMode,
    light::{LightChanges, LightTables, light_chunk},
    mesher::{MeshScratch, MeshTables, ModelData, Region, SectionMesh, borrow},
    world::World,
};
use horizon_core::biome::BiomeZoom;
use horizon_core::chunk_alias::LevelAlias;
use horizon_threads::jobs::{Class, PerWorker, Rank, Registration, Source};
use horizon_world::worldgen::decoration_order::{DecorationOrder, PlayerChunks};
use smallvec::SmallVec;
use std::{
    collections::{BinaryHeap, HashSet, VecDeque},
    sync::{Arc, Condvar, Mutex, MutexGuard, PoisonError, RwLock, TryLockError},
    time::Instant,
};

/// How long a worker waits with nothing to do before it gives back its
/// generator's scratch buffers ([`ChunkGenerator::idle`]).
pub const IDLE_RELEASE: std::time::Duration = std::time::Duration::from_secs(5);
/// How long a save's wait for the workers blocks before it looks again for a
/// crash stop (`Streaming::prepare_save`, `Drop`).
const CRASH_POLL: std::time::Duration = std::time::Duration::from_millis(50);

/// Worker CPU time and job counts by kind, for benchmarks
/// (`examples/gen_light_bench.rs`). Off unless enabled: a relaxed load per
/// job then.
pub mod job_stats;
/// A chunk under generation, opaque to the streamer.
pub type Proto = Box<dyn std::any::Any + Send>;
/// `ChunkGenerator::forget_starts_of` of a streamer's generator.
type ForgetStartsOf = dyn Fn(&dyn Fn(i32, i32) -> bool) + Send + Sync;

/// A proto checked out for saving, before its worker takes ownership.
pub struct ProtoSave {
    pub pos: (i32, i32),
    pub proto: Proto,
}

/// Borrowed, read-only generation state, before serialization on the save worker.
/// Fields synthesized only by the encoder are not available through this view.
pub struct ProtoSnapshot<'a> {
    pub dimension: &'a str,
    pub pos: [i32; 2],
    pub proto: &'a Proto,
    pub access: &'a dyn ProtoAccess,
    pub status: horizon_world::chunk_status::ChunkStatus,
}
impl ProtoSnapshot<'_> {
    pub fn block(&self, pos: [i32; 3]) -> Option<u32> {
        self.access.block(self.proto, pos)
    }
}
/// Chunk generation in vanilla's stages: a neighbour-independent proto chunk
/// (biomes, noise, surface, carvers), decoration of a 3x3 neighbourhood
/// (FEATURES, which may write into neighbours), then conversion of a chunk
/// whose eight neighbours are decorated into a final column. Implementations
/// must be thread-safe; each worker of the shared pool
/// (`horizon_threads::jobs`) keeps one `Worker` per streamer, shared with the streamer's
/// forks ([`Streaming::fork`]).
pub trait ChunkGenerator: Send + Sync + 'static {
    type Worker: Send + 'static;
    fn worker(&self) -> Self::Worker;
    /// The persistent wrapper supplies starts from their owning chunk, in every dimension.
    fn set_saved_starts(
        &self,
        _source: Arc<horizon_world::worldgen::generator::SavedStructureStarts>,
    ) {
    }
    fn lod_sampler(self: Arc<Self>) -> Box<dyn LodSampler>
    where
        Self: Sized,
    {
        let worker = self.worker();
        Box::new(GeneratorSampler {
            generator: self,
            worker,
        })
    }
    /// An undecorated far-terrain column, without allocating gameplay chunks.
    fn lod_surface(
        &self,
        _worker: &mut Self::Worker,
        _x: i32,
        _z: i32,
    ) -> Option<crate::lod::Surface> {
        None
    }
    /// A previously saved final chunk, bypassing generation.
    fn load(&self, _x: i32, _z: i32) -> Option<Chunk> {
        None
    }
    /// `load` for a chunk that is generated already, and whether one may be saved that did not
    /// read: the generated one is then a stand-in for it ([`Chunk::stand_in`]).
    fn load_again(&self, x: i32, z: i32) -> (Option<Chunk>, bool) {
        (self.load(x, z), false)
    }
    /// The entities saved for a chunk apart from its terrain, for one that is generated: `load`
    /// returns a saved chunk's with it.
    fn read_entities(&self, _chunk: &mut Chunk) {}
    fn accept_entities(&self, _chunk: &mut Chunk) {}
    /// What a loaded chunk needs from the generator before the game uses it,
    /// on the worker that loaded it.
    fn prepare_loaded(&self, _worker: &mut Self::Worker, _chunk: &Chunk) {}
    /// The worker has had nothing to do for [`IDLE_RELEASE`]: give back what
    /// it keeps between jobs only to go faster.
    fn idle(&self, _worker: &mut Self::Worker) {}
    /// Every worker has had nothing to do for [`IDLE_RELEASE`]: give back the
    /// caches the workers share, which only spare work for chunks generated
    /// next to each other in a run. Results do not change.
    fn all_idle(&self) {}
    /// Nobody is near the chunks generated so far (an empty server): drop the structure starts
    /// kept for them, which later chunks next to them would otherwise read again. Their own
    /// chunks saved them, and a start is read back from there when it is needed.
    fn forget_kept_starts(&self) {}
    /// [`Self::forget_kept_starts`] for the chunks `which` names.
    fn forget_starts_of(&self, _which: &dyn Fn(i32, i32) -> bool) {}
    /// The chunks around those `which` names are generated: drop what the workers share only to
    /// sample their biomes less often. Results do not change.
    fn forget_samples_of(&self, _which: &dyn Fn(i32, i32) -> bool) {}
    fn proto(&self, worker: &mut Self::Worker, x: i32, z: i32) -> Proto;
    fn decorates(&self) -> bool {
        false
    }
    /// Decorate `region[4]`; the region is row-major (dz, dx) around it.
    fn decorate(&self, _worker: &mut Self::Worker, _region: &mut [Proto; 9]) {}
    /// Whether a chunk next to final ones (loaded from the save, as the
    /// chunks of a world an older version made) is decorated, its features
    /// spilling into them (`proto_beside_final`, `final_writes`), as vanilla's
    /// are; otherwise it is left undecorated.
    fn decorates_beside_final(&self) -> bool {
        false
    }
    /// The proto chunk of a final chunk, for a decoration region to hold: its
    /// blocks are `snapshot`'s.
    fn proto_beside_final(&self, _worker: &mut Self::Worker, _snapshot: &Chunk) -> Option<Proto> {
        None
    }
    /// What decoration wrote into the proto chunk of a final chunk: the blocks
    /// that differ from `snapshot`, as `([x, y, z], state)`.
    fn final_writes(&self, _snapshot: &Chunk, _proto: &Proto) -> Vec<([i32; 3], u32)> {
        Vec::new()
    }
    /// The block entities decoration made at the blocks `writes` put into a
    /// final chunk (a chest of a structure piece, a spawner), with their
    /// contents.
    fn final_block_entities(
        &self,
        _entries: &[(&Proto, &[([i32; 3], u32)])],
    ) -> Vec<((i32, i32, i32), crate::chunk::block_entity::BlockEntity)> {
        Vec::new()
    }
    fn finish(&self, proto: Proto) -> Chunk;
    /// Whether `proto` has been decorated (a saved one can come back decorated).
    fn is_decorated(&self, _proto: &Proto) -> bool {
        false
    }
    /// Generation status of a proto that can be saved, if known.
    fn proto_status(&self, _proto: &Proto) -> Option<horizon_world::chunk_status::ChunkStatus> {
        None
    }
    /// Whether a proto chunk holds a generated column. A generator whose
    /// `proto` can fail says so here: the record of a failed generation is
    /// never decorated, finished or saved, and the column stays ungenerated
    /// and is asked for again, as vanilla leaves a chunk whose generation
    /// threw at its status instead of writing an empty one.
    fn generated(&self, _proto: &Proto) -> bool {
        true
    }
    /// Read an absolute block position from the proto without making a column copy.
    fn proto_block(&self, _proto: &Proto, _pos: [i32; 3]) -> Option<u32> {
        None
    }
    /// What to save of a proto chunk dropped before it became final.
    /// A decorated proto chunk's blocks as a column, to light a finished
    /// neighbour against (vanilla lights with neighbours at FEATURES).
    fn light_view(&self, _proto: &Proto) -> Option<Chunk> {
        None
    }
    /// A decorated proto chunk's column sections (`Chunk::sections`
    /// indexes) holding a block other than air: what its neighbours' light
    /// layers count once it is at INITIALIZE_LIGHT.
    fn non_air_sections(&self, _proto: &Proto) -> Option<SectionMask> {
        None
    }
    /// What the generator's shared caches hold: (name, entries, bytes, if
    /// known), for `horizon-ctl memory`.
    fn cache_census(&self) -> Vec<(&'static str, usize, Option<usize>)> {
        Vec::new()
    }
    /// A proto chunk's heap bytes by part, and its sections by bits per
    /// block, for `horizon-ctl memory` (`ProtoChunk::heap_bytes`).
    fn proto_heap_bytes(&self, _proto: &Proto) -> ([usize; 6], [usize; 16]) {
        ([0; 6], [0; 16])
    }
    fn saved_proto(&self, _proto: &Proto) -> Option<crate::chunk::SavedProto> {
        None
    }
    /// A proto chunk for [`Self::restore_proto`] to put `saved` onto, made without generating
    /// what `saved` replaces. None generates it with [`Self::proto`].
    fn resume_proto(
        &self,
        _worker: &mut Self::Worker,
        _saved: &crate::chunk::SavedProto,
    ) -> Option<Proto> {
        None
    }
    /// Put a saved proto chunk's state back onto `proto`.
    fn restore_proto(&self, _proto: &mut Proto, _saved: crate::chunk::SavedProto) {}
    /// Marks `proto` as made because its saved chunk did not read ([`Chunk::stand_in`]): the chunk
    /// it finishes as, and what is saved of it before, keep the mark.
    fn mark_stand_in(&self, proto: &mut Proto) {
        if let Some(chunk) = proto.downcast_mut::<Chunk>() {
            chunk.stand_in = true;
        }
    }
    /// Save proto chunks decoration wrote to, so that they come back as they
    /// were: generating them again would lose those writes.
    fn save_protos(&self, _protos: &[&Proto]) {}
    /// Save a column that finished after the player moved away: its
    /// neighbours' decoration is done, so it can't be generated again.
    fn save_finished(&self, _chunk: Chunk) {}
}
pub type LodDetail = ((i32, i32), Arc<[crate::lod::Column; 256]>);

/// Independent, thread-owned far-terrain sampling state.
pub trait LodSampler: Send {
    /// Independent sampling state; native detail generation stays with the owner.
    fn fork(&self) -> Option<Box<dyn LodSampler>> {
        None
    }
    fn request_detail(&mut self, _chunks: &[(i32, i32)], _center: [i32; 2]) {}
    fn drain_details(&mut self) -> Vec<LodDetail> {
        Vec::new()
    }
    /// Set once the far terrain is going away, for this sampler and its forks:
    /// nothing reads what they return any more, so long reads end early.
    fn set_stop(&mut self, _stop: &Arc<std::sync::atomic::AtomicBool>) {}
    /// A loaded chunk's summary, made on the far-terrain worker.
    fn observed(&mut self, _key: (i32, i32), _columns: &Arc<[crate::lod::Column; 256]>) {}
    /// Reduced far detail (`graphics::FarDetail::Reduced`): `grid` may then
    /// approximate wide cells.
    fn set_approximate(&mut self, _approximate: bool) {}
    /// Caps the coarsest tile stride that reads saved chunks instead of the
    /// generator (used by servers whose tile cache tracks a fixed set of
    /// saved strides).
    fn set_max_saved_stride(&mut self, _stride: i32) {}
    fn sample(&mut self, x: i32, z: i32) -> Option<crate::lod::Surface>;
    fn column(&mut self, x: i32, z: i32) -> crate::lod::Column {
        crate::lod::Column::from_surface(self.sample(x, z))
    }
    fn reduced_column(&mut self, x: i32, z: i32, _width: i32) -> crate::lod::Column {
        self.column(x, z)
    }
    /// `side` x `side` columns from (`x`, `z`), `stride` blocks apart; none
    /// when sampling failed and should be tried again later.
    fn grid(&mut self, x: i32, z: i32, stride: i32, side: usize) -> Vec<crate::lod::Column> {
        let mut columns = Vec::with_capacity(side * side);
        for dz in 0..side {
            for dx in 0..side {
                columns.push(self.reduced_column(
                    x + dx as i32 * stride,
                    z + dz as i32 * stride,
                    stride,
                ));
            }
        }
        columns
    }
}
pub trait LodSource: Send + Sync {
    fn sampler(self: Arc<Self>) -> Box<dyn LodSampler>;
    /// Whether its samplers' `observed` chunks become its own (a server's
    /// kept terrain): tiles sampled without one are sampled again.
    fn keeps_observed(&self) -> bool {
        false
    }
    fn invalidated(&self) -> bool {
        false
    }
    fn validation_accepted(&self) -> bool {
        false
    }
    /// How many sampling threads it wants, when not what the machine's cores
    /// give (`lod::sampling_threads`): a source whose samplers wait for a
    /// server's reply, one request each, takes no CPU while they wait, so a
    /// machine with few cores still keeps as many requests waiting as the
    /// server allows.
    fn waiting_samplers(&self) -> Option<usize> {
        None
    }
}
struct GeneratorSampler<G: ChunkGenerator> {
    generator: Arc<G>,
    worker: G::Worker,
}
impl<G: ChunkGenerator> LodSampler for GeneratorSampler<G> {
    fn sample(&mut self, x: i32, z: i32) -> Option<crate::lod::Surface> {
        self.generator.lod_surface(&mut self.worker, x, z)
    }
}
impl<G: ChunkGenerator> LodSource for G {
    fn sampler(self: Arc<Self>) -> Box<dyn LodSampler> {
        ChunkGenerator::lod_sampler(self)
    }
}
/// The generator's saving, for the streamer (which doesn't know its type).
/// Read-only access to checked-out generation state.
pub trait ProtoAccess: Send + Sync {
    fn status(&self, proto: &Proto) -> Option<horizon_world::chunk_status::ChunkStatus>;
    fn block(&self, proto: &Proto, pos: [i32; 3]) -> Option<u32>;
}
impl<G: ChunkGenerator> ProtoAccess for G {
    fn status(&self, proto: &Proto) -> Option<horizon_world::chunk_status::ChunkStatus> {
        self.proto_status(proto)
    }
    fn block(&self, proto: &Proto, pos: [i32; 3]) -> Option<u32> {
        self.proto_block(proto, pos)
    }
}
/// A streamer's hold on a chunk of a level that several streamers share ([`Streaming::own`]).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Tenure {
    /// Which stretch of holding the chunk this is: another number once any other streamer may have held it, and
    /// never one given before, by whatever [`Streaming::own`] was set.
    pub since: u64,
    /// Whether the chunk may be in this streamer's world now: not while the holder before still has it, nor
    /// while this one is giving it up.
    pub open: bool,
}
/// [`Streaming::own`]: what the streamer holds of a chunk, `None` for one that is not its own.
pub type Own = Arc<dyn Fn(i32, i32) -> Option<Tenure> + Send + Sync>;
trait Saves: LodSource + ProtoAccess {
    fn save_protos(&self, protos: &[&Proto]);
    fn save_finished(&self, chunk: Chunk);
    fn accept_entities(&self, chunk: &mut Chunk);
}
impl<G: ChunkGenerator> Saves for G {
    fn save_protos(&self, protos: &[&Proto]) {
        ChunkGenerator::save_protos(self, protos);
    }
    fn accept_entities(&self, chunk: &mut Chunk) {
        ChunkGenerator::accept_entities(self, chunk);
    }
    fn save_finished(&self, chunk: Chunk) {
        ChunkGenerator::save_finished(self, chunk);
    }
}
/// Per-job mesher inputs that change with the dimension or the options.
#[derive(Clone)]
struct MeshSettings {
    nether: bool,
    shader_pack_lighting: bool,
    separate_ao: bool,
    shader_pack: bool,
    looks: bool,
    ray_looks: bool,
    zoom: BiomeZoom,
    blend_radius: i32,
    smooth_lighting: bool,
    cutout_leaves: bool,
    better_grass_mode: horizon_optifine::better_grass::Mode,
    opaque_ice: bool,
    translucent_layers: Arc<[bool]>,
    block_layers: Arc<crate::mesher::BlockLayerTable>,
    leaf_culling: LeafCullingMode,
    /// The job may answer with the section's visibility alone (`deferred`).
    defer: bool,
    /// Meshed with less detail ([`DistantDetail`]).
    distant: bool,
    /// Distant sections may be merged: every reader of the mesh takes merged quads.
    merge_distant: bool,
    /// Lit flat and merged (Simplify Lighting Past).
    flat_light: bool,
}
enum Job {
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
/// What decoration wrote into the final chunks of its region.
#[derive(Default)]
pub struct FinalWrites {
    blocks: Vec<([i32; 3], u32)>,
    block_entities: Vec<((i32, i32, i32), crate::chunk::block_entity::BlockEntity)>,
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
struct Queued {
    priority: i64,
    /// The column the job is for and what it adds to the column's distance
    /// (`Streaming::submit`): the priority is computed again from them when
    /// the centre moves (`Streaming::requeue`). None for saves, which go first.
    at: Option<(i32, i32)>,
    bias: i64,
    order: u64,
    job: Job,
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
struct JobQueue {
    pending: BinaryHeap<Queued>,
    /// Superseded sequences that may still be queued. Removed when a worker
    /// takes the job, the queue drops it, or an already-running job reports back.
    cancelled_meshes: FxHashSet<u64>,
}

impl JobQueue {
    fn pop(&mut self) -> Option<(Queued, bool)> {
        let job = self.pending.pop()?;
        let cancelled = !self.cancelled_meshes.is_empty()
            && matches!(&job.job, Job::Mesh(.., seq, _) if self.cancelled_meshes.remove(seq));
        Some((job, cancelled))
    }

    fn retain(&mut self, mut keep: impl FnMut(&Queued) -> bool) {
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

struct Shared {
    queue: Mutex<JobQueue>,
    /// What meshing reads (block models and sprites), swapped when resource
    /// packs reload; each mesh job takes the current one.
    context: RwLock<Arc<WorkerContext>>,
    done: Mailbox,
    /// Only workers use this pool; frames never wait for its lock. Retaining
    /// cleared buffers avoids racing the renderer for the process heap.
    meshes: Mutex<MeshPool>,
    aborted: std::sync::atomic::AtomicBool,
    /// The crash stop's abort (`abort_generation_for_a_crash`): the save gives
    /// up on the jobs out too, whose worker may be the one that panicked.
    crashed: std::sync::atomic::AtomicBool,
    /// The panic hook's emergency signal, set before the server teardown
    /// reaches `abort_generation`. The load and save waits check this so a
    /// worker panic does not leave them blocked until the server notices.
    emergency: std::sync::OnceLock<Arc<std::sync::atomic::AtomicBool>>,
}

impl Shared {
    fn new(context: Arc<WorkerContext>) -> Self {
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
struct MeshPool {
    meshes: Vec<SectionMesh>,
    bytes: usize,
}
impl MeshPool {
    const BYTES: usize = 16 << 20;
    const COUNT: usize = 128;
    fn take(&mut self) -> SectionMesh {
        let mesh = self.meshes.pop().unwrap_or_default();
        self.bytes -= mesh.capacity_bytes();
        mesh
    }
    /// A rejected mesh is dropped by the caller, after releasing the lock.
    fn put(&mut self, mut mesh: SectionMesh) -> Option<SectionMesh> {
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
fn free_meshes(pool: &Mutex<MeshPool>, meshes: Vec<((i32, i32, i32), SectionMesh)>) {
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

#[inline]
fn section_distance_sq(origin: ((i32, i32), i32), key: (i32, i32, i32)) -> u32 {
    let ((cx, cz), cam_y) = origin;
    let dx = (i64::from(key.0) - i64::from(cx)).unsigned_abs();
    let dy = (i64::from(key.1) - i64::from(cam_y)).unsigned_abs();
    let dz = (i64::from(key.2) - i64::from(cz)).unsigned_abs();
    // Queued sections sit within a few thousand chunks of the centre, so
    // their squares and sum fit a u64 with room to spare and only the final
    // narrowing can saturate. The unchecked path stays exact; offsets past
    // it (only extreme coordinates reach it) take the saturating one.
    if dx < 65536 && dy < 65536 && dz < 65536 {
        return ((dx * dx + dy * dy + dz * dz).min(u64::from(u32::MAX))) as u32;
    }
    let dist_sq = dx
        .saturating_mul(dx)
        .saturating_add(dy.saturating_mul(dy))
        .saturating_add(dz.saturating_mul(dz));
    u32::try_from(dist_sq).unwrap_or(u32::MAX)
}

/// Estimated GPU upload size in bytes for a queued section mesh: uses the
/// compact `packed` solid buffer (`24` bytes per record) when present,
/// otherwise `solid` vertices, plus `translucent` vertices.
pub fn upload_mesh_bytes(mesh: &SectionMesh) -> u64 {
    let solid = if !mesh.packed.is_empty() {
        (mesh.packed.len() as u64).saturating_mul(std::mem::size_of::<[u32; 6]>() as u64)
    } else {
        (mesh.solid.len() as u64)
            .saturating_mul(std::mem::size_of::<crate::mesher::TerrainVertex>() as u64)
    };
    let translucent = (mesh.translucent.len() as u64)
        .saturating_mul(std::mem::size_of::<crate::mesher::TerrainVertex>() as u64);
    solid.saturating_add(translucent)
}

const MESH_SLAB_CHUNK_SHIFT: u32 = 8;
const MESH_SLAB_CHUNK_SIZE: usize = 1 << MESH_SLAB_CHUNK_SHIFT;
const MESH_SLAB_CHUNK_MASK: usize = MESH_SLAB_CHUNK_SIZE - 1;

/// Chunked slot storage for queued [`SectionMesh`] payloads so
/// [`PendingUploads`]'s hash map holds only compact 16-byte `(key, slot)`
/// entries instead of ~400-byte inline `SectionMesh` structs. Fixed-size
/// chunks never reallocate or copy existing meshes when growing, and freed
/// slots are reused in LIFO order without per-mesh heap allocations.
#[derive(Default)]
struct MeshSlab {
    chunks: Vec<Vec<Option<SectionMesh>>>,
    free: Vec<u32>,
}

impl MeshSlab {
    #[inline(always)]
    fn insert(&mut self, mesh: SectionMesh) -> u32 {
        if let Some(slot) = self.free.pop() {
            let chunk = (slot >> MESH_SLAB_CHUNK_SHIFT) as usize;
            let offset = (slot as usize) & MESH_SLAB_CHUNK_MASK;
            let entry = &mut self.chunks[chunk][offset];
            debug_assert!(
                entry.is_none(),
                "reusing live PendingUploads slab slot {slot}"
            );
            *entry = Some(mesh);
            return slot;
        }
        self.insert_fresh(mesh)
    }

    #[cold]
    fn alloc_chunk(&mut self) {
        self.chunks.push(Vec::with_capacity(MESH_SLAB_CHUNK_SIZE));
    }

    #[inline(always)]
    fn insert_fresh(&mut self, mesh: SectionMesh) -> u32 {
        let need_new = self
            .chunks
            .last()
            .is_none_or(|chunk| chunk.len() == MESH_SLAB_CHUNK_SIZE);
        if need_new {
            self.alloc_chunk();
        }
        let chunk_idx = self.chunks.len() - 1;
        let chunk = &mut self.chunks[chunk_idx];
        let offset = chunk.len();
        chunk.push(Some(mesh));
        u32::try_from((chunk_idx << MESH_SLAB_CHUNK_SHIFT) | offset)
            .expect("PendingUploads slab exceeded u32::MAX slots")
    }

    #[inline(always)]
    fn get(&self, slot: u32) -> Option<&SectionMesh> {
        let chunk = (slot >> MESH_SLAB_CHUNK_SHIFT) as usize;
        let offset = (slot as usize) & MESH_SLAB_CHUNK_MASK;
        self.chunks[chunk][offset].as_ref()
    }

    #[inline(always)]
    fn replace(&mut self, slot: u32, mesh: SectionMesh) -> Option<SectionMesh> {
        let chunk = (slot >> MESH_SLAB_CHUNK_SHIFT) as usize;
        let offset = (slot as usize) & MESH_SLAB_CHUNK_MASK;
        self.chunks[chunk][offset].replace(mesh)
    }

    #[inline(always)]
    fn take_raw(&mut self, slot: u32) -> Option<SectionMesh> {
        let chunk = (slot >> MESH_SLAB_CHUNK_SHIFT) as usize;
        let offset = (slot as usize) & MESH_SLAB_CHUNK_MASK;
        self.chunks[chunk][offset].take()
    }

    #[inline(always)]
    fn take(&mut self, slot: u32) -> Option<SectionMesh> {
        let mesh = self.take_raw(slot);
        debug_assert!(
            mesh.is_some(),
            "double-take of PendingUploads slab slot {slot}"
        );
        if mesh.is_some() {
            self.free.push(slot);
        }
        mesh
    }

    fn clear(&mut self) {
        self.chunks.clear();
        self.free.clear();
    }

    fn shrink_to_fit_empty(&mut self) {
        self.clear();
        self.chunks.shrink_to_fit();
        self.free.shrink_to_fit();
    }

    fn shrink_to_fit_compacted(&mut self) {
        for chunk in &mut self.chunks {
            chunk.shrink_to_fit();
        }
        self.chunks.shrink_to_fit();
        self.free.shrink_to_fit();
    }
}

type UploadPriority = std::cmp::Reverse<(u32, (i32, i32, i32))>;

/// Section meshes queued for budgeted or frame-paced GPU upload, indexed by a
/// compact 16-byte `(key, slot)` hash map backed by a swap-free chunked slab
/// (`O(1)` dedup/membership without copying large `SectionMesh` values during
/// table scans or rehashes) and prioritized nearest first via a 16-byte
/// min-heap rebuilt only when `(centre, cam_y)` changes or tombstones exceed a
/// bounded threshold.
#[derive(Default)]
pub struct PendingUploads {
    index: FxHashMap<(i32, i32, i32), u32>,
    slots: MeshSlab,
    heap: BinaryHeap<UploadPriority>,
    origin: Option<((i32, i32), i32)>,
    chunks_revision: u64,
}

impl PendingUploads {
    /// Creates an empty upload queue.
    pub fn new() -> Self {
        Self::default()
    }

    /// Number of live section meshes currently waiting to upload.
    #[inline]
    pub fn len(&self) -> usize {
        self.index.len()
    }

    /// Whether no live section meshes are waiting to upload.
    #[inline]
    pub fn is_empty(&self) -> bool {
        self.index.is_empty()
    }

    /// Whether `key` has a mesh waiting to upload (`O(1)`).
    #[inline]
    pub fn contains(&self, key: &(i32, i32, i32)) -> bool {
        self.index.contains_key(key)
    }

    /// Discard all queued meshes and reset cached priority state.
    pub fn clear(&mut self) {
        self.index.clear();
        self.slots.clear();
        self.heap.clear();
        self.origin = None;
        self.chunks_revision = 0;
    }

    /// Gives back the capacity the queue grew to at the peak view: a render distance that went
    /// down leaves a map and a heap sized for the view that is no longer there (#19332).
    pub fn shrink_to_fit(&mut self) {
        if self.index.is_empty() {
            self.slots.shrink_to_fit_empty();
        } else {
            let mut compacted = MeshSlab::default();
            for slot in self.index.values_mut() {
                if let Some(mesh) = self.slots.take_raw(*slot) {
                    *slot = compacted.insert(mesh);
                }
            }
            compacted.shrink_to_fit_compacted();
            self.slots = compacted;
        }
        self.index.shrink_to_fit();
        self.heap.shrink_to_fit();
    }

    /// Drain all queued `(key, mesh)` pairs for off-thread disposal via
    /// [`Streaming::free`], resetting cached priority state.
    pub fn take_all(&mut self) -> Vec<((i32, i32, i32), SectionMesh)> {
        self.heap.clear();
        self.origin = None;
        self.chunks_revision = 0;
        let mut drained = Vec::with_capacity(self.index.len());
        for (key, slot) in self.index.drain() {
            if let Some(mesh) = self.slots.take_raw(slot) {
                drained.push((key, mesh));
            }
        }
        self.slots.clear();
        drained
    }

    /// Remove any queued meshes for `keys`, pushing them into `spent` for
    /// off-thread disposal. Tombstones are compacted once dead entries outgrow
    /// live ones.
    pub fn remove_keys(
        &mut self,
        keys: impl IntoIterator<Item = (i32, i32, i32)>,
        spent: &mut Vec<((i32, i32, i32), SectionMesh)>,
    ) {
        if self.index.is_empty() {
            return;
        }
        for key in keys {
            if let Some(slot) = self.index.remove(&key)
                && let Some(mesh) = self.slots.take(slot)
            {
                spent.push((key, mesh));
            }
        }
        self.maybe_compact_heap();
    }

    /// Prune queued sections belonging to any column in `unloaded`, pushing
    /// their meshes into `spent`.
    pub fn remove_columns(
        &mut self,
        unloaded: &FxHashSet<(i32, i32)>,
        spent: &mut Vec<((i32, i32, i32), SectionMesh)>,
    ) {
        if self.index.is_empty() || unloaded.is_empty() {
            return;
        }
        let slots = &mut self.slots;
        self.index.retain(|&k, &mut slot| {
            if unloaded.contains(&(k.0, k.2)) {
                if let Some(mesh) = slots.take(slot) {
                    spent.push((k, mesh));
                }
                false
            } else {
                true
            }
        });
        self.maybe_compact_heap();
    }

    /// Merge incoming `uploads` against `chunks` for `origin = (centre, cam_y)`,
    /// using [`crate::chunk_map::ChunkMap::deltas_since`] to skip scanning
    /// existing entries when no chunk columns were removed since the last frame.
    pub fn push_batch_for_chunks(
        &mut self,
        uploads: Vec<((i32, i32, i32), SectionMesh)>,
        chunks: &crate::chunk_map::ChunkMap,
        origin: ((i32, i32), i32),
        spent: &mut Vec<((i32, i32, i32), SectionMesh)>,
    ) {
        let rev = chunks.membership_revision();
        let prune_existing = !self.index.is_empty()
            && self.chunks_revision != rev
            && chunks
                .deltas_since(self.chunks_revision)
                .is_none_or(|mut deltas| {
                    deltas.any(|(_, delta)| matches!(delta, ChunkMembershipDelta::Removed(_)))
                });
        self.chunks_revision = rev;
        self.push_batch(
            uploads,
            |k| chunks.contains_key(&(k.0, k.2)),
            origin,
            prune_existing,
            spent,
        );
    }

    /// Merge incoming `uploads` for `origin = (centre, cam_y)`.
    ///
    /// Incoming meshes whose chunk is not `loaded` are pushed into `spent`.
    /// Existing queued meshes failing `loaded` are pruned into `spent` when
    /// `prune_existing` is true or `origin` changed. A newer mesh for an
    /// already-queued section replaces it and pushes the old mesh into `spent`.
    /// The 16-byte min-heap is rebuilt in `O(N)` only when `origin` changed or
    /// tombstones exceed the bounded compaction threshold.
    pub fn push_batch(
        &mut self,
        uploads: Vec<((i32, i32, i32), SectionMesh)>,
        mut loaded: impl FnMut(&(i32, i32, i32)) -> bool,
        origin: ((i32, i32), i32),
        prune_existing: bool,
        spent: &mut Vec<((i32, i32, i32), SectionMesh)>,
    ) {
        // When the origin moves, build the new heap during the prune and
        // insert passes so we never have to scan the surviving keys again.
        let mut rebuild = (self.origin != Some(origin))
            .then(|| self.take_heap_storage(self.index.len().saturating_add(uploads.len())));
        if (rebuild.is_some() || prune_existing) && !self.index.is_empty() {
            let slots = &mut self.slots;
            self.index.retain(|&k, &mut slot| {
                if loaded(&k) {
                    if let Some(entries) = &mut rebuild {
                        entries.push(std::cmp::Reverse((section_distance_sq(origin, k), k)));
                    }
                    true
                } else {
                    if let Some(mesh) = slots.take(slot) {
                        spent.push((k, mesh));
                    }
                    false
                }
            });
        }
        for (key, mesh) in uploads {
            if !loaded(&key) {
                spent.push((key, mesh));
                continue;
            }
            match self.index.entry(key) {
                std::collections::hash_map::Entry::Occupied(entry) => {
                    if let Some(old) = self.slots.replace(*entry.get(), mesh) {
                        spent.push((key, old));
                    }
                }
                std::collections::hash_map::Entry::Vacant(entry) => {
                    let slot = self.slots.insert(mesh);
                    entry.insert(slot);
                    let priority = std::cmp::Reverse((section_distance_sq(origin, key), key));
                    if let Some(entries) = &mut rebuild {
                        entries.push(priority);
                    } else {
                        self.heap.push(priority);
                    }
                }
            }
        }
        if let Some(entries) = rebuild {
            self.origin = Some(origin);
            self.heap = BinaryHeap::from(entries);
        } else {
            self.maybe_compact_heap();
        }
    }

    /// Return the nearest live queued section and its mesh without removing it,
    /// discarding any stale tombstones at the top of the heap.
    pub fn peek_nearest(&mut self) -> Option<((i32, i32, i32), &SectionMesh)> {
        while let Some(&std::cmp::Reverse((_, key))) = self.heap.peek() {
            if let Some(&slot) = self.index.get(&key) {
                return self.slots.get(slot).map(|mesh| (key, mesh));
            }
            self.heap.pop();
        }
        None
    }

    /// Remove and return the nearest live queued section and its mesh,
    /// discarding any stale tombstones encountered along the way.
    pub fn pop_nearest(&mut self) -> Option<((i32, i32, i32), SectionMesh)> {
        while let Some(std::cmp::Reverse((_, key))) = self.heap.pop() {
            if let Some(slot) = self.index.remove(&key) {
                let mesh = self.slots.take(slot);
                if self.index.is_empty() {
                    self.heap.clear();
                }
                if let Some(mesh) = mesh {
                    return Some((key, mesh));
                }
            }
        }
        None
    }

    fn take_heap_storage(&mut self, needed: usize) -> Vec<UploadPriority> {
        let mut entries = std::mem::take(&mut self.heap).into_vec();
        entries.clear();
        if entries.capacity() > 4096 && entries.capacity() > needed.saturating_mul(4) {
            entries.shrink_to(needed.max(256));
        }
        entries.reserve(needed);
        entries
    }

    fn rebuild_heap(&mut self, origin: ((i32, i32), i32)) {
        self.origin = Some(origin);
        let mut entries = self.take_heap_storage(self.index.len());
        entries.extend(
            self.index
                .keys()
                .map(|&key| std::cmp::Reverse((section_distance_sq(origin, key), key))),
        );
        self.heap = BinaryHeap::from(entries);
    }

    fn maybe_compact_heap(&mut self) {
        if self.index.is_empty() {
            self.heap.clear();
            return;
        }
        if self.heap.len() > self.index.len().saturating_mul(2).saturating_add(64)
            && let Some(origin) = self.origin
        {
            self.rebuild_heap(origin);
        }
    }
}

/// The chunks `wanted` in the order they decorate: by rank, lowest first. No
/// two share a rank, so only the chunks without one yet need their distance:
/// those no ticket reached (forced and extra areas) are ranked after every
/// other, nearest first. The pass that pops them stops once the workers are
/// busy, usually long before the last, so a heap orders only what it takes. A
/// server with players spread over the map holds tens of thousands of proto
/// chunks; measuring and sorting them all every tick took a fifth of its tick.
fn decoration_queue(
    order: &mut DecorationOrder,
    wanted: impl Iterator<Item = (i32, i32)>,
    distance: impl Fn(i32, i32) -> i64,
) -> std::collections::BinaryHeap<std::cmp::Reverse<(u64, i32, i32)>> {
    let mut ranked = Vec::new();
    let mut fresh = Vec::new();
    for (x, z) in wanted {
        match order.rank(x, z) {
            Some(rank) => ranked.push(std::cmp::Reverse((rank, x, z))),
            None => fresh.push((distance(x, z), x, z)),
        }
    }
    fresh.sort_unstable();
    for (_, x, z) in fresh {
        ranked.push(std::cmp::Reverse((order.rank_or_append(x, z), x, z)));
    }
    std::collections::BinaryHeap::from(ranked)
}

/// Keep only decoration ranks that can still matter: within the active ranges
/// (where arriving protos are kept) or already held in `protos`. Out-of-range
/// `generating` chunks are dropped on arrival (`Done::Proto`), so keeping
/// their old ranks would let them override a later band's row-by-row order.
fn retain_decoration_order(
    order: &mut DecorationOrder,
    ranges: &Ranges<'_>,
    protos: &FxHashMap<(i32, i32), Option<Proto>>,
) {
    order.retain(|x, z| {
        ranges.in_range(x, z, 4) || ranges.near_finished(x, z, 2) || protos.contains_key(&(x, z))
    });
}

/// Inputs to the decoration blocking predicate (`waits_for`): whether an
/// undecorated chunk can still be decorated and therefore must hold back
/// higher-ranked overlapping neighbours within Chebyshev distance 2.
struct DecorationWait<'a> {
    ranges: &'a Ranges<'a>,
    world: &'a World,
    decorated: &'a FxHashSet<(i32, i32)>,
    protos: &'a FxHashMap<(i32, i32), Option<Proto>>,
    generating: &'a FxHashSet<(i32, i32)>,
    failed: &'a FxHashSet<(i32, i32)>,
    saves_beside_final: bool,
}

impl DecorationWait<'_> {
    // Generation requests the full 3x3 of a decoration target. Tickets
    // and bands have an extra ring, and near_finished(_, _, 2) includes
    // the corners of the player view. Keep the explicit checks across
    // alias seams and wherever a final or failed neighbour could block.
    fn needs_neighbour_checks(&self) -> bool {
        self.ranges.alias.is_some() || !self.saves_beside_final || !self.failed.is_empty()
    }

    fn wants(&self, x: i32, z: i32) -> bool {
        !self.decorated.contains(&(x, z))
            && !self.world.chunks.contains_key(&(x, z))
            && (self.ranges.in_range(x, z, 2) || self.ranges.near_finished(x, z, 1))
    }

    fn waits_for(&self, x: i32, z: i32) -> bool {
        if !self.needs_neighbour_checks() {
            return self.wants(x, z);
        }
        let (x, z) = self.ranges.stored(x, z);
        self.wants(x, z)
            && (-1..=1).all(|dz| {
                (-1..=1).all(|dx| {
                    let n = self.ranges.stored(x + dx, z + dz);
                    if self.world.chunks.contains_key(&n) {
                        self.saves_beside_final
                    } else {
                        !self.failed.contains(&n)
                            && (self.protos.contains_key(&n)
                                || self.generating.contains(&n)
                                || self.ranges.requested(n.0, n.1, true))
                    }
                })
            })
    }
}

/// Finished jobs, from the workers to the game thread, in the order they
/// finished. Not an `mpsc` channel: its receiver waits for a sender it finds
/// half way through a send, and a worker descheduled there on a busy machine
/// held the frame for a scheduler quantum (10 to 30 ms, the RD 32 ocean
/// flight's 1% lows). The frame takes what is there without waiting; while a
/// worker holds the lock, it takes it the next frame.
#[derive(Default)]
struct Mailbox {
    done: Mutex<VecDeque<Done>>,
    arrived: Condvar,
}
impl Mailbox {
    fn send(&self, done: Done) {
        self.done.lock().unwrap().push_back(done);
        self.arrived.notify_one();
    }
    fn try_lock(&self) -> Option<MutexGuard<'_, VecDeque<Done>>> {
        match self.done.try_lock() {
            Ok(done) => Some(done),
            Err(TryLockError::WouldBlock) => None,
            Err(TryLockError::Poisoned(e)) => panic!("{e}"),
        }
    }
    /// Swap every finished job into `dst`, reusing both queues' heap buffers across frames.
    fn take_into(&self, dst: &mut VecDeque<Done>) {
        dst.clear();
        if let Some(mut done) = self.try_lock()
            && !done.is_empty()
        {
            std::mem::swap(&mut *done, dst);
        }
    }
    fn try_recv(&self) -> Option<Done> {
        self.try_lock()?.pop_front()
    }
    fn has_pending(&self) -> bool {
        !self.done.lock().unwrap().is_empty()
    }
    fn recv_timeout(&self, timeout: std::time::Duration) -> Option<Done> {
        let done = self.done.lock().unwrap();
        let (mut done, _) = self
            .arrived
            .wait_timeout_while(done, timeout, |done| done.is_empty())
            .unwrap();
        done.pop_front()
    }
}
/// [`Streaming::proto_census`].
#[derive(Debug, Default)]
pub struct ProtoCensus {
    pub protos: usize,
    /// Packed blocks, section palettes and lists, heightmaps, other terrain
    /// data, biomes, the box and its structure lists.
    pub bytes: [usize; 6],
    pub sections_by_bits: [usize; 16],
    pub light_views: usize,
    pub light_view_bytes: usize,
    /// `ChunkGenerator::cache_census`.
    pub caches: Vec<(&'static str, usize, Option<usize>)>,
}
fn plan_unloads(world: &World, unload: impl Fn(i32, i32) -> bool) -> Vec<(i32, i32)> {
    world
        .chunks
        .keys()
        .copied()
        .filter(|&(x, z)| unload(x, z))
        .collect()
}

fn commit_unloads(world: &mut World, keys: &[(i32, i32)]) -> Vec<Arc<Chunk>> {
    keys.iter()
        .filter_map(|&key| world.unload_chunk(key))
        .collect()
}

/// An update paused before removing its out-of-range live chunks.
/// `ChunkPos.isValid` / `ChunkPyramid.MAX_CHUNK_COORDINATE_VALUE`: the largest chunk coordinate
/// `Level.isInValidBounds` accepts on x or z.
pub const MAX_CHUNK_COORDINATE: i32 = 2_097_061;

/// Whether `(x, z)` lies within `ChunkPos.isValid` (`MAX_CHUNK_COORDINATE` on both axes).
pub fn chunk_pos_is_valid(x: i32, z: i32) -> bool {
    x.unsigned_abs().max(z.unsigned_abs()) <= MAX_CHUNK_COORDINATE as u32
}

/// Extra-area radius pushed while synchronously loading a column to `FULL`: `0` finishes the
/// column's 3x3 (`radius + 1 = 1`) so its light job can run and complete.
const FULL_WAIT_RADIUS: i32 = 0;

/// Initial ticks left on a vanilla `TicketType.UNKNOWN` ticket (`timeout = 1`).
/// Decremented on each normal chunk tick and removed once `< 0`, so a ticket placed during
/// tick T survives T+1 and expires at T+2.
const UNKNOWN_TICKET_TIMEOUT: i32 = 1;

/// Result of starting a synchronous `FULL` column load (`Streaming::begin_full_column`).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum FullColumnStart {
    /// Already resident and lit (`FULL`).
    Ready,
    /// Streaming is paused or generation was aborted; the column cannot be loaded now.
    Unavailable,
    /// Temporary wait area and `UNKNOWN` ticket placed; pump with [`Streaming::pump_column`]
    /// and finish with [`Streaming::end_full_column`].
    Loading,
}

/// Result of one turn of [`Streaming::pump_column`].
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum PumpColumn {
    /// The column is now resident and lit (`FULL`).
    Ready,
    /// Work is still in progress (or newly loaded columns need game-side fixups/hooks).
    Progress,
    /// Generation failed, was aborted, or cannot make further progress.
    Failed,
}

/// Short-lived `TicketType.UNKNOWN` tickets (timeout 1) and `ServerChunkCache.getChunk`'s
/// 4-slot recent `FULL` lookup cache.
#[derive(Default)]
struct UnknownTickets {
    /// Live tickets: `(chunk_pos, ticks_left)`. Starts at `UNKNOWN_TICKET_TIMEOUT` (1),
    /// decremented on each normal chunk tick and dropped once `< 0`.
    tickets: Vec<((i32, i32), i32)>,
    /// 4-slot MRU cache of recent `FULL` lookups (index 0 most recent).
    recent_full: [Option<(i32, i32)>; 4],
}

impl UnknownTickets {
    fn is_empty(&self) -> bool {
        self.tickets.is_empty()
    }
    fn contains(&self, key: (i32, i32)) -> bool {
        self.tickets.iter().any(|&(k, _)| k == key)
    }
    fn is_recent(&self, key: (i32, i32)) -> bool {
        self.recent_full.contains(&Some(key))
    }
    fn touch_recent(&mut self, key: (i32, i32)) {
        self.recent_full.rotate_right(1);
        self.recent_full[0] = Some(key);
    }
    fn clear_recent(&mut self) {
        self.recent_full = [None; 4];
    }
    fn add(&mut self, key: (i32, i32)) {
        if let Some((_, ticks_left)) = self.tickets.iter_mut().find(|(k, _)| *k == key) {
            *ticks_left = UNKNOWN_TICKET_TIMEOUT;
        } else {
            self.tickets.push((key, UNKNOWN_TICKET_TIMEOUT));
        }
    }
    fn remove(&mut self, key: (i32, i32)) {
        self.tickets.retain(|&(k, _)| k != key);
    }
    fn purge(&mut self) {
        self.clear_recent();
        self.tickets.retain_mut(|(_, ticks_left)| {
            *ticks_left -= 1;
            *ticks_left >= 0
        });
    }
}

pub struct StreamingUpdate {
    uploads: Vec<((i32, i32, i32), SectionMesh)>,
    sweep: bool,
    far: Vec<(i32, i32)>,
    paused: bool,
}

impl StreamingUpdate {
    /// Live columns this sweep will remove at commit. Save them while the
    /// world still owns their chunk state, light and capability generations.
    pub fn planned_unloads(&self) -> &[(i32, i32)] {
        &self.far
    }

    /// A refused save postpones just the dirty columns until another sweep.
    pub fn defer_dirty_unloads(&mut self, world: &World) {
        self.far.retain(|key| !world.modified.contains(key));
    }
}

/// Result of processing generation results, pausing before a late full save.
pub enum PlanStep {
    Ready(StreamingUpdate),
    Save { chunk: Chunk, resume: PlanResume },
}

/// A save step is pending, ready for proto submission, or paused at a late full chunk.
pub enum SaveStep {
    Pending,
    Full(Chunk),
    Protos(Vec<ProtoSave>),
}

/// Work retained while a late full-chunk save callback runs.
pub struct PlanResume {
    sweep: bool,
    uploads: Vec<((i32, i32, i32), SectionMesh)>,
    stale: Vec<((i32, i32, i32), SectionMesh)>,
    stale_sequences: SmallVec<[u64; 8]>,
    deferred: std::vec::IntoIter<Done>,
    received: VecDeque<Done>,
}

/// A streaming update paused before scheduling generation after proto checkout.
pub struct StreamingCommit {
    uploads: Vec<((i32, i32, i32), SectionMesh)>,
    removed: Vec<Arc<Chunk>>,
    paused: bool,
}

/// When `complete_commit`'s `decorated` cleanup has to run: only after something that keeps a mark
/// (a proto, a finishing job, a resident or lent chunk) may have left it without one.
#[derive(Default)]
struct DecoratedScan {
    /// What the last update saw. A difference alone is no reason to run; debug builds check then
    /// that the cleanup had nothing to do.
    seen: Option<DecoratedSeen>,
    /// A keeper left, or a mark came without one.
    dirty: bool,
    /// Columns were lent at the last update: any change may then have taken one back.
    lent: bool,
}
impl DecoratedScan {
    /// Whether the cleanup has to run now, and whether anything changed at all since the last
    /// update.
    fn due(&mut self, seen: DecoratedSeen, world: &World) -> (bool, bool) {
        let changed = self.seen != Some(seen);
        let kept_chunks = self.seen.is_some_and(|last| {
            last.chunks.0 == seen.chunks.0 && only_gained_columns(world, last.chunks.1)
        });
        let lent = seen.lent.0 != 0;
        let due =
            std::mem::take(&mut self.dirty) || !kept_chunks || (changed && (lent || self.lent));
        (self.lent, self.seen) = (lent, Some(seen));
        (due, changed)
    }
}

/// The sets that keep a `decorated` mark, as far as a change shows in a count: the world's
/// membership (identity and revision), the lent columns and the sizes of the protos and finishing
/// jobs.
#[derive(Clone, Copy, PartialEq, Eq)]
struct DecoratedSeen {
    chunks: (u64, u64),
    lent: (usize, usize),
    protos: usize,
    finishing: usize,
}

impl DecoratedSeen {
    fn of(s: &Streaming, world: &World) -> Self {
        Self {
            chunks: (
                world.chunks.touch_cursor().0,
                world.chunks.membership_revision(),
            ),
            lent: s
                .lent
                .as_ref()
                .map_or((0, 0), |l| (Arc::as_ptr(l) as usize, l.len())),
            protos: s.protos.len(),
            finishing: s.finishing.len(),
        }
    }
}

pub struct Streaming {
    shared: Arc<Shared>,
    /// Makes another streamer for the same terrain generator ([`Streaming::fork`]).
    forker: Arc<dyn Fn(Arc<WorkerContext>, usize) -> Streaming + Send + Sync>,
    /// Which chunks this streamer may hold finished in its world, when its world is a part of a level (a
    /// resident region's): a chunk that fails it is never finished here, and one in the world that fails it
    /// is unloaded. `None`: every chunk.
    /// Set with [`Streaming::set_own`].
    pub own: Option<Own>,
    /// How often `own` came or went.
    own_changes: u64,
    /// Columns this streamer read and let go because they were not its own ([`Streaming::own`]): never asked for
    /// again while they are not. Without it the scan asked again at once for a saved column outside its own
    /// ground (an edge of its players' areas, a portal's ticket), read it and let it go, over and over: tens of
    /// thousands of reads a minute for each region, that left the shared workers no room for the chunks its
    /// players needed (#16273). Emptied of the ones it now owns, or no longer wants, at each sweep.
    foreign: FxHashSet<(i32, i32)>,
    /// Columns generated and saved as they were left behind: new when they
    /// next arrive, though read from the save (`World::loaded_chunks`).
    dropped_new: FxHashSet<(i32, i32)>,
    non_air_sections: Arc<dyn Fn(&Proto) -> Option<SectionMask> + Send + Sync>,
    /// `ChunkGenerator::generated`: whether a proto chunk holds a column.
    generated: Arc<dyn Fn(&Proto) -> bool + Send + Sync>,
    /// `ChunkGenerator::proto_heap_bytes`, for the memory census.
    proto_bytes: Arc<dyn Fn(&Proto) -> ([usize; 6], [usize; 16]) + Send + Sync>,
    /// `ChunkGenerator::cache_census`.
    caches: Arc<dyn Fn() -> Vec<(&'static str, usize, Option<usize>)> + Send + Sync>,
    /// `ChunkGenerator::forget_kept_starts`.
    forget_starts: Arc<dyn Fn() + Send + Sync>,
    /// `ChunkGenerator::forget_starts_of`.
    forget_starts_of: Arc<ForgetStartsOf>,
    /// `ChunkGenerator::forget_samples_of`.
    forget_samples_of: Arc<ForgetStartsOf>,
    /// This streamer's place in the shared pool (`horizon_threads::jobs`);
    /// dropping it waits for its running jobs.
    jobs: Registration,
    /// Declared after `jobs`, so dropped once those jobs gave their light scratch back.
    _light_scratch: ReleaseLightScratch,
    /// The workers its in-flight work is sized for.
    workers: usize,
    /// When the last update scheduled jobs: the next one keeps as many
    /// update periods' worth in flight as passed since (`in_flight_scale`).
    /// `None` before the first update and while paused.
    scheduled_at: Option<std::time::Instant>,
    order: u64,
    /// Ticks since the columns and protos that fell out of range were swept.
    scan_age: u8,
    /// This update runs between two ticks: it does not count towards the sweep or the job caps' period.
    pub between_ticks: bool,
    /// The centre and radius the sweep was last reset for.
    scan_area: ((i32, i32), i32),
    generating: FxHashSet<(i32, i32)>,
    /// Columns whose generation failed: not asked for again while the area or
    /// a forced chunk's ring asks for them (the sweep drops the mark), so a
    /// generator that keeps failing is not asked every frame.
    failed: FxHashSet<(i32, i32)>,
    generation_scan: GenerationScan,
    /// Proto chunks: `None` while checked out to a decoration or save job.
    protos: FxHashMap<(i32, i32), Option<Proto>>,
    /// The light jobs' views of proto chunks past the area (`light_region`),
    /// built once per proto: each is a neighbour of up to three columns and
    /// waits in failed regions until the last one loads. Dropped whenever
    /// the proto is checked out, replaced or removed.
    light_views: FxHashMap<(i32, i32), Arc<Chunk>>,
    decorated: FxHashSet<(i32, i32)>,
    /// What the last `decorated` cleanup in `complete_commit` saw, and whether a mark was added or a
    /// keeper left since.
    decorated_scan: DecoratedScan,
    ready: ReadyColumns,
    decorating: usize,
    /// The final chunks a running decoration writes into: another one that
    /// reaches them waits, as vanilla's features run one after the other and
    /// each sees what the one before placed.
    decorating_finals: HashSet<(i32, i32)>,
    /// Save jobs in flight.
    saving: usize,
    /// Proto chunks checked out to a worker for their light view.
    viewing: FxHashSet<(i32, i32)>,
    /// Vanilla's decoration order around the player, and the centre and
    /// radius it was last ranked for.
    decoration_order: DecorationOrder,
    order_area: Option<((i32, i32), i32)>,
    /// The chunk a thread waits for ([`Self::pump_generation`]).
    pumping: Option<(i32, i32)>,
    /// What the queued jobs' priorities were computed from (`requeue`): the
    /// centre, the band, the extra areas, and the forced chunks.
    queue_basis: forced_ring::Basis,
    /// Re-rank any extra mesh jobs still waiting on the next update.
    restore_mesh_priority: bool,
    finishing: FxHashSet<(i32, i32)>,
    decorates: bool,
    /// `ChunkGenerator::decorates_beside_final`.
    saves_beside_final: bool,
    lighting: FxHashMap<(i32, i32), u64>,
    meshing: FxHashMap<(i32, i32, i32), u64>,
    /// The sequence each section's latest accepted mesh was dispatched at
    /// (`CompiledSectionMesh.compileTaskStartTimeNs`).
    compile_started: SectionMap<u64>,
    /// Chunks whose light is current.
    lit: LitColumns,
    /// Columns whose sections have been meshed at least once.
    meshed: FxHashSet<(i32, i32)>,
    deferral: deferred::Deferral,
    /// Dirty sections of loaded columns past the render distance, meshed once
    /// the player comes closer, and the area they were set aside for.
    waiting: FxHashMap<(i32, i32), SectionMask>,
    /// Start of the current wave of newly visible distant columns, while any remain dirty.
    edge_since: Option<std::time::Instant>,
    waiting_area: ((i32, i32), i32, usize),
    /// Proto chunks decoration wrote to since they were generated or saved.
    written: FxHashSet<(i32, i32)>,
    saves: Arc<dyn Saves>,
    /// Results received while `save` waited, for the next `update`.
    deferred: Vec<Done>,
    /// Per-update collection scratch, retained to avoid allocator churn while
    /// the view is moving or many columns are dirty.
    received_scratch: VecDeque<Done>,
    finalize_scratch: Vec<(i32, i32)>,
    light_scratch: Vec<(i64, i32, i32)>,
    gone_scratch: Vec<(i32, i32)>,
    mesh_candidates_scratch: Vec<(i64, i32, i32, SectionMask)>,
    /// The mesh jobs an update makes, queued together (`submit_mesh_candidates`).
    mesh_jobs_scratch: Vec<Queued>,
    /// The last ghost region split over the section budget. At most one is kept between batches.
    split_mesh_region: Option<((i32, i32), Arc<DrawnRegion>)>,
    sequence: u64,
    pub center: (i32, i32),
    /// The level's chunk alias (`horizon_core::chunk_alias`), taken from its chunk map at each
    /// update: the areas are then moved to their stored chunks (`ChunkMap::canonical`).
    alias: LevelAlias,
    /// `alias`, shared with far terrain's samplers (`lod_source`).
    lod_alias: Arc<std::sync::Mutex<LevelAlias>>,
    /// The view distance around `center`; below 0, no area there (a dedicated
    /// server nobody is on).
    pub radius: i32,
    /// Chunks kept loaded whatever the distance: the `/forceload`ed ones and
    /// those a mod holds a ticket for. Changed only through `set_forced_area`,
    /// `clear_forced`, `set_mod_forced` and `load_forced`, through `settle`.
    pub forced: HashSet<(i32, i32)>,
    /// Subset of `forced` held by at least one compact-footprint mod ticket
    /// (`TicketFootprint::Compact1x1` or `Compact3x3`), recording whether a
    /// vanilla `/forceload` or vanilla mod ticket also holds the chunk.
    /// Kept in `forced` too so `FORCED_FULL_RING = 2` keeps the border resident.
    pub compact_forced: FxHashMap<(i32, i32), crate::mod_chunk_tickets::CompactForced>,
    /// The `/forceload`ed chunks, the ones saved in `chunk_tickets.dat`.
    commanded: HashSet<(i32, i32)>,
    mod_tickets: ModTickets,
    /// Short-lived `TicketType.UNKNOWN` tickets and 4-slot recent `FULL` lookup cache.
    unknown_tickets: UnknownTickets,
    /// No work is scheduled while paused (title screen).
    pub paused: bool,
    /// The columns lent to resident regions (their chunks are not in the world meanwhile, but are loaded): never
    /// scheduled for generation, never dropped from `decorated`.
    pub lent: Option<std::sync::Arc<FxHashSet<(i32, i32)>>>,
    /// Finished meshes the renderer has not taken yet (the game's pending
    /// uploads): they count against the meshing room as the jobs do.
    pub upload_backlog: usize,
    /// Dimension flags: sky light, Nether face shading.
    pub sky_light: bool,
    pub nether_shading: bool,
    /// A shader pack lights the faces: sections mesh without face shading
    /// (`Mesher::shader_pack_lighting`).
    pub shader_pack_lighting: bool,
    /// OptiFine/Iris separate ambient occlusion: vertex RGB has pure tint and alpha holds AO factor
    /// (`Mesher::separate_ao`).
    pub separate_ao: bool,
    /// A `shaders/` pack draws the terrain: fluid tops split as Iris splits them
    /// (`Mesher::shader_pack`).
    pub shader_pack: bool,
    /// A shader API 0.2 pack reads the terrain's own inputs: quads carry their looks
    /// (`Mesher::looks`, `Renderer::terrain_looks`).
    pub looks: bool,
    /// The ray scene keeps them (`Renderer::ray_looks`): with `looks`, what meshes the world
    /// again when it changes.
    pub ray_looks: bool,
    /// `BiomeManager`'s zoom seed (the hashed world seed) and `biomeBlendRadius`.
    pub biome_zoom: BiomeZoom,
    pub biome_blend: i32,
    /// The `ao` and `cutoutLeaves` options.
    pub smooth_lighting: bool,
    pub cutout_leaves: bool,
    /// Optional resource-pack smoothing of exposed terrain block sides.
    pub better_grass_mode: horizon_optifine::better_grass::Mode,
    /// Draw regular ice opaque in the solid pass (`Mesher::opaque_ice`).
    pub opaque_ice: bool,
    /// Sprite layers a shader pack draws in the translucent pass (`[[materials]]
    /// translucent`), by layer; empty without one.
    pub translucent_layers: Arc<[bool]>,
    /// Per-state shader-pack model/fluid layer overrides; empty without a pack.
    pub block_layers: Arc<crate::mesher::BlockLayerTable>,
    /// What the mesher does with leaf faces inside a canopy (`LeafCullingMode`).
    pub leaf_culling: LeafCullingMode,
    /// The Simplify Chunks Past setting and the columns it applies to.
    pub distant_detail: DistantDetail,
    /// The Simplify Lighting Past setting and the columns it applies to.
    pub distant_light: DistantDetail,
    /// Incremental relighting of block edits on lit chunks (see `light::relight`).
    light_tables: Arc<LightTables>,
    /// Applied edits by sequence: a light job snapshotted before one near it is out of date.
    light_log: Vec<(u64, (i32, i32, i32))>,
    light_edit_sequence: u64,
    /// A client's block changes not relit yet (`relight_arrivals`).
    light_backlog: light_backlog::LightBacklog,
    /// Edit sequence at each in-flight light job's snapshot.
    light_snapshots: FxHashMap<(i32, i32), u64>,
    /// Columns whose last light job came back out of date (`apply_lit`).
    light_raced: FxHashSet<(i32, i32)>,
    pub generated_total: u64,
    pub meshed_total: u64,
    /// Chunks come from a server (`insert_remote`/`forget`): nothing is
    /// generated and columns are only unloaded when the server says so.
    pub remote: bool,
    /// This server sends bulk block edits as whole columns whose light is
    /// from before its relight (a Horizon server): a resent resident column
    /// is lit here. Any other server's packet carries the light vanilla
    /// applies, so it is not lit again (a proxy's next server resends its
    /// whole world at the same coordinates).
    pub relight_resent: bool,
    /// More areas to keep loaded (centre chunk, radius), e.g. around the
    /// players of a server. Each is a square, like vanilla's ticket levels:
    /// chunks finish out to `radius + 1` (Chebyshev) and generation reaches
    /// past that as around the player. They are generated and kept but not meshed.
    pub extra: Vec<((i32, i32), i32)>,
    /// `extra`'s squares as a grid, made again when `extra` changes.
    cover: Option<ExtraCover>,
    /// Set while `update` runs, after it refreshed `cover`: nothing else can
    /// change `extra` meanwhile, so `cover` answers without comparing them.
    cover_current: bool,
    /// The combined `forced` set as each column's distance to the nearest one, made again when
    /// they change; read like `cover`, while `cover_current`.
    forced_cover: Option<ForcedCover>,
    /// Mesh the sections for drawing (false on a server thread).
    pub mesh: bool,
    /// The pregeneration band (`set_band`).
    band: Option<Band>,
    /// The columns and the next row the band's decoration ranks were given
    /// for (`set_band`).
    band_ranked: Option<(i32, i32, i32)>,
    /// Cached face visibility and scratch buffers for synchronous edit meshing (`mesh_immediate`).
    immediate_faces: Faces,
    immediate_scratch: MeshScratch,
    /// Frames left before nearby sections are meshed synchronously again (`NEARBY_COOLDOWN_FRAMES`).
    nearby_cooldown: immediate_mesh::NearbyCooldown,
}
/// Snapshot only after a scan found no missing candidates. Public range fields
/// and `World::chunks` can change without going through Streaming, so compare
/// their values and structural membership token rather than a frame timeout.
///
/// A scan also keeps every candidate it found, nearest first (`plan`): while
/// the ranges stay the same and no column leaves (`World::chunks` removals, or
/// `invalidate` for proto chunks dropped), no column becomes wanted, so the
/// next batches are the plan's entries still missing. A full scan looks at
/// every column of the areas (thousands at render distance 32), and one ran
/// whenever a worker finished: it took a quarter of the thread that runs
/// `Streaming::update` while a world loaded.
#[derive(Default)]
struct GenerationScan {
    /// The last full scan found no missing column, and none can be missing since: a job's
    /// result clears it only when nothing holds its column (`Streaming::column_settled`).
    exhausted: bool,
    /// The level's ground is shared with other streamers (`own` or `lent`), whose changes are
    /// not seen here: every result has the areas scanned again.
    shared: bool,
    /// Something happened since the last scan that skipping the next one relies on being
    /// harmless: debug builds check it against a full scan.
    unchecked: bool,
    center: (i32, i32),
    radius: i32,
    extra: Vec<((i32, i32), i32)>,
    forced: HashSet<(i32, i32)>,
    band: Option<Band>,
    chunk_revision: u64,
    plan: Vec<(i64, i32, i32)>,
    /// Entries before it are no longer missing.
    next: usize,
    /// What `plan` was made for: the ranges and decoration; the chunk
    /// map's revision is `chunk_revision`.
    plan_basis: Option<bool>,
}
impl GenerationScan {
    fn same_ranges(&self, ranges: &Ranges<'_>) -> bool {
        self.center == ranges.center
            && self.radius == ranges.radius
            && self.extra == ranges.extra
            && self.forced == *ranges.forced
            && self.band.as_ref() == ranges.band
    }
    /// Whether the last scan's empty answer still holds: same ranges, no result that left its
    /// column missing, and no column gone from the chunk map.
    fn unchanged(&mut self, ranges: &Ranges<'_>, world: &World) -> bool {
        if !self.exhausted || !self.same_ranges(ranges) {
            return false;
        }
        let revision = world.chunks.membership_revision();
        if revision != self.chunk_revision {
            if self.shared || !only_gained_columns(world, self.chunk_revision) {
                return false;
            }
            self.chunk_revision = revision;
            self.unchecked = true;
        }
        true
    }
    /// Keep track of whether other streamers share the level's ground.
    fn set_shared(&mut self, shared: bool) {
        if self.shared != shared {
            self.shared = shared;
            self.invalidate();
        }
    }
    /// A column may be wanted again (a proto chunk was dropped): the next
    /// call scans the areas again.
    fn invalidate(&mut self) {
        self.exhausted = false;
        self.plan_basis = None;
    }
    /// Whether `plan` still holds every candidate: same ranges, and no
    /// column left the chunk map since it was made.
    fn plan_holds(&mut self, input: &GenerationInputs<'_>) -> bool {
        if self.plan_basis != Some(input.decorates) || !self.same_ranges(&input.ranges) {
            return false;
        }
        if !only_gained_columns(input.world, self.chunk_revision) {
            return false;
        }
        self.chunk_revision = input.world.chunks.membership_revision();
        true
    }
    fn remember(&mut self, ranges: Ranges<'_>, world: &World) {
        self.exhausted = true;
        self.unchecked = false;
        self.center = ranges.center;
        self.radius = ranges.radius;
        self.extra.clear();
        self.extra.extend_from_slice(ranges.extra);
        self.forced.clone_from(ranges.forced);
        self.band = ranges.band.copied();
        self.chunk_revision = world.chunks.membership_revision();
    }
    fn shrink_to_fit(&mut self) {
        if self.exhausted {
            self.plan.clear();
            self.next = 0;
        }
        self.plan.shrink_to_fit();
        self.extra.shrink_to_fit();
        self.forced.shrink_to_fit();
    }
}
/// Whether the chunk map lost no column since `revision`.
fn only_gained_columns(world: &World, revision: u64) -> bool {
    revision == world.chunks.membership_revision()
        || world
            .chunks
            .deltas_since(revision)
            .is_some_and(|mut changes| {
                changes.all(|(_, change)| {
                    matches!(
                        change,
                        ChunkMembershipDelta::Added(_) | ChunkMembershipDelta::Returned(_)
                    )
                })
            })
}
struct GenerationInputs<'a> {
    ranges: Ranges<'a>,
    world: &'a World,
    generating: &'a FxHashSet<(i32, i32)>,
    /// Columns whose generation failed: wanted, but not asked for again while
    /// the area or a forced chunk's ring asks for them (the sweep drops the
    /// mark).
    failed: &'a FxHashSet<(i32, i32)>,
    protos: &'a FxHashMap<(i32, i32), Option<Proto>>,
    finishing: &'a FxHashSet<(i32, i32)>,
    decorates: bool,
    remote: bool,
    lent: Option<&'a FxHashSet<(i32, i32)>>,
    /// [`Streaming::foreign`], when it holds any.
    foreign: Option<&'a FxHashSet<(i32, i32)>>,
}
impl GenerationScan {
    /// None means the scan was skipped; Some preserves the original candidate
    /// ordering and bounded batch, including an empty exhausted scan.
    fn candidates(
        &mut self,
        input: GenerationInputs<'_>,
        capacity: usize,
    ) -> Option<Vec<(i64, i32, i32)>> {
        // Generation (load or proto), closest first, bounded in flight.
        if input.remote || input.generating.len() >= capacity {
            return None;
        }
        if self.unchanged(&input.ranges, input.world) {
            debug_assert!(
                !std::mem::take(&mut self.unchecked) || Self::missing_columns(&input).is_empty(),
                "a missing column was not asked for"
            );
            return None;
        }
        let missing = |&(_, x, z): &(i64, i32, i32)| {
            !input.world.chunks.contains_key(&(x, z))
                && !input.lent.is_some_and(|l| l.contains(&(x, z)))
                && !input.foreign.is_some_and(|f| f.contains(&(x, z)))
                && !input.generating.contains(&(x, z))
                && !input.failed.contains(&(x, z))
                && !input.protos.contains_key(&(x, z))
                && !input.finishing.contains(&(x, z))
        };
        if self.plan_holds(&input) {
            while self.next < self.plan.len() && !missing(&self.plan[self.next]) {
                self.next += 1;
            }
            let room = capacity - input.generating.len();
            let batch: Vec<_> = self.plan[self.next..]
                .iter()
                .filter(|c| missing(c))
                .take(room)
                .copied()
                .collect();
            // Past the plan's end, the full scan below decides whether
            // anything is left (and remembers when nothing is).
            if !batch.is_empty() {
                self.exhausted = false;
                return Some(batch);
            }
        }
        let mut wanted = Self::missing_columns(&input);
        let ranges = Ranges {
            center: input.ranges.center,
            radius: input.ranges.radius,
            extra: input.ranges.extra,
            forced: input.ranges.forced,
            cover: input.ranges.cover,
            forced_cover: None,
            band: input.ranges.band,
            alias: input.ranges.alias,
        };
        self.remember(ranges, input.world);
        if wanted.is_empty() {
            self.plan_basis = None;
        } else {
            // A bounded batch may leave candidates behind: the next calls
            // take them from the plan as capacity opens.
            self.exhausted = false;
            self.plan_basis = Some(input.decorates);
        }
        self.plan.clear();
        self.plan.extend_from_slice(&wanted);
        self.next = 0;
        wanted.truncate(capacity - input.generating.len());
        Some(wanted)
    }
    /// Every column the areas want that nothing holds, in the order they are asked for.
    fn missing_columns(input: &GenerationInputs<'_>) -> Vec<(i64, i32, i32)> {
        let (margin, reach) = Ranges::margins(input.decorates);
        let mut wanted = Vec::new();
        // Each area's square of columns, as one run per row. Players'
        // areas overlap (a server's players often stand together), so
        // the runs of a row are merged and each column is looked at once.
        let mut runs: Vec<(i32, i32, i32)> = Vec::new();
        for (center, radius) in (input.ranges.radius >= 0)
            .then_some((input.ranges.center, input.ranges.radius))
            .into_iter()
            .chain(input.ranges.extra.iter().copied())
        {
            let r = radius + margin.max(reach + 1);
            runs.extend((center.1 - r..=center.1 + r).map(|z| (z, center.0 - r, center.0 + r)));
        }
        if let Some(band) = input.ranges.band {
            let r = margin.max(reach + 1);
            runs.extend((band.z0 - r..=band.z1 + r).map(|z| (z, band.x0 - r, band.x1 + r)));
        }
        runs.sort_unstable();
        let mut runs = runs.into_iter().peekable();
        while let Some((z, x0, mut x1)) = runs.next() {
            while let Some((_, _, next_x1)) =
                runs.next_if(|&(nz, nx0, _)| nz == z && nx0 <= x1.saturating_add(1))
            {
                x1 = x1.max(next_x1);
            }
            for x in x0..=x1 {
                let (x, z) = input.ranges.stored(x, z);
                if !input.ranges.requested(x, z, input.decorates)
                    || input.world.chunks.contains_key(&(x, z))
                    || input.lent.is_some_and(|l| l.contains(&(x, z)))
                    || input.foreign.is_some_and(|f| f.contains(&(x, z)))
                    || input.generating.contains(&(x, z))
                    || input.failed.contains(&(x, z))
                    || input.protos.contains_key(&(x, z))
                    || input.finishing.contains(&(x, z))
                {
                    continue;
                }
                wanted.push((input.ranges.job_priority(x, z), x, z));
            }
        }
        // Forced chunks and their generation neighbourhood: the ring that
        // is decorated (or finished, without decoration) and the one its
        // 3x3 needs.
        let reach = if input.decorates {
            FORCED_TERRAIN_RING
        } else {
            FORCED_FEATURES_RING
        };
        for &(fx, fz) in input.ranges.forced {
            for dz in -reach..=reach {
                for dx in -reach..=reach {
                    let (x, z) = input.ranges.stored(fx + dx, fz + dz);
                    // As in the sweep above: a failed generation is one
                    // attempt until the sweep drops its mark (neither the
                    // area nor any forced chunk's ring asks for the
                    // column), not one per scan.
                    if input.world.chunks.contains_key(&(x, z))
                        || input.lent.is_some_and(|l| l.contains(&(x, z)))
                        || input.foreign.is_some_and(|f| f.contains(&(x, z)))
                        || input.generating.contains(&(x, z))
                        || input.failed.contains(&(x, z))
                        || input.protos.contains_key(&(x, z))
                        || input.finishing.contains(&(x, z))
                    {
                        continue;
                    }
                    wanted.push((input.ranges.job_priority(x, z), x, z));
                }
            }
        }
        wanted.sort_unstable();
        wanted.dedup();
        wanted
    }
}
/// The generator's worker of each pool worker: one set for a streamer and its forks, so
/// a level split into regions does not make one per region (each holds megabytes of
/// sampling buffers, caches and the compiled surface rule).
struct GeneratorWorkers<W> {
    /// Each with when its last job ended.
    slots: Box<[Mutex<Option<(W, Instant)>>]>,
}
impl<W> GeneratorWorkers<W> {
    fn new(workers: usize) -> Self {
        Self {
            slots: (0..workers.max(1)).map(|_| Mutex::new(None)).collect(),
        }
    }
    /// `f` with pool worker `worker`'s generator worker, made by `init` the first time.
    fn with<R>(&self, worker: usize, init: impl FnOnce() -> W, f: impl FnOnce(&mut W) -> R) -> R {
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
    fn release_idle(&self, worker: usize, release: impl FnOnce(&mut W)) {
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
struct WorkerLocal {
    faces: Faces,
    mesh_scratch: MeshScratch,
}
/// A streamer's jobs, run by the process's shared pool (`horizon_threads::jobs`).
struct Jobs<G: ChunkGenerator> {
    shared: Arc<Shared>,
    generator: Arc<G>,
    light: Arc<LightTables>,
    locals: PerWorker<WorkerLocal>,
    workers: Arc<GeneratorWorkers<G::Worker>>,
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
                if matches!(q.job, Job::Save(..)) {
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
            // Only saves run while aborted, one worker per save: reporting
            // two when two are pending lets the first save's worker wake a
            // peer instead of running both saves in series.
            return self
                .shared
                .queue
                .lock()
                .unwrap()
                .pending
                .iter()
                .filter(|q| matches!(q.job, Job::Save(..)))
                .take(2)
                .count();
        }
        self.shared.queue.lock().unwrap().pending.len()
    }
    fn run(&self, worker: usize) -> bool {
        let Some((job, cancelled)) = self.shared.queue.lock().unwrap().pop() else {
            return false;
        };
        // A cancelled job spends no mesh worker time. Return to the pool so
        // the next job is ranked against every other source as usual.
        if cancelled
            || (self
                .shared
                .aborted
                .load(std::sync::atomic::Ordering::Relaxed)
                && !matches!(job.job, Job::Save(..)))
        {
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
    fn run_job(&self, job: Job, worker: &mut G::Worker, local: &mut WorkerLocal) -> Option<Done> {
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
                for (i, snapshot) in &finals {
                    if let Some(proto) = generator.proto_beside_final(&mut *worker, snapshot) {
                        region[*i] = proto;
                    }
                }
                generator.decorate(&mut *worker, &mut region);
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
fn add_stored_entities<G: ChunkGenerator>(generator: &G, chunk: &mut Chunk) {
    if chunk.stand_in {
        chunk.generated_entities = 0;
    }
    chunk.entities.truncate(chunk.generated_entities);
    generator.read_entities(chunk);
}
pub struct WorkerContext {
    pub assets: Arc<crate::assets::Assets>,
    pub render: Arc<crate::assets::RenderAssets>,
    pub tables: Arc<MeshTables>,
    pub biomes: Arc<crate::biome::Biomes>,
    pub light: Arc<LightTables>,
    /// The block states a mod hides from the mesher, by state id (`Mesher::hidden_states`); empty
    /// for none.
    pub hidden_states: Arc<[bool]>,
    /// The client `BlockPart` answers the mesher reads (`Mesher::part_tables`); empty for none.
    pub part_tables: Arc<crate::mesher::part_tables::PartTables>,
}
mod alias_lod;
mod band_ranks;
#[cfg(test)]
mod band_tests;
mod bounded;
mod distant_detail;
mod dynamic_emission;
mod queue_census;
pub use queue_census::QueueCensus;
mod deferred;
mod forced_cover;
mod forced_ring;
pub mod immediate_mesh;
pub use deferred::NEAR_CHUNKS;
mod job_order;
mod light_backlog;
mod light_four;
mod lit_columns;
mod mesh_job;
mod ready_columns;
mod regenerate;
mod relight_now;
mod viewed_meshing;
use bounded::nearest_first;
use distant_detail::DistantDetail;
use dynamic_emission::light_region_ready;
use forced_cover::ForcedCover;
pub use immediate_mesh::IMMEDIATE_MESH_LIMIT;
use job_order::{AFTER_PLAYERS, queued_priority};
use lit_columns::LitColumns;
use mesh_job::{Faces, mesh_section};
use ready_columns::{ReadyColumns, present_protos};
pub use viewed_meshing::{
    MAX_VIEWED_SECTIONS, MeshSource, VIEWED_LINGER, VIEWED_MESH_WORKERS, VIEWED_UPLOADS_PER_FRAME,
    ViewedLevel, ViewedMeshing,
};

/// The non-air sections of the proto chunk held at (x, z), if one is held:
/// support is published as soon as the proto is here, decorated or not — a
/// saved neighbour arriving before its column is decorated, or a neighbour
/// stored by a decoration that only marked its centre, gives its sections
/// to a centre column's light layers (#4294), in vanilla's INITIALIZE_LIGHT
/// role. `decorated` is not consulted: it stays the separate gate for
/// decoration and latest-status reporting, so this alone marks nothing
/// finished. A proto checked out to a job (`None`) is unavailable and
/// counts for nothing, leaving any finished support untouched.
fn proto_sections(
    protos: &FxHashMap<(i32, i32), Option<Proto>>,
    non_air_sections: &dyn Fn(&Proto) -> Option<SectionMask>,
    x: i32,
    z: i32,
) -> Option<SectionMask> {
    non_air_sections(protos.get(&(x, z))?.as_ref()?)
}

impl Streaming {
    pub fn new<G: ChunkGenerator>(
        generator: Arc<G>,
        context: Arc<WorkerContext>,
        threads: usize,
    ) -> Self {
        let workers = Arc::new(GeneratorWorkers::new(
            horizon_threads::jobs::pool().threads(),
        ));
        Self::with_workers(generator, context, threads, workers)
    }
    fn with_workers<G: ChunkGenerator>(
        generator: Arc<G>,
        context: Arc<WorkerContext>,
        threads: usize,
        generator_workers: Arc<GeneratorWorkers<G::Worker>>,
    ) -> Self {
        let shared = Arc::new(Shared::new(context.clone()));
        let light_tables = context.light.clone();
        let saves: Arc<dyn Saves> = generator.clone();
        let pool = horizon_threads::jobs::pool();
        let source = Arc::new(Jobs {
            shared: shared.clone(),
            generator: generator.clone(),
            light: context.light.clone(),
            locals: horizon_threads::jobs::PerWorker::new(pool.threads()),
            workers: generator_workers.clone(),
        });
        let jobs = pool.register(source);
        // The work kept in flight is sized for the workers this streamer may
        // use: the pool's, or fewer when asked (tests, a placeholder).
        let workers = threads.clamp(1, pool.threads());
        let forker: Arc<dyn Fn(Arc<WorkerContext>, usize) -> Streaming + Send + Sync> = {
            let generator = generator.clone();
            Arc::new(move |context, threads| {
                Streaming::with_workers(
                    generator.clone(),
                    context,
                    threads,
                    generator_workers.clone(),
                )
            })
        };
        let non_air_sections = {
            let generator = generator.clone();
            Arc::new(move |p: &Proto| generator.non_air_sections(p))
        };
        let generated = {
            let generator = generator.clone();
            Arc::new(move |p: &Proto| generator.generated(p))
        };
        let proto_bytes = {
            let generator = generator.clone();
            Arc::new(move |p: &Proto| generator.proto_heap_bytes(p))
        };
        let caches = {
            let generator = generator.clone();
            Arc::new(move || generator.cache_census())
        };
        let forget_starts = {
            let generator = generator.clone();
            Arc::new(move || generator.forget_kept_starts())
        };
        let forget_starts_of = {
            let generator = generator.clone();
            Arc::new(move |which: &dyn Fn(i32, i32) -> bool| generator.forget_starts_of(which))
        };
        let forget_samples_of = {
            let generator = generator.clone();
            Arc::new(move |which: &dyn Fn(i32, i32) -> bool| generator.forget_samples_of(which))
        };
        Self {
            shared,
            forker,
            own: None,
            own_changes: 0,
            foreign: FxHashSet::default(),
            non_air_sections,
            generated,
            proto_bytes,
            caches,
            forget_starts,
            forget_starts_of,
            forget_samples_of,
            jobs,
            _light_scratch: ReleaseLightScratch,
            workers,
            scheduled_at: None,
            order: 0,
            scan_age: 0,
            between_ticks: false,
            scan_area: ((i32::MIN, i32::MIN), i32::MIN),
            generating: Default::default(),
            failed: Default::default(),
            generation_scan: GenerationScan::default(),
            protos: Default::default(),
            light_views: Default::default(),
            decorated: Default::default(),
            decorated_scan: DecoratedScan::default(),
            ready: ReadyColumns::default(),
            dropped_new: Default::default(),
            decorating: 0,
            decorating_finals: HashSet::new(),
            saving: 0,
            viewing: Default::default(),
            decoration_order: DecorationOrder::default(),
            order_area: None,
            pumping: None,
            queue_basis: Default::default(),
            restore_mesh_priority: false,
            finishing: Default::default(),
            decorates: generator.decorates(),
            saves_beside_final: generator.decorates_beside_final(),
            lighting: Default::default(),
            meshing: Default::default(),
            compile_started: Default::default(),
            lit: Default::default(),
            meshed: Default::default(),
            deferral: Default::default(),
            waiting: Default::default(),
            edge_since: None,
            waiting_area: ((0, 0), 0, 0),
            written: Default::default(),
            saves,
            deferred: Vec::new(),
            received_scratch: VecDeque::new(),
            finalize_scratch: Vec::new(),
            light_scratch: Vec::new(),
            gone_scratch: Vec::new(),
            mesh_candidates_scratch: Vec::new(),
            mesh_jobs_scratch: Vec::new(),
            split_mesh_region: None,
            sequence: 0,
            center: (0, 0),
            alias: LevelAlias::default(),
            lod_alias: Default::default(),
            radius: 8,
            forced: HashSet::new(),
            compact_forced: FxHashMap::default(),
            commanded: HashSet::new(),
            mod_tickets: ModTickets::default(),
            unknown_tickets: UnknownTickets::default(),
            paused: false,
            lent: None,
            upload_backlog: 0,
            sky_light: true,
            nether_shading: false,
            shader_pack_lighting: false,
            separate_ao: false,
            shader_pack: false,
            looks: false,
            ray_looks: false,
            biome_zoom: BiomeZoom::new(0),
            biome_blend: 2,
            smooth_lighting: true,
            cutout_leaves: true,
            better_grass_mode: Default::default(),
            opaque_ice: false,
            translucent_layers: Arc::from([]),
            block_layers: Arc::default(),
            leaf_culling: LeafCullingMode::Off,
            distant_detail: DistantDetail::default(),
            distant_light: DistantDetail::default(),
            light_tables,
            light_log: Vec::new(),
            light_edit_sequence: 0,
            light_backlog: Default::default(),
            light_snapshots: Default::default(),
            light_raced: Default::default(),
            generated_total: 0,
            meshed_total: 0,
            remote: false,
            relight_resent: false,
            extra: Vec::new(),
            cover: None,
            cover_current: false,
            forced_cover: None,
            mesh: true,
            band: None,
            band_ranked: None,
            immediate_faces: None,
            immediate_scratch: MeshScratch::default(),
            nearby_cooldown: Default::default(),
        }
    }
    /// Whether this streamer may hold chunk `(x, z)` finished in its world ([`Streaming::own`]).
    fn owns(&self, x: i32, z: i32) -> bool {
        self.tenure(x, z).is_some_and(|t| t.open)
    }
    /// Whether chunk `(x, z)` may come into this streamer's world: always, unless the level is shared
    /// ([`Streaming::own`]) and the chunk is not this one's.
    pub fn may_hold(&self, (x, z): (i32, i32)) -> bool {
        let (x, z) = self.stored(x, z);
        self.owns(x, z)
    }
    /// Whether the square of chunks out to `radius` round `center` has ground of this streamer's own
    /// ([`Streaming::own`]): all of it, without one. A ticket of the level asks for its square only then:
    /// otherwise every streamer of the level reads the square, and all but its owner throw it away.
    pub fn holds_any(&self, (x, z): (i32, i32), radius: i32) -> bool {
        // Ground changes hands in squares at least 4 chunks wide, so every 4th chunk and the far edge
        // meet each one. A level's alias stores the square anywhere: each chunk is looked at.
        let stride = if self.alias.is_some() { 1 } else { 4 };
        let steps = || (-radius..radius).step_by(stride).chain([radius]);
        self.own.is_none()
            || steps().any(|dx| {
                steps().any(|dz| {
                    let (x, z) = self.stored(x.saturating_add(dx), z.saturating_add(dz));
                    self.tenure(x, z).is_some()
                })
            })
    }
    fn tenure(&self, x: i32, z: i32) -> Option<Tenure> {
        match &self.own {
            Some(own) => own(x, z),
            // Counted down, apart from the numbers `own` gives.
            None => Some(Tenure {
                since: u64::MAX - self.own_changes,
                open: true,
            }),
        }
    }
    /// What a read of chunk `(x, z)` that starts now is read under: nothing while the chunk is not to be here,
    /// as whoever holds it can still change it.
    fn read_under(&self, x: i32, z: i32) -> Option<u64> {
        self.tenure(x, z).filter(|t| t.open).map(|t| t.since)
    }
    /// Sets [`Streaming::own`].
    pub fn set_own(&mut self, own: Option<Own>) {
        self.own_changes += u64::from(self.own.is_some() != own.is_some());
        self.own = own;
    }
    /// Columns left [`Streaming::lent`]: they may be wanted here again.
    pub fn rescan_generation(&mut self) {
        self.generation_scan.invalidate();
    }
    /// Another streamer for the same terrain, for a part of the level that ticks on a thread of its own (a
    /// resident region): it generates, saves and lights with the same generator and save folder and takes its
    /// jobs from the same worker pool, with the settings this one has. It holds nothing and has no area yet.
    pub fn fork(&self) -> Streaming {
        let context = self.shared.context.read().unwrap().clone();
        let mut s = (self.forker)(context, self.workers);
        s.radius = self.radius;
        s.sky_light = self.sky_light;
        s.nether_shading = self.nether_shading;
        s.biome_zoom = self.biome_zoom;
        s.biome_blend = self.biome_blend;
        s.smooth_lighting = self.smooth_lighting;
        s.cutout_leaves = self.cutout_leaves;
        s.opaque_ice = self.opaque_ice;
        s.leaf_culling = self.leaf_culling;
        s.distant_detail.from = self.distant_detail.from;
        s.distant_light.from = self.distant_light.from;
        s.mesh = self.mesh;
        s.remote = self.remote;
        // A region's streamer keeps its columns by the level's alias, as this one does.
        s.alias = self.alias.clone();
        s.lod_alias = self.lod_alias.clone();
        s.decoration_order = self.decoration_order.fork();
        s
    }
    /// A lightweight paused placeholder streamer with no generator worker state, proto chunks, or light views:
    /// used when a region game is parked in the spare pool so its generator workers and proto buffers are freed
    /// immediately until it is lent again (when [`Streaming::fork`] replaces it).
    pub fn dormant(&self) -> Streaming {
        struct DormantTerrain;
        impl ChunkGenerator for DormantTerrain {
            type Worker = ();
            fn worker(&self) {}
            fn proto(&self, _: &mut (), _: i32, _: i32) -> Proto {
                Box::new(())
            }
            fn finish(&self, _: Proto) -> Chunk {
                Chunk::empty(0, 0)
            }
        }
        let context = self.shared.context.read().unwrap().clone();
        let mut s = Streaming::new(Arc::new(DormantTerrain), context, 1);
        s.paused = true;
        s
    }
    /// Chunks (already finished, in a world) that moved into this streamer's world: what it keeps by column
    /// follows them, so none is lit, decorated or finished a second time.
    pub fn adopt_columns<'a>(&mut self, chunks: impl IntoIterator<Item = &'a Arc<Chunk>>) {
        self.generation_scan.exhausted = false;
        self.ready.reset();
        for c in chunks {
            let key = (c.x, c.z);
            self.foreign.remove(&key);
            self.dropped_new.remove(&key);
            self.failed.remove(&key);
            self.decorated.insert(key);
            self.decorated_scan.dirty = true;
            self.protos.remove(&key);
            self.light_views.remove(&key);
            self.generating.remove(&key);
            self.finishing.remove(&key);
            self.written.remove(&key);
            if c.lit {
                self.lit.insert(key);
            } else {
                self.lit.remove(&key);
            }
        }
    }
    /// Chunks that left this streamer's world for another's (or came home): what it keeps by column goes. The
    /// jobs still queued or running for them finish, and what they bring is dropped (a light result finds no
    /// light job waiting for it, a chunk is not one this streamer owns). Returns the columns whose light job was
    /// still running: their light is not what the job would have made, and the world they went to lights them
    /// again (`World::dirty_light`).
    pub fn release_columns(
        &mut self,
        keys: impl IntoIterator<Item = (i32, i32)>,
    ) -> Vec<(i32, i32)> {
        self.generation_scan.exhausted = false;
        self.ready.reset();
        let mut unfinished = Vec::new();
        for key in keys {
            self.lit.remove(&key);
            self.meshed.remove(&key);
            self.deferral.built.remove(&key);
            if self.lighting.remove(&key).is_some() {
                unfinished.push(key);
            }
            self.light_snapshots.remove(&key);
            self.light_raced.remove(&key);
            self.decorated.remove(&key);
        }
        unfinished
    }
    /// Shares generation resources, but gives distant work its own worker state. Far terrain
    /// from this level's generator and saves; with a chunk alias, asked of each column's stored
    /// column (`alias_lod`).
    pub fn lod_source(&self) -> Arc<dyn LodSource> {
        Arc::new(alias_lod::AliasLodSource {
            inner: self.saves.clone(),
            alias: self.lod_alias.clone(),
        })
    }
    /// Resource packs reloaded (`LevelExtractor.allChanged`): mesh with the new
    /// models and sprites, and rebuild every loaded section. Meshes in flight
    /// were made with the old resources; their results are dropped.
    pub fn reload_resources(&mut self, world: &mut World, context: Arc<WorkerContext>) {
        world.mesh_reads_two_above = context.render.connected.reads_two_above();
        *self.shared.context.write().unwrap() = context;
        self.reload_sections(world);
    }
    /// `LevelExtractor.allChanged`: discard mesh work made before the reload and
    /// rebuild every loaded, lit section.
    pub fn reload_sections(&mut self, world: &mut World) {
        self.shared
            .queue
            .lock()
            .unwrap()
            .retain(|job| !matches!(job.job, Job::Mesh(..)));
        self.meshing.clear();
        self.compile_started.clear();
        Self::mark_loaded_sections_dirty(world, self.lit.columns());
    }
    /// The resident sections `LevelExtractor.allChanged` queues again. An
    /// unlit column will queue itself when its light job completes.
    fn mark_loaded_sections_dirty(world: &mut World, lit: &FxHashSet<(i32, i32)>) {
        let mask = SectionMask::below(world.layout().sections());
        for &(x, z) in world.chunks.keys() {
            if !lit.contains(&(x, z)) {
                continue;
            }
            world.dirty_sections.insert_column_mask((x, z), mask);
        }
    }
    /// A column received from a server, with the light it sent
    /// (`ClientPacketListener.handleLevelChunkWithLight`): nothing is
    /// relit, and it and its neighbours remesh (`enableChunkLight`).
    pub fn insert_remote(&mut self, world: &mut World, chunk: Chunk) {
        let key = (chunk.x, chunk.z);
        world.end_column_ghosts(key);
        // A column not here yet has no light to overwrite.
        if world.chunks.contains_key(&key) {
            self.light_backlog_first(world, [key]);
        }
        self.lighting.remove(&key);
        self.light_snapshots.remove(&key);
        world.chunks.insert(key, Arc::new(chunk));
        self.lit.insert(key);
        self.generated_total += 1;
        let mask = SectionMask::below(world.layout().sections());
        for dz in -1..=1 {
            for dx in -1..=1 {
                let n = world.chunks.canonical((key.0 + dx, key.1 + dz));
                if n == key || world.chunks.contains_key(&n) {
                    world.dirty_sections.insert_column_mask(n, mask);
                }
            }
        }
    }
    /// A resident column a server sent again whole (it changed it in bulk):
    /// its new blocks taken, the sections that did not change kept as they
    /// were, and (for a Horizon server's bulk edit) its light and its
    /// neighbours' worked out again here, off the game thread, as light is for
    /// the blocks a server changes one at a time; the sections that changed
    /// remesh (with theirs) once lit. Until then the sections that changed
    /// show the light the packet carried (a Horizon server sends the light
    /// from before its relight, then the new light; another server's is already
    /// right, which matters where the neighbours this light needs aren't all
    /// here).
    pub fn replace_remote(&mut self, world: &mut World, chunk: Chunk) {
        let key = (chunk.x, chunk.z);
        let Some(old) = world.chunks.get(&key).cloned() else {
            return self.insert_remote(world, chunk);
        };
        if !self.lit.contains(&key) {
            return self.insert_remote(world, chunk);
        }
        world.end_column_ghosts(key);
        self.light_backlog_first(world, [key]);
        take_resent_column(world, key, &old, chunk, self.relight_resent);
    }
    /// A server's light update for a resident column: the sections whose
    /// light changed and their neighbours remesh
    /// (`setSectionDirtyWithNeighbors`). A resent column's sections with new
    /// biomes remesh the same way.
    pub fn light_updated(world: &mut World, x: i32, z: i32, sections: &[usize]) {
        world.light_changed_near_ghosts(sections.iter().map(|&sy| (x, sy as i32, z)));
        for &sy in sections {
            for dz in -1..=1 {
                for dy in -1..=1 {
                    for dx in -1..=1 {
                        let s = sy as i32 + dy;
                        if (0..world.layout().sections() as i32).contains(&s) {
                            world.dirty_sections.insert((x + dx, s, z + dz));
                        }
                    }
                }
            }
        }
    }
    /// Give back meshes the renderer has copied: a worker frees them, ahead of
    /// other jobs, as vanilla's compile task closes its mesh data on its own
    /// thread once copied (`SectionRenderDispatcher.RenderSection.CompileTask.doTask`).
    /// Freed in the frame, the hundreds of meshes a chunk border brings waited
    /// on the allocator behind every busy worker: up to 20 ms of a frame each
    /// time while flying at render distance 32.
    pub fn free(&mut self, meshes: Vec<((i32, i32, i32), SectionMesh)>) {
        if !meshes.is_empty() {
            self.submit(None, 0, Job::Free(meshes));
        }
    }
    /// Remove resident columns before clearing their streaming and level state.
    pub fn take_remote_columns(world: &mut World, gone: &FxHashSet<(i32, i32)>) -> Vec<Arc<Chunk>> {
        let mut chunks = Vec::with_capacity(gone.len());
        for key in gone {
            world.end_column_ghosts(*key);
            chunks.extend(world.chunks.remove(key));
        }
        chunks
    }

    /// Clear streaming state after resident remote columns have been removed.
    pub fn forget_columns(&mut self, world: &mut World, gone: &FxHashSet<(i32, i32)>) {
        // Every column held (a far teleport): no pending section is left to keep, and a
        // pass over them all (80,000 at render distance 32) took 1.7 ms of the frame.
        if world.chunks.is_empty() {
            // Nothing is left to light either (a far teleport).
            self.light_backlog.take();
            self.meshing.clear();
            self.compile_started.clear();
            self.waiting.clear();
            self.edge_since = None;
        } else {
            forget_pending_sections(
                &mut self.meshing,
                &mut self.compile_started,
                &mut self.waiting,
                gone,
                world.layout().sections() as i32,
                |_| {}, // The queue releases all of these columns below.
            );
        }
        // `ChunkTaskPriorityQueue.release` for each of them (`ChunkTaskDispatcher`'s
        // `release(col, true)` from the chunk's unload): the jobs still queued for a
        // column go with it instead of running for a level they no longer belong to.
        if !gone.is_empty()
            && let Ok(mut queue) = self.shared.queue.lock()
        {
            release_columns(&mut queue, gone);
        }
        for &(x, z) in gone {
            self.lit.remove(&(x, z));
            self.meshed.remove(&(x, z));
            self.deferral.built.remove(&(x, z));
            self.lighting.remove(&(x, z));
            world.dirty_sections.take_column(x, z);
            world.entities_pending.remove(&(x, z));
        }
    }
    /// Queue a job for the column `at`, nearest first (`queued_priority`); `bias`
    /// orders a column's jobs. A job without a column (a save, meshes to free)
    /// goes ahead of every other.
    fn submit(&mut self, at: Option<(i32, i32)>, bias: i64, job: Job) {
        self.order += 1;
        let priority = at.map_or(i64::MIN, |(x, z)| {
            queued_priority(self.distance(x, z), bias, &job)
        });
        self.shared.queue.lock().unwrap().pending.push(Queued {
            priority,
            at,
            bias,
            order: self.order,
            job,
        });
        self.jobs.notify();
    }
    /// Rank the queued jobs again when what their priorities were computed
    /// from changed: the centre, the extra areas, the band, or the loading
    /// screen (ring order, `Ranges::rings`, whose values are far above the
    /// distances used after it). Vanilla's chunk task queue follows the
    /// current ticket levels in the same way. Without it, generation queued
    /// while the loading screen was up waited behind every job queued after
    /// it, and with it the decoration of the chunks around the player: at
    /// render distance 32 nothing was decorated until every proto chunk had
    /// been generated.
    fn requeue(&mut self) {
        let restore = std::mem::take(&mut self.restore_mesh_priority);
        if !forced_ring::basis_changed(self) && !restore {
            return;
        }
        // Take the heap under the lock, but do the O(n) distance pass without it. Workers can
        // keep choosing other sources while a large teleport's queue is being ranked. Jobs
        // submitted during the pass already compute their priority from the new basis in
        // `submit`; merge them into the rebuilt heap before waking the workers again.
        let mut queue = {
            let mut guard = self.shared.queue.lock().unwrap();
            std::mem::take(&mut guard.pending)
        };
        rank_again(&mut queue, |x, z| self.distance(x, z));
        let mut guard = self.shared.queue.lock().unwrap();
        queue.append(&mut guard.pending);
        let wake_workers = !queue.is_empty();
        guard.pending = queue;
        drop(guard);
        if wake_workers {
            self.jobs.notify_all();
        }
    }
    /// A job's result came. While other streamers share the level's ground, a column may have
    /// become missing unseen, so the areas are scanned again.
    fn result_arrived(&mut self) {
        self.generation_scan.unchecked = true;
        if self.generation_scan.shared {
            self.generation_scan.exhausted = false;
        }
    }
    /// The job that generated or finished column `key` is over. Unless something holds the
    /// column now, it may have to be asked for again: the next update scans the areas.
    fn column_settled(&mut self, key: (i32, i32), world: &World) {
        self.result_arrived();
        if self.keeps_mark(key, world) {
            return;
        }
        self.decorated_scan.dirty = true;
        self.ready.reset();
        if !self.generating.contains(&key) && !self.failed.contains(&key) {
            self.generation_scan.invalidate();
        }
    }
    /// Whether column `key` is here in a form that keeps its `decorated` mark.
    fn keeps_mark(&self, key: (i32, i32), world: &World) -> bool {
        world.chunks.contains_key(&key)
            || self.protos.contains_key(&key)
            || self.finishing.contains(&key)
    }
    fn receive_decorated(
        &mut self,
        x: i32,
        z: i32,
        region: [Proto; 9],
        finals: Vec<usize>,
        writes: FinalWrites,
        world: &mut World,
    ) {
        self.result_arrived();
        // A crash stop clears the counter while a decoration is still out
        // (`abort_generation`): its late result must not take it below zero.
        self.decorating = self.decorating.saturating_sub(1);
        for i in &finals {
            let key = self.stored(x + (i % 3) as i32 - 1, z + (i / 3) as i32 - 1);
            self.decorating_finals.remove(&key);
        }
        let (kept, failed) = keep_decorated(region, (x, z), &finals, &*self.generated);
        // Across an aliased edge a neighbour is its stored chunk.
        let failed: Vec<(i32, i32)> = failed
            .into_iter()
            .map(|(fx, fz)| self.stored(fx, fz))
            .collect();
        for ((kx, kz), proto) in kept {
            let key = self.stored(kx, kz);
            self.light_views.remove(&key);
            if world.chunks.contains_key(&key) {
                continue;
            }
            self.protos.insert(key, Some(proto));
            self.written.insert(key);
        }
        self.ready.touch((x, z), ready_columns::DECORATED);
        for key in &failed {
            self.ready.touch(*key, ready_columns::LOST);
            self.light_views.remove(key);
            self.written.remove(key);
            if !world.chunks.contains_key(key) {
                self.failed.insert(*key);
            }
        }
        // A region with a failed proto chunk was not decorated: the columns
        // around it wait for the failed one, which is asked for again later.
        if failed.is_empty() {
            self.decorated.insert((x, z));
            self.decorated_scan.dirty |= !self.keeps_mark((x, z), world);
        }
        if world.chunks.contains_key(&(x, z)) {
            return;
        }
        for ([bx, by, bz], state) in writes.blocks {
            let _ = world.set(bx, by, bz, horizon_world::registry::BlockStateId(state));
        }
        // After the blocks: the write of a block with a block entity made a
        // default one, which the generated one replaces.
        for (pos, entity) in writes.block_entities {
            if world.chunks.contains_key(&(pos.0 >> 4, pos.2 >> 4)) {
                world.block_entities.insert(pos, entity);
            }
        }
    }
    /// Saved proto chunks come back; those now out of range are dropped by
    /// the next `update`.
    fn receive_saved(&mut self, protos: Vec<((i32, i32), Proto)>, world: &World) {
        self.result_arrived();
        self.saving -= 1;
        for (key, proto) in protos {
            self.light_views.remove(&key);
            if world.chunks.contains_key(&key) {
                continue;
            }
            self.protos.insert(key, Some(proto));
            self.ready.touch(key, ready_columns::RETURNED);
        }
    }
    /// A read-only view of checked-out protos independent of the streaming borrow.
    pub fn proto_access(&self) -> Arc<dyn ProtoAccess> {
        self.saves.clone()
    }
    /// `ChunkGenerator::generated` of this streamer's generator.
    fn generated(&self, proto: &Proto) -> bool {
        (self.generated)(proto)
    }
    /// Check out proto chunks without submitting them yet.
    fn checkout_protos(&mut self, keys: impl IntoIterator<Item = (i32, i32)>) -> Vec<ProtoSave> {
        let mut kept = Vec::new();
        for pos in keys {
            // Belt and braces (`Done::Proto`, `receive_decorated`): a proto
            // chunk of a failed generation is not a column, and an empty one
            // must never reach the save.
            let failed = self
                .protos
                .get(&pos)
                .and_then(|proto| proto.as_ref())
                .is_some_and(|proto| !self.generated(proto));
            if failed {
                self.decorated_scan.dirty = true;
                self.ready.reset();
                self.protos.remove(&pos);
                self.light_views.remove(&pos);
                self.written.remove(&pos);
                self.failed.insert(pos);
            } else {
                kept.push(pos);
            }
        }
        checkout_protos(&mut self.protos, &mut self.light_views, kept)
    }
    /// Queue checked-out protos ahead of other generation work.
    pub fn submit_protos(&mut self, protos: Vec<ProtoSave>) -> bool {
        if !protos.is_empty() {
            self.saving += 1;
            self.submit(None, 0, Job::Save(protos));
        }
        self.saving == 0
    }
    fn receive_generated(
        &mut self,
        chunk: Chunk,
        read: Option<u64>,
        world: &mut World,
    ) -> Option<Chunk> {
        let key = (chunk.x, chunk.z);
        let left = self.take_generated(chunk, read, world);
        self.column_settled(key, world);
        left
    }
    fn take_generated(
        &mut self,
        mut chunk: Chunk,
        read: Option<u64>,
        world: &mut World,
    ) -> Option<Chunk> {
        let key = (chunk.x, chunk.z);
        self.generating.remove(&key);
        self.finishing.remove(&key);
        // A column adopted into this world (e.g., on region merge) while an
        // earlier load/finish job was in flight is already live: drop the
        // stale result so it cannot overwrite the live chunk, its block
        // entities, or queue duplicate disk entities.
        if world.chunks.contains_key(&key) {
            return None;
        }
        let tenure = self.tenure(key.0, key.1);
        let foreign = !tenure.is_some_and(|t| t.open);
        // Its job began before this streamer held the chunk, or it did not hold it all the time since: another
        // one may have changed and saved it after the job read it. Read again once it is this one's; a
        // generated one is good as long as nobody saved another, which a worker finds out. That look is good for
        // the hold it is made under, so there is one for each change of hands.
        let current = read.is_some() && tenure.map(|t| t.since) == read;
        if !current && !foreign && chunk.generated {
            self.finishing.insert(key);
            let read = self.read_under(key.0, key.1);
            self.submit(Some(key), 0, Job::Recheck(chunk, read));
            return None;
        }
        if !current {
            if foreign {
                self.foreign.insert(key);
            }
            if !self.protos.contains_key(&key) {
                self.decorated.remove(&key);
            }
            return None;
        }
        // A column that finished after the player moved away is dropped
        // whole: its block entities and saved entities too, or they would
        // stay in the world (and the entities spawn again, duplicated, when
        // the column loads later). A generated one is saved first: its
        // neighbours were decorated around it, so generating it again would
        // not give it back.
        if foreign {
            self.foreign.insert(key);
        }
        if foreign || !self.ranges().chunk_kept(key.0, key.1, self.decorates) {
            if !self.protos.contains_key(&key) && !world.chunks.contains_key(&key) {
                self.decorated.remove(&key);
            }
            if chunk.fresh {
                self.dropped_new.insert(key);
                return Some(chunk);
            }
            return None;
        }
        self.decorated.insert(key);
        // Generated columns are saved like edited ones, as vanilla saves
        // every chunk it generates (marked once the column is installed).
        let fresh = chunk.fresh;
        self.saves.accept_entities(&mut chunk);
        world.install_chunk_block_entities(&mut chunk);
        world
            .block_names
            .extend(std::mem::take(&mut chunk.block_names));
        let entities = std::mem::take(&mut chunk.entities);
        let data = chunk.take_entity_data();
        world.entities_pending.insert((chunk.x, chunk.z));
        if !entities.is_empty() {
            // Structure placements precede the trees read from storage, even
            // when both arrive together in a newly generated column.
            let mut cursor = 0;
            let pending = entities
                .into_iter()
                .enumerate()
                .map(|(i, tag)| {
                    if i < chunk.generated_entities {
                        crate::world::PendingEntity::generated(tag)
                    } else {
                        let payloads = data.for_pending(&tag, &mut cursor);
                        crate::world::PendingEntity::with_data(tag, payloads)
                    }
                })
                .collect();
            world.loaded_entities.push(((chunk.x, chunk.z), pending));
        }
        self.generated_total += 1;
        // A chunk saved with its light needs no light job; its unlit
        // neighbours still light themselves from it.
        let loaded = chunk.light_loaded;
        let new = self.dropped_new.remove(&key) || chunk.generated;
        world.loaded_chunks.push((key.0, key.1, new));
        chunk.dynamic_pending = self.light_tables.holds_dynamic(&chunk);
        world.chunks.insert(key, Arc::new(chunk));
        if fresh {
            world.mark_dirty(key);
        }
        if loaded {
            self.lit.insert(key);
            for sy in 0..world.layout().sections() as i32 {
                world.dirty_sections.insert((key.0, sy, key.1));
            }
        }
        for dz in -1..=1 {
            for dx in -1..=1 {
                let n = world.chunks.canonical((key.0 + dx, key.1 + dz));
                if !loaded || world.chunks.get(&n).is_some_and(|c| !c.light_loaded) {
                    world.dirty_light.insert(n);
                }
            }
        }
        None
    }
    /// Finish a generated column's deferred save after its snapshot callback.
    pub fn save_finished(&self, chunk: Chunk) {
        self.saves.save_finished(chunk);
    }
    /// The order jobs around the player run in, lowest first.
    fn distance(&self, x: i32, z: i32) -> i64 {
        self.ranges().job_priority(x, z)
    }
    /// The 3x3 a light job reads: the finished columns, and for a neighbour
    /// that will not finish (past the area), its decorated proto chunk, as
    /// vanilla lights its last FULL ring against neighbours at FEATURES.
    /// A proto neighbour without its view yet is checked out to a worker,
    /// which builds the view off the server thread (`Job::LightView`); the
    /// region is asked for again once it is back.
    /// With `N` past 3, the columns of the larger square whose second row and column (`x`, `z`) is.
    fn light_region<const N: usize>(
        &mut self,
        world: &World,
        x: i32,
        z: i32,
    ) -> Option<Box<[[Option<Arc<Chunk>>; N]; N]>> {
        let mut region = [const { [const { None }; N] }; N];
        let mut complete = true;
        for dz in 0..N {
            for dx in 0..N {
                let n = world
                    .chunks
                    .canonical((x + dx as i32 - 1, z + dz as i32 - 1));
                region[dz][dx] = match world.chunks.get(&n) {
                    Some(chunk) => Some(chunk.clone()),
                    None if !self.in_range(n.0, n.1, 1) && self.decorated.contains(&n) => {
                        if let Some(view) = self.light_views.get(&n) {
                            Some(view.clone())
                        } else {
                            let proto = self.protos.get_mut(&n)?.take()?;
                            self.viewing.insert(n);
                            self.submit(Some((x, z)), 0, Job::LightView(n.0, n.1, proto));
                            complete = false;
                            None
                        }
                    }
                    // A region's streamer lights its edge chunks beside ground it does not own with an empty
                    // column in its place; the chunk is lit again once that ground is here ([`World::seam_light`]).
                    None if !self.owns(n.0, n.1) => {
                        Some(Arc::new(Chunk::with_layout(n.0, n.1, world.layout())))
                    }
                    None => return None,
                };
            }
        }
        complete.then(|| Box::new(region))
    }
    /// A proto chunk back from its light view: the view waits in
    /// `light_views` for the light jobs that asked for it.
    fn receive_light_view(
        &mut self,
        x: i32,
        z: i32,
        proto: Proto,
        view: Option<Chunk>,
        world: &World,
    ) {
        self.viewing.remove(&(x, z));
        if world.chunks.contains_key(&(x, z)) {
            self.light_views.remove(&(x, z));
            return;
        }
        self.protos.insert((x, z), Some(proto));
        self.ready.touch((x, z), ready_columns::RETURNED);
        if let Some(view) = view {
            self.light_views.insert((x, z), Arc::new(view));
        }
    }
    /// Whether `light_region` would find all nine columns: the same walk
    /// without building the snapshot, so the scheduler can rank the ready
    /// columns before any region is cloned. A proto neighbour whose light
    /// view turns out empty is skipped when its region is built, and asked
    /// for again, as `light_region` returning `None` always was.
    fn light_region_ready(&self, world: &World, x: i32, z: i32) -> bool {
        light_region_ready(
            world,
            |x, z| self.in_range(x, z, 1),
            |x, z| !self.owns(x, z),
            &self.decorated,
            &self.protos,
            x,
            z,
        )
    }
    /// What the mesh jobs of column (`x`, `z`) draw: the world's blocks with the ghosts over them.
    pub(crate) fn region(world: &World, x: i32, z: i32) -> Option<Arc<DrawnRegion>> {
        let mut region: Region = Default::default();
        for dz in 0..3 {
            for dx in 0..3 {
                region[dz][dx] = Some(
                    world
                        .chunks
                        .get(&(x + dx as i32 - 1, z + dz as i32 - 1))?
                        .clone(),
                );
            }
        }
        Some(Arc::new(DrawnRegion::new(world, x, z, region)))
    }
    /// The stored chunk chunk (`x`, `z`) names on an aliased level (`ChunkMap::canonical`): the
    /// columns this keeps are stored ones, whatever alias a caller names.
    fn stored(&self, x: i32, z: i32) -> (i32, i32) {
        self.alias.chunk(x, z)
    }
    pub fn is_lit(&self, x: i32, z: i32) -> bool {
        self.lit.contains(&self.stored(x, z))
    }
    /// The non-air sections of a column held here as a proto chunk, if one
    /// is: a level chunk's light layers count them (#4294). Published on
    /// presence alone, without the `decorated` mark (see the free helper).
    pub fn proto_sections(&self, x: i32, z: i32) -> Option<SectionMask> {
        let (x, z) = self.stored(x, z);
        proto_sections(&self.protos, &*self.non_air_sections, x, z)
    }
    /// `ChunkMap.getLatestStatus` for the loading screen's chunk map: the
    /// furthest step this column has reached, `None` before it is asked for.
    pub fn latest_status(
        &self,
        world: &World,
        x: i32,
        z: i32,
    ) -> Option<crate::level_loading::Status> {
        use crate::level_loading::Status;
        let key = self.stored(x, z);
        Some(if self.lit.contains(&key) {
            Status::Full
        } else if world.chunks.contains_key(&key) {
            Status::InitializeLight
        } else if self.decorated.contains(&key) || self.finishing.contains(&key) {
            Status::Features
        } else if self.protos.contains_key(&key) {
            Status::Terrain
        } else if self.generating.contains(&key) {
            Status::Empty
        } else {
            return None;
        })
    }
    /// The sequence the next mesh job will be dispatched after: a clock for
    /// `compile_start`, whose jobs all snapshot the world as they are
    /// dispatched (`Util.getNanos()` at the start of a compile task).
    pub fn sequence(&self) -> u64 {
        self.sequence
    }
    /// When the section's latest accepted mesh started compiling, on the
    /// `sequence` clock (`CompiledSectionMesh.getCompileTaskStartTime`).
    pub fn compile_start(&self, section: (i32, i32, i32)) -> Option<u64> {
        self.compile_started.get(&section).copied()
    }
    pub fn is_meshing(&self, section: (i32, i32, i32)) -> bool {
        self.meshing.contains_key(&section)
    }
    /// The columns of the sections being meshed, one for each section.
    pub fn meshing_columns(&self) -> impl Iterator<Item = (i32, i32)> + '_ {
        self.meshing.keys().map(|&(x, _, z)| (x, z))
    }
    pub fn pending(&self) -> usize {
        self.shared.queue.lock().unwrap().pending.len()
    }
    /// Whether any section is being meshed.
    pub fn is_meshing_any(&self) -> bool {
        !self.meshing.is_empty()
    }
    /// Whether any chunk is queued or on its way from generation to a mesh.
    pub fn busy(&self) -> bool {
        self.edge_since.is_some()
            || self.chunks_in_flight()
            || !self.meshing.is_empty()
            || self.pending() != 0
    }
    /// Whether the workers have finished something the next update takes in.
    pub fn has_results(&self) -> bool {
        !self.deferred.is_empty() || self.shared.done.has_pending()
    }
    /// Columns a parked server must sweep and work still to collect after its
    /// last full column leaves. A proto checked out to a save comes back on
    /// completion; a late light result can outlive its column.
    pub fn has_parked_work(&self, world: &World) -> bool {
        !world.chunks.is_empty()
            || !self.protos.is_empty()
            || self.saving != 0
            || self.chunks_in_flight()
            || !self.deferred.is_empty()
            || self.shared.done.try_lock().is_some_and(|q| !q.is_empty())
    }
    /// Whether the near terrain is still coming in: chunks generating,
    /// decorating, finishing or being lit (or their neighbours' light views),
    /// or sections meshing for the first time. Each of those is counted from
    /// when its job is queued, so queued jobs need no separate count.
    /// Remeshing sections already drawn (block, light and fluid updates) is
    /// not loading: it kept small machines' far terrain held back
    /// (`Lod::set_near_loading`) for as long as anything nearby changed.
    pub fn terrain_loading(&self) -> bool {
        self.edge_since.is_some()
            || self.chunks_in_flight()
            || self
                .meshing
                .keys()
                .any(|section| !self.compile_started.contains_key(section))
    }
    fn chunks_in_flight(&self) -> bool {
        !(self.generating.is_empty()
            && self.decorating == 0
            && self.viewing.is_empty()
            && self.finishing.is_empty()
            && self.lighting.is_empty())
    }
    /// The proto chunks held (not checked out): how many, their heap bytes by
    /// part and their sections by bits per block; and the light views of
    /// them with their bytes. For `horizon-ctl memory`.
    pub fn proto_census(&self) -> ProtoCensus {
        let mut census = ProtoCensus::default();
        for proto in self.protos.values().flatten() {
            let (bytes, bits) = (self.proto_bytes)(proto);
            census.protos += 1;
            for (sum, b) in census.bytes.iter_mut().zip(bytes) {
                *sum += b;
            }
            for (sum, b) in census.sections_by_bits.iter_mut().zip(bits) {
                *sum += b;
            }
        }
        census.light_views = self.light_views.len();
        census.light_view_bytes = self.light_views.values().map(|v| v.heap_bytes()).sum();
        census.caches = (self.caches)();
        census
    }
    /// [`ChunkGenerator::forget_kept_starts`].
    pub fn forget_kept_starts(&self) {
        (self.forget_starts)();
    }
    /// The columns under generation, which hold the structure starts they reach, and the generated
    /// ones still loaded: a start that reaches one may be placed in part.
    pub fn columns_begun(&self) -> impl Iterator<Item = (i32, i32)> + '_ {
        (self.generating.iter())
            .chain(self.protos.keys())
            .chain(&self.decorated)
            .copied()
    }
    /// [`ChunkGenerator::forget_starts_of`].
    pub fn forget_starts_of(&self, which: &dyn Fn(i32, i32) -> bool) {
        (self.forget_starts_of)(which);
    }
    /// [`ChunkGenerator::forget_samples_of`].
    pub fn forget_samples_of(&self, which: &dyn Fn(i32, i32) -> bool) {
        (self.forget_samples_of)(which);
    }
    /// How much work each stage holds: queued jobs, then what is in flight or
    /// waiting at each step from generation to meshing.
    pub fn stages(&self) -> [(&'static str, usize); 7] {
        [
            ("queued", self.pending()),
            ("generating", self.generating.len()),
            (
                "protos",
                self.protos.values().filter(|p| p.is_some()).count(),
            ),
            ("decorating", self.decorating),
            ("finishing", self.finishing.len()),
            ("lighting", self.lighting.len()),
            ("meshing", self.meshing.len()),
        ]
    }
    /// Advance streaming: collect finished work, then schedule more.
    /// Returns meshes ready for upload and columns that were unloaded.
    pub fn update(
        &mut self,
        world: &mut World,
    ) -> (Vec<((i32, i32, i32), SectionMesh)>, Vec<Arc<Chunk>>) {
        let plan = self.plan_update(world);
        self.finish_update(world, plan)
    }

    /// Collect completed work and plan removals without removing live chunks.
    pub fn plan_update(&mut self, world: &mut World) -> StreamingUpdate {
        let mut step = self.begin_plan_update(world);
        loop {
            match step {
                PlanStep::Ready(plan) => return plan,
                PlanStep::Save { chunk, resume } => {
                    self.save_finished(chunk);
                    step = self.resume_plan_update(world, resume);
                }
            }
        }
    }

    /// Start planning, yielding before any late-generated column is saved.
    pub fn begin_plan_update(&mut self, world: &mut World) -> PlanStep {
        if !self.alias.same(world.chunks.alias()) {
            self.set_alias(world.chunks.alias().clone());
        }
        let mut hz_laps = crate::spans::laps();
        world.mesh_reads_two_above = self
            .shared
            .context
            .read()
            .unwrap()
            .render
            .connected
            .reads_two_above();
        if self.paused {
            return PlanStep::Ready(StreamingUpdate {
                uploads: Vec::new(),
                sweep: false,
                far: Vec::new(),
                paused: true,
            });
        }
        if self.alias.is_some() {
            self.center = self.alias.chunk(self.center.0, self.center.1);
            for (centre, _) in &mut self.extra {
                *centre = self.alias.chunk(centre.0, centre.1);
            }
            // The pregeneration band moves with its corner, as the alias moves every chunk near
            // a position with it (`ChunkAlias::stored`): its chunks are asked for, kept and
            // finished at stored positions like the player's.
            if let Some(band) = &mut self.band {
                let (x, z) = self.alias.chunk(band.x0, band.z0);
                band.shift(x - band.x0, z - band.z0);
            }
        }
        ExtraCover::refresh(&mut self.cover, &self.extra);
        if self.forced.is_empty() {
            self.forced_cover = None;
        } else {
            ForcedCover::refresh(&mut self.forced_cover, &self.forced);
        }
        self.cover_current = true;
        // The sweeps below walk every loaded column and proto chunk. Run them
        // at once when the view moves and every eighth tick otherwise: a
        // column can stay a little past the edge without anyone noticing.
        let area = (self.center, self.radius);
        // The sweep unloads columns, saving them and dropping their block entities' bindings:
        // never while a transaction is open, whose values may still be tentative. A due sweep
        // waits for the next update instead.
        let sweep = !self.between_ticks
            && (area != self.scan_area || self.scan_age >= 8)
            && !world.block_entities.defers_retirement();
        if sweep {
            (self.scan_area, self.scan_age) = (area, 0);
            if !self.foreign.is_empty() {
                let mut foreign = std::mem::take(&mut self.foreign);
                let before = foreign.len();
                let (ranges, decorates) = (self.ranges(), self.decorates);
                foreign.retain(|&(x, z)| !self.owns(x, z) && ranges.requested(x, z, decorates));
                if foreign.len() != before {
                    // Wanted again: the next scan plans afresh, with them.
                    self.generation_scan.invalidate();
                }
                self.foreign = foreign;
            }
        } else if !self.between_ticks {
            self.scan_age = self.scan_age.saturating_add(1);
        }
        self.requeue();
        if self.remote && self.mesh {
            self.relight_arrivals(world);
        } else {
            self.relight_edits(world);
        }
        hz_laps.lap("st_relight_edits");
        let deferred = std::mem::take(&mut self.deferred).into_iter();
        let mut received = std::mem::take(&mut self.received_scratch);
        self.shared.done.take_into(&mut received);
        self.resume_plan_update(
            world,
            PlanResume {
                sweep,
                uploads: Vec::new(),
                stale: Vec::new(),
                stale_sequences: SmallVec::new(),
                deferred,
                received,
            },
        )
    }

    /// Resume processing the same batch after the caller saves a late column.
    pub fn resume_plan_update(&mut self, world: &mut World, mut resume: PlanResume) -> PlanStep {
        let mut hz_laps = crate::spans::laps();
        while let Some(done) = resume
            .deferred
            .next()
            .or_else(|| resume.received.pop_front())
        {
            match done {
                Done::Proto(x, z, proto, decorated) => {
                    self.generating.remove(&(x, z));
                    if world.chunks.contains_key(&(x, z)) {
                        self.light_views.remove(&(x, z));
                    } else if !self.generated(&proto) {
                        // The generation failed (`VanillaTerrain::proto` logs
                        // it): the column is not generated, so the record goes
                        // no further. It is not asked for again while the area
                        // or a forced chunk's ring asks for it (one warn per
                        // attempt, not one per frame); once the sweep drops the
                        // mark it is asked for again.
                        self.light_views.remove(&(x, z));
                        self.failed.insert((x, z));
                        self.ready.touch((x, z), ready_columns::LOST);
                    } else if self.in_range(x, z, 4) || self.near_finished(x, z, 2) {
                        self.light_views.remove(&(x, z));
                        self.protos.insert((x, z), Some(proto));
                        if decorated || !self.decorates {
                            self.decorated.insert((x, z));
                        }
                        self.ready.touch((x, z), ready_columns::DECORATED);
                    }
                    self.column_settled((x, z), world);
                }
                Done::Decorated(x, z, region, finals, writes) => {
                    self.receive_decorated(x, z, *region, finals, writes, world)
                }
                Done::Generated(chunk, read) => {
                    if let Some(chunk) = self.receive_generated(chunk, read, world) {
                        return PlanStep::Save { chunk, resume };
                    }
                }
                Done::Saved(protos) => self.receive_saved(protos, world),
                Done::LightView(x, z, proto, view) => {
                    self.receive_light_view(x, z, proto, view, world)
                }
                Done::Lit(x, z, sections, seq) => {
                    if self.lighting.get(&(x, z)) != Some(&seq) {
                        continue;
                    }
                    self.lighting.remove(&(x, z));
                    self.apply_lit(world, x, z, sections);
                }
                Done::LitFour(columns, lights) => {
                    for (((x, z), seq), sections) in columns.into_iter().zip(*lights) {
                        if self.lighting.get(&(x, z)) == Some(&seq) {
                            self.lighting.remove(&(x, z));
                            self.apply_lit(world, x, z, sections);
                        }
                    }
                }
                Done::Meshed(x, sy, z, mesh, seq) => {
                    if self.meshing.get(&(x, sy, z)) != Some(&seq) {
                        resume.stale.push(((x, sy, z), mesh));
                        resume.stale_sequences.push(seq);
                        continue;
                    }
                    // Its column unloaded while it was meshed: nothing would
                    // ever remove the uploaded section.
                    if !world.chunks.contains_key(&(x, z)) {
                        self.meshing.remove(&(x, sy, z));
                        resume.stale.push(((x, sy, z), mesh));
                        continue;
                    }
                    self.meshing.remove(&(x, sy, z));
                    self.compile_started.insert((x, sy, z), seq);
                    self.meshed_total += 1;
                    // Meshed in full though it could have waited: it had block entities.
                    if !mesh.deferred {
                        self.deferral.keep(x, sy, z);
                    }
                    resume.uploads.push(((x, sy, z), mesh));
                }
            }
        }
        hz_laps.lap("st_results");
        if resume.received.capacity() > 1024 {
            resume.received.shrink_to(256);
        }
        self.received_scratch = resume.received;
        if !resume.stale_sequences.is_empty() {
            let mut queue = self.shared.queue.lock().unwrap();
            for seq in resume.stale_sequences {
                queue.cancelled_meshes.remove(&seq);
            }
        }
        self.free(resume.stale);
        let far = if resume.sweep && !self.remote {
            let ranges = self.ranges();
            let decorates = self.decorates;
            plan_unloads(world, |x, z| {
                !self.owns(x, z) || ranges.unloaded(x, z, decorates)
            })
        } else {
            Vec::new()
        };
        PlanStep::Ready(StreamingUpdate {
            uploads: resume.uploads,
            sweep: resume.sweep,
            far,
            paused: false,
        })
    }

    /// Commit a planned update after the caller has finished with live chunks.
    pub fn finish_update(
        &mut self,
        world: &mut World,
        plan: StreamingUpdate,
    ) -> (Vec<((i32, i32, i32), SectionMesh)>, Vec<Arc<Chunk>>) {
        let (commit, protos) = self.prepare_commit(world, plan);
        self.submit_commit(world, commit, protos)
    }

    /// Submit a prepared commit's proto saves, then schedule the next round
    /// of work (`complete_commit`). Splitting `finish_update` here lets the
    /// caller snapshot the protos between the two: the mod hooks on a proto
    /// save run before its save job starts.
    pub fn submit_commit(
        &mut self,
        world: &mut World,
        commit: StreamingCommit,
        protos: Vec<ProtoSave>,
    ) -> (Vec<((i32, i32, i32), SectionMesh)>, Vec<Arc<Chunk>>) {
        self.submit_protos(protos);
        self.complete_commit(world, commit)
    }

    /// Remove planned columns and check out proto saves before further scheduling.
    pub fn prepare_commit(
        &mut self,
        world: &mut World,
        plan: StreamingUpdate,
    ) -> (StreamingCommit, Vec<ProtoSave>) {
        let StreamingUpdate {
            uploads,
            sweep,
            far,
            paused,
        } = plan;
        if paused {
            return (
                StreamingCommit {
                    uploads,
                    removed: Vec::new(),
                    paused: true,
                },
                Vec::new(),
            );
        }
        let mut hz_laps = crate::spans::laps();
        let mut removed = Vec::new();
        let mut proto_saves = Vec::new();
        if sweep {
            if !far.is_empty() {
                for key in &far {
                    self.decorated.remove(key);
                }
                removed = commit_unloads(world, &far);
                for key in &far {
                    world.entities_pending.remove(key);
                    self.lit.remove(key);
                    self.meshed.remove(key);
                    self.deferral.built.remove(key);
                    self.lighting.remove(key);
                    self.light_snapshots.remove(key);
                    self.light_raced.remove(key);
                    world.dirty_sections.take_column(key.0, key.1);
                }
                let far_set: FxHashSet<(i32, i32)> = far.iter().copied().collect();
                let mut cancelled = SmallVec::<[u64; 8]>::new();
                forget_pending_sections(
                    &mut self.meshing,
                    &mut self.compile_started,
                    &mut self.waiting,
                    &far_set,
                    world.layout().sections() as i32,
                    |seq| cancelled.push(seq),
                );
                if !cancelled.is_empty() {
                    self.shared
                        .queue
                        .lock()
                        .unwrap()
                        .cancelled_meshes
                        .extend(cancelled);
                }
            }
            // A column whose generation failed is asked for again only once it
            // is wanted again: the sweep drops the mark when neither the area
            // nor a forced chunk's generation ring asks for the column, so the
            // next request is a retry and not a per-frame one.
            let wanted: FxHashSet<(i32, i32)> = {
                let ranges = self.ranges();
                let decorates = self.decorates;
                let reach = if decorates {
                    FORCED_TERRAIN_RING
                } else {
                    FORCED_FEATURES_RING
                };
                self.failed
                    .iter()
                    .copied()
                    .filter(|&(x, z)| {
                        ranges.requested(x, z, decorates) || ranges.forced_within(x, z, reach)
                    })
                    .collect()
            };
            self.failed = wanted;
            // Drop far proto chunks that are not checked out.
            if !self.protos.is_empty() {
                let (center, r4) = (self.center, i64::from(self.radius + 4));
                let ranges = self.ranges();
                let far: Vec<(i32, i32)> = self
                    .protos
                    .iter()
                    .filter(|&(&(x, z), p)| {
                        // Far at every alias (an aliased level's areas sit at stored chunks).
                        p.is_some()
                            && ranges.images(x, z).all(|(x, z)| {
                                (self.radius < 0
                                    || i64::from(x - center.0).pow(2)
                                        + i64::from(z - center.1).pow(2)
                                        > r4 * r4)
                                    && !ranges.in_extra(x, z, 4)
                                    && !ranges.in_band(x, z, 4)
                                    && !ranges.forced_within(x, z, FORCED_TERRAIN_RING)
                            })
                    })
                    .map(|(k, _)| *k)
                    .collect();
                if !far.is_empty() {
                    self.generation_scan.invalidate();
                    self.decorated_scan.dirty = true;
                    self.ready.reset();
                    // Those decoration wrote to are saved first (see
                    // `ChunkGenerator::save_protos`), and dropped once back.
                    let written = drop_unsaved_protos(
                        far,
                        &mut self.written,
                        &mut self.protos,
                        &mut self.light_views,
                        &mut self.decorated,
                        &self.finishing,
                        world,
                    );
                    if !written.is_empty() {
                        proto_saves = self.checkout_protos(written);
                    }
                }
            }
        }
        hz_laps.lap("st_sweep");
        (
            StreamingCommit {
                uploads,
                removed,
                paused: false,
            },
            proto_saves,
        )
    }

    /// Resume an update after submitting its proto saves.
    pub fn complete_commit(
        &mut self,
        world: &mut World,
        commit: StreamingCommit,
    ) -> (Vec<((i32, i32, i32), SectionMesh)>, Vec<Arc<Chunk>>) {
        let StreamingCommit {
            mut uploads,
            removed,
            paused,
        } = commit;
        if paused {
            // Nothing is scheduled meanwhile: the first update after a pause
            // counts as a first one, not as a long gap.
            self.edge_since = None;
            self.scheduled_at = None;
            return (uploads, removed);
        }
        let mut light = std::mem::take(&mut self.light_scratch);
        light.clear();
        let mut gone = std::mem::take(&mut self.gone_scratch);
        gone.clear();
        let mut candidates = std::mem::take(&mut self.mesh_candidates_scratch);
        candidates.clear();
        let mut hz_laps = crate::spans::laps();
        // The marks only lose a column when what keeps it (a proto, a finishing job, a resident or lent
        // chunk) goes: while those only come, the pass finds nothing.
        let seen = DecoratedSeen::of(self, world);
        let (due, changed) = self.decorated_scan.due(seen, world);
        {
            let (protos, finishing) = (&self.protos, &self.finishing);
            let lent = self.lent.as_deref();
            let kept = |k: &(i32, i32)| {
                protos.contains_key(k)
                    || finishing.contains(k)
                    || world.chunks.contains_key(k)
                    || lent.is_some_and(|l| l.contains(k))
            };
            if due || !removed.is_empty() {
                self.decorated.retain(kept);
            } else {
                debug_assert!(
                    !changed || self.decorated.iter().all(kept),
                    "a decorated mark outlived its column"
                );
            }
        }
        self.follow_ready_columns(world);
        debug_assert!(
            self.finds_every_finishable(world),
            "a chunk that can be finished was not looked at"
        );
        // Finalize chunks whose neighbourhood is decorated.
        if !self.protos.is_empty() {
            let mut finalize = std::mem::take(&mut self.finalize_scratch);
            finalize.clear();
            {
                let ranges = self.ranges();
                finalize.extend(
                    present_protos(&self.protos, self.ready.columns())
                        .filter(|&key| self.finishable(&ranges, world, key)),
                );
            }
            for (x, z) in finalize.drain(..) {
                let proto = self
                    .protos
                    .remove(&(x, z))
                    .flatten()
                    .expect("present proto");
                self.light_views.remove(&(x, z));
                self.finishing.insert((x, z));
                self.written.remove(&(x, z));
                let read = self.read_under(x, z);
                let shared = self.own.is_some() || self.own_changes > 0;
                self.submit(Some((x, z)), 0, Job::Finish(proto, (x, z), read, shared));
            }
            self.finalize_scratch = finalize;
        }
        hz_laps.lap("st_finalize");
        // The jobs kept in flight per worker last until the next update when
        // updates come once a period or faster. A tick over 50 ms leaves
        // `pump_chunks` no slack, so the next update is a whole tick away:
        // as many periods' worth keep the workers busy until then (#11755).
        let now = std::time::Instant::now();
        let gap = self
            .scheduled_at
            .map(|at| now.saturating_duration_since(at));
        let scale = gap.map_or(1, |gap| in_flight_scale(gap, UPDATE_PERIOD));
        if !self.between_ticks {
            self.scheduled_at = Some(now);
        }
        // Decorate chunks whose 3x3 proto neighbourhood is available, in
        // vanilla's order: decoration is order dependent where write regions
        // overlap (see `DecorationOrder`).
        let workers = self.workers;
        let area = Some((self.center, self.radius));
        if self.decorates
            && (self.order_area != area || self.decoration_order.outgrown(&self.alias))
        {
            let (decorated, chunks) = (&self.decorated, &world.chunks);
            // The render distance is the server view distance in singleplayer.
            self.decoration_order
                .reassign(self.center, self.radius, &self.alias, |x, z| {
                    decorated.contains(&(x, z)) || chunks.contains_key(&(x, z))
                });
            self.order_area = area;
            // A chunk that was held back may be free to go now.
            self.ready.reset();
            let ranges = Ranges {
                center: self.center,
                radius: self.radius,
                extra: &self.extra,
                forced: &self.forced,
                cover: ExtraCover::current(&self.cover, &self.extra, self.cover_current),
                forced_cover: self.forced_cover.as_ref().filter(|_| self.cover_current),
                band: self.band.as_ref(),
                alias: &self.alias,
            };
            retain_decoration_order(&mut self.decoration_order, &ranges, &self.protos);
        }
        // Its features cannot be taken back, so nothing is decorated until the ranks are final:
        // in a region, until the server has counted the move that led to them. A thread that waits
        // for a chunk now cannot wait for the server's tick too: what that chunk and its light
        // need, those within two of it, is decorated, and nothing else.
        let unsettled = |_: &(i32, i32)| !self.decoration_order.settled(&self.alias);
        let needed: Option<FxHashSet<(i32, i32)>> = self.pumping.filter(unsettled).map(|(x, z)| {
            (-2..=2)
                .flat_map(|dz| (-2..=2).map(move |dx| (x + dx, z + dz)))
                .map(|(x, z)| self.stored(x, z))
                .collect()
        });
        if self.decorates
            && self.decorating < workers * 2 * scale
            && !self.protos.is_empty()
            && (needed.is_some() || self.decoration_order.settled(&self.alias))
        {
            let columns = needed.as_ref().or(self.ready.columns());
            // Out for the call: ranking reads the streamer's ranges.
            let mut order = std::mem::take(&mut self.decoration_order);
            let mut wanted = {
                let ranges = Ranges {
                    center: self.center,
                    radius: self.radius,
                    extra: &self.extra,
                    forced: &self.forced,
                    cover: ExtraCover::current(&self.cover, &self.extra, self.cover_current),
                    forced_cover: self.forced_cover.as_ref().filter(|_| self.cover_current),
                    band: self.band.as_ref(),
                    alias: &self.alias,
                };
                decoration_queue(
                    &mut order,
                    present_protos(&self.protos, columns).filter(|&(x, z)| {
                        !self.decorated.contains(&(x, z))
                            && !world.chunks.contains_key(&(x, z))
                            && (ranges.in_range(x, z, 2) || ranges.near_finished(x, z, 1))
                    }),
                    |x, z| ranges.priority(x, z),
                )
            };
            self.decoration_order = order;
            if needed.is_none() {
                self.ready.looked_at();
            }
            if !wanted.is_empty() {
                // Cache expensive neighbourhood checks for this pass (#18403).
                // For ordinary terrain the target check is cheaper than filling a map.
                let waiting: std::cell::RefCell<FxHashMap<(i32, i32), bool>> = Default::default();
                while let Some(std::cmp::Reverse((_, x, z))) = wanted.pop() {
                    if self.decorating >= workers * 2 * scale {
                        self.ready.keep((x, z));
                        for std::cmp::Reverse((_, x, z)) in wanted.drain() {
                            self.ready.keep((x, z));
                        }
                        break;
                    }
                    let alias = self.alias.clone();
                    let stored = move |x: i32, z: i32| alias.chunk(x, z);
                    let wait = DecorationWait {
                        ranges: &self.ranges(),
                        world,
                        decorated: &self.decorated,
                        protos: &self.protos,
                        generating: &self.generating,
                        failed: &self.failed,
                        saves_beside_final: self.saves_beside_final,
                    };
                    if self
                        .decoration_order
                        .blocked_stored(x, z, stored, |nx, nz| {
                            if needed.as_ref().is_some_and(|n| !n.contains(&(nx, nz))) {
                                return false;
                            }
                            if wait.needs_neighbour_checks() {
                                return *waiting
                                    .borrow_mut()
                                    .entry((nx, nz))
                                    .or_insert_with(|| wait.waits_for(nx, nz));
                            }
                            wait.waits_for(nx, nz)
                        })
                    {
                        continue;
                    }
                    // On an aliased level a neighbour across the aliased edge is its stored chunk:
                    // the region's slots hold it where its alias lies.
                    let keys: [(i32, i32); 9] = std::array::from_fn(|i| {
                        world
                            .chunks
                            .canonical((x + (i as i32 % 3) - 1, z + (i as i32 / 3) - 1))
                    });
                    // A final neighbour cannot be generated again: a generator that
                    // can decorates beside it (a chunk of an older world), writing
                    // into it as vanilla's features do; the others skip decoration
                    // (worlds saved before proto chunks were saved get here: their
                    // final chunks' neighbours are generated again).
                    if keys.iter().any(|k| self.decorating_finals.contains(k)) {
                        continue;
                    }
                    let has_final = keys.iter().any(|k| world.chunks.contains_key(k));
                    if has_final && !self.saves_beside_final {
                        self.decorated.insert((x, z));
                        self.ready.touch((x, z), ready_columns::DECORATED);
                        waiting.borrow_mut().insert((x, z), false);
                        continue;
                    }
                    if !keys.iter().all(|k| {
                        world.chunks.contains_key(k) || matches!(self.protos.get(k), Some(Some(_)))
                    }) {
                        continue;
                    }
                    let finals: Vec<(usize, Chunk)> = keys
                        .iter()
                        .enumerate()
                        .filter_map(|(i, k)| Some((i, (**world.chunks.get(k)?).clone())))
                        .collect();
                    let region: Box<[Proto; 9]> = Box::new(std::array::from_fn(|i| {
                        let k = &keys[i];
                        if finals.iter().any(|(f, _)| *f == i) {
                            return Box::new(()) as Proto;
                        }
                        self.light_views.remove(k);
                        self.protos
                            .insert(*k, None)
                            .flatten()
                            .expect("present proto")
                    }));
                    self.decorating += 1;
                    self.decorating_finals
                        .extend(finals.iter().map(|(i, _)| keys[*i]));
                    self.submit(Some((x, z)), 1, Job::Decorate(x, z, region, finals));
                }
            }
        }
        debug_assert!(
            self.leaves_no_decoration_behind(world),
            "a chunk that can be decorated was not looked at"
        );
        hz_laps.lap("st_decorate");
        self.schedule_generation(world, workers * 3 * scale);
        hz_laps.lap("st_generate");
        // Lighting once all neighbours exist, nearest first and only as
        // much of it as the workers can chew. Vanilla's light engine also
        // hands a bounded queue to its workers and reschedules what did
        // not fit by distance; submitted whole, the light jobs of every
        // unlit column at once — each carrying a 3x3 region snapshot —
        // grew with the render distance and outlived the columns they
        // were queued for (#3629). What stays in `dirty_light` is asked
        // for again, from the current centre, as capacity frees.
        if !world.dirty_light.is_empty() {
            let room = (workers * 4 * scale).saturating_sub(self.lighting.len());
            {
                let ranges = self.ranges();
                for &(x, z) in world.dirty_light.iter() {
                    if !world.chunks.contains_key(&(x, z)) {
                        gone.push((x, z));
                    } else if room > 0
                        && self.light_region_ready(world, x, z)
                        && self.lighting_of(world, x, z) != light_four::Lighting::Held
                    {
                        light.push((ranges.job_priority(x, z), x, z));
                    }
                }
            }
            for key in gone.drain(..) {
                world.dirty_light.remove(&key);
            }
            if room > 0 && !light.is_empty() {
                nearest_first(&mut light, room);
                let full = self.lighting.len() + room;
                for (_, x, z) in light.drain(..) {
                    let lighting = self.lighting_of(world, x, z);
                    // The room is in columns. What finds none stays in `dirty_light`, and so does
                    // all that is ranked after it.
                    if !lighting.fits(full - self.lighting.len()) {
                        break;
                    }
                    if lighting == light_four::Lighting::Four {
                        self.light_four(world, x, z);
                        continue;
                    }
                    let Some(region) = self.light_region::<3>(world, x, z) else {
                        continue;
                    };
                    world.dirty_light.remove(&(x, z));
                    if self.own.is_some()
                        && (-1..=1).any(|dz| {
                            (-1..=1).any(|dx| !world.chunks.contains_key(&(x + dx, z + dz)))
                        })
                    {
                        world.seam_light.insert((x, z));
                    }
                    self.sequence += 1;
                    self.lighting.insert((x, z), self.sequence);
                    self.light_snapshots
                        .insert((x, z), self.light_edit_sequence);
                    self.submit(
                        Some((x, z)),
                        1,
                        Job::Light(x, z, region, self.sequence, self.sky_light),
                    );
                }
            }
        }
        hz_laps.lap("st_light");
        // A server draws nothing: its sections are never meshed.
        if !self.mesh {
            world.dirty_sections.clear();
            world.immediate_sections.clear();
            self.cover_current = false;
            self.light_scratch = light;
            self.gone_scratch = gone;
            self.mesh_candidates_scratch = candidates;
            return (uploads, removed);
        }
        // Meshing once the column and its neighbours are lit, and the column
        // is within the render distance (`in_view_distance`, the columns
        // vanilla draws). Sections set aside past it come back
        // when the player moves: a column that loads with its light gets no
        // other request (#228).
        let area = (self.center, self.radius, self.forced.len());
        if self.waiting_area != area {
            self.waiting_area = area;
            if !self.waiting.is_empty() {
                let ranges = Ranges {
                    center: self.center,
                    radius: self.radius,
                    extra: &self.extra,
                    forced: &self.forced,
                    cover: ExtraCover::current(&self.cover, &self.extra, self.cover_current),
                    forced_cover: self.forced_cover.as_ref().filter(|_| self.cover_current),
                    band: self.band.as_ref(),
                    alias: &self.alias,
                };
                self.waiting.retain(|&(x, z), sections| {
                    let back = ranges.in_view(x, z);
                    if back {
                        world.dirty_sections.insert_column_mask((x, z), *sections);
                    }
                    !back
                });
            }
        }
        hz_laps.lap("st_waiting");
        self.distant_detail
            .requeue_near(self.center, &self.alias, world);
        self.distant_light
            .requeue_near(self.center, &self.alias, world);
        // Nearest first, and only as many sections as the workers can chew.
        // Every ready column used to be submitted at once, so at a wide
        // render distance the queue — and `meshing`, and each job's 3x3
        // region snapshot — grew with the number of loaded columns and the
        // jobs went stale long before a worker reached them (#3629). What
        // stays dirty is asked for again, from the current centre, as
        // capacity frees; `requeue` then has a small queue to keep close.
        // Meshes waiting for upload count too: when uploads fall behind (a
        // low frame rate at a wide distance), meshing on held gigabytes of
        // them until the system swapped.
        const MESHES_PER_WORKER: usize = 32;
        const REFILL_LIMIT: usize = 4 * MESHES_PER_WORKER;
        let usual = workers * MESHES_PER_WORKER;
        let held = self.meshing.len() + self.upload_backlog;
        let mut room = usual.saturating_sub(held);
        // A single worker can finish 32 cheap meshes long before the next
        // frame (#25102). When the last batch drained, allow up to a normal
        // four-worker batch. Budget half a frame per worker, at most 8 ms.
        // Check the queue too, since a replaced job can still be waiting.
        if self.remote
            && usual < REFILL_LIMIT
            && held == 0
            && !world.dirty_sections.is_empty()
            && let Some(gap) = gap
            && let Some(cost) = job_stats::ewma_nanos(5).filter(|&n| n > 0)
            && self
                .shared
                .queue
                .try_lock()
                .is_ok_and(|q| q.pending.is_empty())
        {
            let budget = (gap.as_nanos() / 2).min(8_000_000) as u64;
            let fit = budget * workers as u64 / cost;
            room = room.max(fit.min(REFILL_LIMIT as u64) as usize);
        }
        // Column by column: skip scanning dirty columns entirely when no mesh
        // room is available or nothing is dirty.
        if room > 0 && !world.dirty_sections.is_empty() {
            let ranges = Ranges {
                center: self.center,
                radius: self.radius,
                extra: &self.extra,
                forced: &self.forced,
                cover: ExtraCover::current(&self.cover, &self.extra, self.cover_current),
                forced_cover: self.forced_cover.as_ref().filter(|_| self.cover_current),
                band: self.band.as_ref(),
                alias: &self.alias,
            };
            let ready = self.lit.mesh_ready(&self.lighting, world.chunks.alias());
            world.dirty_sections.retain_masks(|(x, z), sections| {
                if !world.chunks.contains_key(&(x, z)) {
                    return false;
                }
                if !ranges.in_view(x, z) {
                    *self.waiting.entry((x, z)).or_default() |= sections;
                    return false;
                }
                // A neighbour being lit dirties this column again when its light
                // job finishes (new chunks relight their eight neighbours), so
                // wait for it rather than mesh once per neighbour. Columns still
                // in `dirty_light` here can't be lit yet (a neighbour of theirs is
                // missing): waiting for them could last until the player comes
                // back.
                // Block edits may also have deferred light changes (relight_arrivals).
                if !self.light_backlog.holds((x, z)) && ready((x, z)) {
                    candidates.push((ranges.priority(x, z), x, z, sections));
                }
                // Only submission consumes a ready column's dirty sections.
                true
            });
        }
        hz_laps.lap("st_candidates");
        let edge_since = if room > 0 || world.dirty_sections.is_empty() {
            self.edge_since.take()
        } else {
            None
        };
        if room > 0 && !candidates.is_empty() {
            // Crossing a chunk boundary uncovers a whole strip of columns at once.
            // Spread the initial snapshots and the resulting worker completions, not
            // the packets: edits, near terrain, joining and teleports stay unpaced.
            // Only the scratch list is shortened; the rest stay dirty and are
            // re-ranked from the current centre next frame, just like a full queue.
            if self.remote
                && candidates.len() > 1
                && self.radius >= 6
                && self.meshed.len() >= (self.radius as usize).saturating_pow(2).saturating_mul(2)
                && let Some(gap) = gap
            {
                let start = edge_since.unwrap_or(now);
                let limit =
                    edge_wave_limit(candidates.len(), gap, now.saturating_duration_since(start));
                if limit < candidates.len()
                    && candidates.iter().all(|&(_, x, z, _)| {
                        !in_view_distance(self.center, self.radius - 3, x, z)
                            && !self.meshed.contains(&(x, z))
                    })
                {
                    nearest_first(&mut candidates, limit);
                    self.edge_since = Some(start);
                }
            }
            let settings = self.mesh_settings();
            // Made before the queue's lock is taken, and pushed under it together: a worker
            // choosing its next job asks every source's queue (`Jobs::next`), so ranking the
            // columns and building their regions under this lock held every worker that
            // finished a job meanwhile, whatever it would have run next.
            let mut batch = std::mem::take(&mut self.mesh_jobs_scratch);
            // Mod section geometry draws into even an all-air section's mesh
            // (`Mesher::mesh_reusing`), so its sections still go to a worker;
            // without it an all-air section's mesh is the empty one resolved
            // inline by `submit_mesh_candidates`.
            let skip_all_air = !self
                .shared
                .context
                .read()
                .unwrap()
                .tables
                .has_section_geometry();
            self.deferral
                .seen_first(&mut candidates, room, &self.meshed, world);
            // `self.meshing.len()` is the in-flight job proxy for admission: a
            // resubmitted section replaces its pending job but keeps one
            // `meshing` entry, so this is a section count, not a job count.
            let mut cancelled = SmallVec::<[u64; 8]>::new();
            let (submitted, resolved) = submit_mesh_candidates(
                world,
                &mut candidates,
                room,
                self.workers,
                self.meshing.len(),
                &settings,
                &mut self.meshed,
                &mut self.deferral,
                &mut self.meshing,
                |seq| cancelled.push(seq),
                skip_all_air,
                &mut self.compile_started,
                &mut uploads,
                &mut self.sequence,
                &mut self.order,
                &mut self.split_mesh_region,
                &mut batch,
            );
            self.meshed_total += resolved as u64;
            for job in &mut batch {
                if let Job::Mesh(x, _, z, .., settings) = &mut job.job {
                    settings.distant =
                        self.distant_detail
                            .assign(self.center, &self.alias, (*x, *z));
                    settings.flat_light =
                        self.distant_light
                            .assign(self.center, &self.alias, (*x, *z));
                }
            }
            self.restore_mesh_priority = lower_extra_mesh_priority(&mut batch, usual);
            if !batch.is_empty() || !cancelled.is_empty() {
                let mut queue = self.shared.queue.lock().unwrap();
                if !cancelled.is_empty() {
                    queue.cancelled_meshes.extend(cancelled);
                }
                queue.pending.extend(batch.drain(..));
            }
            self.mesh_jobs_scratch = batch;
            candidates.clear();
            if submitted > 1 {
                self.jobs.notify_all();
            } else if submitted == 1 {
                self.jobs.notify();
            }
        }
        self.split_mesh_region
            .take_if(|((x, z), _)| world.dirty_sections.column(*x, *z).is_empty());
        self.cover_current = false;
        self.light_scratch = light;
        self.gone_scratch = gone;
        self.mesh_candidates_scratch = candidates;
        (uploads, removed)
    }
    /// Generation, closest first, up to `capacity` jobs in flight.
    fn schedule_generation(&mut self, world: &World, capacity: usize) {
        self.generation_scan
            .set_shared(self.own.is_some() || self.lent.is_some());
        let input = GenerationInputs {
            ranges: Ranges {
                center: self.center,
                radius: self.radius,
                extra: &self.extra,
                forced: &self.forced,
                cover: ExtraCover::current(&self.cover, &self.extra, self.cover_current),
                forced_cover: self.forced_cover.as_ref().filter(|_| self.cover_current),
                band: self.band.as_ref(),
                alias: &self.alias,
            },
            world,
            generating: &self.generating,
            failed: &self.failed,
            protos: &self.protos,
            finishing: &self.finishing,
            decorates: self.decorates,
            remote: self.remote,
            lent: self.lent.as_deref(),
            // Only while it keeps to its own ground: a streamer given every chunk again asks for them all.
            foreign: Some(&self.foreign).filter(|f| self.own.is_some() && !f.is_empty()),
        };
        if let Some(wanted) = self.generation_scan.candidates(input, capacity) {
            for (_, x, z) in wanted {
                self.generating.insert((x, z));
                let read = self.read_under(x, z);
                self.submit(Some((x, z)), 0, Job::Generate(x, z, read));
            }
        }
    }
    /// Relight block edits on lit chunks in place (vanilla's incremental light
    /// engine) instead of recomputing the 3x3 chunks around each edit: all of
    /// them, and those a client had left over.
    fn relight_edits(&mut self, world: &mut World) {
        let mut positions = self.light_backlog.take();
        positions.extend(self.take_edits(world));
        self.relight_positions(world, &positions);
    }
    /// The positions edited since the last relight, taken: a big batch hands most
    /// of them to the workers.
    fn take_edits(&mut self, world: &mut World) -> Vec<(i32, i32, i32)> {
        let positions: Vec<_> = std::mem::take(&mut world.light_edits)
            .iter()
            .filter(|(_, old, new)| self.light_tables.differs(*old, *new))
            .map(|(p, _, _)| *p)
            .collect();
        if positions.len() > INLINE_RELIGHT_MAX {
            self.relight_on_workers(world, positions)
        } else {
            positions
        }
    }
    fn relight_positions(&mut self, world: &mut World, positions: &[(i32, i32, i32)]) {
        if positions.is_empty() {
            return;
        }
        // A region's world holds its own chunks and no others: light an edit sent towards a chunk it lacks is
        // worked out again when that chunk is in the world ([`World::seam_light`]).
        if self.own.is_some() {
            for p in positions {
                let (cx, cz) = (p.0 >> 4, p.2 >> 4);
                let beside_gap = (-1..=1)
                    .any(|dz| (-1..=1).any(|dx| !world.chunks.contains_key(&(cx + dx, cz + dz))));
                if beside_gap {
                    world.seam_light.insert((cx, cz));
                }
            }
        }
        let mut changed = LightChanges::default();
        crate::light::relight(
            &mut world.chunks,
            &self.light_tables,
            self.sky_light,
            positions,
            false,
            &mut changed,
        );
        Self::mark_light_changes(world, &changed);
        Self::relight_beside_unlit(world, &changed);
        if !self.light_snapshots.is_empty() {
            for &p in positions {
                self.light_edit_sequence += 1;
                self.light_log.push((self.light_edit_sequence, p));
            }
        }
    }
    /// Hands a big batch of edits (a `/fill` arriving block by block) to the
    /// workers: the columns they touch and their neighbours get full light
    /// jobs, as `World::edit_runs` does, instead of relighting every changed
    /// cell in the frame (clearing a 64x64x16 volume in the air relit the
    /// sky below it: 43 ms of one frame). The sections wait for those jobs
    /// before they are meshed again. Returns the edits left to light in the
    /// frame: those in columns that can't be lit whole yet (the edge of the
    /// loaded area).
    fn relight_on_workers(
        &self,
        world: &mut World,
        positions: Vec<(i32, i32, i32)>,
    ) -> Vec<(i32, i32, i32)> {
        let (columns, inline) = whole_relight_columns(positions, |x, z| {
            self.lit.contains(&(x, z)) && self.light_region_ready(world, x, z)
        });
        world.dirty_light.extend(columns);
        inline
    }
    /// A column whose light an edit changed beside a column not lit yet gets
    /// a full light job ([`crate::light::beside_unlit`]).
    fn relight_beside_unlit(world: &mut World, changed: &LightChanges) {
        let columns = crate::light::beside_unlit(changed, |x, z| {
            world.chunks.get(&(x, z)).is_some_and(|c| !c.lit)
        });
        world.dirty_light.extend(columns);
    }
    /// Sections whose meshes sample a changed light value (faces and corners
    /// read light from neighbouring blocks). Every column whose stored light
    /// changed is saved again (`ChunkHolder.sectionLightChanged` marks the
    /// chunk unsaved): an edit's light reaches up to 15 blocks into columns
    /// the edit itself did not mark, which may already have been saved.
    /// Queued directly, not through `World::mark_dirty`: a light spread can
    /// reach a column with no resident data, and the save pass skips those.
    fn mark_light_changes(world: &mut World, changed: &LightChanges) {
        world.light_changed_near_ghosts(changed.sections());
        for (x, sy, z) in changed.sections() {
            world.modified.insert((x, z));
            if let Some(log) = &mut world.light_log {
                log.entry((x, z)).or_default().insert(sy as usize);
            }
        }
        changed.dirty_sections(|section| {
            world.dirty_sections.insert(section);
        });
    }
    fn ranges(&self) -> Ranges<'_> {
        Ranges {
            center: self.center,
            radius: self.radius,
            extra: &self.extra,
            forced: &self.forced,
            cover: ExtraCover::current(&self.cover, &self.extra, self.cover_current),
            forced_cover: self.forced_cover.as_ref().filter(|_| self.cover_current),
            band: self.band.as_ref(),
            alias: &self.alias,
        }
    }
    fn near_finished(&self, x: i32, z: i32, reach: i32) -> bool {
        self.ranges().near_finished(x, z, reach)
    }
    /// Register the panic hook's emergency-stop signal so the load and save
    /// waits can exit promptly when a worker panics, before the server
    /// teardown reaches `abort_generation`.
    pub fn register_emergency(&self, stop: Arc<std::sync::atomic::AtomicBool>) {
        let _ = self.shared.emergency.set(stop);
    }
    /// Abort unvisited background chunk generation, decoration, and meshing on world exit.
    pub fn abort_generation(&mut self) {
        self.shared
            .aborted
            .store(true, std::sync::atomic::Ordering::SeqCst);
        if let Ok(mut queue) = self.shared.queue.lock() {
            let saves: Vec<_> = std::mem::take(&mut queue.pending)
                .into_vec()
                .into_iter()
                .filter(|item| matches!(item.job, Job::Save(..)))
                .collect();
            queue.pending = BinaryHeap::from(saves);
            queue.cancelled_meshes.clear();
        }
        self.generating.clear();
        self.failed.clear();
        self.generation_scan.invalidate();
        self.decorating = 0;
        self.decorating_finals.clear();
        self.finishing.clear();
        self.decorated_scan.dirty = true;
        self.ready.reset();
        self.viewing.clear();
        self.waiting.clear();
        self.edge_since = None;
        self.meshing.clear();
        // `lighting` stays: a save must know whose light is out of date (`owed_light`).
        self.jobs.notify_all();
    }
    /// `abort_generation` for a process that ends before its world opened: a
    /// generation job that is running may never return, so dropping this does
    /// not wait for one either. Saves in flight are still waited for.
    pub fn abandon_generation(&mut self) {
        self.abort_generation();
        self.jobs.leave_running();
    }
    /// `abort_generation` for a crash stop: a worker that panicked cannot
    /// answer the job it was running, and the save must not wait for it (the
    /// `saving` jobs), or the crash hook's 30 s run out before the world is
    /// written.
    pub fn abort_generation_for_a_crash(&mut self) {
        self.shared
            .crashed
            .store(true, std::sync::atomic::Ordering::Release);
        self.abort_generation();
    }
    /// Gives back the capacity the column maps and per-update scratch grew to
    /// at a larger view, once it has settled after a render distance went
    /// down (`Game::update_world`, #19332). The entries left are the smaller
    /// view's; the maps keep their room otherwise, counted by the heap census
    /// under `streaming_plan`. Call only with no work in flight.
    pub fn shrink_to_fit(&mut self) {
        self.dropped_new.shrink_to_fit();
        self.generating.shrink_to_fit();
        self.protos.shrink_to_fit();
        self.light_views.shrink_to_fit();
        self.decorated.shrink_to_fit();
        self.decorating_finals.shrink_to_fit();
        self.viewing.shrink_to_fit();
        self.finishing.shrink_to_fit();
        self.lighting.shrink_to_fit();
        self.meshing.shrink_to_fit();
        self.compile_started.shrink_to_fit();
        self.lit.shrink_to_fit();
        self.meshed.shrink_to_fit();
        self.waiting.shrink_to_fit();
        self.written.shrink_to_fit();
        self.light_snapshots.shrink_to_fit();
        self.light_backlog.shrink_to_fit();
        self.light_raced.shrink_to_fit();
        self.deferred.shrink_to_fit();
        self.received_scratch.shrink_to_fit();
        self.finalize_scratch.shrink_to_fit();
        self.light_scratch.shrink_to_fit();
        self.gone_scratch.shrink_to_fit();
        self.mesh_candidates_scratch.shrink_to_fit();
        self.mesh_jobs_scratch.shrink_to_fit();
        self.light_log.shrink_to_fit();
        self.foreign.shrink_to_fit();
        self.failed.shrink_to_fit();
        self.generation_scan.shrink_to_fit();
        self.decoration_order.shrink_to_fit();
    }
    /// Save what generation holds outside the world: the proto chunks
    /// decoration wrote to. With `wait`, the decorations, columns and saves
    /// in flight are waited for first (their proto chunks are out in the
    /// jobs) and the protos are saved here, before the world's chunks;
    /// otherwise a worker saves them (vanilla's autosave hands its chunks to
    /// the IOWorker too), and those out in jobs are saved later, as they
    /// unload or at the next save.
    pub fn save(&mut self, world: &mut World, wait: bool) {
        let deadline = std::time::Instant::now() + std::time::Duration::from_secs(30);
        loop {
            match self.prepare_save(world, wait, deadline) {
                SaveStep::Full(chunk) => self.save_finished(chunk),
                SaveStep::Protos(protos) => {
                    self.finish_save(protos, wait);
                    return;
                }
                SaveStep::Pending => unreachable!(),
            }
        }
    }

    /// Whether a save has to wait for more: the jobs out, unless a crash stop
    /// gave up on them, and the decoration, finishing and light-view work in
    /// flight, unless generation was aborted at all.
    /// Whether a crash stop (a dead worker, or the panic hook's emergency
    /// signal) gave up on the work still out.
    fn crash_stopping(&self) -> bool {
        use std::sync::atomic::Ordering;
        self.shared.crashed.load(Ordering::Relaxed)
            || self
                .shared
                .emergency
                .get()
                .is_some_and(|e| e.load(Ordering::Relaxed))
    }

    fn save_waits(&self) -> bool {
        use std::sync::atomic::Ordering;
        let aborted = self.shared.aborted.load(Ordering::Relaxed);
        let crashed = self.shared.crashed.load(Ordering::Acquire);
        let emergency = self
            .shared
            .emergency
            .get()
            .is_some_and(|e| e.load(Ordering::Relaxed));
        (!crashed && !emergency && self.saving > 0)
            || (!aborted
                && !emergency
                && (self.decorating > 0 || !self.finishing.is_empty() || !self.viewing.is_empty()))
    }

    /// The lit columns whose light is behind their blocks: a relight of theirs is queued or
    /// running, or an edit near them has not been lit yet (light reaches up to 15 blocks, so
    /// into the eight columns around it). A save writes them as not lit rather than wait.
    pub fn owed_light(&self, world: &World) -> FxHashSet<(i32, i32)> {
        let mut owed: FxHashSet<(i32, i32)> = world
            .dirty_light
            .iter()
            .chain(self.lighting.keys())
            .copied()
            .collect();
        let alias = world.chunks.alias();
        for &((x, _, z), old, new) in &world.light_edits {
            if self.light_tables.differs(old, new) {
                for dz in -1..=1 {
                    for dx in -1..=1 {
                        owed.insert(alias.chunk((x >> 4) + dx, (z >> 4) + dz));
                    }
                }
            }
        }
        owed.retain(|key| world.chunks.get(key).is_some_and(|c| c.lit));
        owed
    }

    /// The result `wait` already took out of the mailbox, if a save waits for it (`save_waits`):
    /// the first deferred one, as `wait` takes none while there are any.
    fn deferred_for_save(&mut self) -> Option<Done> {
        let waited_for = matches!(
            self.deferred.first()?,
            Done::Decorated(..) | Done::Generated(..) | Done::Saved(..) | Done::LightView(..)
        );
        waited_for.then(|| self.deferred.remove(0))
    }

    /// Check out the proto saves, yielding for late full saves first.
    pub fn prepare_save(
        &mut self,
        world: &mut World,
        wait: bool,
        deadline: std::time::Instant,
    ) -> SaveStep {
        if !wait {
            let written = take_free(&mut self.written, &self.protos);
            return SaveStep::Protos(self.checkout_protos(written));
        }
        while self.save_waits() {
            // Only an emergency (crash or panic) bypasses the drain; a normal
            // shutdown's abort still waits for outstanding saves.
            if self.crash_stopping() {
                break;
            }
            let now = std::time::Instant::now();
            if now >= deadline {
                log::warn!("Horizon: chunk generation did not finish before saving");
                break;
            }
            // A short receive, so a crash or panic that lands while this
            // waits is seen at the top of the loop instead of after the
            // whole deadline.
            let left = deadline.saturating_duration_since(now);
            let done = (self.deferred_for_save())
                .or_else(|| self.shared.done.recv_timeout(left.min(CRASH_POLL)));
            match done {
                Some(Done::Decorated(x, z, region, finals, writes)) => {
                    self.receive_decorated(x, z, *region, finals, writes, world)
                }
                Some(Done::Generated(chunk, read)) => {
                    if let Some(chunk) = self.receive_generated(chunk, read, world) {
                        return SaveStep::Full(chunk);
                    }
                }
                Some(Done::Saved(protos)) => self.receive_saved(protos, world),
                Some(Done::LightView(x, z, proto, view)) => {
                    self.receive_light_view(x, z, proto, view, world)
                }
                Some(other) => self.deferred.push(other),
                None => {}
            }
        }
        let written = take_free(&mut self.written, &self.protos);
        SaveStep::Protos(self.checkout_protos(written))
    }

    /// Complete a prepared save, returning synchronous protos to streaming.
    pub fn finish_save(&mut self, protos: Vec<ProtoSave>, wait: bool) {
        if wait {
            if !protos.is_empty() {
                let refs: Vec<&Proto> = protos.iter().map(|p| &p.proto).collect();
                self.saves.save_protos(&refs);
                self.ready.reset();
                for proto in protos {
                    self.protos.insert(proto.pos, Some(proto.proto));
                }
            }
        } else {
            self.submit_protos(protos);
        }
    }
    /// Finish generation for a closing world without waiting on the event
    /// loop. No new generation is scheduled while the save screen is shown.
    /// Poll generation and yield for each late full save before proto submission.
    /// The caller keeps the same deadline across every yield in this tick.
    pub fn prepare_poll_save(
        &mut self,
        world: &mut World,
        deadline: std::time::Instant,
    ) -> SaveStep {
        self.prepare_poll_save_with_clock(world, deadline, std::time::Instant::now)
    }

    fn prepare_poll_save_with_clock(
        &mut self,
        world: &mut World,
        deadline: std::time::Instant,
        mut now: impl FnMut() -> std::time::Instant,
    ) -> SaveStep {
        while now() < deadline {
            let Some(done) = (self.deferred_for_save()).or_else(|| self.shared.done.try_recv())
            else {
                break;
            };
            match done {
                Done::Decorated(x, z, region, finals, writes) => {
                    self.receive_decorated(x, z, *region, finals, writes, world)
                }
                Done::Generated(chunk, read) => {
                    if let Some(chunk) = self.receive_generated(chunk, read, world) {
                        return SaveStep::Full(chunk);
                    }
                }
                Done::Saved(protos) => self.receive_saved(protos, world),
                Done::LightView(x, z, proto, view) => {
                    self.receive_light_view(x, z, proto, view, world)
                }
                other => self.deferred.push(other),
            }
        }
        if now() >= deadline {
            return SaveStep::Pending;
        }
        if self.save_waits() {
            return SaveStep::Pending;
        }
        let written = take_free(&mut self.written, &self.protos);
        SaveStep::Protos(self.checkout_protos(written))
    }
    fn in_range(&self, x: i32, z: i32, margin: i32) -> bool {
        self.ranges().in_range(x, z, margin)
    }
    /// See [`DecorationOrder::move_players`].
    pub fn move_players(
        &mut self,
        here: impl Iterator<Item = (u32, Option<impl Into<PlayerChunks>>)>,
    ) {
        self.decoration_order.move_players(here);
    }
    /// See [`DecorationOrder::count_moves`].
    pub fn count_moves(
        &mut self,
        here: impl Iterator<Item = (u32, Option<impl Into<PlayerChunks>>)>,
        gone: impl Fn(u32) -> bool,
    ) {
        self.decoration_order.count_moves(here, gone);
    }
    /// See [`DecorationOrder::ticket_slots`].
    pub fn ticket_slots(&self) -> u64 {
        self.decoration_order.ticket_slots()
    }
    /// Rank the 3x3 a chunk loaded to FULL decorates, in one generation
    /// task's order (`ChunkGenerationTask`: x-outer, z-inner), after every
    /// chunk ranked before.
    pub fn rank_full_task(&mut self, x: i32, z: i32) {
        for dx in -1..=1 {
            for dz in -1..=1 {
                let (x, z) = self.stored(x + dx, z + dz);
                self.decoration_order.rank_or_append(x, z);
            }
        }
    }
    /// Whether `key` is resident in `world` and lit (`ChunkStatus::FULL`), with no relight
    /// of it queued or in flight: a saved column whose dynamic emission answers changed is
    /// `light_loaded` but stale until its relight lands, so it is not ready yet.
    pub fn full_column_ready(&self, world: &World, key: (i32, i32)) -> bool {
        !world.dirty_light.contains(&key)
            && !self.lighting.contains_key(&key)
            && world
                .chunks
                .get(&key)
                .is_some_and(|chunk| self.lit.contains(&key) || chunk.lit || chunk.light_loaded)
    }
    /// Whether any live `UNKNOWN` ticket is held on this level.
    pub fn has_unknown_tickets(&self) -> bool {
        !self.unknown_tickets.is_empty()
    }
    /// Whether `key` holds a live `UNKNOWN` ticket on this level.
    pub fn has_unknown_ticket(&self, key: (i32, i32)) -> bool {
        self.unknown_tickets.contains(key)
    }
    /// Push all live `UNKNOWN` tickets into `self.extra` at radius `-3` for one streaming
    /// update. The ranges ask with margins up to 3 (`Ranges::unloaded`), so `-3 + 3 = 0`
    /// holds only each ticket column itself, not its 8 neighbours.
    pub fn hold_unknown_tickets(&mut self) {
        self.extra.extend(
            self.unknown_tickets
                .tickets
                .iter()
                .map(|&(key, _)| (key, -3)),
        );
    }
    /// `TicketStorage.purgeStaleTickets` + `ServerChunkCache.clearCache`: clear the recent-lookup
    /// cache, decrement each `UNKNOWN` ticket's ticks left, and drop expired ones (`< 0`).
    pub fn purge_unknown_tickets(&mut self) {
        self.unknown_tickets.purge();
    }

    /// `ServerChunkCache.getChunkNow`: a resident lookup warms the FULL cache without a ticket.
    pub fn probe_full_column(&mut self, world: &World, key: (i32, i32)) -> bool {
        let key = world.chunks.canonical(key);
        let resident = world.chunks.contains_key(&key);
        if resident && !self.unknown_tickets.is_recent(key) {
            self.unknown_tickets.touch_recent(key);
        }
        resident
    }

    pub fn clear_full_column_cache(&mut self) {
        self.unknown_tickets.clear_recent();
    }

    /// Record `ServerChunkCache.getChunk(FULL, true)` for an already resident column.
    /// A recent lookup returns the same chunk without refreshing its `UNKNOWN` ticket.
    pub fn record_full_column_access(&mut self, world: &World, key: (i32, i32)) {
        let key = world.chunks.canonical(key);
        if !self.unknown_tickets.is_recent(key) {
            self.unknown_tickets.add(key);
            self.unknown_tickets.touch_recent(key);
        }
    }

    fn aborted_or_emergency(&self) -> bool {
        self.shared
            .aborted
            .load(std::sync::atomic::Ordering::Relaxed)
            || self
                .shared
                .emergency
                .get()
                .is_some_and(|e| e.load(std::sync::atomic::Ordering::Relaxed))
    }
    /// Begin a mod's synchronous `FULL` load of `key`. Even a recent command lookup
    /// needs an `UNKNOWN` ticket (timeout 1) for the mod's hold. If the column is not yet resident
    /// and lit, clears the recent cache and pushes a temporary 3x3 wait area so its light job
    /// can complete; pair every `Loading` return with [`Self::end_full_column`].
    pub fn begin_full_column(&mut self, world: &mut World, key: (i32, i32)) -> FullColumnStart {
        if self.full_column_ready(world, key) {
            let key = world.chunks.canonical(key);
            self.unknown_tickets.add(key);
            if !self.unknown_tickets.is_recent(key) {
                self.unknown_tickets.touch_recent(key);
            }
            return FullColumnStart::Ready;
        }
        if self.paused || self.aborted_or_emergency() {
            return FullColumnStart::Unavailable;
        }
        self.unknown_tickets.add(key);
        self.unknown_tickets.clear_recent();
        if world.chunks.contains_key(&key) {
            world.dirty_light.insert(key);
        }
        self.rank_full_task(key.0, key.1);
        self.extra.push((key, FULL_WAIT_RADIUS));
        FullColumnStart::Loading
    }
    // Pump the existing generation queue. Keep unloads for the
    // normal owner update, which saves entities and notifies mods.
    fn pump_generation(&mut self, world: &mut World, key: (i32, i32)) {
        let mut plan = self.plan_update(world);
        plan.sweep = false;
        plan.far.clear();
        self.pumping = Some(key);
        let (meshes, unloaded) = self.finish_update(world, plan);
        self.pumping = None;
        debug_assert!(unloaded.is_empty());
        self.free(meshes);
    }
    /// One turn of pumping generation and light for a synchronous `FULL` load started by
    /// [`Self::begin_full_column`]. Leaves unloads for normal `update_world`.
    pub fn pump_column(&mut self, world: &mut World, key: (i32, i32)) -> PumpColumn {
        if self.full_column_ready(world, key) {
            return PumpColumn::Ready;
        }
        if self.paused || self.aborted_or_emergency() {
            return PumpColumn::Failed;
        }
        self.pump_generation(world, key);
        if self.full_column_ready(world, key) {
            return PumpColumn::Ready;
        }
        if !world.loaded_chunks.is_empty() {
            return PumpColumn::Progress;
        }
        if !self.chunks_in_flight()
            && self.lighting.is_empty()
            && blocked_by_a_failed_generation(&self.failed, world, self.decorates, key.0, key.1)
        {
            return PumpColumn::Failed;
        }
        if !self.chunks_in_flight()
            && self.saving == 0
            && self.pending() == 0
            && self.lighting.is_empty()
            && self
                .shared
                .done
                .try_lock()
                .is_some_and(|done| done.is_empty())
        {
            return PumpColumn::Failed;
        }
        self.wait(std::time::Duration::from_millis(5));
        PumpColumn::Progress
    }
    /// Finish a synchronous `FULL` load started by [`Self::begin_full_column`]: drop its
    /// temporary 3x3 wait area and, on success, record `key` in the recent lookup cache.
    pub fn end_full_column(&mut self, key: (i32, i32), loaded: bool) {
        if let Some(index) = self
            .extra
            .iter()
            .rposition(|&entry| entry == (key, FULL_WAIT_RADIUS))
        {
            self.extra.remove(index);
        }
        if loaded {
            self.unknown_tickets.touch_recent(key);
        } else {
            self.unknown_tickets.remove(key);
        }
    }
    /// Make a column resident for an immediate read, returning whether the column
    /// finished. A column whose generation failed returns false; the caller may
    /// select another candidate.
    /// The temporary request serves the same purpose as `ServerChunkCache.getChunk(FULL)`.
    pub fn load_full_chunk(&mut self, world: &mut World, key: (i32, i32)) -> bool {
        if world.chunks.contains_key(&key) {
            return true;
        }
        self.rank_full_task(key.0, key.1);
        // Full columns finish out to radius + 1. This request is for one column.
        self.extra.push((key, -1));
        let loaded = self.wait_for_full_chunk(world, key, false);
        self.extra.pop();
        loaded
    }
    pub fn band(&self) -> Option<Band> {
        self.band
    }
    /// Update one saved forced ticket without waiting for generation. An add
    /// ranks decoration; gameplay uses `set_forced_loaded` for the load barrier.
    pub fn set_forced(&mut self, x: i32, z: i32, forced: bool) -> bool {
        let (x, z) = self.stored(x, z);
        let mut changed = false;
        self.set_forced_area((x, z), (x, z), forced, |_, _, c| changed = c);
        changed
    }
    /// `ServerLevel.setChunkForced`: a newly forced column is present before
    /// returning. Repeated adds and removals only report the set change.
    pub fn set_forced_loaded(&mut self, world: &mut World, x: i32, z: i32, forced: bool) -> bool {
        let (x, z) = self.stored(x, z);
        let changed = self.set_forced(x, z, forced);
        if forced && changed {
            self.wait_for_full_chunk(world, (x, z), true);
        }
        changed
    }

    /// Pump Horizon's generation and disk reads for a requested column,
    /// returning whether the column finished. A column whose generation failed
    /// or whose dependencies cannot progress returns false: the caller may
    /// select another candidate. The wait exits when generation is aborted so
    /// the server can reach its emergency save.
    fn wait_for_full_chunk(&mut self, world: &mut World, key: (i32, i32), forced: bool) -> bool {
        let (x, z) = key;
        while !world.chunks.contains_key(&key) {
            assert!(
                !self.paused,
                "{}chunk load before streaming started",
                if forced { "forced " } else { "" }
            );
            if self.aborted_or_emergency() {
                break;
            }
            self.pump_generation(world, key);
            if world.chunks.contains_key(&key) {
                return true;
            }
            // A failed column stays unloaded (and forced, if requested) until its mark clears.
            if !self.chunks_in_flight()
                && blocked_by_a_failed_generation(&self.failed, world, self.decorates, x, z)
            {
                if forced {
                    log::warn!(
                        "Horizon: the forced chunk ({x}, {z}) did not generate; it stays unloaded"
                    );
                }
                break;
            }
            // Nothing can change the next pass's plan: no chunk is in
            // flight, no save is out, nothing is queued, and the pump
            // above took every finished job. A stage the column needs can
            // no longer progress (a failed predecessor past the reach of
            // the check above, for one), so waiting again would never end.
            // A mailbox a worker holds is not read: wait for the next pass
            // rather than call it empty.
            if !self.chunks_in_flight()
                && self.saving == 0
                && self.pending() == 0
                && self
                    .shared
                    .done
                    .try_lock()
                    .is_some_and(|done| done.is_empty())
            {
                if forced {
                    log::warn!(
                        "Horizon: the forced chunk ({x}, {z}) cannot progress; it stays unloaded"
                    );
                }
                break;
            }
            self.wait(std::time::Duration::from_millis(5));
        }
        world.chunks.contains_key(&key)
    }

    /// Whether the columns within `reach` of `center` stopped loading without
    /// all of them being there: a failed generation blocks a missing one, and
    /// nothing in flight could still bring it. False while a load is only slow.
    pub fn load_failed(&self, world: &World, center: (i32, i32), reach: i32) -> bool {
        !self.chunks_in_flight()
            && area_blocked_by_a_failed_generation(
                &self.failed,
                world,
                self.decorates,
                center,
                reach,
            )
    }

    /// Release every `/forceload`ed chunk (`/forceload remove all`, a game-test
    /// batch's end). Chunks a mod holds a ticket for stay forced.
    pub fn clear_forced(&mut self) {
        let cleared: Vec<_> = self.commanded.drain().collect();
        for chunk in cleared {
            self.settle(chunk);
        }
    }
    /// The level's chunk alias, given when the level opens: what [`Streaming::load_forced`] keeps
    /// its chunks by, and far terrain's samplers their columns. Each plan update takes the world's
    /// alias again.
    pub fn set_alias(&mut self, alias: LevelAlias) {
        *self.lod_alias.lock().unwrap_or_else(|e| e.into_inner()) = alias.clone();
        self.alias = alias;
        self.generation_scan.invalidate();
    }
    /// The level's chunk alias.
    pub fn alias(&self) -> &LevelAlias {
        &self.alias
    }
    /// The level's saved forced state: `/forceload`'s chunks, and the mods'
    /// tickets (of controllers that are registered), which wait in
    /// `take_loaded_tickets`.
    pub fn load_forced(&mut self, commanded: HashSet<(i32, i32)>, tickets: Vec<ModTicket>) {
        self.mod_tickets = ModTickets::from_saved(tickets);
        // Kept by stored chunk, as `set_forced` keeps them.
        self.commanded = commanded
            .into_iter()
            .map(|(x, z)| self.stored(x, z))
            .collect();
        self.forced.clear();
        self.compact_forced.clear();
        let held: Vec<_> = self.commanded.iter().copied().collect();
        for chunk in held {
            self.settle(chunk);
        }
    }
    /// The mods' tickets read from the save, which hold nothing until the
    /// mods have validated them and the survivors are put back with
    /// `set_mod_forced`.
    pub fn take_loaded_tickets(&mut self) -> Vec<ModTicket> {
        self.mod_tickets.take_loaded()
    }
    /// The level's saved mod tickets did not read (`ModTickets::track_released`).
    pub fn track_released_mod_tickets(&mut self) {
        self.mod_tickets.track_released();
    }
    /// A save has read the level's mod tickets (`ModTickets::forget_released`).
    pub fn forget_released_mod_tickets(&mut self, carried: bool) {
        self.mod_tickets.forget_released(carried);
    }
    /// The `/forceload`ed chunks.
    pub fn commanded(&self) -> &HashSet<(i32, i32)> {
        &self.commanded
    }
    /// Whether `/forceload` holds chunk (`x`, `z`), named at any alias: `commanded` is kept by
    /// stored chunk.
    pub fn is_commanded(&self, x: i32, z: i32) -> bool {
        self.commanded.contains(&self.stored(x, z))
    }
    /// Whether a mod's ticket holds chunk (`x`, `z`): on an aliased level a ticket placed at any
    /// alias of its stored chunk.
    pub fn mod_holds(&self, x: i32, z: i32) -> bool {
        mod_holds_at(&self.mod_tickets, &self.alias, x, z)
    }
    /// The chunk tickets of mods.
    pub fn mod_tickets(&self) -> &ModTickets {
        &self.mod_tickets
    }
    /// Hold or release a mod's ticket: true when the ticket set changed. A
    /// chunk stays forced while `/forceload` or any ticket holds it; one
    /// newly forced is ranked for decoration as `/forceload add` does.
    pub fn set_mod_forced(
        &mut self,
        ticket: ModTicket,
        footprint: crate::mod_chunk_tickets::TicketFootprint,
        forced: bool,
    ) -> bool {
        let chunk = ticket.chunk;
        let changed = if forced {
            self.mod_tickets.insert_with_footprint(ticket, footprint)
        } else {
            self.mod_tickets.remove(&ticket)
        };
        if self.settle(chunk) {
            self.rank_forced(chunk.0, chunk.1, chunk.0, chunk.1);
        }
        changed
    }
    /// Hold or release a runtime-only mod ticket ([`TransientTicket`]), as
    /// [`Self::set_mod_forced`] does a saved one: true when it changed.
    pub fn set_transient_forced(
        &mut self,
        ticket: crate::mod_chunk_tickets::TransientTicket,
        footprint: crate::mod_chunk_tickets::TicketFootprint,
        forced: bool,
    ) -> bool {
        let chunk = ticket.chunk;
        let changed = if forced {
            self.mod_tickets
                .insert_transient_with_footprint(ticket, footprint)
        } else {
            self.mod_tickets.remove_transient(&ticket)
        };
        if self.settle(chunk) {
            self.rank_forced(chunk.0, chunk.1, chunk.0, chunk.1);
        }
        changed
    }
    /// [`Self::set_transient_forced`]'s hold for a ticket that the loader block at `loader`
    /// holds ([`crate::mod_chunk_tickets::CompactForced::loader`]). Released like any other.
    pub fn hold_transient_loader(
        &mut self,
        ticket: crate::mod_chunk_tickets::TransientTicket,
        footprint: crate::mod_chunk_tickets::TicketFootprint,
        loader: mod_api::ChunkLoader,
    ) -> bool {
        let chunk = ticket.chunk;
        let changed = self
            .mod_tickets
            .insert_transient_at(ticket, footprint, Some(loader));
        if self.settle(chunk) {
            self.rank_forced(chunk.0, chunk.1, chunk.0, chunk.1);
        }
        changed
    }
    /// Bring `forced` and `compact_forced` in line with who holds `chunk`: true
    /// when it just became forced. The one writer of both sets, which are kept
    /// by stored chunk, as `commanded` is: a mod's ticket may be placed at any
    /// alias of the chunk it holds.
    fn settle(&mut self, chunk: (i32, i32)) -> bool {
        let key = self.stored(chunk.0, chunk.1);
        let commanded = self.commanded.contains(&key);
        if let Some(mut compact) = compact_at_alias(&self.mod_tickets, &self.alias, key) {
            compact.also_vanilla |= commanded;
            self.compact_forced.insert(key, compact);
        } else {
            self.compact_forced.remove(&key);
        }
        if commanded || self.mod_holds(key.0, key.1) {
            self.forced.insert(key)
        } else {
            self.forced.remove(&key);
            false
        }
    }
    /// `ServerLevel.setChunkForced` over chunks `(x0, z0)..=(x1, z1)`, x then
    /// z: `each` hears whether each chunk changed in `/forceload`'s set. An
    /// add then ranks the area once for decoration (`forced_order`).
    pub fn set_forced_area(
        &mut self,
        (x0, z0): (i32, i32),
        (x1, z1): (i32, i32),
        forced: bool,
        mut each: impl FnMut(i32, i32, bool),
    ) {
        for x in x0..=x1 {
            for z in z0..=z1 {
                // Kept by stored chunk: an area may be named at any alias.
                let key = self.stored(x, z);
                let changed = if forced {
                    self.commanded.insert(key)
                } else {
                    self.commanded.remove(&key)
                };
                self.settle(key);
                each(x, z, changed);
            }
        }
        if forced {
            self.rank_forced(x0, z0, x1, z1);
        }
    }
    /// Rank the chunks `/forceload add` over chunks `(x0, z0)..=(x1, z1)`
    /// decorates in vanilla's order (`forced_order`), after every chunk
    /// ranked before.
    fn rank_forced(&mut self, x0: i32, z0: i32, x1: i32, z1: i32) {
        for (x, z) in horizon_world::worldgen::decoration_order::forced_order(x0, z0, x1, z1) {
            let (x, z) = self.stored(x, z);
            self.decoration_order.rank_or_append(x, z);
        }
    }
    /// Generate, light and keep the chunks of `band` (none: stop), and let
    /// go of what earlier bands held as it falls out of range. The chunks a
    /// band reaches are ranked for decoration row by row, as they first come
    /// within reach, so that a task decorates in the same order however its
    /// work is timed and shared among the workers.
    pub fn set_band(&mut self, band: Option<Band>) {
        if self.band == band {
            return;
        }
        self.band = band;
        self.generation_scan.exhausted = false;
        match band {
            Some(band) => self.rank_band(band),
            None => self.band_ranked = None,
        }
    }
    /// What holds up the columns `keys`, for a task that stopped advancing:
    /// how many are not loaded, loaded but unlit with a light job in flight,
    /// and unlit with none (those whose neighbours are all loaded are queued
    /// for light again).
    pub fn unstick_light(&mut self, world: &mut World, keys: &[(i32, i32)]) -> [usize; 3] {
        let mut counts = [0; 3];
        for &key in keys {
            if !world.chunks.contains_key(&key) {
                counts[0] += 1;
            } else if self.lit.contains(&key) {
            } else if self.lighting.contains_key(&key) {
                counts[1] += 1;
            } else {
                counts[2] += 1;
                if self.light_region::<3>(world, key.0, key.1).is_some()
                    || (-1..=1).any(|dz| {
                        (-1..=1).any(|dx| self.viewing.contains(&(key.0 + dx, key.1 + dz)))
                    })
                {
                    world.dirty_light.insert(key);
                }
            }
        }
        counts
    }
    /// Whether at least one finished worker job is waiting to be adopted.
    pub fn has_done(&self) -> bool {
        !self.deferred.is_empty() || self.shared.done.has_pending()
    }
    /// Wait up to `timeout` for a worker to finish a job; the next `update`
    /// takes it. A server pumps generation with this between its ticks.
    pub fn wait(&mut self, timeout: std::time::Duration) {
        if !self.deferred.is_empty() {
            return;
        }
        if let Some(done) = self.shared.done.recv_timeout(timeout) {
            self.deferred.push(done);
        }
    }
}
/// `ChunkTrackingView.isInViewDistance`: whether the column (x, z) is drawn
/// at this render distance around `center`, the camera's column
/// (`SectionOcclusionGraph.isInViewDistance`). Each axis gets a column of
/// slack, so this reaches past the circle of `radius` columns.
pub fn in_view_distance(center: (i32, i32), radius: i32, x: i32, z: i32) -> bool {
    let gap = |d: i32| i64::from((d.abs() - 1).max(0));
    let (dx, dz) = (gap(x - center.0), gap(z - center.1));
    dx * dx + dz * dz < i64::from(radius) * i64::from(radius)
}
/// How long a view's columns are waited for (`ViewArrival`): a server may never
/// fill it.
const VIEW_WAIT: std::time::Duration = std::time::Duration::from_secs(30);
/// Whether the columns of a view (centre, radius) have all arrived, as a client
/// sees them come: a server forgets the old view's columns, then sends the new
/// ones nearest first, so the view's outermost ones come last. Single player
/// joins its integrated server the same way, so `Streaming::busy` cannot see
/// what is not sent yet.
#[derive(Default)]
pub struct ViewArrival {
    view: ((i32, i32), i32),
    since: Option<std::time::Instant>,
    arrived: bool,
}
impl ViewArrival {
    /// Whether columns of `view` have yet to arrive (`has`): its outermost ones,
    /// at both ends of each of its rows and columns (`in_view_distance`). Once
    /// they have, false until the view changes; false too once it is no longer
    /// `recent`, and for a radius below 0 (no view).
    pub fn arriving(
        &mut self,
        view: ((i32, i32), i32),
        now: std::time::Instant,
        has: impl Fn((i32, i32)) -> bool,
    ) -> bool {
        if self.since.is_none() || view != self.view {
            (self.view, self.since, self.arrived) = (view, Some(now), false);
        }
        if self.arrived || view.1 < 0 || !self.recent(now) {
            return false;
        }
        let incomplete = self.arrival_incomplete(has);
        self.arrived = !incomplete;
        incomplete
    }

    /// Whether the tracked view still lacks a perimeter column, even after
    /// the UI stopped waiting or a level change cleared the columns.
    pub fn arrival_incomplete(&self, has: impl Fn((i32, i32)) -> bool) -> bool {
        let ((x, z), r) = self.view;
        if self.since.is_none() || r < 0 {
            return false;
        }
        !(-r..=r).all(|d| {
            // How far row (and column) `d` reaches: `in_view_distance` solved for it.
            let gap = i64::from((d.abs() - 1).max(0));
            let room = i64::from(r).pow(2) - gap * gap;
            room <= 0 || {
                let e = (room - 1).isqrt() as i32 + 1;
                // Both ends of row `d`, and of column `d`.
                [-e, e]
                    .into_iter()
                    .all(|e| has((x + d, z + e)) && has((x + e, z + d)))
            }
        })
    }
    /// Whether the view `arriving` was last given changed less than `VIEW_WAIT`
    /// ago: until then sections meshed are its terrain coming in, later an edit's.
    pub fn recent(&self, now: std::time::Instant) -> bool {
        self.since
            .is_some_and(|since| now.saturating_duration_since(since) < VIEW_WAIT)
    }
}
/// The rings around a `/forceload`ed chunk, in chunks. Vanilla's FORCED
/// ticket is level 31 (`ChunkMap.FORCED_TICKET_LEVEL`), the level rises one
/// per ring (`ChunkTracker.computeLevelFromNeighbor`), and the level picks
/// the column's status (`ChunkLevel.generationStatus`): full (33) two rings
/// out, features (34) at three, terrain (35) at four.
const FORCED_FULL_RING: i32 = 2;
const FORCED_FEATURES_RING: i32 = 3;
const FORCED_TERRAIN_RING: i32 = 4;
/// How far past the stored chunks an aliased level's areas reach (`Ranges::images`): the widest
/// view distance with the generation margins and rings past it.
const IMAGE_REACH: i32 = 48;

/// The compact footprints holding stored chunk `key`: with an alias, those of
/// the tickets placed at all of its aliases together.
fn compact_at_alias(
    tickets: &ModTickets,
    alias: &LevelAlias,
    key: (i32, i32),
) -> Option<crate::mod_chunk_tickets::CompactForced> {
    if !alias.is_some() {
        return tickets.compact_at(key);
    }
    use crate::mod_chunk_tickets::CenterLoader;
    let mut vanilla = false;
    let mut all: Option<crate::mod_chunk_tickets::CompactForced> = None;
    for (x, z) in tickets.chunks().filter(|&(x, z)| alias.chunk(x, z) == key) {
        let Some(compact) = tickets.compact_at((x, z)) else {
            vanilla = true;
            continue;
        };
        let all = all.get_or_insert_default();
        all.also_vanilla |= compact.also_vanilla;
        all.compact_1x1 |= compact.compact_1x1;
        all.compact_3x3 |= compact.compact_3x3;
        // The stored chunk's loaders stand at its own blocks, not at the alias's.
        all.loader = CenterLoader::preferred(all.loader, compact.loader.map(|l| l.stored(alias)));
    }
    if let Some(all) = &mut all {
        all.also_vanilla |= vanilla;
    }
    all
}
/// Whether one of `tickets` holds chunk (`x`, `z`): with an alias, a ticket placed at any alias
/// of the same stored chunk does.
fn mod_holds_at(tickets: &ModTickets, alias: &LevelAlias, x: i32, z: i32) -> bool {
    if !alias.is_some() {
        return tickets.holds((x, z));
    }
    let key = alias.chunk(x, z);
    tickets.chunks().any(|(cx, cz)| alias.chunk(cx, cz) == key)
}
/// No alias, for the ranges of a level without one.
#[cfg(test)]
static NO_ALIAS: LevelAlias = LevelAlias::NONE;
/// The areas kept loaded: circles around the player and `extra`, and forced chunks.
struct Ranges<'a> {
    /// The level's chunk alias. The areas are given at stored chunks, and a stored chunk counts
    /// as near one when an alias of it beside the stored ones is (`images`).
    alias: &'a LevelAlias,
    center: (i32, i32),
    radius: i32,
    extra: &'a [((i32, i32), i32)],
    forced: &'a HashSet<(i32, i32)>,
    /// `extra` indexed by a grid or buckets: coverage queries without a
    /// scan of every area.
    cover: Option<&'a ExtraCover>,
    /// The combined `forced` set by distance (`Streaming::forced_cover`), while it matches.
    forced_cover: Option<&'a ForcedCover>,
    band: Option<&'a Band>,
}
/// The chunks a pregeneration task (`/pregen`) wants lit now: rows `z0..=z1`
/// of the columns `x0..=x1`, those within `circle` (a centre and a radius in
/// chunks) when there is one. Like an extra area, it finishes its chunks and
/// the ring around them, so that its own chunks can be lit, and generation
/// reaches past that. A task moves it down a strip of columns a row at a
/// time, so each chunk is generated once and only the rows in flight stay
/// loaded.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Band {
    pub x0: i32,
    pub x1: i32,
    pub z0: i32,
    pub z1: i32,
    pub circle: Option<((i32, i32), i32)>,
}
impl Band {
    /// The same band moved `dx`, `dz` chunks.
    pub fn shift(&mut self, dx: i32, dz: i32) {
        self.x0 += dx;
        self.x1 += dx;
        self.z0 += dz;
        self.z1 += dz;
        if let Some(((cx, cz), _)) = &mut self.circle {
            *cx += dx;
            *cz += dz;
        }
    }
    /// Whether (x, z) lies within `margin` (Chebyshev) of one of the band's
    /// chunks: the square of side `2 * margin + 1` around it meets the
    /// rectangle at a point inside the circle.
    pub fn within(&self, x: i32, z: i32, margin: i32) -> bool {
        let (x0, x1) = (
            x.saturating_sub(margin).max(self.x0),
            x.saturating_add(margin).min(self.x1),
        );
        let (z0, z1) = (
            z.saturating_sub(margin).max(self.z0),
            z.saturating_add(margin).min(self.z1),
        );
        if x0 > x1 || z0 > z1 {
            return false;
        }
        self.circle.is_none_or(|((cx, cz), r)| {
            let dx = i64::from(cx.clamp(x0, x1)) - i64::from(cx);
            let dz = i64::from(cz.clamp(z0, z1)) - i64::from(cz);
            dx * dx + dz * dz <= i64::from(r) * i64::from(r)
        })
    }
    /// The band's chunks go after the players' (lower runs first), row by
    /// row, as the task wants them lit.
    fn priority(&self, x: i32, z: i32) -> i64 {
        AFTER_PLAYERS
            + (i64::from(z - self.z0 + 8).max(0) << 20)
            + i64::from(x - self.x0 + 8).max(0)
    }
}

/// For every column near the extra areas, how far it lies outside the
/// nearest one's square (Chebyshev distance less its radius; 0 inside). A server has an area per player, and streaming asks of every
/// loaded and wanted column whether one reaches it, several times a tick:
/// with fifty players, a scan of fifty squares per question.
///
/// Areas spread too far apart for that grid (players thousands of blocks from
/// each other) are found by the square of [`Self::BUCKET`] columns their centre
/// is in instead, which also answers which centre is nearest a column
/// (`Ranges::distance`, asked of every wanted column to rank it).
struct ExtraCover {
    extra: Vec<((i32, i32), i32)>,
    grid: Option<CoverGrid>,
    /// The indices in `extra` of the areas centred in each bucket.
    buckets: FxHashMap<(i32, i32), Vec<u32>>,
    /// The buckets' bounding box, inclusive: (x0, z0, x1, z1).
    bucket_box: (i32, i32, i32, i32),
    /// The largest radius in `extra`.
    radius: i32,
}
struct CoverGrid {
    x0: i32,
    z0: i32,
    width: u32,
    depth: u32,
    cells: Box<[i8]>,
}
impl ExtraCover {
    /// The largest margin the grid answers for; beyond it (and outside the
    /// grid) a column is further than that from every square.
    const REACH: i32 = 4;
    /// The largest grid, in columns (a mebibyte).
    const CELLS: u64 = 1 << 20;
    /// The side of a bucket, in columns.
    const BUCKET: i32 = 64;
    /// The farthest centre kept in buckets: far enough for any world border.
    const LIMIT: i32 = 1 << 26;
    fn matching<'a>(
        cover: &'a Option<ExtraCover>,
        extra: &[((i32, i32), i32)],
    ) -> Option<&'a ExtraCover> {
        cover.as_ref().filter(|c| c.extra == extra)
    }
    /// [`Self::matching`], told whether `cover` is known to match: the
    /// comparison reads every area, and `update` asks for each column it
    /// looks at (a server holds an area per player).
    fn current<'a>(
        cover: &'a Option<ExtraCover>,
        extra: &[((i32, i32), i32)],
        known: bool,
    ) -> Option<&'a ExtraCover> {
        if known {
            debug_assert!(cover.as_ref().is_none_or(|c| c.extra == extra));
            return cover.as_ref();
        }
        Self::matching(cover, extra)
    }
    /// Rebuild the coverage index if `extra` changed; none for one area or none
    /// (a scan is as quick).
    fn refresh(cover: &mut Option<ExtraCover>, extra: &[((i32, i32), i32)]) {
        if cover.as_ref().is_some_and(|c| c.extra == extra) {
            return;
        }
        *cover = Self::new(extra);
    }
    fn new(extra: &[((i32, i32), i32)]) -> Option<Self> {
        if extra.len() < 2
            || extra.iter().any(|&((x, z), r)| {
                !(0..=64).contains(&r) || x.abs() > Self::LIMIT || z.abs() > Self::LIMIT
            })
        {
            return None;
        }
        let mut buckets: FxHashMap<(i32, i32), Vec<u32>> = FxHashMap::default();
        let mut bucket_box = (i32::MAX, i32::MAX, i32::MIN, i32::MIN);
        for (i, &((x, z), _)) in extra.iter().enumerate() {
            let key = (x.div_euclid(Self::BUCKET), z.div_euclid(Self::BUCKET));
            buckets.entry(key).or_default().push(i as u32);
            bucket_box = (
                bucket_box.0.min(key.0),
                bucket_box.1.min(key.1),
                bucket_box.2.max(key.0),
                bucket_box.3.max(key.1),
            );
        }
        Some(Self {
            extra: extra.to_vec(),
            grid: CoverGrid::new(extra),
            buckets,
            bucket_box,
            radius: extra.iter().map(|&(_, r)| r).max().unwrap_or(0),
        })
    }
    /// Whether (x, z) is within `margin` of an area's square, for a
    /// `margin` up to `REACH`.
    fn within(&self, x: i32, z: i32, margin: i32) -> bool {
        if let Some(grid) = &self.grid {
            return grid.within(x, z, margin);
        }
        let reach = self.radius + margin;
        let (kx0, kx1) = (
            (x.saturating_sub(reach)).div_euclid(Self::BUCKET),
            (x.saturating_add(reach)).div_euclid(Self::BUCKET),
        );
        let (kz0, kz1) = (
            (z.saturating_sub(reach)).div_euclid(Self::BUCKET),
            (z.saturating_add(reach)).div_euclid(Self::BUCKET),
        );
        (kz0..=kz1).any(|kz| {
            (kx0..=kx1).any(|kx| {
                self.buckets.get(&(kx, kz)).is_some_and(|areas| {
                    areas.iter().any(|&i| {
                        let ((cx, cz), r) = self.extra[i as usize];
                        (i64::from(x) - i64::from(cx))
                            .abs()
                            .max((i64::from(z) - i64::from(cz)).abs())
                            <= i64::from(r + margin)
                    })
                })
            })
        })
    }
    /// The squared distance from (x, z) to the nearest area's centre.
    /// Buckets are searched ring by ring outwards: once the nearest found is
    /// no further than the next ring can be, the search stops.
    fn nearest_sq(&self, x: i32, z: i32) -> i64 {
        let d = |i: u32| {
            let (c, _) = self.extra[i as usize];
            let (dx, dz) = (i64::from(x) - i64::from(c.0), i64::from(z) - i64::from(c.1));
            dx * dx + dz * dz
        };
        let (qx, qz) = (x.div_euclid(Self::BUCKET), z.div_euclid(Self::BUCKET));
        let (x0, z0, x1, z1) = self.bucket_box;
        let last = (qx - x0)
            .abs()
            .max((qx - x1).abs())
            .max((qz - z0).abs())
            .max((qz - z1).abs());
        let mut best = i64::MAX;
        let mut looked = 0usize;
        for ring in 0..=last {
            let mut look = |kx: i32, kz: i32| {
                looked += 1;
                if let Some(areas) = self.buckets.get(&(kx, kz)) {
                    best = areas.iter().map(|&i| d(i)).fold(best, i64::min);
                }
            };
            if ring == 0 {
                look(qx, qz);
            } else {
                for k in -ring..=ring {
                    look(qx + k, qz - ring);
                    look(qx + k, qz + ring);
                }
                for k in 1 - ring..ring {
                    look(qx - ring, qz + k);
                    look(qx + ring, qz + k);
                }
            }
            // Every centre in a further ring is more than `ring` buckets away
            // on one axis.
            let bound = i64::from(ring) * i64::from(Self::BUCKET);
            if best <= bound * bound {
                break;
            }
            // Far from every area: a scan costs less than more empty rings.
            if looked > self.extra.len() * 4 {
                return (0..self.extra.len() as u32).map(d).fold(best, i64::min);
            }
        }
        best
    }
}
impl CoverGrid {
    /// None for areas too far apart for [`ExtraCover::CELLS`].
    fn new(extra: &[((i32, i32), i32)]) -> Option<Self> {
        let k = i64::from(ExtraCover::REACH);
        let (mut x0, mut z0, mut x1, mut z1) = (i64::MAX, i64::MAX, i64::MIN, i64::MIN);
        for &((x, z), r) in extra {
            let (x, z, r) = (i64::from(x), i64::from(z), i64::from(r) + k);
            (x0, z0, x1, z1) = (x0.min(x - r), z0.min(z - r), x1.max(x + r), z1.max(z + r));
        }
        let (width, depth) = ((x1 - x0 + 1) as u64, (z1 - z0 + 1) as u64);
        if width * depth > ExtraCover::CELLS {
            return None;
        }
        let (x0, z0, width, depth) = (x0 as i32, z0 as i32, width as u32, depth as u32);
        let mut cells =
            vec![(ExtraCover::REACH + 1) as i8; (width * depth) as usize].into_boxed_slice();
        // Inside a square counts as 0: no margin asked for is below it. Each
        // row of a square is a run of one value with a slope at either end.
        let lower = |run: &mut [i8], v: i8| run.iter_mut().for_each(|c| *c = (*c).min(v));
        for &((cx, cz), r) in extra {
            let reach = r + ExtraCover::REACH;
            for dz in -reach..=reach {
                let start = (cz + dz - z0) as usize * width as usize + (cx - x0) as usize;
                let row = &mut cells[start - reach as usize..=start + reach as usize];
                let flat = dz.abs().max(r);
                let centre = reach as usize;
                lower(
                    &mut row[centre - flat as usize..=centre + flat as usize],
                    (flat - r) as i8,
                );
                for d in flat + 1..=reach {
                    let v = (d - r) as i8;
                    lower(&mut row[centre - d as usize..=centre - d as usize], v);
                    lower(&mut row[centre + d as usize..=centre + d as usize], v);
                }
            }
        }
        Some(Self {
            x0,
            z0,
            width,
            depth,
            cells,
        })
    }
    fn within(&self, x: i32, z: i32, margin: i32) -> bool {
        let (dx, dz) = (
            x.wrapping_sub(self.x0) as u32,
            z.wrapping_sub(self.z0) as u32,
        );
        dx < self.width
            && dz < self.depth
            && i32::from(self.cells[(dz * self.width + dx) as usize]) <= margin
    }
}
impl Ranges<'_> {
    /// `distance`, or the band's nearer priority close to it.
    fn priority(&self, x: i32, z: i32) -> i64 {
        let own = self.distance(x, z);
        match (self.band, self.band_image(x, z, 4)) {
            (Some(band), Some((x, z))) => own.min(band.priority(x, z)),
            _ => own,
        }
    }
    fn player_distance(&self, x: i32, z: i32) -> i64 {
        let d = |c: (i32, i32)| {
            let (dx, dz) = (i64::from(x - c.0), i64::from(z - c.1));
            dx * dx + dz * dz
        };
        let main = (self.radius >= 0).then(|| d(self.center));
        if let Some(cover) = self.cover {
            let extra = cover.nearest_sq(x, z);
            return main.map_or(extra, |m| m.min(extra));
        }
        let extra = self.extra.iter().map(|(c, _)| d(*c)).min();
        match (main, extra) {
            (Some(m), Some(e)) => m.min(e),
            (Some(m), None) => m,
            (None, Some(e)) => e,
            (None, None) => d(self.center),
        }
    }

    /// How far past the view distance chunks are generated, and how far around
    /// a finished chunk (`near_finished`): decorated chunks need their
    /// neighbours generated too.
    fn margins(decorates: bool) -> (i32, i32) {
        if decorates { (3, 2) } else { (1, 1) }
    }
    /// Chunks generation asks for: loaded from the save, or generated as protos.
    fn requested(&self, x: i32, z: i32, decorates: bool) -> bool {
        let (margin, reach) = Self::margins(decorates);
        self.in_range(x, z, margin) || self.near_finished(x, z, reach)
    }
    /// Finished columns kept when they arrive: within two of the view distance
    /// or next to a finished chunk, and every column generation asked for (a
    /// saved one loads finished; dropping it had it asked for and loaded again
    /// every frame).
    fn chunk_kept(&self, x: i32, z: i32, decorates: bool) -> bool {
        self.in_range(x, z, 2) || self.near_finished(x, z, 1) || self.requested(x, z, decorates)
    }
    /// Columns unloaded: past every column kept.
    fn unloaded(&self, x: i32, z: i32, decorates: bool) -> bool {
        !self.in_range(x, z, 3) && !self.near_finished(x, z, Self::margins(decorates).1)
    }
    /// Whether a chunk finished here (`in_range(_, _, 1)`) lies within `reach`
    /// chunks of (x, z) on both axes: its decoration needs its 3x3 neighbours
    /// decorated, which need their own 3x3 neighbours generated. The ranges are
    /// circles, so a fixed margin alone misses the corners of those squares
    /// (render distance 2 never finished the chunks next to the player).
    fn near_finished(&self, x: i32, z: i32, reach: i32) -> bool {
        self.images(x, z)
            .any(|(x, z)| self.near_finished_flat(x, z, reach))
    }
    /// The stored chunk chunk (`x`, `z`) names: itself, without an alias.
    fn stored(&self, x: i32, z: i32) -> (i32, i32) {
        self.alias.chunk(x, z)
    }
    /// The positions of stored chunk (`x`, `z`) an area at stored chunks can be near: itself, and
    /// on an aliased level its aliases within [`IMAGE_REACH`] of a stored chunk.
    fn images(&self, x: i32, z: i32) -> impl Iterator<Item = (i32, i32)> {
        let mut images: SmallVec<[(i32, i32); 4]> = smallvec::smallvec![(x, z)];
        self.alias
            .aliases_near(x, z, IMAGE_REACH, |at| images.push(at));
        images.into_iter()
    }
    fn near_finished_flat(&self, x: i32, z: i32, reach: i32) -> bool {
        let gap = |d: i32| i64::from((d.abs() - reach).max(0));
        let (dx, dz) = (gap(x - self.center.0), gap(z - self.center.1));
        let r = i64::from(self.radius + 1);
        // The extra areas are squares: their finished square grown by `reach`.
        (self.radius >= 0 && dx * dx + dz * dz <= r * r)
            || self.in_extra(x, z, 1 + reach)
            || self.in_band(x, z, 1 + reach)
    }
    fn in_range(&self, x: i32, z: i32, margin: i32) -> bool {
        self.images(x, z)
            .any(|(x, z)| self.in_range_flat(x, z, margin))
    }
    fn in_range_flat(&self, x: i32, z: i32, margin: i32) -> bool {
        self.in_main_range(x, z, margin)
            || self.in_extra(x, z, margin)
            || self.in_band(x, z, margin)
    }
    /// Within `margin` of the pregeneration band, at any position naming stored chunk (`x`, `z`).
    fn in_band(&self, x: i32, z: i32, margin: i32) -> bool {
        self.band_image(x, z, margin).is_some()
    }
    /// The position naming stored chunk (`x`, `z`) within `margin` of the pregeneration band:
    /// itself, or an alias. A band can reach much farther past the stored chunks than
    /// [`IMAGE_REACH`] (a wide square or circle across an aliased edge), so its aliases are asked
    /// out to the band's far edge.
    fn band_image(&self, x: i32, z: i32, margin: i32) -> Option<(i32, i32)> {
        let band = self.band?;
        if band.within(x, z, margin) {
            return Some((x, z));
        }
        if !self.alias.is_some() {
            return None;
        }
        let reach = [band.x0, band.x1, band.z0, band.z1]
            .into_iter()
            .map(|v| v.unsigned_abs())
            .max()
            .unwrap_or(0)
            .saturating_add(margin.unsigned_abs())
            .min(i32::MAX as u32) as i32;
        let mut image = None;
        self.alias.aliases_near(x, z, reach, |(ax, az)| {
            if image.is_none() && band.within(ax, az, margin) {
                image = Some((ax, az));
            }
        });
        image
    }
    /// Within `margin` of an extra area's square (Chebyshev distance, as
    /// vanilla's ticket levels spread).
    fn in_extra(&self, x: i32, z: i32, margin: i32) -> bool {
        if let Some(cover) = self.cover
            && (0..=ExtraCover::REACH).contains(&margin)
        {
            return cover.within(x, z, margin);
        }
        self.extra
            .iter()
            .any(|&(c, radius)| (x - c.0).abs().max((z - c.1).abs()) <= radius + margin)
    }
    /// The columns meshed for drawing: those vanilla draws around the
    /// player (`in_view_distance`), and forced ones.
    fn in_view(&self, x: i32, z: i32) -> bool {
        self.images(x, z).any(|(x, z)| {
            in_view_distance(self.center, self.radius, x, z) || self.forced.contains(&(x, z))
        })
    }
    fn in_main_range(&self, x: i32, z: i32, margin: i32) -> bool {
        let r = i64::from(self.radius + margin);
        let (dx, dz) = (i64::from(x - self.center.0), i64::from(z - self.center.1));
        if self.radius >= 0 && dx * dx + dz * dz <= r * r {
            return true;
        }
        self.near_forced(x, z, margin)
    }
}
impl Drop for Streaming {
    fn drop(&mut self) {
        self.abort_generation();
        // Saves in flight hold proto chunks nothing else would save.
        let deadline = std::time::Instant::now() + std::time::Duration::from_secs(30);
        while self.saving > 0 && !self.crash_stopping() {
            let now = std::time::Instant::now();
            if now >= deadline {
                break;
            }
            let left = deadline.saturating_duration_since(now);
            // `wait` may already have taken a save completion out of the mailbox.
            // No update will adopt it after this, and the worker won't send it twice.
            let done = self
                .deferred
                .pop()
                .or_else(|| self.shared.done.recv_timeout(left.min(CRASH_POLL)));
            if let Some(Done::Saved(_)) = done {
                self.saving -= 1;
            }
        }
        // `jobs` leaves the pool after this, once its running jobs are
        // done; the jobs still queued go with the queue.
    }
}
/// Frees the shared light scratch pool when a streamer is gone. Nobody calls
/// `all_idle` for it again, so the pool would keep its full height buffers
/// into the title screen (#19332); the next world's jobs build them again.
struct ReleaseLightScratch;
impl Drop for ReleaseLightScratch {
    fn drop(&mut self) {
        crate::light::release_scratch();
    }
}
/// Let the integrated server generate and light the view's edge before the
/// extra meshes on the shared workers. Keep each job's original bias and ask
/// for a re-rank next update so the extra work cannot starve while stationary.
fn lower_extra_mesh_priority(batch: &mut [Queued], usual: usize) -> bool {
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
fn rank_again(queue: &mut BinaryHeap<Queued>, distance: impl Fn(i32, i32) -> i64) {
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
fn release_columns(queue: &mut JobQueue, gone: &FxHashSet<(i32, i32)>) -> usize {
    if gone.is_empty() {
        return 0;
    }
    let before = queue.pending.len();
    queue.retain(|job| job.at.is_none() || job.columns().any(|at| !gone.contains(&at)));
    before - queue.pending.len()
}
/// What `keep_unchanged_sections` found changed.
#[derive(Debug, Default, PartialEq)]
struct Resent {
    /// Any section's blocks changed (in a way light or the mesher sees).
    blocks: bool,
    /// The sections whose blocks did not change but whose biomes did.
    biomes: Vec<usize>,
    /// The sections whose blocks did not change but whose light the packet changes.
    light: Vec<usize>,
}
/// `new`, a resident column `old` sent again, takes `old`'s sections whose
/// blocks it holds unchanged, with `new`'s biomes and light; the sections whose blocks
/// changed keep `old`'s light (until lit again) and their cells' classes go in
/// `cells`.
fn keep_unchanged_sections(
    old: &Chunk,
    new: &mut Chunk,
    cells: &mut crate::light::LightChanges,
) -> Resent {
    let (mut a, mut b) = (Box::new([0u32; 4096]), Box::new([0u32; 4096]));
    let mut out = Resent::default();
    let (x, z) = (new.x, new.z);
    for s in 0..new.sections.len().min(old.sections.len()) {
        // (sections stored alike hold the same blocks: most of a column sent again, found without unpacking)
        let same = old.sections[s].blocks.same_storage(&new.sections[s].blocks) || {
            old.sections[s].unpack(&mut a);
            new.sections[s].unpack(&mut b);
            let classes = crate::light::LightChanges::classes_differing(&a, &b);
            if classes != 0 {
                cells.add((x, s as i32, z), classes);
            }
            classes == 0
        };
        if !same {
            out.blocks = true;
            continue;
        }
        let biomes = new.sections[s].biomes.clone();
        let changed = !same_values(&old.sections[s].biomes, &biomes);
        let light = (!same_light(&old.sections[s].light, &new.sections[s].light))
            .then(|| new.sections[s].light.clone());
        new.sections[s] = old.sections[s].clone();
        if changed {
            Arc::make_mut(&mut new.sections[s]).biomes = biomes;
            out.biomes.push(s);
        }
        if let Some(light) = light {
            Arc::make_mut(&mut new.sections[s]).light = light;
            out.light.push(s);
        }
    }
    out
}
/// Takes the server's new `chunk` over the resident column `old`: the sections
/// whose blocks did not change keep `old`'s (with `chunk`'s biomes and light),
/// and the sections whose blocks changed remesh. `relight` says the packet's
/// light is from before the server's relight (a Horizon server's bulk edit), so
/// the column and its neighbours are lit here; another server's packet already
/// carries the light vanilla applies, so no light job is queued for it.
fn take_resent_column(
    world: &mut World,
    key: (i32, i32),
    old: &Chunk,
    mut chunk: Chunk,
    relight: bool,
) {
    // The cells whose blocks changed, by section: they remesh with the neighbours within a block of them (as
    // vanilla's `setBlocksDirty`), not every section round each section changed (which, for the few blocks a
    // section often changes in a bulk edit, is mostly sections that did not).
    let mut cells = crate::light::LightChanges::default();
    cells.keyed(world.layout());
    let kept = keep_unchanged_sections(old, &mut chunk, &mut cells);
    chunk.light_loaded = old.light_loaded;
    chunk.lit = true;
    world.chunks.insert(key, Arc::new(chunk));
    world.revision = world.revision.wrapping_add(1);
    // A section with new biomes and the same blocks remeshes now (its tint), with its neighbours, whose tint
    // blends across the border: above and below too, as a block's tint can sample the biome quart of the
    // section next to it (`BiomeManager.getBiome`'s zoom reaches a quart beyond the block).
    Streaming::light_updated(world, key.0, key.1, &kept.biomes);
    // A section with the same blocks and new light takes the packet's light (vanilla's
    // `handleLevelChunkWithLight` always applies it) and remeshes as a light update would.
    Streaming::light_updated(world, key.0, key.1, &kept.light);
    if !kept.blocks {
        return;
    }
    if relight {
        for dz in -1..=1 {
            for dx in -1..=1 {
                world
                    .dirty_light
                    .insert(world.chunks.canonical((key.0 + dx, key.1 + dz)));
            }
        }
    }
    cells.dirty_sections(|section| {
        world.dirty_sections.insert(section);
    });
}

/// Whether two sections' packed light (4,096 cells) holds the same values.
fn same_light(a: &crate::chunk::Light, b: &crate::chunk::Light) -> bool {
    a.same_as(b)
}
/// Whether two biome containers hold the same values: 64 quart cells through 26.3, or a biome
/// per block (4,096 cells) from a 26.4 server. Containers of different resolutions differ.
fn same_values(
    a: &horizon_core::paletted::PalettedContainer,
    b: &horizon_core::paletted::PalettedContainer,
) -> bool {
    // (a one-value container stores nothing, so two of different resolutions would look alike)
    let cells = a.strategy().entries();
    if cells != b.strategy().entries() {
        return false;
    }
    if a.same_storage(b) {
        return true;
    }
    let (mut x, mut y) = (Box::new([0u32; 4096]), Box::new([0u32; 4096]));
    a.unpack(&mut x[..cells]);
    b.unpack(&mut y[..cells]);
    x[..cells] == y[..cells]
}

/// The most changed blocks one frame relights itself (`Streaming::relight_edits`): a 16^3
/// section's worth. Past it, the columns are lit again whole on the workers.
const INLINE_RELIGHT_MAX: usize = 4096;

/// The slowest rate `Streaming::update` comes at while the game keeps up, which
/// the generation, decoration and light jobs kept in flight per worker are
/// sized for: a server updates each level once a tick (`MinecraftServer`'s
/// 50 ms), and more often while `pump_chunks` fills the tick's slack (each time
/// a job finishes, 5 ms apart at most); a window updates once a frame.
const UPDATE_PERIOD: std::time::Duration = std::time::Duration::from_millis(50);

/// Whether a mesh job may be admitted for the current in-flight work: cold
/// (no mesh timing estimate yet) and an empty workload (no job in flight yet,
/// so an oversized first job always runs) admit, otherwise the in-flight jobs
/// plus this candidate may take at most half a 20 Hz tick per worker (25 ms
/// each) before more is queued.
fn mesh_admission_fits(in_flight: usize, estimate: Option<u64>, workers: usize) -> bool {
    let Some(estimate) = estimate else {
        return true;
    };
    if in_flight == 0 {
        return true;
    }
    ((in_flight as u128) + 1).saturating_mul(estimate as u128)
        <= (workers as u128).saturating_mul(25_000_000)
}

/// The most update periods' worth of jobs one update keeps in flight
/// (`in_flight_scale`). Ticks up to 400 ms (2.5 a second; the spread bench of
/// #11755 warmed up at 195 ms) keep their workers fed, and the update after a
/// long stall (an autosave, a level that was not ticked) queues no more than
/// eight times the usual jobs. A job holds little beside what the area keeps
/// anyway: a generation its column, until its proto chunk comes back for
/// `protos`; a decoration the nine proto chunks it takes out of `protos`, moved,
/// not copied; a light job its 3x3 snapshot of shared columns (one the world
/// changes meanwhile is copied, its sections only as they change), then its
/// column's light layers, 100 KiB at most.
const MAX_IN_FLIGHT_SCALE: usize = 8;

/// How many update periods' worth of generation, decoration and light jobs to
/// keep in flight after `gap` since the previous update: whole periods, rounded,
/// from 1 to [`MAX_IN_FLIGHT_SCALE`]. Updates up to half a period late keep the
/// usual caps.
fn in_flight_scale(gap: std::time::Duration, period: std::time::Duration) -> usize {
    let period = period.as_nanos().max(1);
    let periods = (gap.as_nanos() + period / 2) / period;
    periods.clamp(1, MAX_IN_FLIGHT_SCALE as u128) as usize
}

/// Share the ready edge over at most six milliseconds. Long frames drain
/// everything, as does the first update at the deadline even under continuous
/// arrivals. A wave always makes progress, including on a sub-microsecond gap.
fn edge_wave_limit(ready: usize, gap: std::time::Duration, age: std::time::Duration) -> usize {
    let left = std::time::Duration::from_millis(6).saturating_sub(age);
    let frames = (left.as_micros() / gap.as_micros().max(1)).clamp(1, 12) as usize;
    ready.div_ceil(frames)
}

/// Splits edits at `positions` into the columns to light again whole and the
/// edits to relight in place. An edited column is lit whole with its
/// neighbours (light reaches 15 blocks, never past the next column) when all
/// nine are `ready` to be lit whole; otherwise its edits stay in place.
fn whole_relight_columns(
    positions: Vec<(i32, i32, i32)>,
    ready: impl Fn(i32, i32) -> bool,
) -> (FxHashSet<(i32, i32)>, Vec<(i32, i32, i32)>) {
    let around =
        |(x, z): (i32, i32)| (-1..=1).flat_map(move |dz| (-1..=1).map(move |dx| (x + dx, z + dz)));
    let touched: FxHashSet<(i32, i32)> = positions
        .iter()
        .map(|&(x, _, z)| (x >> 4, z >> 4))
        .collect();
    let whole: FxHashSet<(i32, i32)> = touched
        .into_iter()
        .filter(|&column| around(column).all(|(x, z)| ready(x, z)))
        .collect();
    let columns = whole.iter().flat_map(|&column| around(column)).collect();
    let inline = positions
        .into_iter()
        .filter(|&(x, _, z)| !whole.contains(&(x >> 4, z >> 4)))
        .collect();
    (columns, inline)
}

/// Drops the pending sections (`meshing`, `compile_started`, `waiting`) of
/// the `gone` columns: one pass over each store when that is cheaper than a
/// lookup per section of every column (a far teleport at render distance 32
/// forgets ~3,700 columns, 1.7 ms of lookups), else by key.
fn forget_pending_sections(
    meshing: &mut FxHashMap<(i32, i32, i32), u64>,
    compile_started: &mut SectionMap<u64>,
    waiting: &mut FxHashMap<(i32, i32), SectionMask>,
    gone: &FxHashSet<(i32, i32)>,
    sections: i32,
    mut cancel: impl FnMut(u64),
) {
    // One pass over a store, or a lookup in it for each key: whichever is shorter.
    if gone.len().saturating_mul(sections.max(0) as usize) > meshing.len() {
        meshing.retain(|&(x, _, z), seq| {
            let keep = !gone.contains(&(x, z));
            if !keep {
                cancel(*seq);
            }
            keep
        });
    } else {
        for &(x, z) in gone {
            for sy in 0..sections {
                if let Some(seq) = meshing.remove(&(x, sy, z)) {
                    cancel(seq);
                }
            }
        }
    }
    if gone.len() > compile_started.column_count() + waiting.len() {
        compile_started.retain_columns(|column| !gone.contains(&column));
        waiting.retain(|key, _| !gone.contains(key));
    } else {
        for &column in gone {
            compile_started.remove_column(column);
            waiting.remove(&column);
        }
    }
}

/// What a finished decoration region puts back: `(key, proto)` for every
/// region proto chunk that holds a column, and the keys whose generation
/// failed. A failed proto chunk (`ChunkGenerator::generated`) never goes back
/// into the map, so it can be neither finished (the empty column of a failed
/// generation) nor saved. The region around one was not decorated —
/// `ChunkGenerator::decorate` leaves it alone when one is missing — so its
/// centre is not marked decorated either, and the column is asked for again.
fn keep_decorated(
    region: [Proto; 9],
    center: (i32, i32),
    finals: &[usize],
    generated: &dyn Fn(&Proto) -> bool,
) -> (Vec<((i32, i32), Proto)>, Vec<(i32, i32)>) {
    let mut kept = Vec::new();
    let mut failed = Vec::new();
    for (i, proto) in region.into_iter().enumerate() {
        // A final chunk keeps its own chunk: only what decoration wrote into it
        // goes there.
        if finals.contains(&i) {
            continue;
        }
        let key = (center.0 + (i % 3) as i32 - 1, center.1 + (i / 3) as i32 - 1);
        if generated(&proto) {
            kept.push((key, proto));
        } else {
            failed.push(key);
        }
    }
    (kept, failed)
}

/// Whether a failed generation stops the forced load at `(x, z)`: its own, or
/// one the column needs before it can tick. Finishing needs the 3x3 around it
/// decorated, and a decorated neighbour needs its own 3x3 generated, so with
/// decoration a failure two chunks out stops the column too. Only the sweep
/// clears a failure mark, and the load barrier runs no sweep: waiting again
/// would never end.
fn blocked_by_a_failed_generation(
    failed: &FxHashSet<(i32, i32)>,
    world: &World,
    decorates: bool,
    x: i32,
    z: i32,
) -> bool {
    let reach = if decorates { 2 } else { 1 };
    failed.iter().any(|&(fx, fz)| {
        (fx - x).abs().max((fz - z).abs()) <= reach && !world.chunks.contains_key(&(fx, fz))
    })
}

/// Whether a failed generation stops a missing column within `reach` of `(x, z)`.
fn area_blocked_by_a_failed_generation(
    failed: &FxHashSet<(i32, i32)>,
    world: &World,
    decorates: bool,
    (x, z): (i32, i32),
    reach: i32,
) -> bool {
    !failed.is_empty()
        && (z - reach..=z + reach).any(|z| {
            (x - reach..=x + reach).any(|x| {
                !world.chunks.contains_key(&(x, z))
                    && blocked_by_a_failed_generation(failed, world, decorates, x, z)
            })
        })
}

/// Orders dirty section indices of a column so the visible surface section
/// (highest non-air section) and its immediate neighbours mesh first, before
/// deep underground caves and empty sky sections. Returns how many indices were
/// written into `out`.
fn order_column_sections(
    sections: SectionMask,
    center: Option<&Chunk>,
    air: u32,
    out: &mut [i32; SectionMask::CAPACITY],
) -> usize {
    let mut count = 0usize;
    for sy in sections.iter() {
        out[count] = sy as i32;
        count += 1;
    }
    if count > 1
        && let Some(chunk) = center
        && let Some(surface) = chunk.sections.iter().rposition(|s| !s.is_uniform(air))
    {
        let surface = surface as i32;
        out[..count].sort_unstable_by_key(|&sy| ((sy - surface).abs(), sy));
    }
    count
}

/// The mod block entity data of the 3x3 columns around (`x`, `z`), snapshotted for a mesh job
/// (`BlockAndTintGetter::model_data`); empty when neither a section geometry renderer nor a
/// custom tint source is registered, so a world without one pays nothing per job. The reserved
/// saved-compound keys (`id`, `x`, `y`, `z`, `Items`) are left out, as the fields contract
/// states, even when a server update tag carried them into the stored compound.
pub(super) fn model_data_snapshot(world: &World, x: i32, z: i32) -> Arc<ModelData> {
    if (!crate::mesher::has_section_geometry() && !crate::mesher::has_custom_block_tint_sources())
        || !world.block_entities.has_mods()
    {
        return Arc::from([]);
    }
    let mut out = Vec::new();
    for dz in -1..=1 {
        for dx in -1..=1 {
            for pos in world.block_entities.mods_in((x + dx, z + dz)) {
                if let Some(BlockEntity::Mod(entity)) = world.block_entities.get(pos) {
                    let mut nbt = entity.nbt.clone();
                    for key in ["id", "x", "y", "z", "Items"] {
                        nbt.remove(&horizon_core::nbt::JavaString::from(key));
                    }
                    out.push(([pos.0, pos.1, pos.2], Arc::new(nbt)));
                }
            }
        }
    }
    out.into()
}

/// Makes the mesh jobs of up to `room` dirty sections from the nearest
/// candidate columns, into `jobs` for the caller to queue: none of it needs the
/// queue's lock. Enforces the section budget inside each column's section loop
/// and re-marks any unsubmitted sections dirty so no section is lost after
/// `take_column`. Returns how many jobs it made and how many sections it
/// resolved inline.
///
/// A section whose centre column section is uniform air gets the mesh a
/// worker would send for it — the empty [`SectionMesh::default`] the mesher
/// returns for uniform air — without a job, when `skip_all_air` (the caller
/// clears it when mod section geometry could add quads to that mesh). The
/// empty mesh is appended to `uploads` like a finished job's: uploading it
/// is what releases a section's previously uploaded mesh, so a section that
/// became all-air loses its stale geometry instead of keeping it. Resolving
/// also takes the section out of `meshing` (a queued job is then skipped, and
/// an already-running job's result is dropped) and records its
/// compile start, as a finished job's acceptance does. Resolved sections
/// spend none of `room`: no worker slot, queue lock or wake-up is spent on a
/// mesh that draws nothing (#17408).
fn submit_mesh_candidates(
    world: &mut World,
    candidates: &mut Vec<(i64, i32, i32, SectionMask)>,
    room: usize,
    workers: usize,
    in_flight_jobs: usize,
    settings: &MeshSettings,
    meshed: &mut FxHashSet<(i32, i32)>,
    deferral: &mut deferred::Deferral,
    meshing: &mut FxHashMap<(i32, i32, i32), u64>,
    mut cancel: impl FnMut(u64),
    skip_all_air: bool,
    compile_started: &mut SectionMap<u64>,
    uploads: &mut Vec<((i32, i32, i32), SectionMesh)>,
    sequence: &mut u64,
    order: &mut u64,
    split_region: &mut Option<((i32, i32), Arc<DrawnRegion>)>,
    jobs: &mut Vec<Queued>,
) -> (usize, usize) {
    if room == 0 || candidates.is_empty() {
        return (0, 0);
    }
    // `room` is a section budget, while `candidates` holds columns (each
    // up to 24 sections). Bound selection to at most `room` columns, then
    // stop submitting once `remaining` sections are filled so we never
    // queue thousands of sections and pin hundreds of 3x3 `Region` snapshots
    // in a single frame.
    nearest_first(candidates, room);
    let air = world.air.0;
    let mut remaining = room;
    let mut submitted = 0usize;
    let mut resolved = 0usize;
    let mut in_flight = in_flight_jobs;
    let mut order_buf = [0i32; SectionMask::CAPACITY];
    for &(dist, x, z, sections) in &*candidates {
        if remaining == 0 {
            break;
        }
        let region = split_region
            .take_if(|(column, _)| *column == (x, z))
            .map(|(_, region)| region)
            .filter(|region| region.still_current(world, x, z));
        let Some(region) = region.or_else(|| Streaming::region(world, x, z)) else {
            continue;
        };
        let model_data = model_data_snapshot(world, x, z);
        world.dirty_sections.take_column(x, z);
        let count = order_column_sections(sections, region.stored_center(), air, &mut order_buf);
        if count == 0 {
            continue;
        }
        // The centre sections a worker would mesh in full: uniform air is
        // resolved below instead, so it neither spends `room` nor keeps the
        // column from counting as meshed once the rest is submitted.
        let center = region.stored_center();
        let bottom = world.bottom_y();
        let is_air = |sy: i32| {
            skip_all_air
                && !region.has_ghosts_at(bottom + sy * 16)
                && center.is_some_and(|c| {
                    c.sections
                        .get(sy as usize)
                        .is_some_and(|s| s.is_uniform(air))
                })
        };
        let job_count = order_buf[..count].iter().filter(|&&sy| !is_air(sy)).count();
        let all_fit = job_count <= remaining;
        let first = !meshed.contains(&(x, z));
        let bias = if first { 2 } else { 0 };
        let priority = dist * 4 + bias;
        let mut leftover = SectionMask::EMPTY;
        let mut gated = false;
        for &sy in &order_buf[..count] {
            if gated {
                leftover.insert(sy as usize);
                continue;
            }
            if is_air(sy) {
                if let Some(seq) = meshing.remove(&(x, sy, z)) {
                    cancel(seq);
                    in_flight = in_flight.saturating_sub(1);
                }
                *sequence += 1;
                compile_started.insert((x, sy, z), *sequence);
                uploads.push(((x, sy, z), SectionMesh::default()));
                resolved += 1;
                continue;
            }
            if remaining == 0 {
                leftover.insert(sy as usize);
                continue;
            }
            if !mesh_admission_fits(in_flight + submitted, job_stats::ewma_nanos(5), workers) {
                gated = true;
                leftover.insert(sy as usize);
                continue;
            }
            *sequence += 1;
            *order += 1;
            if let Some(seq) = meshing.insert((x, sy, z), *sequence) {
                cancel(seq);
            }
            jobs.push(Queued {
                priority,
                at: Some((x, z)),
                bias,
                order: *order,
                job: Job::Mesh(
                    x,
                    sy,
                    z,
                    region.clone(),
                    model_data.clone(),
                    *sequence,
                    MeshSettings {
                        defer: deferral.job(x, sy, z),
                        ..settings.clone()
                    },
                ),
            });
            submitted += 1;
            remaining -= 1;
        }
        if all_fit && !gated {
            meshed.insert((x, z));
        }
        if !leftover.is_empty() {
            world.dirty_sections.insert_column_mask((x, z), leftover);
            if region.has_ghosts() {
                *split_region = Some(((x, z), region));
            }
        }
        if gated {
            break;
        }
    }
    (submitted, resolved)
}

/// Drop unsaved far proto chunks and clear their `decorated` markers when they
/// are neither finishing nor resident, returning those that must be saved first.
fn drop_unsaved_protos(
    far: Vec<(i32, i32)>,
    written: &mut FxHashSet<(i32, i32)>,
    protos: &mut FxHashMap<(i32, i32), Option<Proto>>,
    light_views: &mut FxHashMap<(i32, i32), Arc<Chunk>>,
    decorated: &mut FxHashSet<(i32, i32)>,
    finishing: &FxHashSet<(i32, i32)>,
    world: &World,
) -> Vec<(i32, i32)> {
    let mut to_save = Vec::new();
    for key in far {
        if written.remove(&key) {
            to_save.push(key);
        } else {
            protos.remove(&key);
            light_views.remove(&key);
            if !finishing.contains(&key) && !world.chunks.contains_key(&key) {
                decorated.remove(&key);
            }
        }
    }
    to_save
}

/// Takes the marks of the written proto chunks a save can check out now. One that a job holds
/// (`None`) keeps its mark for the next save: a light view gives its chunk back without marking
/// it, so a mark taken here would be lost, and the chunk dropped unsaved with what its neighbours'
/// decoration put into it.
fn take_free(
    written: &mut FxHashSet<(i32, i32)>,
    protos: &FxHashMap<(i32, i32), Option<Proto>>,
) -> Vec<(i32, i32)> {
    let (held, free): (Vec<_>, Vec<_>) =
        (written.drain()).partition(|key| matches!(protos.get(key), Some(None)));
    written.extend(held);
    free
}

/// Take save ownership before dispatch, so no generation job can mutate the view.
fn checkout_protos(
    protos: &mut FxHashMap<(i32, i32), Option<Proto>>,
    light_views: &mut FxHashMap<(i32, i32), Arc<Chunk>>,
    keys: impl IntoIterator<Item = (i32, i32)>,
) -> Vec<ProtoSave> {
    keys.into_iter()
        .filter_map(|pos| {
            let proto = protos.get_mut(&pos)?.take()?;
            light_views.remove(&pos);
            Some(ProtoSave { pos, proto })
        })
        .collect()
}

#[cfg(test)]
fn worker_fixture() -> (crate::mesher::source_tests::Scratch, Arc<WorkerContext>) {
    let (scratch, assets, render, tables, biomes) = crate::mesher::source_tests::fixture();
    let context = Arc::new(WorkerContext {
        assets: Arc::new(assets),
        render: Arc::new(render),
        tables: Arc::new(tables),
        biomes: Arc::new(biomes),
        light: Arc::new(crate::light::tests::tables()),
        hidden_states: Arc::from([]),
        part_tables: Default::default(),
    });
    (scratch, context)
}

#[cfg(test)]
mod tests {
    use super::*;
    use horizon_world::registry::BlockStateId;

    /// A save while a light view holds a written proto chunk leaves that chunk out and keeps its
    /// mark, so the save after the chunk is back has it; marks of chunks that are gone go.
    #[test]
    fn a_save_keeps_the_mark_of_a_proto_chunk_a_job_holds() {
        let proto = || Some(Box::new(()) as Proto);
        let mut protos: FxHashMap<(i32, i32), Option<Proto>> =
            FxHashMap::from_iter([((0, 0), proto()), ((1, 0), None)]);
        let mut written = FxHashSet::from_iter([(0, 0), (1, 0), (9, 9)]);
        let mut views = FxHashMap::default();
        let mut save = |written: &mut _, protos: &mut _| -> Vec<(i32, i32)> {
            let free = take_free(written, protos);
            let saved = checkout_protos(protos, &mut views, free);
            saved.into_iter().map(|save| save.pos).collect()
        };
        assert_eq!(save(&mut written, &mut protos), [(0, 0)]);
        assert_eq!(written, FxHashSet::from_iter([(1, 0)]));
        // The light view's chunk is back as it was (`receive_light_view`).
        protos.insert((1, 0), proto());
        assert_eq!(save(&mut written, &mut protos), [(1, 0)]);
        assert!(written.is_empty());
    }

    /// The queue hands out the wanted chunks in the order the full sort did
    /// (every chunk measured, sorted by distance, the new ones ranked in that
    /// order, then all sorted by rank), and ranks the new ones the same way,
    /// whatever order the chunks are listed in.
    #[test]
    fn retain_drops_out_of_range_generating_ranks_before_pregen() {
        let forced = HashSet::new();
        let empty_protos: FxHashMap<(i32, i32), Option<Proto>> = Default::default();
        let mut order = DecorationOrder::default();
        // Speculative or pre-teleport ranks around (0, 0).
        order.reassign((0, 0), 4, &LevelAlias::NONE, |_, _| false);

        // Centre moves far away to (-33, 4); (0, 0) jobs still in flight are
        // dropped on arrival, so retain must not preserve their stale ranks.
        order.reassign((-33, 4), 4, &LevelAlias::NONE, |_, _| false);
        let spawn_ranges = Ranges {
            center: (-33, 4),
            radius: 4,
            extra: &[],
            forced: &forced,
            cover: None,
            forced_cover: None,
            band: None,
            alias: &NO_ALIAS,
        };
        retain_decoration_order(&mut order, &spawn_ranges, &empty_protos);
        for (x, z) in [(0, 0), (-1, 0), (0, -1), (1, 0)] {
            assert_eq!(order.rank(x, z), None, "stale rank leaked for ({x}, {z})");
        }

        // A subsequent `/pregen start 1 square 16 0` ranks [-3..=5, -4..=4] row
        // by row; its 5x5 decoration neighbourhood must pop strictly row by row.
        let band = Band {
            x0: 1,
            x1: 1,
            z0: 0,
            z1: 0,
            circle: None,
        };
        const REACH: i32 = 4;
        for z in band.z0 - REACH..=band.z1 + REACH {
            for x in band.x0 - REACH..=band.x1 + REACH {
                order.rank_or_append(x, z);
            }
        }
        let expected: Vec<(i32, i32)> = (-2..=2)
            .flat_map(|z| (-1..=3).map(move |x| (x, z)))
            .collect();
        let mut q = decoration_queue(&mut order, expected.iter().copied(), |_, _| 0);
        let popped: Vec<(i32, i32)> = std::iter::from_fn(|| q.pop())
            .map(|std::cmp::Reverse((_, x, z))| (x, z))
            .collect();
        assert_eq!(popped, expected);
    }

    #[test]
    fn waits_for_blocks_overlapping_neighbours_beside_final_chunks_without_deadlock() {
        let mut world = World::new(BlockStateId(0), 0);
        // Existing final chunks along a seam (e.g. spawn border or prior pregen strip).
        for x in -35..=-31 {
            world.chunks.insert((x, -2), Arc::new(Chunk::empty(x, -2)));
        }
        let forced = HashSet::new();
        let band = Band {
            x0: -35,
            x1: -31,
            z0: -5,
            z1: -3,
            circle: None,
        };
        let ranges = Ranges {
            center: (-33, 4),
            radius: 4,
            extra: &[],
            forced: &forced,
            cover: None,
            forced_cover: None,
            band: Some(&band),
            alias: &NO_ALIAS,
        };
        let mut order = DecorationOrder::default();
        for z in band.z0 - 4..=band.z1 + 4 {
            for x in band.x0 - 4..=band.x1 + 4 {
                order.rank_or_append(x, z);
            }
        }

        // Everything ranked before (-33, -3) is already decorated.
        let pivot = order.rank(-33, -3).unwrap();
        let mut decorated: FxHashSet<(i32, i32)> = order
            .ordered()
            .into_iter()
            .filter(|&(x, z)| order.rank(x, z).unwrap() < pivot)
            .collect();
        let protos: FxHashMap<(i32, i32), Option<Proto>> = Default::default();
        let generating: FxHashSet<(i32, i32)> = Default::default();
        let failed: FxHashSet<(i32, i32)> = Default::default();

        // With saves_beside_final = false, a chunk beside a final chunk is skipped
        // and must not block higher-ranked neighbours.
        let wait_without = DecorationWait {
            ranges: &ranges,
            world: &world,
            decorated: &decorated,
            protos: &protos,
            generating: &generating,
            failed: &failed,
            saves_beside_final: false,
        };
        assert!(!wait_without.waits_for(-33, -3));
        assert!(!order.blocked(-32, -3, |nx, nz| wait_without.waits_for(nx, nz)));

        // With saves_beside_final = true (VanillaGen), (-33, -3) WILL decorate beside
        // final chunk (-33, -2), so it must hold back overlapping (-32, -3).
        let wait_with = DecorationWait {
            ranges: &ranges,
            world: &world,
            decorated: &decorated,
            protos: &protos,
            generating: &generating,
            failed: &failed,
            saves_beside_final: true,
        };
        assert!(wait_with.waits_for(-33, -3));
        assert!(order.blocked(-32, -3, |nx, nz| wait_with.waits_for(nx, nz)));

        // A failed neighbour cannot arrive until the next sweep. A failed
        // column that has since become resident no longer blocks decoration.
        let failures = FxHashSet::from_iter([(-32, -3), (-33, -2)]);
        let wait_failed = DecorationWait {
            failed: &failures,
            ..wait_with
        };
        assert!(!wait_failed.waits_for(-33, -3));
        assert!(wait_failed.waits_for(-33, -1));

        // Deadlock-freedom: every remaining wanted chunk (including all chunks beside
        // the final seam) makes progress to completion in strictly non-decreasing rank order.
        let mut remaining: Vec<(i32, i32)> = (-7..=-1)
            .flat_map(|z| (-37..=-29).map(move |x| (x, z)))
            .filter(|&(x, z)| !decorated.contains(&(x, z)) && !world.chunks.contains_key(&(x, z)))
            .collect();
        let mut completed = Vec::new();
        while !remaining.is_empty() {
            let wait = DecorationWait {
                ranges: &ranges,
                world: &world,
                decorated: &decorated,
                protos: &protos,
                generating: &generating,
                failed: &failed,
                saves_beside_final: true,
            };
            let next = remaining
                .iter()
                .copied()
                .filter(|&(x, z)| !order.blocked(x, z, |nx, nz| wait.waits_for(nx, nz)))
                .min_by_key(|&(x, z)| order.rank(x, z).unwrap())
                .expect("at least one unblocked chunk must exist (no deadlock)");
            decorated.insert(next);
            completed.push(next);
            remaining.retain(|&c| c != next);
        }
        // Every adjacent pair along the seam decorated in rank order.
        let pos_a = completed.iter().position(|&c| c == (-33, -3)).unwrap();
        let pos_b = completed.iter().position(|&c| c == (-32, -3)).unwrap();
        assert!(pos_a < pos_b);
    }

    #[test]
    fn decoration_queue_pops_in_the_order_a_full_sort_gives() {
        // Distinct for every chunk, so the full sort has one answer.
        let distance = |x: i32, z: i32| i64::from(x) * 100_000 + i64::from(z);
        let full_sort = |order: &mut DecorationOrder, wanted: &[(i32, i32)]| {
            let mut w: Vec<(u64, i64, i32, i32)> = wanted
                .iter()
                .map(|&(x, z)| (0, distance(x, z), x, z))
                .collect();
            w.sort_unstable_by_key(|w| w.1);
            for w in &mut w {
                w.0 = order.rank_or_append(w.2, w.3);
            }
            w.sort_unstable();
            w.into_iter().map(|w| (w.2, w.3)).collect::<Vec<_>>()
        };
        let ranked = |order: &mut DecorationOrder| {
            order.reassign((0, 0), 6, &LevelAlias::NONE, |x, z| {
                (x + z).rem_euclid(5) == 0
            });
        };
        let (mut fast, mut full) = (DecorationOrder::default(), DecorationOrder::default());
        ranked(&mut fast);
        ranked(&mut full);
        let mut seed = 0x9E37_79B9_7F4A_7C15u64;
        let mut shuffled = |mut keys: Vec<(i32, i32)>| {
            for i in (1..keys.len()).rev() {
                seed ^= seed << 13;
                seed ^= seed >> 7;
                seed ^= seed << 17;
                keys.swap(i, (seed % (i as u64 + 1)) as usize);
            }
            keys
        };
        // Some of the player's ranked chunks, and an extra area's that no
        // ticket reached; the second time, more of the area, the first part
        // ranked by then.
        let mut wanted: Vec<(i32, i32)> = (-6i32..=6)
            .flat_map(|x| (-6..=6).map(move |z| (x, z)))
            .filter(|&(x, z)| (x * 7 + z).rem_euclid(3) != 0)
            .collect();
        wanted.extend((20..=24).flat_map(|x| (-3..=3).map(move |z| (x, z))));
        for round in 0..2 {
            if round == 1 {
                wanted.extend((25..=27).flat_map(|x| (-3..=3).map(move |z| (x, z))));
            }
            let wanted = shuffled(wanted.clone());
            let mut queue = decoration_queue(&mut fast, wanted.iter().copied(), distance);
            let popped: Vec<(i32, i32)> = std::iter::from_fn(|| queue.pop())
                .map(|std::cmp::Reverse((_, x, z))| (x, z))
                .collect();
            assert_eq!(popped, full_sort(&mut full, &wanted), "round {round}");
            assert_eq!(fast.ordered(), full.ordered(), "round {round}");
        }
    }

    #[test]
    fn taking_remote_columns_keeps_their_data_until_cleanup() {
        let mut world = World::new(BlockStateId(0), 0);
        world.chunks.insert((0, 0), Arc::new(Chunk::empty(0, 0)));
        world.chunks.insert((1, 0), Arc::new(Chunk::empty(1, 0)));
        world
            .block_entities
            .insert((0, 64, 0), crate::containers::BlockEntity::Chest(vec![]));
        let gone = [(0, 0), (2, 0)].into_iter().collect();
        let chunks = Streaming::take_remote_columns(&mut world, &gone);
        assert_eq!(chunks.len(), 1);
        assert_eq!((chunks[0].x, chunks[0].z), (0, 0));
        assert!(!world.chunks.contains_key(&(0, 0)));
        assert!(world.chunks.contains_key(&(1, 0)));
        assert!(world.block_entities.contains_key(&(0, 64, 0)));
        assert!(Streaming::take_remote_columns(&mut world, &gone).is_empty());
    }

    #[test]
    #[ignore = "daily"]
    fn late_generated_saves_yield_before_writing_in_all_receive_loops() {
        use crate::{assets::Assets, biome::Biomes, models};
        use horizon_items::blocks::BlockFacts;
        use std::path::PathBuf;

        #[derive(Default)]
        struct Generator(std::sync::Mutex<Vec<(i32, i32)>>);
        impl ChunkGenerator for Generator {
            type Worker = ();
            fn worker(&self) {}
            fn proto(&self, _: &mut (), _: i32, _: i32) -> Proto {
                Box::new(())
            }
            fn finish(&self, _: Proto) -> Chunk {
                Chunk::empty(0, 0)
            }
            fn save_finished(&self, chunk: Chunk) {
                self.0.lock().unwrap().push((chunk.x, chunk.z));
            }
        }
        let root = PathBuf::from(std::env::var_os("HORIZON_TEST_RESOURCES").unwrap());
        let assets = Arc::new(Assets::load(&root).unwrap());
        let render = Arc::new(
            assets
                .reload(&horizon_assets::resource_source::ResourceRoot::directory(
                    root.to_path_buf(),
                ))
                .unwrap(),
        );
        let facts = BlockFacts::load(&root, &assets.registry).unwrap();
        let visibility = models::load_visibility(&root, &assets.registry).unwrap();
        let context = Arc::new(WorkerContext {
            tables: Arc::new(MeshTables::new(&assets, &render, &facts, visibility, None).unwrap()),
            light: Arc::new(LightTables::load(&root, &assets.registry, &facts).unwrap()),
            biomes: Arc::new(
                Biomes::load(&horizon_assets::resource_source::ResourceRoot::directory(
                    root.to_path_buf(),
                ))
                .unwrap(),
            ),
            assets,
            render,
            hidden_states: Arc::from([]),
            part_tables: Default::default(),
        });
        let generator = Arc::new(Generator::default());
        let mut streaming = Streaming::new(generator.clone(), context, 1);
        streaming.radius = 0;
        let mut world = World::new(BlockStateId(0), 0);
        let late = |x| {
            let mut chunk = Chunk::empty(x, 0);
            chunk.fresh = true;
            Done::Generated(chunk, Some(u64::MAX))
        };
        streaming.finishing.extend([(100, 0), (101, 0)]);
        streaming.shared.done.send(late(100));
        streaming.shared.done.send(late(101));
        let PlanStep::Save { chunk, resume } = streaming.begin_plan_update(&mut world) else {
            panic!("first plan yield")
        };
        assert!(generator.0.lock().unwrap().is_empty());
        streaming.save_finished(chunk);
        let PlanStep::Save { chunk, resume } = streaming.resume_plan_update(&mut world, resume)
        else {
            panic!("second plan yield")
        };
        assert_eq!(*generator.0.lock().unwrap(), [(100, 0)]);
        streaming.save_finished(chunk);
        assert!(matches!(
            streaming.resume_plan_update(&mut world, resume),
            PlanStep::Ready(_)
        ));
        streaming.finishing.extend([(102, 0), (104, 0)]);
        streaming.shared.done.send(late(102));
        streaming.shared.done.send(late(104));
        let before = std::time::Instant::now();
        let poll_deadline = before + std::time::Duration::from_millis(2);
        let SaveStep::Full(chunk) =
            streaming.prepare_poll_save_with_clock(&mut world, poll_deadline, || before)
        else {
            panic!("poll yield")
        };
        assert_eq!(*generator.0.lock().unwrap(), [(100, 0), (101, 0)]);
        streaming.save_finished(chunk);
        assert!(matches!(
            streaming.prepare_poll_save_with_clock(&mut world, poll_deadline, || poll_deadline),
            SaveStep::Pending
        ));
        let next_deadline = poll_deadline + std::time::Duration::from_millis(2);
        let SaveStep::Full(chunk) =
            streaming.prepare_poll_save_with_clock(&mut world, next_deadline, || poll_deadline)
        else {
            panic!("next tick yield")
        };
        assert_eq!(*generator.0.lock().unwrap(), [(100, 0), (101, 0), (102, 0)]);
        streaming.save_finished(chunk);
        streaming.finishing.insert((103, 0));
        streaming.shared.done.send(late(103));
        let deadline = std::time::Instant::now() + std::time::Duration::from_secs(1);
        let SaveStep::Full(chunk) = streaming.prepare_save(&mut world, true, deadline) else {
            panic!("blocking yield")
        };
        assert_eq!(
            *generator.0.lock().unwrap(),
            [(100, 0), (101, 0), (102, 0), (104, 0)]
        );
        streaming.save_finished(chunk);
        assert!(matches!(
            streaming.prepare_save(&mut world, true, deadline),
            SaveStep::Protos(_)
        ));
        assert_eq!(
            *generator.0.lock().unwrap(),
            [(100, 0), (101, 0), (102, 0), (104, 0), (103, 0)]
        );
    }

    /// The tables a streamer's workers need, from the prepared game files.
    fn resources_context() -> Arc<WorkerContext> {
        use crate::{assets::Assets, biome::Biomes, models};
        use horizon_items::blocks::BlockFacts;
        use std::path::PathBuf;
        let root = PathBuf::from(std::env::var_os("HORIZON_TEST_RESOURCES").unwrap());
        let assets = Arc::new(Assets::load(&root).unwrap());
        let render = Arc::new(
            assets
                .reload(&horizon_assets::resource_source::ResourceRoot::directory(
                    root.to_path_buf(),
                ))
                .unwrap(),
        );
        let facts = BlockFacts::load(&root, &assets.registry).unwrap();
        let visibility = models::load_visibility(&root, &assets.registry).unwrap();
        Arc::new(WorkerContext {
            tables: Arc::new(MeshTables::new(&assets, &render, &facts, visibility, None).unwrap()),
            light: Arc::new(LightTables::load(&root, &assets.registry, &facts).unwrap()),
            biomes: Arc::new(
                Biomes::load(&horizon_assets::resource_source::ResourceRoot::directory(
                    root.to_path_buf(),
                ))
                .unwrap(),
            ),
            assets,
            render,
            hidden_states: Arc::from([]),
            part_tables: Default::default(),
        })
    }

    #[test]
    #[ignore = "daily"]
    fn a_streamer_reads_a_saved_column_it_does_not_own_once() {
        /// Every column is saved; how often each was read.
        #[derive(Default)]
        struct Saved(std::sync::Mutex<FxHashMap<(i32, i32), u32>>);
        impl ChunkGenerator for Saved {
            type Worker = ();
            fn worker(&self) {}
            fn proto(&self, _: &mut (), _: i32, _: i32) -> Proto {
                Box::new(())
            }
            fn finish(&self, _: Proto) -> Chunk {
                Chunk::empty(0, 0)
            }
            fn load(&self, x: i32, z: i32) -> Option<Chunk> {
                *self.0.lock().unwrap().entry((x, z)).or_default() += 1;
                Some(Chunk::empty(x, z))
            }
        }
        // A region's streamer: it owns the columns west of x = 1, and its player's area reaches past them, as a
        // view at the edge of a region's ground does.
        let generator = Arc::new(Saved::default());
        let mut streaming = Streaming::new(generator.clone(), resources_context(), 2);
        streaming.radius = 2;
        streaming.set_own(Some(Arc::new(|x, _| {
            (x <= 0).then_some(Tenure {
                since: 1,
                open: true,
            })
        })));
        let mut world = World::new(BlockStateId(0), 0);
        let end = std::time::Instant::now() + std::time::Duration::from_secs(2);
        while std::time::Instant::now() < end {
            let _ = streaming.update(&mut world);
            std::thread::sleep(std::time::Duration::from_millis(5));
        }
        // Its own columns are read and kept, and only those.
        assert!(world.chunks.contains_key(&(0, 0)) && world.chunks.contains_key(&(-2, 2)));
        assert!(world.chunks.keys().all(|&(x, _)| x <= 0));
        // The others were read once each and let go: not again and again, which kept the workers every region
        // shares busy with them (#16273).
        let reads = generator.0.lock().unwrap();
        let foreign: Vec<_> = reads.iter().filter(|(k, _)| k.0 > 0).collect();
        assert!(!foreign.is_empty());
        assert!(foreign.iter().all(|(_, n)| **n == 1), "{foreign:?}");
    }

    #[test]
    #[ignore = "daily"]
    fn a_region_lights_the_chunks_at_its_edge() {
        struct Saved;
        impl ChunkGenerator for Saved {
            type Worker = ();
            fn worker(&self) {}
            fn proto(&self, _: &mut (), _: i32, _: i32) -> Proto {
                Box::new(())
            }
            fn finish(&self, _: Proto) -> Chunk {
                Chunk::empty(0, 0)
            }
            fn load(&self, x: i32, z: i32) -> Option<Chunk> {
                Some(Chunk::empty(x, z))
            }
        }
        // Lit columns after a streamer has run for a while around (0, 0): with `own` limiting it to x <= 0
        // (a region whose ground ends there) and without.
        let run = |own: bool| {
            let mut streaming = Streaming::new(Arc::new(Saved), resources_context(), 2);
            streaming.radius = 3;
            if own {
                streaming.set_own(Some(Arc::new(|x, _| {
                    (x <= 0).then_some(Tenure {
                        since: 1,
                        open: true,
                    })
                })));
            }
            let mut world = World::new(BlockStateId(0), 0);
            let end = std::time::Instant::now() + std::time::Duration::from_secs(3);
            while std::time::Instant::now() < end {
                let _ = streaming.update(&mut world);
                std::thread::sleep(std::time::Duration::from_millis(5));
            }
            let mut lit: Vec<_> = world
                .chunks
                .keys()
                .filter(|&&(x, z)| streaming.is_lit(x, z))
                .copied()
                .collect();
            lit.sort();
            let mut held: Vec<_> = world.chunks.keys().copied().collect();
            held.sort();
            (held, lit)
        };
        let (_, all_lit) = run(false);
        let (held, lit) = run(true);
        // The region lights what a streamer with the whole level lights on its ground.
        let want: Vec<_> = all_lit.iter().filter(|k| k.0 <= 0).copied().collect();
        assert!(held.iter().all(|k| k.0 <= 0));
        assert_eq!(lit, want, "held {held:?}");
    }

    #[test]
    #[ignore = "daily"]
    fn passes_between_ticks_do_not_bring_the_unload_sweep_forward() {
        struct Unused;
        impl ChunkGenerator for Unused {
            type Worker = ();
            fn worker(&self) {}
            fn proto(&self, _: &mut (), _: i32, _: i32) -> Proto {
                Box::new(())
            }
            fn finish(&self, _: Proto) -> Chunk {
                Chunk::empty(0, 0)
            }
        }
        let mut streaming = Streaming::new(Arc::new(Unused), resources_context(), 1);
        streaming.radius = -1;
        let mut world = World::new(BlockStateId(0), 0);
        let _ = streaming.update(&mut world);
        world
            .chunks
            .insert((100, 0), Arc::new(Chunk::empty(100, 0)));
        streaming.between_ticks = true;
        for _ in 0..40 {
            let _ = streaming.update(&mut world);
        }
        assert!(world.chunks.contains_key(&(100, 0)));
        streaming.between_ticks = false;
        for _ in 0..9 {
            let _ = streaming.update(&mut world);
        }
        assert!(!world.chunks.contains_key(&(100, 0)));
    }

    #[test]
    fn checked_out_proto_is_the_read_only_state_given_to_the_save_job() {
        struct Access;
        impl ProtoAccess for Access {
            fn status(&self, _: &Proto) -> Option<horizon_world::chunk_status::ChunkStatus> {
                Some(horizon_world::chunk_status::ChunkStatus::Features)
            }
            fn block(&self, proto: &Proto, _: [i32; 3]) -> Option<u32> {
                proto.downcast_ref::<u32>().copied()
            }
        }
        let mut protos = FxHashMap::default();
        protos.insert((2, -1), Some(Box::new(73_u32) as Proto));
        protos.insert((3, -1), None);
        let mut views = FxHashMap::default();
        views.insert((2, -1), Arc::new(Chunk::empty(2, -1)));
        let saves = checkout_protos(&mut protos, &mut views, [(2, -1), (3, -1), (4, -1)]);
        assert_eq!(saves.len(), 1);
        assert!(protos[&(2, -1)].is_none());
        assert!(!views.contains_key(&(2, -1)));
        let snapshot = ProtoSnapshot {
            dimension: "minecraft:overworld",
            pos: [saves[0].pos.0, saves[0].pos.1],
            proto: &saves[0].proto,
            access: &Access,
            status: Access.status(&saves[0].proto).unwrap(),
        };
        assert_eq!(
            snapshot.status,
            horizon_world::chunk_status::ChunkStatus::Features
        );
        assert_eq!(snapshot.block([32, 0, -16]), Some(73));
        let Job::Save(saved) = Job::Save(saves) else {
            unreachable!()
        };
        assert_eq!(saved[0].proto.downcast_ref::<u32>(), Some(&73));
    }

    #[test]
    fn unload_plan_keeps_dirty_chunks_live_until_the_snapshot() {
        let mut world = World::new(BlockStateId(0), 0);
        world.chunks.insert((10, 0), Arc::new(Chunk::empty(10, 0)));
        world.chunks.insert((11, 0), Arc::new(Chunk::empty(11, 0)));
        world.chunks.insert((0, 0), Arc::new(Chunk::empty(0, 0)));
        world.modified.insert((10, 0));
        let plan = plan_unloads(&world, |x, _| x > 5);
        assert!(world.chunks.contains_key(&(10, 0)));
        let saved = world.chunks.get(&(10, 0)).unwrap().clone();
        let unloaded = commit_unloads(&mut world, &plan);
        assert_eq!((saved.x, saved.z), (10, 0));
        assert_eq!(unloaded.len(), 2);
        assert!(!world.chunks.contains_key(&(10, 0)));
        assert!(!world.chunks.contains_key(&(11, 0)));
        assert!(world.chunks.contains_key(&(0, 0)));
    }

    #[test]
    fn a_resent_column_keeps_its_sections_but_takes_new_biomes() {
        let mut old = Chunk::empty(2, -3);
        old.set(1, 10, 1, 1);
        old.set(1, 40, 1, 1);
        old.set_biome_cell(0, 0, 0, 1);
        let mut new = old.clone();
        // a new biome under the same blocks (section 0), and a block changed (section 6)
        new.set_biome_cell(0, 0, 0, 3);
        new.set(1, 40, 1, 2);
        let mut cells = crate::light::LightChanges::default();
        cells.keyed(crate::chunk::ColumnLayout::VANILLA);
        let kept = keep_unchanged_sections(&old, &mut new, &mut cells);
        assert_eq!(
            kept,
            Resent {
                blocks: true,
                biomes: vec![0],
                light: vec![],
            }
        );
        assert_eq!(new.biome(0, -64, 0), 3);
        assert_eq!(new.block(1, -54, 1).0, 0);
        assert_eq!(new.block(1, 40, 1).0, 2);
        // the sections alike are shared with the old column
        assert!(Arc::ptr_eq(&new.sections[1], &old.sections[1]));
        assert!(!Arc::ptr_eq(&new.sections[0], &old.sections[0]));
        // nothing changed: nothing to do
        let mut same = old.clone();
        let kept = keep_unchanged_sections(&old, &mut same, &mut cells);
        assert_eq!(kept, Resent::default());
        assert!(Arc::ptr_eq(&same.sections[0], &old.sections[0]));
        // the same blocks under new light: the packet's light, as vanilla applies it
        let mut lit = old.clone();
        Arc::make_mut(&mut lit.sections[2]).light = crate::chunk::Light::Uniform(0xF0);
        Arc::make_mut(&mut old.sections[2]).light = crate::chunk::Light::Uniform(0x50);
        let kept = keep_unchanged_sections(&old, &mut lit, &mut cells);
        assert_eq!(
            kept,
            Resent {
                light: vec![2],
                ..Resent::default()
            }
        );
        assert_eq!(lit.sections[2].light.get(0), 0xF0);
        assert!(Arc::ptr_eq(&lit.sections[1], &old.sections[1]));
    }

    #[test]
    fn a_resent_column_with_block_biomes_takes_a_changed_block_biome() {
        // A 26.4 server's column: a biome per block. It sends a resident column again (after a
        // respawn) with the same blocks and one block's biome changed in section 0.
        let block_biomes = |chunk: &mut Chunk| {
            for section in &mut chunk.sections {
                Arc::make_mut(section).biomes = horizon_core::paletted::PalettedContainer::new(
                    crate::chunk::BLOCK_BIOME_STRATEGY,
                    1,
                );
            }
        };
        let mut old = Chunk::empty(2, -3);
        old.set(1, 10, 1, 1);
        block_biomes(&mut old);
        let mut new = old.clone();
        let mut cells = vec![1u32; 4096];
        cells[5 << 8 | 3 << 4 | 2] = 3;
        Arc::make_mut(&mut new.sections[0]).biomes =
            horizon_core::paletted::PalettedContainer::from_values(
                crate::chunk::BLOCK_BIOME_STRATEGY,
                &cells,
            );
        let mut changes = crate::light::LightChanges::default();
        changes.keyed(crate::chunk::ColumnLayout::VANILLA);
        let kept = keep_unchanged_sections(&old, &mut new, &mut changes);
        assert_eq!(
            kept,
            Resent {
                biomes: vec![0],
                ..Resent::default()
            }
        );
        assert_eq!(new.biome(2, -64 + 5, 3), 3);
        assert_eq!(new.biome(3, -64 + 5, 3), 1);
    }

    #[test]
    fn a_resent_column_with_re_encoded_block_biomes_keeps_them_unchanged() {
        // What a vanilla 26.4 server sent after a respawn: the same biome per block, but with the
        // palette in another order, so the containers' storage differs and their values do not.
        let one_block = 5 << 8 | 3 << 4 | 2;
        let mut cells = vec![1u32; 4096];
        cells[one_block] = 3;
        let palette_1_3 = horizon_core::paletted::PalettedContainer::from_values(
            crate::chunk::BLOCK_BIOME_STRATEGY,
            &cells,
        );
        // One bit per cell, index 1 (biome 1) everywhere but at that block.
        let mut words = vec![u64::MAX; 64];
        words[one_block / 64] &= !(1 << (one_block % 64));
        let palette_3_1 = horizon_core::paletted::PalettedContainer::from_wire(
            crate::chunk::BLOCK_BIOME_STRATEGY,
            1,
            vec![3, 1],
            words,
        )
        .unwrap();
        assert!(!palette_1_3.same_storage(&palette_3_1));

        let mut old = Chunk::empty(2, -3);
        old.set(1, 10, 1, 1);
        Arc::make_mut(&mut old.sections[0]).biomes = palette_1_3;
        let mut new = old.clone();
        Arc::make_mut(&mut new.sections[0]).biomes = palette_3_1;
        let mut changes = crate::light::LightChanges::default();
        changes.keyed(crate::chunk::ColumnLayout::VANILLA);
        let kept = keep_unchanged_sections(&old, &mut new, &mut changes);
        assert_eq!(kept, Resent::default());
        assert_eq!(new.biome(2, -64 + 5, 3), 3);
        assert_eq!(new.biome(3, -64 + 5, 3), 1);
    }

    #[test]
    fn a_resent_column_with_re_encoded_quart_biomes_keeps_them_unchanged() {
        // 26.3's 64 quart cells: biome 1 everywhere but cell 0 (biome 3), stored in one bit
        // against two bits with the palette the other way round.
        let mut cells = vec![1u32; 64];
        cells[0] = 3;
        let one_bit = horizon_core::paletted::PalettedContainer::from_values(
            crate::chunk::BIOME_STRATEGY,
            &cells,
        );
        // Two bits per cell, index 1 (biome 1) everywhere but at cell 0, index 0 (biome 3).
        let two_bits = horizon_core::paletted::PalettedContainer::from_wire(
            crate::chunk::BIOME_STRATEGY,
            2,
            vec![3, 1],
            vec![0x5555_5555_5555_5554, 0x5555_5555_5555_5555],
        )
        .unwrap();
        assert!(!one_bit.same_storage(&two_bits));
        let mut old = Chunk::empty(2, -3);
        old.set(1, 10, 1, 1);
        Arc::make_mut(&mut old.sections[0]).biomes = one_bit;
        let mut new = old.clone();
        Arc::make_mut(&mut new.sections[0]).biomes = two_bits;
        let mut changes = crate::light::LightChanges::default();
        changes.keyed(crate::chunk::ColumnLayout::VANILLA);
        let kept = keep_unchanged_sections(&old, &mut new, &mut changes);
        assert_eq!(kept, Resent::default());
        assert_eq!(new.biome(0, -64, 0), 3);
        assert_eq!(new.biome(4, -64, 0), 1);
    }

    #[test]
    fn a_resent_section_switching_biome_resolution_takes_the_new_biomes() {
        // The same biome everywhere, once per quart cell and once per block: the values agree,
        // but the container the packet carries replaces the resident one, either way round.
        let quart =
            || horizon_core::paletted::PalettedContainer::new(crate::chunk::BIOME_STRATEGY, 1);
        let block = || {
            horizon_core::paletted::PalettedContainer::new(crate::chunk::BLOCK_BIOME_STRATEGY, 1)
        };
        for (from, to, kind) in [
            (quart(), block(), horizon_core::paletted::Kind::BlockBiomes),
            (block(), quart(), horizon_core::paletted::Kind::Biomes),
        ] {
            let mut old = Chunk::empty(2, -3);
            old.set(1, 10, 1, 1);
            Arc::make_mut(&mut old.sections[0]).biomes = from;
            let mut new = old.clone();
            Arc::make_mut(&mut new.sections[0]).biomes = to;
            let mut changes = crate::light::LightChanges::default();
            changes.keyed(crate::chunk::ColumnLayout::VANILLA);
            let kept = keep_unchanged_sections(&old, &mut new, &mut changes);
            assert_eq!(
                kept,
                Resent {
                    biomes: vec![0],
                    ..Resent::default()
                }
            );
            assert_eq!(new.sections[0].biomes.strategy().kind, kind);
            assert_eq!(new.biome(2, -64 + 5, 3), 1);
        }
    }

    #[test]
    fn mesh_pool_reuses_capacity_with_clean_geometry_state() {
        let mut mesh = SectionMesh::default();
        mesh.solid.resize(64, bytemuck::Zeroable::zeroed());
        mesh.translucent.resize(16, bytemuck::Zeroable::zeroed());
        mesh.block_entities.push(([1, 2, 3], 7));
        mesh.lights.push(([1, 2, 3], 7));
        mesh.visibility = 0;
        mesh.sides = crate::mesher::Sides::unsorted(16);
        let capacities = mesh.capacity_bytes();
        let pointers = (mesh.solid.as_ptr(), mesh.translucent.as_ptr());
        let mut pool = MeshPool::default();
        assert!(pool.put(mesh).is_none());
        assert_eq!(pool.bytes, capacities);
        let reused = pool.take();
        assert_eq!(reused.capacity_bytes(), capacities);
        assert_eq!(
            pointers,
            (reused.solid.as_ptr(), reused.translucent.as_ptr())
        );
        assert!(reused.solid.is_empty());
        assert!(reused.translucent.is_empty());
        assert!(reused.block_entities.is_empty());
        assert!(reused.lights.is_empty());
        assert_eq!(reused.visibility, crate::mesher::ALL_VISIBLE);
        assert_eq!(reused.sides, crate::mesher::Sides::default());
        assert_eq!(pool.bytes, 0);
    }

    #[test]
    fn mesh_pool_caps_retained_count_and_bytes() {
        let mut pool = MeshPool::default();
        for _ in 0..MeshPool::COUNT {
            let mut mesh = SectionMesh::default();
            mesh.solid.reserve_exact(1);
            assert!(pool.put(mesh).is_none());
        }
        let mut extra = SectionMesh::default();
        extra.solid.reserve_exact(1);
        assert!(pool.put(extra).is_some());
        for _ in 0..MeshPool::COUNT {
            pool.take();
        }
        assert_eq!(pool.bytes, 0);
        for i in 0..2 {
            let mut mesh = SectionMesh::default();
            mesh.solid.reserve_exact(
                MeshPool::BYTES / std::mem::size_of::<crate::mesher::TerrainVertex>() / 2 + 1,
            );
            assert_eq!(pool.put(mesh).is_some(), i == 1);
            assert!(pool.bytes <= MeshPool::BYTES);
            assert_eq!(pool.meshes.len(), 1);
        }
        pool.take();
        assert_eq!(pool.bytes, 0);
        let mut huge = SectionMesh::default();
        huge.solid.reserve_exact(
            MeshPool::BYTES / std::mem::size_of::<crate::mesher::TerrainVertex>() + 1,
        );
        assert!(pool.put(huge).is_some());
        assert!(pool.meshes.is_empty());
        assert_eq!(pool.bytes, 0);
    }

    #[test]
    fn batched_free_meshes_recycles_within_caps_and_skips_overflow() {
        let pool = Mutex::new(MeshPool::default());
        // Empty batch is a no-op.
        free_meshes(&pool, Vec::new());
        assert!(pool.lock().unwrap().meshes.is_empty());

        // An empty mesh and an oversized mesh in the same batch must not block
        // later valid meshes from being recycled.
        let mut oversized = SectionMesh::default();
        oversized.solid.reserve_exact(
            MeshPool::BYTES / std::mem::size_of::<crate::mesher::TerrainVertex>() + 1,
        );
        let mut valid_a = SectionMesh::default();
        valid_a.solid.reserve_exact(32);
        let mut valid_b = SectionMesh::default();
        valid_b.solid.reserve_exact(64);
        let expected_bytes = valid_a.capacity_bytes() + valid_b.capacity_bytes();
        free_meshes(
            &pool,
            vec![
                ((0, 0, 0), SectionMesh::default()),
                ((1, 0, 0), oversized),
                ((2, 0, 0), valid_a),
                ((3, 0, 0), valid_b),
            ],
        );
        {
            let guard = pool.lock().unwrap();
            assert_eq!(guard.meshes.len(), 2);
            assert_eq!(guard.bytes, expected_bytes);
        }

        // Batch exceeding MeshPool::COUNT fills exactly to COUNT and drops the rest.
        let overflow: Vec<_> = (0..MeshPool::COUNT + 20)
            .map(|i| {
                let mut mesh = SectionMesh::default();
                mesh.solid.reserve_exact(4);
                ((i as i32, 0, 0), mesh)
            })
            .collect();
        free_meshes(&pool, overflow);
        {
            let guard = pool.lock().unwrap();
            assert_eq!(guard.meshes.len(), MeshPool::COUNT);
            assert!(guard.bytes <= MeshPool::BYTES);
        }

        // Already-full pool rejects an incoming batch without changing caps.
        let bytes_before = pool.lock().unwrap().bytes;
        let mut extra = SectionMesh::default();
        extra.solid.reserve_exact(8);
        free_meshes(&pool, vec![((99, 0, 0), extra)]);
        {
            let guard = pool.lock().unwrap();
            assert_eq!(guard.meshes.len(), MeshPool::COUNT);
            assert_eq!(guard.bytes, bytes_before);
        }
    }

    fn tagged_mesh(tag: u64) -> SectionMesh {
        SectionMesh {
            visibility: tag,
            ..SectionMesh::default()
        }
    }

    #[test]
    fn pending_uploads_matches_reference_distance_order_and_extreme_coords() {
        let mut pending = PendingUploads::new();
        let origin = ((3, -2), 5);
        let mut uploads = Vec::new();
        for x in -2..=8 {
            for sy in 2..=8 {
                for z in -6..=3 {
                    let key = (x, sy, z);
                    let tag =
                        ((x + 100) as u64) << 16 | ((sy + 100) as u64) << 8 | (z + 100) as u64;
                    uploads.push((key, tagged_mesh(tag)));
                }
            }
        }
        // Extreme coordinates must saturate distance without panicking or wrapping.
        uploads.push(((i32::MAX, i32::MIN, i32::MAX), tagged_mesh(u64::MAX)));
        let unloaded_col = (5, 0);
        let mut spent = Vec::new();
        pending.push_batch(
            uploads,
            |k| (k.0, k.2) != unloaded_col,
            origin,
            false,
            &mut spent,
        );
        assert_eq!(spent.len(), 7);
        assert!(!pending.contains(&(5, 4, 0)));
        assert!(pending.contains(&(3, 5, -2)));

        let mut prev_dist = 0u32;
        let mut popped = 0usize;
        while let Some((peek_key, peek_mesh)) = pending.peek_nearest() {
            let peek_vis = peek_mesh.visibility;
            let (pop_key, pop_mesh) = pending.pop_nearest().expect("peeked above");
            assert_eq!(pop_key, peek_key);
            assert_eq!(pop_mesh.visibility, peek_vis);
            let dist = section_distance_sq(origin, pop_key);
            assert!(dist >= prev_dist, "distances must be non-decreasing");
            prev_dist = dist;
            popped += 1;
        }
        assert!(pending.is_empty());
        assert!(pending.heap.is_empty());
        assert_eq!(popped, 11 * 7 * 10 - 7 + 1);
    }

    #[test]
    fn pending_uploads_overwrite_replaces_mesh_without_duplicating_heap_entries() {
        let mut pending = PendingUploads::new();
        let origin = ((0, 0), 4);
        let mut spent = Vec::new();
        pending.push_batch(
            vec![
                ((1, 4, 0), tagged_mesh(10)),
                ((3, 4, 0), tagged_mesh(30)),
                ((2, 4, 0), tagged_mesh(20)),
            ],
            |_| true,
            origin,
            false,
            &mut spent,
        );
        assert!(spent.is_empty());
        assert_eq!(pending.heap.len(), 3);

        // Overwrite (2, 4, 0) twice across stationary frames (including duplicate within batch).
        pending.push_batch(
            vec![((2, 4, 0), tagged_mesh(21)), ((2, 4, 0), tagged_mesh(22))],
            |_| true,
            origin,
            false,
            &mut spent,
        );
        assert_eq!(spent.len(), 2);
        assert_eq!(spent[0].1.visibility, 20);
        assert_eq!(spent[1].1.visibility, 21);
        assert_eq!(pending.len(), 3);
        assert_eq!(pending.heap.len(), 3);

        let order: Vec<_> = std::iter::from_fn(|| pending.pop_nearest())
            .map(|(k, m)| (k, m.visibility))
            .collect();
        assert_eq!(order, [((1, 4, 0), 10), ((2, 4, 0), 22), ((3, 4, 0), 30)]);
    }

    #[test]
    fn pending_uploads_remove_keys_and_columns_bound_tombstones_and_handle_reinsert() {
        let mut pending = PendingUploads::new();
        let origin = ((0, 0), 0);
        let mut spent = Vec::new();
        pending.push_batch(
            (0..200)
                .map(|x| ((x, 0, 0), tagged_mesh(x as u64)))
                .collect(),
            |_| true,
            origin,
            false,
            &mut spent,
        );
        assert_eq!(pending.len(), 200);

        // Remove key 0, then reinsert a newer mesh for key 0 before compaction.
        pending.remove_keys([(0, 0, 0)], &mut spent);
        assert!(!pending.contains(&(0, 0, 0)));
        assert_eq!(spent.len(), 1);
        pending.push_batch(
            vec![((0, 0, 0), tagged_mesh(999))],
            |_| true,
            origin,
            false,
            &mut spent,
        );
        assert!(pending.contains(&(0, 0, 0)));
        assert_eq!(
            pending.peek_nearest().map(|(k, m)| (k, m.visibility)),
            Some(((0, 0, 0), 999))
        );
        let (k, m) = pending.pop_nearest().unwrap();
        assert_eq!((k, m.visibility), ((0, 0, 0), 999));
        // Duplicate tombstone for key 0 must be skipped cleanly, yielding key 1 next.
        assert_eq!(pending.peek_nearest().map(|(k, _)| k), Some((1, 0, 0)));

        // Remove 180 columns to trigger bounded tombstone compaction.
        let gone: FxHashSet<(i32, i32)> = (1..181).map(|x| (x, 0)).collect();
        spent.clear();
        pending.remove_columns(&gone, &mut spent);
        assert_eq!(spent.len(), 180);
        assert_eq!(pending.len(), 19);
        assert!(pending.heap.len() <= pending.len() * 2 + 64);
        assert_eq!(pending.heap.len(), 19);
        assert_eq!(pending.peek_nearest().map(|(k, _)| k), Some((181, 0, 0)));
    }

    #[test]
    fn pending_uploads_rebuilds_priority_when_camera_origin_moves() {
        let mut pending = PendingUploads::new();
        let mut spent = Vec::new();
        pending.push_batch(
            vec![
                ((0, 0, 0), tagged_mesh(1)),
                ((10, 0, 0), tagged_mesh(2)),
                ((10, 8, 0), tagged_mesh(3)),
            ],
            |_| true,
            ((0, 0), 0),
            false,
            &mut spent,
        );
        assert_eq!(pending.peek_nearest().map(|(k, _)| k), Some((0, 0, 0)));

        // Move centre horizontally toward (10, 0): (10, 0, 0) becomes nearest.
        pending.push_batch(Vec::new(), |_| true, ((10, 0), 0), false, &mut spent);
        assert_eq!(pending.peek_nearest().map(|(k, _)| k), Some((10, 0, 0)));

        // Move cam_y vertically toward 8: (10, 8, 0) becomes nearest.
        pending.push_batch(Vec::new(), |_| true, ((10, 0), 8), false, &mut spent);
        assert_eq!(pending.peek_nearest().map(|(k, _)| k), Some((10, 8, 0)));
    }

    #[test]
    fn pending_uploads_push_batch_for_chunks_tracks_chunk_map_removals_and_resets() {
        let mut chunks = crate::chunk_map::ChunkMap::default();
        let c0 = Arc::new(Chunk::with_layout(
            0,
            0,
            crate::chunk::ColumnLayout::VANILLA,
        ));
        let c1 = Arc::new(Chunk::with_layout(
            1,
            0,
            crate::chunk::ColumnLayout::VANILLA,
        ));
        chunks.insert((0, 0), c0);
        chunks.insert((1, 0), c1);

        let mut pending = PendingUploads::new();
        let origin = ((0, 0), 4);
        let mut spent = Vec::new();
        pending.push_batch_for_chunks(
            vec![
                ((0, 4, 0), tagged_mesh(1)),
                ((1, 4, 0), tagged_mesh(2)),
                ((2, 4, 0), tagged_mesh(3)),
            ],
            &chunks,
            origin,
            &mut spent,
        );
        // Column (2, 0) was never loaded -> sent directly to spent.
        assert_eq!(spent.len(), 1);
        assert_eq!(spent[0].0, (2, 4, 0));
        assert_eq!(pending.len(), 2);

        // Adding another chunk (Added-only delta) preserves existing entries.
        let c2 = Arc::new(Chunk::with_layout(
            2,
            0,
            crate::chunk::ColumnLayout::VANILLA,
        ));
        chunks.insert((2, 0), c2);
        spent.clear();
        pending.push_batch_for_chunks(Vec::new(), &chunks, origin, &mut spent);
        assert!(spent.is_empty());
        assert_eq!(pending.len(), 2);

        // Removing column (1, 0) triggers pruning on the next stationary frame.
        chunks.remove(&(1, 0));
        pending.push_batch_for_chunks(Vec::new(), &chunks, origin, &mut spent);
        assert_eq!(spent.len(), 1);
        assert_eq!(spent[0].0, (1, 4, 0));
        assert!(!pending.contains(&(1, 4, 0)));
        assert!(pending.contains(&(0, 4, 0)));

        // Clearing the ChunkMap (Reset delta) prunes remaining queued sections.
        chunks.clear();
        spent.clear();
        pending.push_batch_for_chunks(Vec::new(), &chunks, origin, &mut spent);
        assert_eq!(spent.len(), 1);
        assert_eq!(spent[0].0, (0, 4, 0));
        assert!(pending.is_empty());

        // take_all drains live entries and resets cached origin/revision.
        let c3 = Arc::new(Chunk::with_layout(
            3,
            0,
            crate::chunk::ColumnLayout::VANILLA,
        ));
        chunks.insert((3, 0), c3);
        pending.push_batch_for_chunks(
            vec![((3, 4, 0), tagged_mesh(9))],
            &chunks,
            origin,
            &mut spent,
        );
        let drained = pending.take_all();
        assert_eq!(drained.len(), 1);
        assert_eq!(drained[0].0, (3, 4, 0));
        assert!(pending.is_empty());
        assert!(pending.origin.is_none());
    }

    #[test]
    fn upload_mesh_bytes_accounts_for_packed_solid_and_translucent_budgets() {
        let vertex = crate::mesher::TerrainVertex {
            pos: [0.0; 3],
            uv: [0; 2],
            layer: 0,
            light: 0,
            color: 0,
        };
        assert_eq!(upload_mesh_bytes(&SectionMesh::default()), 0);

        // Unpacked solid + translucent: 24 bytes per vertex.
        let mut unpacked = SectionMesh::default();
        unpacked.solid.resize(16, vertex);
        unpacked.translucent.resize(4, vertex);
        assert_eq!(upload_mesh_bytes(&unpacked), (16 + 4) * 24);

        // Packed solid with solid vertices also present: uses compact packed records (24 B each),
        // matching Renderer::upload_mesh, plus translucent vertices.
        let mut packed_with_solid = SectionMesh::default();
        packed_with_solid.solid.resize(400, vertex);
        packed_with_solid.packed.resize(100, [0u32; 6]);
        packed_with_solid.translucent.resize(12, vertex);
        assert_eq!(upload_mesh_bytes(&packed_with_solid), (100 + 12) * 24);

        // Packed-only mesh (empty solid Vec) still accounts for packed.len() * 24 bytes.
        let mut packed_only = SectionMesh::default();
        packed_only.packed.resize(50, [0u32; 6]);
        assert_eq!(upload_mesh_bytes(&packed_only), 50 * 24);

        // Verify byte budget enforcement stops before exceeding budget once bytes > 0,
        // while still allowing the first section and zero-byte empty sections.
        let mut pending = PendingUploads::new();
        let mut m1 = SectionMesh::default();
        m1.packed.resize(40, [0u32; 6]); // 960 B
        let mut m2 = SectionMesh::default();
        m2.packed.resize(40, [0u32; 6]); // 960 B
        let mut spent = Vec::new();
        pending.push_batch(
            vec![
                ((0, 0, 0), m1),
                ((1, 0, 0), SectionMesh::default()), // 0 B
                ((2, 0, 0), m2),
            ],
            |_| true,
            ((0, 0), 0),
            false,
            &mut spent,
        );
        let budget = 1024u64;
        let mut bytes = 0u64;
        let mut uploaded = Vec::new();
        while let Some((_, mesh)) = pending.peek_nearest() {
            let size = upload_mesh_bytes(mesh);
            if bytes > 0 && bytes + size > budget {
                break;
            }
            let (key, _mesh) = pending.pop_nearest().expect("peeked above");
            uploaded.push(key);
            bytes += size;
        }
        assert_eq!(uploaded, [(0, 0, 0), (1, 0, 0)]);
        assert_eq!(bytes, 960);
        assert_eq!(pending.len(), 1);
        assert!(pending.contains(&(2, 0, 0)));
    }

    #[test]
    fn pending_uploads_shrink_to_fit_compacts_non_empty_and_empty_slabs() {
        let mut pending = PendingUploads::new();
        let origin = ((0, 0), 0);
        let mut spent = Vec::new();
        // Push 600 sections across 3 slab chunks (256 slots/chunk).
        pending.push_batch(
            (0..600)
                .map(|x| ((x, 0, 0), tagged_mesh(x as u64 + 1)))
                .collect(),
            |_| true,
            origin,
            false,
            &mut spent,
        );
        assert_eq!(pending.slots.chunks.len(), 3);

        // Remove the first 597 entries so only 3 entries in chunk 2 survive.
        pending.remove_keys((0..597).map(|x| (x, 0, 0)), &mut spent);
        assert_eq!(pending.len(), 3);
        assert_eq!(pending.slots.chunks.len(), 3);
        assert_eq!(pending.slots.free.len(), 597);

        // Non-empty shrink_to_fit must compact live meshes into a single right-sized chunk.
        pending.shrink_to_fit();
        assert_eq!(pending.len(), 3);
        assert_eq!(pending.slots.chunks.len(), 1);
        assert_eq!(pending.slots.chunks[0].len(), 3);
        assert!(pending.slots.free.is_empty());

        let popped: Vec<_> = std::iter::from_fn(|| pending.pop_nearest())
            .map(|(k, m)| (k, m.visibility))
            .collect();
        assert_eq!(
            popped,
            [((597, 0, 0), 598), ((598, 0, 0), 599), ((599, 0, 0), 600)]
        );
        assert!(pending.is_empty());

        // Empty shrink_to_fit must release all chunk and free-list storage.
        pending.shrink_to_fit();
        assert!(pending.slots.chunks.is_empty());
        assert_eq!(pending.slots.chunks.capacity(), 0);
        assert!(pending.slots.free.is_empty());
        assert_eq!(pending.slots.free.capacity(), 0);
    }

    #[test]
    fn pending_uploads_clear_and_multi_chunk_slot_reuse() {
        let mut pending = PendingUploads::new();
        let origin = ((0, 0), 0);
        let mut spent = Vec::new();
        pending.push_batch(
            (0..600)
                .map(|x| ((x, 0, 0), tagged_mesh(x as u64)))
                .collect(),
            |_| true,
            origin,
            false,
            &mut spent,
        );
        assert_eq!(pending.slots.chunks.len(), 3);

        // Remove 300 entries spanning multiple chunks, then insert 300 new entries:
        // freed slots must be reused without allocating additional chunks.
        pending.remove_keys((0..300).map(|x| (x * 2, 0, 0)), &mut spent);
        assert_eq!(pending.len(), 300);
        assert_eq!(pending.slots.free.len(), 300);

        pending.push_batch(
            (1000..1300)
                .map(|x| ((x, 0, 0), tagged_mesh(x as u64)))
                .collect(),
            |_| true,
            origin,
            false,
            &mut spent,
        );
        assert_eq!(pending.len(), 600);
        assert_eq!(pending.slots.chunks.len(), 3);
        assert!(pending.slots.free.is_empty());

        // Clearing resets the slab cleanly and allows fresh inserts afterwards.
        pending.clear();
        assert!(pending.is_empty());
        assert!(pending.slots.chunks.is_empty());
        assert!(pending.slots.free.is_empty());

        pending.push_batch(
            vec![((4, 0, 0), tagged_mesh(44)), ((1, 0, 0), tagged_mesh(11))],
            |_| true,
            origin,
            false,
            &mut spent,
        );
        assert_eq!(
            pending.peek_nearest().map(|(k, m)| (k, m.visibility)),
            Some(((1, 0, 0), 11))
        );
        assert_eq!(
            pending.pop_nearest().map(|(k, m)| (k, m.visibility)),
            Some(((1, 0, 0), 11))
        );
        assert_eq!(
            pending.pop_nearest().map(|(k, m)| (k, m.visibility)),
            Some(((4, 0, 0), 44))
        );
        assert!(pending.pop_nearest().is_none());
    }

    /// The frame never waits for a worker: while one holds the mailbox, the
    /// frame takes nothing and finds the results, in order, the next time.
    #[test]
    fn the_frame_takes_finished_jobs_without_waiting() {
        let mailbox = Mailbox::default();
        let lit = |seq| Done::Lit(0, 0, Vec::new(), seq);
        mailbox.send(lit(1));
        mailbox.send(lit(2));
        let mut finished = VecDeque::new();
        let sending = mailbox.done.lock().unwrap();
        mailbox.take_into(&mut finished);
        assert!(finished.is_empty());
        assert!(mailbox.try_recv().is_none());
        drop(sending);
        mailbox.take_into(&mut finished);
        assert!(matches!(
            finished.make_contiguous(),
            [Done::Lit(_, _, _, 1), Done::Lit(_, _, _, 2)]
        ));
        mailbox.take_into(&mut finished);
        assert!(finished.is_empty());
        let waiting = std::time::Instant::now();
        assert!(
            mailbox
                .recv_timeout(std::time::Duration::from_millis(10))
                .is_none()
        );
        assert!(waiting.elapsed() >= std::time::Duration::from_millis(10));
    }

    #[test]
    fn mailbox_take_into_reuses_buffer_and_preserves_order() {
        let mailbox = Mailbox::default();
        let lit = |seq| Done::Lit(0, 0, Vec::new(), seq);
        mailbox.send(lit(10));
        mailbox.send(lit(20));
        let mut scratch = VecDeque::with_capacity(8);
        let sending = mailbox.done.lock().unwrap();
        mailbox.take_into(&mut scratch);
        assert!(scratch.is_empty());
        drop(sending);
        mailbox.take_into(&mut scratch);
        let seqs: Vec<u64> = scratch
            .drain(..)
            .map(|done| match done {
                Done::Lit(_, _, _, seq) => seq,
                _ => unreachable!(),
            })
            .collect();
        assert_eq!(seqs, [10, 20]);
        assert!(scratch.capacity() > 0);
        // Taking from an empty mailbox leaves scratch empty without disturbing capacity.
        let cap = scratch.capacity();
        mailbox.take_into(&mut scratch);
        assert!(scratch.is_empty());
        assert_eq!(scratch.capacity(), cap);
    }

    /// A section of nothing but the server's air that a mod draws a ghost block in goes to a
    /// worker; only the others are resolved as empty.
    #[test]
    fn an_all_air_section_with_a_ghost_block_is_meshed() {
        let mut world = World::new(BlockStateId(0), 0);
        for z in -1..=1 {
            for x in -1..=1 {
                world.chunks.insert((x, z), Arc::new(Chunk::empty(x, z)));
            }
        }
        assert!(world.set_ghost([8, 72, 8], horizon_world::registry::BlockStateId(1), |_| 0));
        let ghosts = (72 - world.bottom_y()) >> 4;
        let mask = SectionMask::below(24);
        world.dirty_sections.insert_column_mask((0, 0), mask);
        let (mut jobs, mut uploads) = (Vec::new(), Vec::new());
        submit_mesh_candidates(
            &mut world,
            &mut vec![(0, 0, 0, mask)],
            64,
            7,
            0,
            &air_mesh_settings(),
            &mut Default::default(),
            &mut Default::default(),
            &mut Default::default(),
            |_| {},
            true,
            &mut Default::default(),
            &mut uploads,
            &mut 0,
            &mut 0,
            &mut None,
            &mut jobs,
        );
        let meshed: Vec<_> = jobs
            .iter()
            .map(|job| match job.job {
                Job::Mesh(x, sy, z, ..) => (x, sy, z),
                _ => unreachable!(),
            })
            .collect();
        assert_eq!(meshed, [(0, ghosts, 0)]);
        assert_eq!(uploads.len(), 23);
    }

    #[test]
    fn split_mesh_batches_reuse_a_drawn_region_until_its_inputs_change() {
        let mut world = World::new(BlockStateId(0), 0);
        for z in -1..=1 {
            for x in -1..=1 {
                world.chunks.insert((x, z), Arc::new(Chunk::empty(x, z)));
            }
        }
        assert!(world.set_ghost([8, 72, 8], BlockStateId(1), |_| 0));
        world
            .dirty_sections
            .insert_column_mask((0, 0), SectionMask::below(24));
        let mut split_region = None;
        let mut submit = |world: &mut World| {
            let sections = world.dirty_sections.column(0, 0);
            let mut jobs = Vec::new();
            let (submitted, _) = submit_mesh_candidates(
                world,
                &mut vec![(0, 0, 0, sections)],
                1,
                7,
                0,
                &air_mesh_settings(),
                &mut Default::default(),
                &mut Default::default(),
                &mut Default::default(),
                |_| {},
                false,
                &mut Default::default(),
                &mut Vec::new(),
                &mut 0,
                &mut 0,
                &mut split_region,
                &mut jobs,
            );
            assert_eq!(submitted, 1);
            let Job::Mesh(.., region, _, _, _) = jobs.pop().unwrap().job else {
                unreachable!();
            };
            region
        };
        let first = submit(&mut world);
        assert_eq!(first.drawn()[1][1].as_ref().unwrap().block(8, 72, 8).0, 1);
        assert!(std::ptr::eq(first.drawn(), submit(&mut world).drawn()));

        assert!(world.set_ghost([8, 72, 8], BlockStateId(2), |_| 0));
        let ghost_changed = submit(&mut world);
        assert_eq!(
            ghost_changed.drawn()[1][1]
                .as_ref()
                .unwrap()
                .block(8, 72, 8)
                .0,
            2
        );
        assert!(Arc::ptr_eq(&ghost_changed, &submit(&mut world)));

        let neighbour = Arc::make_mut(world.chunks.get_mut(&(-1, 0)).unwrap());
        neighbour.set(8, 72, 8, 3);
        let chunk_changed = submit(&mut world);
        assert_eq!(
            chunk_changed.drawn()[1][0]
                .as_ref()
                .unwrap()
                .block(8, 72, 8)
                .0,
            3
        );
    }

    #[test]
    fn order_column_sections_prioritizes_surface_section_first() {
        let mut chunk = Chunk::empty(0, 0);
        // Place ocean surface block in section 7 (y = 62 -> sy = (62 - (-64)) / 16 = 7).
        chunk.set(0, 62, 0, 1);
        let mut buf = [0i32; SectionMask::CAPACITY];
        let count = order_column_sections(SectionMask::below(24), Some(&chunk), 0, &mut buf);
        assert_eq!(count, 24);
        assert_eq!(buf[0], 7);
        assert_eq!(&buf[1..3], &[6, 8]);
        assert_eq!(&buf[3..5], &[5, 9]);
        // All-air column falls back to ascending section order.
        let empty = Chunk::empty(0, 0);
        let count = order_column_sections(SectionMask::below(4), Some(&empty), 0, &mut buf);
        assert_eq!(&buf[..count], &[0, 1, 2, 3]);
    }

    #[test]
    fn dropping_unsaved_far_protos_clears_decorated_markers() {
        let world = World::new(BlockStateId(0), 0);
        let mut written = FxHashSet::from_iter([(11, 0)]);
        let mut protos: FxHashMap<(i32, i32), Option<Proto>> = FxHashMap::from_iter([
            ((10, 0), Some(Box::new(()) as Proto)),
            ((11, 0), Some(Box::new(()) as Proto)),
            ((12, 0), Some(Box::new(()) as Proto)),
        ]);
        let mut light_views = FxHashMap::from_iter([((10, 0), Arc::new(Chunk::empty(10, 0)))]);
        let mut decorated = FxHashSet::from_iter([(10, 0), (11, 0), (12, 0)]);
        let finishing = FxHashSet::from_iter([(12, 0)]);

        let to_save = drop_unsaved_protos(
            vec![(10, 0), (11, 0), (12, 0)],
            &mut written,
            &mut protos,
            &mut light_views,
            &mut decorated,
            &finishing,
            &world,
        );

        assert_eq!(to_save, vec![(11, 0)]);
        assert!(!protos.contains_key(&(10, 0)));
        assert!(!light_views.contains_key(&(10, 0)));
        assert!(!decorated.contains(&(10, 0)));
        assert!(protos.contains_key(&(11, 0)));
        assert!(decorated.contains(&(11, 0)));
        assert!(!protos.contains_key(&(12, 0)));
        assert!(decorated.contains(&(12, 0)));
    }

    #[derive(Default)]
    struct MeshPass {
        meshed: FxHashSet<(i32, i32)>,
        meshing: FxHashMap<(i32, i32, i32), u64>,
        compile_started: SectionMap<u64>,
        uploads: Vec<((i32, i32, i32), SectionMesh)>,
        sequence: u64,
        order: u64,
        jobs: Vec<Queued>,
        cancelled: Vec<u64>,
    }

    impl MeshPass {
        fn submit(&mut self, world: &mut World, room: usize, skip_all_air: bool) -> (usize, usize) {
            let mut candidates: Vec<_> = world
                .dirty_sections
                .columns()
                .map(|((x, z), mask)| (i64::from(x * x + z * z), x, z, mask))
                .collect();
            submit_mesh_candidates(
                world,
                &mut candidates,
                room,
                usize::MAX, // Isolate the section budget from shared mesh timings.
                0,
                &air_mesh_settings(),
                &mut self.meshed,
                &mut Default::default(),
                &mut self.meshing,
                |seq| self.cancelled.push(seq),
                skip_all_air,
                &mut self.compile_started,
                &mut self.uploads,
                &mut self.sequence,
                &mut self.order,
                &mut None,
                &mut self.jobs,
            )
        }
    }

    #[test]
    fn submit_mesh_candidates_respects_section_budget_and_keeps_unsubmitted_dirty() {
        let mut world = World::new(BlockStateId(0), 0);
        for z in -1..=1 {
            for x in -1..=2 {
                let mut chunk = Chunk::empty(x, z);
                if (x, z) == (0, 0) {
                    // Surface block in section 7 (y = 62 -> sy = 7).
                    chunk.set(0, 62, 0, 1);
                }
                world.chunks.insert((x, z), Arc::new(chunk));
            }
        }
        world
            .dirty_sections
            .insert_column_mask((0, 0), SectionMask::below(24));
        world
            .dirty_sections
            .insert_column_mask((1, 0), SectionMask::below(4));

        let mut pass = MeshPass::default();

        // A pass's jobs in the order the queue runs them once they are in it.
        let drain_sections = |jobs: &mut Vec<Queued>| -> Vec<(i32, i32, i32)> {
            let mut queue = BinaryHeap::from(std::mem::take(jobs));
            let mut out = Vec::new();
            while let Some(item) = queue.pop() {
                if let Job::Mesh(x, sy, z, ..) = item.job {
                    out.push((x, sy, z));
                }
            }
            out
        };

        // Pass 1: room (3) < column (0, 0)'s 24 dirty sections.
        let (submitted, resolved) = pass.submit(&mut world, 3, false);
        assert_eq!(submitted, 3);
        assert_eq!(
            resolved, 0,
            "skipping off: even all-air sections queue jobs"
        );
        let first_batch = drain_sections(&mut pass.jobs);
        assert_eq!(first_batch, vec![(0, 7, 0), (0, 6, 0), (0, 8, 0)]);
        assert!(!pass.meshed.contains(&(0, 0)));
        assert_eq!(world.dirty_sections.len(), 21 + 4);
        for sy in [6, 7, 8] {
            assert!(!world.dirty_sections.contains(&(0, sy, 0)));
        }
        for sy in (0..24).filter(|sy| ![6, 7, 8].contains(sy)) {
            assert!(world.dirty_sections.contains(&(0, sy, 0)));
        }
        for sy in 0..4 {
            assert!(world.dirty_sections.contains(&(1, sy, 0)));
        }

        // Pass 2: room (22) finishes column (0, 0)'s remaining 21 sections plus 1 from (1, 0).
        let (submitted, resolved) = pass.submit(&mut world, 22, false);
        assert_eq!(submitted, 22);
        assert_eq!(resolved, 0);
        let second_batch = drain_sections(&mut pass.jobs);
        assert!(pass.meshed.contains(&(0, 0)));
        assert!(!pass.meshed.contains(&(1, 0)));
        assert_eq!(world.dirty_sections.len(), 3);
        assert!(!world.dirty_sections.contains(&(1, 0, 0)));
        for sy in 1..4 {
            assert!(world.dirty_sections.contains(&(1, sy, 0)));
        }

        // Pass 3: room (10) drains the remaining 3 sections of (1, 0).
        let (submitted, resolved) = pass.submit(&mut world, 10, false);
        assert_eq!(submitted, 3);
        assert_eq!(resolved, 0);
        assert!(pass.uploads.is_empty());
        assert!(pass.compile_started.is_empty());
        let third_batch = drain_sections(&mut pass.jobs);
        assert!(pass.meshed.contains(&(1, 0)));
        assert!(world.dirty_sections.is_empty());

        let all: FxHashSet<_> = first_batch
            .into_iter()
            .chain(second_batch)
            .chain(third_batch)
            .collect();
        assert_eq!(all.len(), 28);
        assert_eq!(pass.meshing.len(), 28);
    }

    /// A world whose centre column `(0, 0)` and eight neighbours are empty,
    /// for `submit_mesh_candidates` tests: the centre chunk is replaced by
    /// the test when it needs blocks.
    fn air_mesh_world() -> World {
        let mut world = World::new(BlockStateId(0), 0);
        for z in -1..=1 {
            for x in -1..=1 {
                world.chunks.insert((x, z), Arc::new(Chunk::empty(x, z)));
            }
        }
        world
    }

    fn air_mesh_settings() -> MeshSettings {
        MeshSettings {
            nether: false,
            shader_pack_lighting: false,
            separate_ao: false,
            shader_pack: false,
            looks: false,
            ray_looks: false,
            zoom: BiomeZoom::new(0),
            blend_radius: 0,
            smooth_lighting: true,
            cutout_leaves: true,
            better_grass_mode: Default::default(),
            opaque_ice: false,
            translucent_layers: Arc::from([]),
            block_layers: Arc::default(),
            leaf_culling: LeafCullingMode::Off,
            defer: false,
            distant: false,
            merge_distant: false,
            flat_light: false,
        }
    }

    #[test]
    fn superseded_queued_meshes_are_skipped_before_compilation() {
        struct MeshOnly;
        impl ChunkGenerator for MeshOnly {
            type Worker = ();
            fn worker(&self) {}
            fn proto(&self, _: &mut (), _: i32, _: i32) -> Proto {
                unreachable!()
            }
            fn finish(&self, _: Proto) -> Chunk {
                unreachable!()
            }
        }
        let (_scratch, context) = worker_fixture();
        let generator = Arc::new(MeshOnly);
        let mut streaming = Streaming::new(generator.clone(), context.clone(), 1);
        // Drive this source by hand. The registered workers have a separate, empty queue.
        streaming.shared = Arc::new(Shared::new(context.clone()));
        let source = Jobs {
            shared: streaming.shared.clone(),
            generator,
            light: context.light.clone(),
            locals: PerWorker::new(1),
            workers: Arc::new(GeneratorWorkers::new(1)),
        };
        let mut world = air_mesh_world();
        Arc::make_mut(world.chunks.get_mut(&(0, 0)).unwrap()).set(8, 62, 8, 1);
        let mut pass = MeshPass::default();
        let submit = |pass: &mut MeshPass, world: &mut World, sections: &[i32]| {
            for &sy in sections {
                world.dirty_sections.insert((0, sy, 0));
            }
            assert_eq!(pass.submit(world, 4, false), (sections.len(), 0));
            let mut queue = source.shared.queue.lock().unwrap();
            queue.cancelled_meshes.extend(pass.cancelled.drain(..));
            queue.pending.extend(pass.jobs.drain(..));
        };

        submit(&mut pass, &mut world, &[7]);
        assert!(source.run(0)); // The first result is still in the mailbox.
        submit(&mut pass, &mut world, &[7]);
        submit(&mut pass, &mut world, &[7, 8]); // Supersede the queued job for section 7.
        while source.run(0) {}
        let mut finished = VecDeque::new();
        source.shared.done.take_into(&mut finished);
        assert!(matches!(
            finished.make_contiguous(),
            [
                Done::Meshed(0, 7, 0, _, 1),
                Done::Meshed(0, 7, 0, _, 3),
                Done::Meshed(0, 8, 0, _, 4)
            ]
        ));

        streaming.meshing = pass.meshing;
        let plan = streaming.resume_plan_update(
            &mut world,
            PlanResume {
                sweep: false,
                uploads: Vec::new(),
                stale: Vec::new(),
                stale_sequences: SmallVec::new(),
                deferred: Vec::new().into_iter(),
                received: finished,
            },
        );
        let PlanStep::Ready(update) = plan else {
            panic!("meshes do not ask for a save");
        };
        assert_eq!(
            update
                .uploads
                .iter()
                .map(|(key, _)| *key)
                .collect::<Vec<_>>(),
            [(0, 7, 0), (0, 8, 0)]
        );
        assert_eq!(streaming.compile_started.get(&(0, 7, 0)), Some(&3));
        assert_eq!(streaming.compile_started.get(&(0, 8, 0)), Some(&4));
        assert!(streaming.meshing.is_empty());
        assert!(
            source
                .shared
                .queue
                .lock()
                .unwrap()
                .cancelled_meshes
                .is_empty()
        );
    }

    /// The mesh a worker sends for uniform air when no mod section geometry
    /// draws into it: nothing drawn, every face visible.
    fn assert_empty_section_mesh(mesh: &SectionMesh) {
        assert!(mesh.solid.is_empty(), "solid");
        assert!(mesh.translucent.is_empty(), "translucent");
        assert!(mesh.packed.is_empty(), "packed");
        assert!(mesh.block_entities.is_empty(), "block entities");
        assert!(mesh.lights.is_empty(), "lights");
        assert_eq!(mesh.visibility, crate::mesher::ALL_VISIBLE);
    }

    /// A fresh all-air section queues no job (#17408): it is resolved with
    /// the empty mesh a worker would have sent, so the column still counts
    /// as meshed and its compile start is recorded.
    #[test]
    fn submit_mesh_candidates_resolves_fresh_all_air_sections_without_jobs() {
        let mut world = air_mesh_world();
        world
            .dirty_sections
            .insert_column_mask((0, 0), SectionMask::below(4));
        let mut pass = MeshPass::default();
        let (submitted, resolved) = pass.submit(&mut world, 10, true);

        assert_eq!((submitted, resolved), (0, 4));
        assert!(pass.jobs.is_empty(), "no mesh job for an all-air section");
        let keys: Vec<_> = pass.uploads.iter().map(|(key, _)| *key).collect();
        assert_eq!(keys, vec![(0, 0, 0), (0, 1, 0), (0, 2, 0), (0, 3, 0)]);
        for (_, mesh) in &pass.uploads {
            assert_empty_section_mesh(mesh);
        }
        assert!(
            pass.meshing.is_empty(),
            "resolved sections are not in flight"
        );
        for sy in 0..4i32 {
            assert_eq!(
                pass.compile_started.get(&(0, sy, 0)),
                Some(&(sy as u64 + 1))
            );
        }
        assert!(pass.meshed.contains(&(0, 0)), "the column counts as meshed");
        assert!(world.dirty_sections.is_empty());
    }

    /// With mod section geometry in play (`skip_all_air` off) an all-air
    /// section still queues its job, because a worker's mesh for it may
    /// carry quads the renderer that registered the geometry drew.
    #[test]
    fn submit_mesh_candidates_queues_all_air_sections_when_skipping_is_off() {
        let mut world = air_mesh_world();
        world
            .dirty_sections
            .insert_column_mask((0, 0), SectionMask::below(2));
        let mut pass = MeshPass::default();
        let (submitted, resolved) = pass.submit(&mut world, 10, false);

        assert_eq!((submitted, resolved), (2, 0));
        assert_eq!(pass.jobs.len(), 2);
        assert!(pass.uploads.is_empty());
        assert_eq!(pass.meshing.len(), 2);
        assert!(pass.compile_started.is_empty());
        assert!(pass.meshed.contains(&(0, 0)));
        assert!(world.dirty_sections.is_empty());
    }

    /// A section that had a block, was broken down to all-air, and has a
    /// mesh in flight from before the break: resolving it emits the empty
    /// mesh whose upload releases the section's old GPU mesh (no ghost
    /// geometry) and drops the in-flight entry, so that job's stale result
    /// is discarded on arrival instead of resurrecting the old mesh.
    #[test]
    fn submit_mesh_candidates_clears_stale_mesh_when_section_becomes_all_air() {
        let mut world = air_mesh_world();
        // The section's only block (section 7, y = 62) was broken.
        let mut center = Chunk::empty(0, 0);
        center.set(0, 62, 0, 1);
        center.set(0, 62, 0, 0);
        world.chunks.insert((0, 0), Arc::new(center));
        world.dirty_sections.insert((0, 7, 0));
        // A mesh of the section was accepted earlier (compile start 40) and
        // a remesh dispatched at 41 is still in flight.
        let mut pass = MeshPass {
            meshing: FxHashMap::from_iter([((0, 7, 0), 41)]),
            compile_started: SectionMap::from_iter([((0, 7, 0), 40)]),
            sequence: 41,
            ..Default::default()
        };
        let (submitted, resolved) = pass.submit(&mut world, 10, true);

        assert_eq!((submitted, resolved), (0, 1));
        assert!(pass.jobs.is_empty());
        assert_eq!(pass.uploads.len(), 1);
        let (key, mesh) = &pass.uploads[0];
        assert_eq!(*key, (0, 7, 0));
        assert_empty_section_mesh(mesh);
        assert!(
            !pass.meshing.contains_key(&(0, 7, 0)),
            "the pre-break job's result must be stale on arrival"
        );
        assert_eq!(pass.compile_started.get(&(0, 7, 0)), Some(&42));
        assert_eq!(pass.cancelled, [41]);
        assert!(pass.meshed.contains(&(0, 0)));
        assert!(world.dirty_sections.is_empty());
    }

    /// A section holding a single block, and one holding a single fluid
    /// block, queue normally; only the uniform-air section beside them in
    /// the same column is resolved.
    #[test]
    fn submit_mesh_candidates_queues_single_block_and_fluid_sections() {
        let mut world = air_mesh_world();
        let mut center = Chunk::empty(0, 0);
        center.set(0, 62, 0, 1);
        center.set(0, 78, 0, 2);
        world.chunks.insert((0, 0), Arc::new(center));
        let mut mask = SectionMask::EMPTY;
        for sy in [7usize, 8, 9] {
            mask.insert(sy);
        }
        world.dirty_sections.insert_column_mask((0, 0), mask);
        let mut pass = MeshPass::default();
        let (submitted, resolved) = pass.submit(&mut world, 10, true);

        assert_eq!((submitted, resolved), (2, 1));
        let mut job_sections = Vec::new();
        for job in &pass.jobs {
            if let Job::Mesh(x, sy, z, ..) = &job.job {
                job_sections.push((*x, *sy, *z));
            }
        }
        job_sections.sort();
        assert_eq!(job_sections, vec![(0, 7, 0), (0, 8, 0)]);
        let mut meshing_keys: Vec<_> = pass.meshing.keys().copied().collect();
        meshing_keys.sort();
        assert_eq!(meshing_keys, vec![(0, 7, 0), (0, 8, 0)]);
        assert_eq!(pass.uploads.len(), 1);
        let (key, mesh) = &pass.uploads[0];
        assert_eq!(*key, (0, 9, 0));
        assert_empty_section_mesh(mesh);
        assert!(pass.compile_started.contains_key(&(0, 9, 0)));
        assert!(!pass.compile_started.contains_key(&(0, 7, 0)));
        assert!(pass.meshed.contains(&(0, 0)));
        assert!(world.dirty_sections.is_empty());
    }

    #[test]
    fn edge_waves_preserve_all_work_and_do_not_starve_under_arrivals() {
        use std::time::Duration;
        let frame = Duration::from_micros(500);
        let mut ready = 33;
        let mut sent = 0;
        for i in 0..=12 {
            let take = edge_wave_limit(ready, frame, frame * i);
            if i == 0 {
                assert!(take < ready);
            }
            assert!((1..=ready).contains(&take));
            sent += take;
            ready -= take;
            if i < 12 {
                ready += 1;
            }
        }
        assert_eq!((sent, ready), (45, 0));
        assert_eq!(
            edge_wave_limit(33, Duration::from_millis(16), Duration::ZERO),
            33
        );
        assert_eq!(edge_wave_limit(1, Duration::ZERO, Duration::ZERO), 1);
    }

    /// Whether the forgotten columns are few (looked up by key) or many
    /// (one pass over each store), exactly their pending sections go.
    #[test]
    fn forgotten_columns_lose_their_pending_sections_either_way() {
        let pending: Vec<(i32, i32, i32)> = (0..4)
            .flat_map(|x| (0..3).map(move |sy| (x, sy, -x)))
            .collect();
        for gone in [
            vec![(1, -1)],
            (0..400)
                .map(|x| (x, -x))
                .filter(|&c| c != (2, -2))
                .collect(),
        ] {
            let gone: FxHashSet<(i32, i32)> = gone.into_iter().collect();
            let mut meshing: FxHashMap<_, u64> = pending.iter().map(|&k| (k, 1)).collect();
            let mut started: SectionMap<u64> = pending.iter().map(|&k| (k, 1)).collect();
            let mut waiting = FxHashMap::<_, SectionMask>::default();
            for &(x, sy, z) in &pending {
                waiting.entry((x, z)).or_default().insert(sy as usize);
            }
            forget_pending_sections(&mut meshing, &mut started, &mut waiting, &gone, 3, |_| {});
            let mut left: Vec<_> = waiting
                .into_iter()
                .flat_map(|((x, z), mask)| mask.iter().map(move |sy| (x, sy as i32, z)))
                .collect();
            left.sort();
            let expected: Vec<_> = pending
                .iter()
                .copied()
                .filter(|&(x, _, z)| !gone.contains(&(x, z)))
                .collect();
            assert_eq!(left, expected, "{} gone", gone.len());
            let mut left: Vec<_> = meshing.into_keys().collect();
            left.sort();
            assert_eq!(left, expected);
            let mut left: Vec<_> = started.keys().collect();
            left.sort();
            assert_eq!(left, expected);
        }
    }

    /// Edits in two neighbouring columns light those and the ten around
    /// them again; a column next to one that can't be lit whole keeps its
    /// edits in the frame.
    #[test]
    fn whole_relights_cover_the_edited_columns_and_their_neighbours() {
        // Blocks in columns (0, 0) and (1, 0).
        let positions = vec![(3, 70, 4), (15, 64, 15), (16, 80, 0), (31, 64, 9)];
        let (columns, inline) = whole_relight_columns(positions.clone(), |_, _| true);
        let mut columns: Vec<_> = columns.into_iter().collect();
        columns.sort();
        let expected: Vec<(i32, i32)> = (-1..=2)
            .flat_map(|x| (-1..=1).map(move |z| (x, z)))
            .collect();
        assert_eq!(columns, expected);
        assert!(inline.is_empty());
        // (2, 1) is next to (1, 0) only: (0, 0) is still lit whole.
        let (columns, inline) = whole_relight_columns(positions, |x, z| (x, z) != (2, 1));
        assert_eq!(inline, vec![(16, 80, 0), (31, 64, 9)]);
        assert_eq!(columns.len(), 9);
        assert!(columns.contains(&(-1, -1)) && columns.contains(&(1, 1)));
        // Negative coordinates floor to their column.
        let (west, _) = whole_relight_columns(vec![(-1, 64, -17)], |_, _| true);
        assert!(west.contains(&(-2, -3)) && west.contains(&(0, -1)) && west.len() == 9);
    }

    /// Updates at the usual rate keep the usual jobs in flight; a tick that
    /// left no slack gets as many periods' worth; a stall no more than the most.
    #[test]
    fn jobs_in_flight_scale_with_the_gap_since_the_last_update() {
        let ms = std::time::Duration::from_millis;
        // Pumped in a tick's slack, a frame at 60 a second, a tick on time, a
        // frame at 14 a second, a tick 24 ms late.
        for gap in [ms(0), ms(5), ms(16), ms(50), ms(71), ms(74)] {
            assert_eq!(in_flight_scale(gap, UPDATE_PERIOD), 1, "{gap:?}");
        }
        assert_eq!(in_flight_scale(ms(100), UPDATE_PERIOD), 2);
        // The spread bench's warm-up ticks (#11755).
        assert_eq!(in_flight_scale(ms(195), UPDATE_PERIOD), 4);
        assert_eq!(in_flight_scale(ms(400), UPDATE_PERIOD), 8);
        // An autosave, a level not ticked for an hour.
        for gap in [ms(2_000), std::time::Duration::from_secs(3_600)] {
            assert_eq!(in_flight_scale(gap, UPDATE_PERIOD), 8, "{gap:?}");
        }
    }

    #[test]
    fn mesh_admission_gate_cold_empty_heavy_light() {
        let ms = |n: u64| Some(n * 1_000_000);
        assert!(mesh_admission_fits(100, None, 7), "cold admits");
        assert!(mesh_admission_fits(0, ms(500), 7), "empty pool admits");
        assert!(mesh_admission_fits(4, ms(30), 7), "5*30ms fits 7*25ms");
        assert!(!mesh_admission_fits(5, ms(30), 7), "6*30ms exceeds 7*25ms");
        assert!(mesh_admission_fits(100, ms(1), 7), "101*1ms fits 175ms");
        assert!(
            !mesh_admission_fits(1, ms(200), 7),
            "1 in flight plus a heavy candidate exceeds"
        );
        assert!(mesh_admission_fits(0, ms(200), 7), "empty pool admits");
    }

    #[test]
    fn mesh_admission_simulation_keeps_workers_busy_for_fewer_ticks() {
        const WORKERS: usize = 7;
        const JOBS: usize = 28;
        const JOB_MS: u64 = 30;
        let estimate = Some(JOB_MS * 1_000_000);
        let simulate = |gated: bool| -> (usize, u64) {
            let mut remaining = JOBS;
            let mut queued = 0usize;
            let mut slots = [0u64; WORKERS];
            let mut busy_ticks = 0usize;
            let mut first_start = u64::MAX;
            for tick in 0..=JOBS as u64 {
                if gated {
                    while remaining > 0
                        && mesh_admission_fits(
                            queued + slots.iter().filter(|&&s| s > 0).count(),
                            estimate,
                            WORKERS,
                        )
                    {
                        queued += 1;
                        remaining -= 1;
                    }
                } else {
                    queued += remaining;
                    remaining = 0;
                }
                if queued + slots.iter().filter(|&&s| s > 0).count() > 0 {
                    first_start = first_start.min(tick);
                }
                for _ in 0..50 {
                    for slot in &mut slots {
                        if *slot > 0 {
                            *slot -= 1;
                            if *slot == 0 && queued > 0 {
                                queued -= 1;
                                *slot = JOB_MS;
                            }
                        } else if queued > 0 {
                            queued -= 1;
                            *slot = JOB_MS;
                        }
                    }
                }
                if slots.iter().all(|&s| s > 0) {
                    busy_ticks += 1;
                }
                if remaining == 0 && queued == 0 && slots.iter().all(|&s| s == 0) {
                    break;
                }
            }
            (busy_ticks, first_start)
        };
        let (gated_busy_ticks, gated_first_start) = simulate(true);
        let (ungated_busy_ticks, ungated_first_start) = simulate(false);
        assert!(
            gated_busy_ticks < ungated_busy_ticks,
            "gated {gated_busy_ticks} ticks vs count-only {ungated_busy_ticks}"
        );
        assert_eq!(gated_first_start, 0);
        assert_eq!(ungated_first_start, 0);
        assert!(gated_first_start <= ungated_first_start);
    }

    #[test]
    fn extra_meshes_yield_to_generation_for_one_update() {
        let mut world = air_mesh_world();
        world
            .dirty_sections
            .insert_column_mask((0, 0), SectionMask::below(2));
        let mut pass = MeshPass::default();
        pass.submit(&mut world, 2, false);
        // One ordinary mesh, one extra, and generation at the edge of the view.
        let restore = lower_extra_mesh_priority(&mut pass.jobs, 1);
        let mut queue = BinaryHeap::from(pass.jobs);
        let edge = Job::Generate(24, 0, None);
        queue.push(Queued {
            priority: queued_priority(24 * 24, 0, &edge),
            at: Some((24, 0)),
            bias: 0,
            order: 3,
            job: edge,
        });
        assert_eq!(queue.pop().and_then(|job| job.at), Some((0, 0)));
        assert_eq!(queue.peek().and_then(|job| job.at), Some((24, 0)));

        // On the next update the camera has not moved and the edge is still busy.
        if restore {
            rank_again(&mut queue, |x, z| i64::from(x * x + z * z));
        }
        assert_eq!(queue.pop().and_then(|job| job.at), Some((0, 0)));
    }

    #[test]
    fn queued_jobs_follow_the_centre() {
        let forced = HashSet::new();
        let ranges = |center| Ranges {
            center,
            radius: 32,
            extra: &[],
            forced: &forced,
            cover: None,
            forced_cover: None,
            band: None,
            alias: &NO_ALIAS,
        };
        let generate = |x, z, priority, order| Queued {
            priority,
            at: Some((x, z)),
            bias: 0,
            order,
            job: Job::Generate(x, z, None),
        };
        // Both queued around an earlier centre, where the farther job came first.
        let earlier = ranges((40, 0));
        let current = ranges((0, 0));
        let queued = || {
            BinaryHeap::from(vec![
                generate(3, 1, earlier.priority(3, 1) * 4, 1),
                generate(20, 0, earlier.priority(20, 0) * 4, 2),
                Queued {
                    priority: i64::MIN,
                    at: None,
                    bias: 0,
                    order: 3,
                    job: Job::Save(Vec::new()),
                },
            ])
        };
        let pops = |mut queue: BinaryHeap<Queued>| {
            std::iter::from_fn(move || queue.pop())
                .map(|q| q.at)
                .collect::<Vec<_>>()
        };
        assert_eq!(
            pops(queued()),
            [None, Some((20, 0)), Some((3, 1))],
            "the stale order"
        );
        let mut queue = queued();
        rank_again(&mut queue, |x, z| current.priority(x, z));
        assert_eq!(pops(queue), [None, Some((3, 1)), Some((20, 0))]);
        // The player moved: the job near the new centre goes first.
        let mut queue = BinaryHeap::from(vec![generate(3, 1, 0, 1), generate(20, 0, 1, 2)]);
        let moved = ranges((19, 0));
        rank_again(&mut queue, |x, z| moved.priority(x, z));
        assert_eq!(queue.pop().and_then(|q| q.at), Some((20, 0)));
    }

    /// `ChunkTaskPriorityQueue.release`: a column that unloaded keeps no queued job, so
    /// a teleport or a smaller render distance does not spend its workers on the world
    /// it left; the other columns' jobs and the jobs without a column (saves, meshes to
    /// free) stay, in the same order.
    #[test]
    fn a_released_column_keeps_no_queued_job() {
        let generate = |x, z, priority, order| Queued {
            priority,
            at: Some((x, z)),
            bias: 0,
            order,
            job: Job::Generate(x, z, None),
        };
        let save = |order| Queued {
            priority: i64::MIN,
            at: None,
            bias: 0,
            order,
            job: Job::Save(Vec::new()),
        };
        let queued = || JobQueue {
            pending: BinaryHeap::from([
                generate(0, 0, 0, 1),
                generate(0, 0, 4, 2),
                generate(1, 0, 8, 3),
                generate(9, 9, 12, 4),
                save(5),
            ]),
            ..Default::default()
        };
        let pops = |mut queue: BinaryHeap<Queued>| {
            std::iter::from_fn(move || queue.pop())
                .map(|q| q.at)
                .collect::<Vec<_>>()
        };
        // Nothing goes for a column that is still loaded, or for nothing at all.
        let mut queue = queued();
        assert_eq!(release_columns(&mut queue, &FxHashSet::default()), 0);
        assert_eq!(
            release_columns(&mut queue, &[(20, 20)].into_iter().collect()),
            0
        );
        assert_eq!(queue.pending.len(), 5);
        // Both of (0, 0)'s jobs go, its neighbour's and the save stay.
        let gone: FxHashSet<(i32, i32)> = [(0, 0)].into_iter().collect();
        assert_eq!(release_columns(&mut queue, &gone), 2);
        assert_eq!(pops(queue.pending), [None, Some((1, 0)), Some((9, 9))]);
        // Every column leaving at once: only the jobs without one are left.
        let mut queue = queued();
        let all: FxHashSet<(i32, i32)> = [(0, 0), (1, 0), (9, 9)].into_iter().collect();
        assert_eq!(release_columns(&mut queue, &all), 4);
        assert_eq!(pops(queue.pending), [None]);
    }

    /// What the scheduler counts as ready to light: every neighbour a
    /// finished column, or a decorated proto chunk past the area — the
    /// walk `light_region` makes without its snapshot.
    #[test]
    fn light_readiness_follows_the_region_a_light_job_reads() {
        let mut world = World::new(BlockStateId(0), 0);
        let chunk = Arc::new(Chunk::empty(0, 0));
        let nine = (-1..=1).flat_map(|dz| (-1..=1).map(move |dx| (dx, dz)));
        for key in nine {
            world.chunks.insert(key, chunk.clone());
        }
        // The kept area is the cross around (0, 0); the corners of the
        // 3x3 light reads lie past it.
        let in_range = |x: i32, z: i32| x.abs() + z.abs() <= 1;
        let none = FxHashSet::<(i32, i32)>::default();
        let empty = FxHashMap::<(i32, i32), Option<Proto>>::default();
        assert!(light_region_ready(
            &world,
            in_range,
            |_, _| false,
            &none,
            &empty,
            0,
            0
        ));
        // A corner is missing, and nothing stands in for it yet.
        world.chunks.remove(&(1, 1));
        assert!(!light_region_ready(
            &world,
            in_range,
            |_, _| false,
            &none,
            &empty,
            0,
            0
        ));
        // A decorated, checked-in proto chunk past the area lights against.
        let decorated: FxHashSet<(i32, i32)> = [(1, 1)].into_iter().collect();
        let mut protos: FxHashMap<(i32, i32), Option<Proto>> = Default::default();
        protos.insert((1, 1), Some(Box::new(()) as Proto));
        assert!(light_region_ready(
            &world,
            in_range,
            |_, _| false,
            &decorated,
            &protos,
            0,
            0
        ));
        // The proto is checked out to a job: it cannot be read.
        protos.insert((1, 1), None);
        assert!(!light_region_ready(
            &world,
            in_range,
            |_, _| false,
            &decorated,
            &protos,
            0,
            0
        ));
        // A neighbour inside the area waits for the chunk itself.
        world.chunks.remove(&(1, 0));
        let mut inside = decorated.clone();
        inside.insert((1, 0));
        protos.insert((1, 0), Some(Box::new(()) as Proto));
        assert!(!light_region_ready(
            &world,
            in_range,
            |_, _| false,
            &inside,
            &protos,
            0,
            0
        ));
    }

    /// A saved proto neighbour that arrived before its column was decorated
    /// (`receive_saved` holds it without a `decorated` mark) still gives its
    /// sections to the centre column's light layers, while a missing or
    /// checked-out proto counts for nothing.
    #[test]
    fn an_undecorated_saved_proto_neighbour_gives_its_sections_to_the_centre_light() {
        let sections = |_: &Proto| Some(SectionMask::single(4));
        let mut protos: FxHashMap<(i32, i32), Option<Proto>> = Default::default();
        // Nothing held at the neighbour yet: it counts for nothing.
        assert_eq!(proto_sections(&protos, &sections, 1, 0), None);
        // The saved proto is back (`receive_saved` holds it without a
        // `decorated` mark, and the helper never sees one): its sections
        // are published to the centre's light layers.
        protos.insert((1, 0), Some(Box::new(()) as Proto));
        assert_eq!(
            proto_sections(&protos, &sections, 1, 0),
            Some(SectionMask::single(4))
        );
        // Checked out to a job, it is unavailable again.
        protos.insert((1, 0), None);
        assert_eq!(proto_sections(&protos, &sections, 1, 0), None);
    }

    #[test]
    fn view_distance_is_vanillas_shape() {
        // ChunkTrackingView.isInViewDistance at render distance 12: a column
        // of slack on each axis, so 533 columns rather than the 441 of a
        // circle of radius 12.
        let count = |r: i32| {
            (-40..=40)
                .flat_map(|x| (-40..=40).map(move |z| (x, z)))
                .filter(|&(x, z)| in_view_distance((5, -7), r, x + 5, z - 7))
                .count()
        };
        assert_eq!(count(12), 533);
        assert_eq!(count(2), 25);
        for (x, z, inside) in [(12, 0, true), (13, 0, false), (9, 9, true), (10, 9, false)] {
            assert_eq!(in_view_distance((0, 0), 12, x, z), inside, "({x}, {z})");
            assert_eq!(
                in_view_distance((0, 0), 12, -z, -x),
                inside,
                "({}, {})",
                -z,
                -x
            );
        }
    }

    /// A view has arrived once the columns at both ends of each of its rows and
    /// columns are in: exactly those with a neighbour outside it, at every radius.
    /// Then it stays arrived until it changes; a view is `recent`, and waited for,
    /// `VIEW_WAIT` at most, and one of no radius not at all.
    #[test]
    fn a_view_has_arrived_once_its_outermost_columns_are_in() {
        let start = std::time::Instant::now();
        let center = (3, -4);
        for r in 0..=16 {
            let view: FxHashSet<(i32, i32)> = (-r - 1..=r + 1)
                .flat_map(|x| (-r - 1..=r + 1).map(move |z| (center.0 + x, center.1 + z)))
                .filter(|&(x, z)| in_view_distance(center, r, x, z))
                .collect();
            let arriving = |has: &dyn Fn((i32, i32)) -> bool| {
                ViewArrival::default().arriving((center, r), start, has)
            };
            assert!(!arriving(&|c| view.contains(&c)), "radius {r}");
            for &(x, z) in &view {
                let edge = [(x + 1, z), (x - 1, z), (x, z + 1), (x, z - 1)]
                    .iter()
                    .any(|c| !view.contains(c));
                let missing = arriving(&|c| c != (x, z) && view.contains(&c));
                assert_eq!(missing, edge, "radius {r}, column ({x}, {z})");
            }
        }
        let mut arrival = ViewArrival::default();
        let (none, all) = (|_| false, |_| true);
        assert!(arrival.arriving(((0, 0), 2), start, none));
        assert!(!arrival.arriving(((0, 0), 2), start, all));
        assert!(!arrival.arriving(((0, 0), 2), start, none));
        // Moved: waited for again, until `VIEW_WAIT` after the move.
        let (late, ms) = (start + VIEW_WAIT, std::time::Duration::from_millis(1));
        assert!(arrival.arriving(((1, 0), 2), start, none));
        assert!(arrival.arriving(((1, 0), 2), late - ms, none));
        assert!(arrival.recent(late - ms) && !arrival.recent(late));
        assert!(!arrival.arriving(((1, 0), 2), late, none));
        assert!(!arrival.arriving(((1, 0), -1), start, none));
    }

    struct GenerationFixture {
        world: World,
        center: (i32, i32),
        radius: i32,
        extra: Vec<((i32, i32), i32)>,
        forced: HashSet<(i32, i32)>,
        generating: FxHashSet<(i32, i32)>,
        failed: FxHashSet<(i32, i32)>,
        protos: FxHashMap<(i32, i32), Option<Proto>>,
        finishing: FxHashSet<(i32, i32)>,
        decorates: bool,
        remote: bool,
    }
    impl GenerationFixture {
        fn new(radius: i32, decorates: bool) -> Self {
            Self {
                world: World::new(horizon_world::registry::BlockStateId(0), 0),
                center: (0, 0),
                radius,
                extra: Vec::new(),
                forced: HashSet::new(),
                generating: Default::default(),
                failed: Default::default(),
                protos: Default::default(),
                finishing: Default::default(),
                decorates,
                remote: false,
            }
        }
        fn input(&self) -> GenerationInputs<'_> {
            GenerationInputs {
                ranges: Ranges {
                    center: self.center,
                    radius: self.radius,
                    extra: &self.extra,
                    forced: &self.forced,
                    cover: None,
                    forced_cover: None,
                    band: None,
                    alias: &NO_ALIAS,
                },
                world: &self.world,
                generating: &self.generating,
                failed: &self.failed,
                protos: &self.protos,
                finishing: &self.finishing,
                decorates: self.decorates,
                remote: self.remote,
                lent: None,
                foreign: None,
            }
        }
        fn fill(&mut self) {
            // Scheduler only reads membership. Share one real empty column to
            // keep a radius-32 fixture small; chunk content is never consulted.
            let chunk = Arc::new(Chunk::empty(0, 0));
            for (_, x, z) in baseline_candidates(self.input(), usize::MAX) {
                self.world.chunks.insert((x, z), chunk.clone());
            }
        }
        fn fill_steady(&mut self) {
            let chunk = Arc::new(Chunk::empty(0, 0));
            for (_, x, z) in baseline_candidates(self.input(), usize::MAX) {
                if self.input().ranges.in_range(x, z, 1) {
                    self.world.chunks.insert((x, z), chunk.clone());
                } else {
                    // Generation's outer neighbour margin remains proto;
                    // only columns in the finish range become resident.
                    self.protos.insert((x, z), Some(Box::new(())));
                }
            }
        }
        fn assert_same(&self, gate: &mut GenerationScan, capacity: usize) -> bool {
            let expected = baseline_candidates(self.input(), capacity);
            let result = gate.candidates(self.input(), capacity);
            assert_eq!(result.as_deref().unwrap_or(&[]), expected);
            result.is_some()
        }
    }

    /// A decoration that holds back another must have its whole region
    /// scheduled for generation even at the outer corners of the view.
    #[test]
    fn generation_covers_every_pending_decoration_region() {
        let band = Band {
            x0: -9,
            x1: 9,
            z0: 42,
            z1: 44,
            circle: Some(((0, 40), 6)),
        };
        for radius in [-1, 2, 8, 16, 32] {
            let mut f = GenerationFixture::new(radius, true);
            f.extra.push(((-43, 0), 3));
            f.forced.insert((43, 0));
            let input = || {
                let mut input = f.input();
                input.ranges.band = Some(&band);
                input
            };
            let generated: FxHashSet<_> = GenerationScan::default()
                .candidates(input(), usize::MAX)
                .unwrap()
                .into_iter()
                .map(|(_, x, z)| (x, z))
                .collect();
            let wait = DecorationWait {
                ranges: &input().ranges,
                world: &f.world,
                decorated: &FxHashSet::default(),
                protos: &f.protos,
                generating: &f.generating,
                failed: &f.failed,
                saves_beside_final: true,
            };
            for z in -36..=48 {
                for x in -50..=50 {
                    if wait.waits_for(x, z) {
                        for dz in -1..=1 {
                            for dx in -1..=1 {
                                assert!(
                                    generated.contains(&(x + dx, z + dz)),
                                    "incomplete decoration at ({x}, {z}), radius {radius}"
                                );
                            }
                        }
                    }
                }
            }
        }
    }

    // Original scheduling scan, without snapshot bookkeeping, for differential
    // correctness and timing. Keep this independent of the production gate.
    fn baseline_candidates(input: GenerationInputs<'_>, capacity: usize) -> Vec<(i64, i32, i32)> {
        if input.remote || input.generating.len() >= capacity {
            return Vec::new();
        }
        let margin: i32 = if input.decorates { 3 } else { 1 };
        let reach = if input.decorates { 2 } else { 1 };
        let mut wanted = Vec::new();
        let areas: Vec<_> = std::iter::once((input.ranges.center, input.ranges.radius))
            .chain(input.ranges.extra.iter().copied())
            .collect();
        let missing = |x, z| {
            !input.world.chunks.contains_key(&(x, z))
                && !input.generating.contains(&(x, z))
                && !input.failed.contains(&(x, z))
                && !input.protos.contains_key(&(x, z))
                && !input.finishing.contains(&(x, z))
        };
        for (center, radius) in areas {
            let r = radius + margin.max(reach + 1);
            for dz in -r..=r {
                for dx in -r..=r {
                    let (x, z) = (center.0 + dx, center.1 + dz);
                    if (input.ranges.in_range(x, z, margin)
                        || input.ranges.near_finished(x, z, reach))
                        && missing(x, z)
                    {
                        wanted.push((input.ranges.distance(x, z), x, z));
                    }
                }
            }
        }
        let forced_reach = if input.decorates {
            FORCED_TERRAIN_RING
        } else {
            FORCED_FEATURES_RING
        };
        for &(fx, fz) in input.ranges.forced {
            for dz in -forced_reach..=forced_reach {
                for dx in -forced_reach..=forced_reach {
                    let (x, z) = (fx + dx, fz + dz);
                    if missing(x, z) {
                        wanted.push((input.ranges.distance(x, z), x, z));
                    }
                }
            }
        }
        wanted.sort_unstable();
        wanted.dedup();
        wanted.truncate(capacity - input.generating.len());
        wanted
    }

    #[test]
    fn generation_gate_tracks_public_ranges_and_exact_membership() {
        for decorates in [false, true] {
            let mut f = GenerationFixture::new(2, decorates);
            f.fill();
            let mut gate = GenerationScan::default();
            assert!(f.assert_same(&mut gate, 6));
            assert!(!f.assert_same(&mut gate, 6));
            // Light/mesh state and block content do not affect generation.
            f.world.dirty_light.insert((0, 0));
            f.world.dirty_sections.insert((0, 0, 0));
            Arc::make_mut(f.world.chunks.get_mut(&(0, 0)).unwrap()).lit = true;
            assert!(!f.assert_same(&mut gate, 6));
            // Same-count removal/replacement must not leave a hole unnoticed.
            let chunk = f.world.chunks.remove(&(0, 0)).unwrap();
            f.world.chunks.insert((100, 100), chunk.clone());
            assert!(f.assert_same(&mut gate, 6));
            f.world.chunks.remove(&(100, 100));
            f.world.chunks.insert((0, 0), chunk);
            assert!(f.assert_same(&mut gate, 6));
            assert!(!f.assert_same(&mut gate, 6));
            f.center = (1, -1);
            assert!(f.assert_same(&mut gate, 6));
            f.fill();
            f.assert_same(&mut gate, 6);
            f.radius += 1;
            assert!(f.assert_same(&mut gate, 6));
            f.fill();
            f.assert_same(&mut gate, 6);
            f.extra.push(((20, -20), 2));
            assert!(f.assert_same(&mut gate, 6));
            f.fill();
            f.assert_same(&mut gate, 6);
            f.forced.insert((40, 40));
            assert!(f.assert_same(&mut gate, 6));
            f.fill();
            f.assert_same(&mut gate, 6);
            f.extra.clear();
            f.forced.clear();
            assert!(f.assert_same(&mut gate, 6));
            f.remote = true;
            assert!(!f.assert_same(&mut gate, 6));
            f.world.chunks.clear();
            f.remote = false;
            assert!(f.assert_same(&mut gate, 6));
            f.fill();
            f.assert_same(&mut gate, 6);
            f.world = World::new(BlockStateId(0), 1);
            assert!(f.assert_same(&mut gate, 6));
        }
    }

    #[test]
    fn generation_gate_preserves_batches_stage_transitions_and_retries() {
        for decorates in [false, true] {
            let mut f = GenerationFixture::new(2, decorates);
            let mut gate = GenerationScan::default();
            let mut scheduled = FxHashSet::default();
            loop {
                let expected = baseline_candidates(f.input(), 3);
                let batch = gate.candidates(f.input(), 3).unwrap_or_default();
                assert_eq!(batch, expected);
                if batch.is_empty() {
                    break;
                }
                for (_, x, z) in batch {
                    assert!(scheduled.insert((x, z)), "duplicate scheduling");
                    f.generating.insert((x, z));
                }
                if f.generating.len() == 3 {
                    assert!(!f.assert_same(&mut gate, 3)); // capacity pressure
                } else {
                    f.assert_same(&mut gate, 3);
                }
                for key in std::mem::take(&mut f.generating) {
                    // load miss -> proto -> checked out decoration -> finish.
                    f.protos.insert(key, None);
                }
                gate.exhausted = false; // Done::Proto/Decorated invalidation
            }
            assert!(!scheduled.is_empty());
            assert!(!f.assert_same(&mut gate, 3));
            let key = (0, 0);
            f.protos.remove(&key);
            f.finishing.insert(key);
            assert!(!f.assert_same(&mut gate, 3)); // eligibility unchanged
            f.finishing.remove(&key);
            f.world.chunks.insert(key, Arc::new(Chunk::empty(0, 0)));
            gate.exhausted = false; // Done::Generated
            assert!(f.assert_same(&mut gate, 3));
            assert!(!f.assert_same(&mut gate, 3));
            // A discarded/pruned proto must be requested again, even without
            // any range or loaded-membership change.
            let key = scheduled.iter().copied().find(|k| *k != (0, 0)).unwrap();
            f.protos.remove(&key);
            gate.exhausted = false;
            assert!(f.assert_same(&mut gate, 3));
            assert_eq!(baseline_candidates(f.input(), 3).len(), 1);
        }
    }

    /// A column whose generation failed is not asked for again while the area
    /// or a forced chunk's ring asks for it, so a generator that keeps failing
    /// costs one attempt and one log line, not one per frame; once the sweep
    /// drops the mark the scan asks for the column again, which is how it
    /// recovers when the generator does.
    #[test]
    fn a_failed_column_is_not_asked_for_again_until_its_mark_is_dropped() {
        for decorates in [false, true] {
            let mut f = GenerationFixture::new(2, decorates);
            let mut gate = GenerationScan::default();
            let asked = |gate: &mut GenerationScan, f: &GenerationFixture| {
                let mut keys: Vec<(i32, i32)> = gate
                    .candidates(f.input(), 64)
                    .unwrap_or_default()
                    .into_iter()
                    .map(|(_, x, z)| (x, z))
                    .collect();
                keys.sort_unstable();
                keys
            };
            // Every column is there but one.
            f.fill();
            f.world.chunks.remove(&(0, 0));
            assert_eq!(asked(&mut gate, &f), [(0, 0)]);
            // The generation of (0, 0) failed: still wanted, still missing,
            // and not asked for again even when the scan runs again (each
            // result arriving invalidates it).
            f.failed.insert((0, 0));
            gate.invalidate();
            assert!(asked(&mut gate, &f).is_empty());
            gate.invalidate();
            assert!(asked(&mut gate, &f).is_empty(), "asked every frame");
            // The sweep drops the mark of a column that left the area; back
            // in range, it is asked for again.
            f.failed.clear();
            gate.invalidate();
            assert_eq!(asked(&mut gate, &f), [(0, 0)]);
            // A forced column follows the same rule: a failed one is not asked
            // for again scan after scan, and is back once its mark is dropped.
            f.forced.insert((40, 40));
            gate.invalidate();
            assert!(asked(&mut gate, &f).contains(&(40, 40)));
            f.failed.insert((40, 40));
            gate.invalidate();
            assert!(
                !asked(&mut gate, &f).contains(&(40, 40)),
                "asked every scan"
            );
            f.failed.clear();
            f.forced.clear();
        }
    }

    /// A decoration region with a proto chunk of a failed generation keeps the
    /// proto chunks that hold columns and hands back the failed key: only
    /// generated columns reach `Job::Finish` and the save, and the region's
    /// centre is not marked decorated, so it is decorated again later.
    #[test]
    fn a_failed_generation_is_not_kept_as_a_proto_chunk() {
        #[derive(Debug)]
        enum ProtoKind {
            Column,
            Failed,
        }
        let generated = |proto: &Proto| {
            proto
                .downcast_ref::<ProtoKind>()
                .is_some_and(|p| matches!(p, ProtoKind::Column))
        };
        let region = |failed: Option<usize>| -> [Proto; 9] {
            std::array::from_fn(|i| {
                let kind = if Some(i) == failed {
                    ProtoKind::Failed
                } else {
                    ProtoKind::Column
                };
                Box::new(kind) as Proto
            })
        };
        // Centre (10, -4), row-major (dz, dx); (10, -4) itself is the final
        // chunk in slot 4, and keeps its own chunk.
        let keys = |kept: &[((i32, i32), Proto)]| -> Vec<(i32, i32)> {
            kept.iter().map(|(key, _)| *key).collect()
        };
        let (kept, failed) = keep_decorated(region(None), (10, -4), &[4], &generated);
        assert!(failed.is_empty());
        assert_eq!(
            keys(&kept),
            [
                (9, -5),
                (10, -5),
                (11, -5),
                (9, -4),
                (11, -4),
                (9, -3),
                (10, -3),
                (11, -3)
            ]
        );
        // The generation at (11, -3) failed: the whole region reports it, so
        // nothing is decorated, and the failed column is not kept.
        let (kept, failed) = keep_decorated(region(Some(8)), (10, -4), &[4], &generated);
        assert_eq!(failed, [(11, -3)]);
        assert_eq!(keys(&kept).len(), 7);
        assert!(!keys(&kept).contains(&(11, -3)));
    }

    /// A failed generation blocks the forced load of the columns that need it:
    /// its own column, or one whose decoration needs it (two chunks out when a
    /// generator decorates). Only the sweep clears a mark, and the barrier runs
    /// no sweep, so waiting again for the same chunk would never end.
    #[test]
    fn a_failed_generation_blocks_the_forced_load_of_its_neighbours() {
        let mut world = World::new(BlockStateId(0), 0);
        let blocked = |keys: &[(i32, i32)], world: &World, decorates: bool, x: i32, z: i32| {
            let failed: FxHashSet<(i32, i32)> = keys.iter().copied().collect();
            blocked_by_a_failed_generation(&failed, world, decorates, x, z)
        };
        // Nothing failed: nothing blocks.
        assert!(!blocked(&[], &world, false, 0, 0));
        assert!(!blocked(&[], &world, true, 0, 0));
        for decorates in [false, true] {
            // Its own failure, or a neighbour's: the column cannot come.
            assert!(blocked(&[(0, 0)], &world, decorates, 0, 0), "{decorates}");
            assert!(blocked(&[(1, 0)], &world, decorates, 0, 0), "{decorates}");
            // A failure three chunks out is outside either reach.
            assert!(!blocked(&[(3, 0)], &world, decorates, 0, 0), "{decorates}");
        }
        // Decoration needs the 3x3 around the column decorated, so a failure
        // two chunks out stops it; without decoration nothing that far does.
        assert!(blocked(&[(2, 0)], &world, true, 0, 0));
        assert!(!blocked(&[(2, 0)], &world, false, 0, 0));
        // A failed generation whose column has since arrived stops nothing.
        world.chunks.insert((1, 0), Arc::new(Chunk::empty(1, 0)));
        assert!(!blocked(&[(1, 0)], &world, true, 0, 0));
        assert!(!blocked(&[(1, 0)], &world, false, 0, 0));
    }

    /// An area has failed to load only when a failed generation stops one of
    /// its missing columns: not while columns are only late, and not when all
    /// of them are there beside a failure.
    #[test]
    fn an_area_fails_only_when_a_missing_column_is_blocked() {
        let mut world = World::new(BlockStateId(0), 0);
        let blocked = |keys: &[(i32, i32)], world: &World, decorates: bool| {
            let failed: FxHashSet<(i32, i32)> = keys.iter().copied().collect();
            area_blocked_by_a_failed_generation(&failed, world, decorates, (10, -5), 2)
        };
        for decorates in [false, true] {
            assert!(!blocked(&[], &world, decorates), "late, not failed");
            assert!(blocked(&[(10, -5)], &world, decorates));
            assert!(blocked(&[(13, -5)], &world, decorates));
            assert!(!blocked(&[(15, -5)], &world, decorates));
        }
        // Only decoration needs the terrain two chunks past a column.
        assert!(blocked(&[(14, -5)], &world, true));
        assert!(!blocked(&[(14, -5)], &world, false));
        for x in 8..=12 {
            for z in -7..=-3 {
                world.chunks.insert((x, z), Arc::new(Chunk::empty(x, z)));
            }
        }
        assert!(!blocked(&[(13, -5)], &world, true), "the area is loaded");
        world.chunks.remove(&(12, -5));
        assert!(blocked(&[(13, -5)], &world, true));
    }

    /// A generator that fails one column: the area is still loading until its
    /// work settles, and has failed from then on. Without a failure it loads.
    #[test]
    fn a_failed_load_is_told_from_one_still_in_flight() {
        use std::time::Duration;

        struct FailsAt(Option<(i32, i32)>);
        impl ChunkGenerator for FailsAt {
            type Worker = ();
            fn worker(&self) {}
            fn proto(&self, _: &mut (), x: i32, z: i32) -> Proto {
                Box::new((x, z))
            }
            fn generated(&self, proto: &Proto) -> bool {
                proto.downcast_ref::<(i32, i32)>().copied() != self.0
            }
            fn finish(&self, proto: Proto) -> Chunk {
                let (x, z) = *proto.downcast::<(i32, i32)>().unwrap();
                let mut chunk = Chunk::empty(x, z);
                chunk.lit = true;
                chunk.light_loaded = true;
                chunk
            }
        }

        horizon_threads::jobs::configure(3);
        let (_scratch, context) = worker_fixture();
        let loaded =
            |world: &World| (-2..=2).all(|z| (-2..=2).all(|x| world.chunks.contains_key(&(x, z))));
        for failing in [None, Some((3, 0))] {
            let mut streaming = Streaming::new(Arc::new(FailsAt(failing)), context.clone(), 2);
            streaming.mesh = false;
            streaming.radius = -1;
            streaming.extra = vec![((0, 0), 2)];
            let mut world = World::new(BlockStateId(0), 0);
            let _ = streaming.update(&mut world);
            assert!(!streaming.load_failed(&world, (0, 0), 2), "in flight");
            let deadline = Instant::now() + Duration::from_secs(10);
            while !loaded(&world) && !streaming.load_failed(&world, (0, 0), 2) {
                assert!(Instant::now() < deadline, "the load did not settle");
                streaming.wait(Duration::from_millis(5));
                let _ = streaming.update(&mut world);
            }
            assert_eq!(loaded(&world), failing.is_none());
            // The sweeps keep the mark while the area is asked for.
            for _ in 0..20 {
                let _ = streaming.update(&mut world);
            }
            assert_eq!(streaming.load_failed(&world, (0, 0), 2), failing.is_some());
        }
    }

    /// Batches taken from the plan are the full scan's, as jobs finish,
    /// columns and proto chunks leave and the centre moves.
    #[test]
    fn generation_plan_matches_full_scans_as_columns_arrive() {
        for decorates in [false, true] {
            let mut f = GenerationFixture::new(6, decorates);
            let mut gate = GenerationScan::default();
            let chunk = Arc::new(Chunk::empty(0, 0));
            let mut seed = 0x2545_F491_4F6C_DD1Du64;
            let mut rand = |n: u64| {
                seed ^= seed << 13;
                seed ^= seed >> 7;
                seed ^= seed << 17;
                seed % n
            };
            let mut scheduled = 0;
            for step in 0..600 {
                let capacity = 3 + rand(6) as usize;
                let expected = baseline_candidates(f.input(), capacity);
                let batch = gate.candidates(f.input(), capacity).unwrap_or_default();
                assert_eq!(batch, expected, "step {step}");
                for (_, x, z) in batch {
                    f.generating.insert((x, z));
                    scheduled += 1;
                }
                // Some jobs finish: as a proto chunk, or a final column.
                let mut done: Vec<_> = f.generating.iter().copied().collect();
                done.sort_unstable();
                for key in done {
                    if rand(3) != 0 {
                        continue;
                    }
                    f.generating.remove(&key);
                    match rand(5) {
                        0 | 1 => drop(f.protos.insert(key, None)),
                        2 | 3 => drop(f.world.chunks.insert(key, chunk.clone())),
                        // Dropped: missing again, which only its result tells.
                        _ => gate.invalidate(),
                    }
                }
                // Now and then a column or a proto chunk leaves.
                if rand(20) == 0 {
                    let mut keys: Vec<_> = f.world.chunks.keys().copied().collect();
                    keys.sort_unstable();
                    if let Some(key) = keys.get(rand(keys.len().max(1) as u64) as usize) {
                        f.world.chunks.remove(key);
                    }
                }
                if rand(20) == 0 {
                    let mut keys: Vec<_> = f.protos.keys().copied().collect();
                    keys.sort_unstable();
                    if let Some(key) = keys.get(rand(keys.len().max(1) as u64) as usize) {
                        f.protos.remove(key);
                        gate.invalidate();
                    }
                }
                if step == 300 {
                    f.center = (3, -2);
                }
            }
            assert!(scheduled > 200);
        }
    }

    #[test]
    fn generation_scan_looks_at_overlapping_areas_once() {
        // A server's players: many areas around one spot, some apart, one
        // touching another only at a corner, and part of the land present.
        for decorates in [false, true] {
            let mut f = GenerationFixture::new(10, decorates);
            for i in 0..40 {
                f.extra.push(((i % 7 - 3, i / 7 - 3), 19));
            }
            f.extra.push(((200, -150), 19));
            f.extra.push(((243, -107), 19));
            f.extra.push(((-60, 5), 4));
            f.forced.insert((90, 90));
            let chunk = Arc::new(Chunk::empty(0, 0));
            for x in -40i32..40 {
                for z in -40i32..40 {
                    match (x * 7 + z * 13).rem_euclid(5) {
                        0 => drop(f.world.chunks.insert((x, z), chunk.clone())),
                        1 => drop(f.protos.insert((x, z), None)),
                        2 if x % 3 == 0 => drop(f.generating.insert((x, z))),
                        _ => {}
                    }
                }
            }
            assert!(baseline_candidates(f.input(), usize::MAX).len() > 1000);
            for capacity in [usize::MAX, f.generating.len() + 7] {
                let mut gate = GenerationScan::default();
                assert!(f.assert_same(&mut gate, capacity));
            }
        }
    }

    #[test]
    #[ignore = "reproducible actual generation scheduler benchmark; run with --ignored --nocapture"]
    fn generation_scan_benchmark() {
        use std::hint::black_box;
        let mut f = GenerationFixture::new(32, true);
        f.fill_steady();
        let mut gate = GenerationScan::default();
        f.assert_same(&mut gate, 12);
        assert!(!f.assert_same(&mut gate, 12));
        const FRAMES: usize = 2000;
        let measure = |optimized: bool, dynamic: bool| {
            let mut samples = Vec::new();
            let mut scans = 0;
            let mut jobs = 0;
            for repetition in 0..9 {
                let mut fixture = GenerationFixture::new(32, true);
                fixture.fill_steady();
                let saved = fixture.world.chunks.get(&(0, 0)).unwrap().clone();
                let mut gate = GenerationScan::default();
                gate.candidates(fixture.input(), 12);
                let start = Instant::now();
                let mut count = 0;
                let mut scheduled = 0;
                for frame in 0..FRAMES {
                    // Remove a column, queue generation, then accept a saved
                    // load completion. Both schedulers see identical events.
                    if dynamic && frame % 32 == 0 {
                        fixture.world.chunks.remove(&(0, 0));
                    }
                    if dynamic && frame % 32 == 1 {
                        fixture.generating.remove(&(0, 0));
                        fixture.world.chunks.insert((0, 0), saved.clone());
                        gate.exhausted = false; // Done::Generated
                    }
                    let result = if optimized {
                        let result = gate.candidates(black_box(fixture.input()), 12);
                        count += usize::from(result.is_some());
                        result.unwrap_or_default()
                    } else {
                        count += 1;
                        baseline_candidates(black_box(fixture.input()), 12)
                    };
                    let expected_jobs = usize::from(dynamic && frame % 32 == 0);
                    assert_eq!(result.len(), expected_jobs);
                    for (_, x, z) in black_box(result) {
                        assert_eq!((x, z), (0, 0));
                        fixture.generating.insert((x, z));
                        scheduled += 1;
                    }
                }
                if repetition != 0 {
                    samples.push(start.elapsed().as_secs_f64() * 1e9 / FRAMES as f64);
                }
                assert!(fixture.generating.is_empty());
                assert_eq!(fixture.world.chunks.len(), f.world.chunks.len());
                scans = count;
                jobs = scheduled;
            }
            samples.sort_by(f64::total_cmp);
            (samples[samples.len() / 2], scans, jobs)
        };
        println!(
            "radius=32 decorates=true positions/frame=5041 loaded_keys={} proto_keys={} frames/sample={FRAMES} warmup=1 measured=8",
            f.world.chunks.len(),
            f.protos.len()
        );
        for dynamic in [false, true] {
            let (before, baseline_scans, before_jobs) = measure(false, dynamic);
            let (after, optimized_scans, after_jobs) = measure(true, dynamic);
            assert_eq!(before_jobs, after_jobs);
            println!(
                "dynamic={dynamic}: baseline={before:.1}ns/frame optimized={after:.1}ns/frame speedup={:.2}x scans={baseline_scans}/{optimized_scans} jobs={before_jobs}/{after_jobs}",
                before / after
            );
        }
    }

    /// The ranges `Streaming::update` checks at each step, from generation to
    /// light, must let every chunk the player spawns on finish and light: the
    /// 3x3 columns around the player need their own 3x3 neighbours finished,
    /// each of those its 3x3 neighbours decorated, and each of those its 3x3
    /// neighbours generated and kept. Render distance 2 once stopped short.
    #[test]
    fn spawn_neighbourhood_completes_at_every_distance() {
        let forced = HashSet::new();
        for decorates in [true, false] {
            let (margin, reach) = Ranges::margins(decorates);
            for radius in 2..=32 {
                let r = Ranges {
                    center: (5, -7),
                    radius,
                    extra: &[],
                    forced: &forced,
                    cover: None,
                    forced_cover: None,
                    band: None,
                    alias: &NO_ALIAS,
                };
                let square = |x: i32, z: i32, n: i32| {
                    (-n..=n).flat_map(move |dz| (-n..=n).map(move |dx| (x + dx, z + dz)))
                };
                let generated = |x, z| {
                    r.requested(x, z, decorates)
                        && (x - r.center.0).abs() <= radius + margin.max(reach + 1)
                        && (z - r.center.1).abs() <= radius + margin.max(reach + 1)
                };
                let proto_kept = |x, z| r.in_range(x, z, 4) || r.near_finished(x, z, 2);
                let decorated =
                    |x, z| !decorates || r.in_range(x, z, 2) || r.near_finished(x, z, 1);
                let chunk_kept = |x, z| r.chunk_kept(x, z, decorates);
                let unloaded = |x, z| r.unloaded(x, z, decorates);
                let finishes = |x: i32, z: i32| {
                    r.in_range(x, z, 1)
                        && chunk_kept(x, z)
                        && !unloaded(x, z)
                        && square(x, z, 1).all(|(nx, nz)| {
                            decorated(nx, nz)
                                && (!decorates
                                    || square(nx, nz, 1)
                                        .all(|(gx, gz)| generated(gx, gz) && proto_kept(gx, gz)))
                                && generated(nx, nz)
                                && proto_kept(nx, nz)
                        })
                };
                let (cx, cz) = r.center;
                for (x, z) in square(cx, cz, 1) {
                    for (nx, nz) in square(x, z, 1) {
                        assert!(
                            finishes(nx, nz),
                            "radius {radius} (decorates: {decorates}): ({nx}, {nz}) never finishes"
                        );
                    }
                }
            }
        }
    }

    /// A column generation asks for is kept when it arrives finished (loaded
    /// from the save) and is not unloaded right after: either way it would be
    /// asked for and loaded again on the next frame, forever (8 such columns
    /// after a teleport at render distance 16 held 8 of the in-flight slots).
    #[test]
    fn requested_columns_stay_loaded() {
        let forced = HashSet::new();
        for decorates in [true, false] {
            for radius in 2..=32 {
                let r = Ranges {
                    center: (5, -7),
                    radius,
                    extra: &[((radius * 2 + 9, 3), 4)],
                    forced: &forced,
                    cover: None,
                    forced_cover: None,
                    band: None,
                    alias: &NO_ALIAS,
                };
                let span = radius * 3 + 20;
                for x in -span..=span {
                    for z in -span..=span {
                        if r.requested(x, z, decorates) {
                            assert!(
                                r.chunk_kept(x, z, decorates),
                                "radius {radius} (decorates: {decorates}): ({x}, {z}) is asked for but dropped"
                            );
                        }
                        if r.chunk_kept(x, z, decorates) {
                            assert!(
                                !r.unloaded(x, z, decorates),
                                "radius {radius} (decorates: {decorates}): ({x}, {z}) is kept then unloaded"
                            );
                        }
                    }
                }
            }
        }
    }

    /// On an aliased level the areas sit at stored chunks, and a stored chunk across the aliased
    /// edge from one is kept as its alias beside the area is: a player at chunk 1 of a level
    /// whose X repeats every 64 chunks keeps chunk 63 (its alias -1) and a forced chunk at 0 keeps
    /// 63 meshed and loaded, as an endless level keeps -1.
    /// A pregeneration band wider than the image reach across an aliased edge still asks for the
    /// stored chunks its far aliases name: on a 64-chunk X repeat, a square band over X 63..=127
    /// needs stored X 50 (its alias 114), and a circle shifted to X 1..=255 needs stored X 0 (its
    /// alias 128).
    #[test]
    fn a_wide_band_across_an_aliased_edge_reaches_its_far_aliases() {
        let alias = LevelAlias::new(Some(Arc::new(horizon_core::chunk_alias::RepeatX(64))));
        let forced = HashSet::new();
        let ranges = |band| Ranges {
            center: (0, 0),
            radius: -1,
            extra: &[],
            forced: &forced,
            cover: None,
            forced_cover: None,
            band: Some(band),
            alias: &alias,
        };
        let square = Band {
            x0: 63,
            x1: 127,
            z0: 968,
            z1: 1032,
            circle: None,
        };
        assert!(ranges(&square).in_range(50, 1000, 0));
        assert!(!ranges(&square).in_range(50, 900, 0));
        let circle = Band {
            x0: 1,
            x1: 255,
            z0: 860,
            z1: 880,
            circle: Some(((128, 1000), 128)),
        };
        assert!(ranges(&circle).in_range(0, 873, 0));
    }

    /// A mod's ticket placed at a far alias holds its stored chunk and every alias of it: on a
    /// 64-chunk X repeat a ticket at chunk 10265 holds stored chunk 25, and 89 and -39 with it.
    #[test]
    fn a_mod_ticket_at_a_far_alias_holds_its_stored_chunk() {
        let alias = LevelAlias::new(Some(Arc::new(horizon_core::chunk_alias::RepeatX(64))));
        let mut tickets = ModTickets::default();
        let ticket = ModTicket {
            controller: 0,
            owner: crate::mod_chunk_tickets::TicketOwner::Entity(1),
            chunk: (10265, 0),
            natural_spawning: false,
        };
        assert!(tickets.insert(ticket.clone()));
        for x in [25, 89, -39, 10265] {
            assert!(mod_holds_at(&tickets, &alias, x, 0), "{x}");
        }
        assert!(!mod_holds_at(&tickets, &alias, 26, 0));
        assert!(!mod_holds_at(&tickets, &alias, 25, 1));
        // Without the alias only the chunk it was placed at.
        assert!(mod_holds_at(&tickets, &NO_ALIAS, 10265, 0));
        assert!(!mod_holds_at(&tickets, &NO_ALIAS, 25, 0));
        assert!(tickets.remove(&ticket));
        assert!(!mod_holds_at(&tickets, &alias, 25, 0));
    }

    /// Mobs measure from stored blocks: a loader named at a far alias must stand in its stored
    /// chunk too.
    #[test]
    fn a_loader_at_a_far_alias_stands_in_its_stored_chunk() {
        let alias = LevelAlias::new(Some(Arc::new(horizon_core::chunk_alias::RepeatX(64))));
        let mut tickets = ModTickets::default();
        assert!(tickets.insert_with_footprint(
            ModTicket {
                controller: 0,
                owner: crate::mod_chunk_tickets::TicketOwner::Block([164248, 64, 8]),
                chunk: (10265, 0),
                natural_spawning: true,
            },
            crate::mod_chunk_tickets::TicketFootprint::Compact3x3,
        ));
        let loader = compact_at_alias(&tickets, &alias, (25, 0)).and_then(|c| c.loader);
        assert_eq!(loader.map(|l| l.block), Some([408, 64, 8]));
    }

    #[test]
    fn an_area_beside_an_aliased_edge_keeps_the_chunks_across_it() {
        let alias = LevelAlias::new(Some(Arc::new(horizon_core::chunk_alias::RepeatX(64))));
        let forced = HashSet::from([(0, 40)]);
        let r = Ranges {
            center: (1, 0),
            radius: 8,
            extra: &[],
            forced: &forced,
            cover: None,
            forced_cover: None,
            band: None,
            alias: &alias,
        };
        let flat = Ranges {
            center: (1, 0),
            radius: 8,
            extra: &[],
            forced: &forced,
            cover: None,
            forced_cover: None,
            band: None,
            alias: &NO_ALIAS,
        };
        for decorates in [true, false] {
            for z in -12..=12 {
                for x in 0..64 {
                    // The alias of `x` beside the stored chunks at 0..64: x - 64 for the east end.
                    let near = if x >= 32 { x - 64 } else { x };
                    assert_eq!(
                        r.requested(x, z, decorates),
                        flat.requested(near, z, decorates),
                        "({x}, {z})"
                    );
                    assert_eq!(
                        r.unloaded(x, z, decorates),
                        flat.unloaded(near, z, decorates),
                        "({x}, {z})"
                    );
                    assert_eq!(r.in_view(x, z), flat.in_view(near, z), "({x}, {z})");
                }
            }
        }
        assert!(r.requested(63, 0, false) && !r.unloaded(63, 40, false));
        assert_eq!(r.stored(-1, 5), (63, 5));
    }

    /// An idle dedicated server keeps no area around its centre: only a spawn
    /// search's chunk (FULL alone: its 3x3 decorated, 5x5 generated) and the
    /// forced chunks.
    #[test]
    fn no_area_around_an_idle_servers_centre() {
        let forced = HashSet::from([(30, 30)]);
        let extra = [((5, -3), -1)];
        let r = Ranges {
            center: (5, -3),
            radius: -1,
            extra: &extra,
            forced: &forced,
            cover: None,
            forced_cover: None,
            band: None,
            alias: &NO_ALIAS,
        };
        for x in -5i32..=15 {
            for z in -13i32..=7 {
                let d = (x - 5).abs().max((z + 3).abs());
                assert_eq!(r.in_range(x, z, 1), d == 0, "({x}, {z})");
                assert_eq!(r.chunk_kept(x, z, true), d <= 2, "({x}, {z})");
                assert_eq!(r.requested(x, z, true), d <= 2, "({x}, {z})");
            }
        }
        assert!(r.in_range(30, 30, 1));
        let idle = Ranges { extra: &[], ..r };
        assert!(!idle.requested(5, -3, true) && idle.unloaded(5, -3, true));
    }

    /// A server player's area (`lan_update_streaming`: the server view
    /// distance + 1) finishes vanilla's FULL square: PLAYER_LOADING tickets at
    /// level 31 out to the view distance, FULL (33) two chunks past it. Every
    /// chunk the player tracks has its 3x3 neighbourhood finished, so it can
    /// be lit and sent, and generation reaches vanilla's FEATURES (34) and
    /// TERRAIN (35) rings.
    #[test]
    fn server_player_areas_finish_vanillas_full_square() {
        let forced = HashSet::new();
        for view in 2..=32 {
            let extra = [((40, -9), view + 1)];
            let r = Ranges {
                // The window's own area, far away.
                center: (-400, 300),
                radius: 2,
                extra: &extra,
                forced: &forced,
                cover: None,
                forced_cover: None,
                band: None,
                alias: &NO_ALIAS,
            };
            let level = |x: i32, z: i32| 31 + ((x - 40).abs().max((z + 9).abs()) - view).max(0);
            for x in 40 - view - 8..=40 + view + 8 {
                for z in -9 - view - 8..=-9 + view + 8 {
                    assert_eq!(
                        r.in_range(x, z, 1),
                        level(x, z) <= 33,
                        "view {view}: ({x}, {z})"
                    );
                    assert_eq!(
                        r.requested(x, z, true),
                        level(x, z) <= 35,
                        "view {view}: ({x}, {z})"
                    );
                    assert_eq!(
                        r.unloaded(x, z, true),
                        level(x, z) > 35,
                        "view {view}: ({x}, {z})"
                    );
                    // ChunkTrackingView.contains, at any view distance the player may ask for.
                    let tracked = |v: i64| {
                        let gap = |d: i32| i64::from(((d).abs() - 2).max(0));
                        gap(x - 40).pow(2) + gap(z + 9).pow(2) < v * v
                    };
                    if tracked(i64::from(view)) {
                        for (dx, dz) in (-1..=1).flat_map(|dx| (-1..=1).map(move |dz| (dx, dz))) {
                            assert!(
                                r.in_range(x + dx, z + dz, 1),
                                "view {view}: ({x}, {z}) tracked, not lit"
                            );
                        }
                    }
                }
            }
        }
    }

    /// A `/forceload`ed chunk holds a FORCED ticket at level 31
    /// (`ChunkMap.FORCED_TICKET_LEVEL`): the level rises one per ring
    /// (`ChunkTracker.computeLevelFromNeighbor`) and picks the column's
    /// status (`ChunkLevel.generationStatus`). So vanilla finishes the two
    /// rings around it (33), gives the third its features (34) and the
    /// fourth its terrain (35), and the rings past that are left alone.
    #[test]
    fn forced_chunks_reach_vanillas_rings() {
        let forced: HashSet<(i32, i32)> = [(40, -40)].into();
        let r = Ranges {
            // The player's own area, far away.
            center: (-400, 300),
            radius: 2,
            extra: &[],
            forced: &forced,
            cover: None,
            forced_cover: None,
            band: None,
            alias: &NO_ALIAS,
        };
        let level = |x: i32, z: i32| 31 + (x - 40).abs().max((z + 40).abs());
        for x in 40 - 6..=40 + 6 {
            for z in -40 - 6..=-40 + 6 {
                // The full ring: the column becomes a level chunk.
                assert_eq!(r.in_range(x, z, 1), level(x, z) <= 33, "({x}, {z})");
                // The features ring, and the terrain ring.
                assert_eq!(r.in_range(x, z, 2), level(x, z) <= 34, "({x}, {z})");
                assert_eq!(r.in_range(x, z, 3), level(x, z) <= 35, "({x}, {z})");
                assert_eq!(r.requested(x, z, true), level(x, z) <= 35, "({x}, {z})");
                assert_eq!(r.chunk_kept(x, z, true), level(x, z) <= 35, "({x}, {z})");
                assert_eq!(r.unloaded(x, z, true), level(x, z) > 35, "({x}, {z})");
            }
        }
        // Generation reaches the terrain ring: the features ring is
        // decorated from it.
        let mut fixture = GenerationFixture::new(2, true);
        fixture.center = (-400, 300);
        fixture.forced = forced;
        let candidates = GenerationScan::default()
            .candidates(fixture.input(), usize::MAX)
            .expect("a scan");
        for (dx, dz) in [(-4, 0), (4, 0), (0, -4), (0, 4), (3, 3)] {
            assert!(
                candidates
                    .iter()
                    .any(|&(_, x, z)| (x, z) == (40 + dx, -40 + dz)),
                "the terrain ring at ({}, {}) is not generated",
                40 + dx,
                -40 + dz
            );
        }
    }

    /// An edit's light change in a neighbouring column marks that column
    /// unsaved too, or a column saved before the edit keeps its old light on
    /// disk.
    #[test]
    fn light_spilling_into_a_saved_neighbour_marks_it_unsaved() {
        use crate::light::tests::{AIR, TORCH, tables, world};
        let tables = tables();
        let mut w = World::new(BlockStateId(0), 0);
        for (key, chunk) in world(|c| {
            c.set(14, 0, 8, TORCH);
        }) {
            w.chunks.insert(key, chunk);
        }
        assert!(w.modified.is_empty());
        Arc::make_mut(w.chunks.get_mut(&(0, 0)).unwrap()).set(14, 0, 8, AIR);
        let mut changed = crate::light::LightChanges::default();
        crate::light::relight(
            &mut w.chunks,
            &tables,
            true,
            &[(14, 0, 8)],
            false,
            &mut changed,
        );
        assert_eq!(w.chunks[&(1, 0)].light(0, 0, 8) & 15, 0); // was 12
        Streaming::mark_light_changes(&mut w, &changed);
        assert!(w.modified.contains(&(1, 0)));
        assert!(w.modified.contains(&(0, 0)));
        // The torch never reached x -1: that column's light is unchanged.
        assert!(!w.modified.contains(&(-1, 0)));
    }

    fn resident_column(world: &mut World, light: u8) -> Chunk {
        let mut chunk = Chunk::empty(2, -3);
        chunk.set(1, 10, 1, 1);
        Arc::make_mut(&mut chunk.sections[0]).light = crate::chunk::Light::Uniform(light);
        chunk.lit = true;
        world.chunks.insert((2, -3), Arc::new(chunk.clone()));
        chunk
    }

    /// A server's resent column uses the light in its packet, as vanilla's
    /// `handleLevelChunkWithLight` does: only a Horizon server's bulk edit,
    /// whose packet light is from before its relight, is relit here. A proxy's
    /// next server resends its whole world at the same coordinates, and
    /// relighting every column and its neighbours is work that world never
    /// asked for (#10273).
    #[test]
    fn a_resent_column_is_relit_only_for_a_horizon_servers_bulk_edit() {
        for relight in [false, true] {
            let mut world = World::new(BlockStateId(0), 0);
            let old = resident_column(&mut world, 0x50);
            let mut new = old.clone();
            new.set(1, 10, 1, 2);
            Arc::make_mut(&mut new.sections[0]).light = crate::chunk::Light::Uniform(0xF0);
            take_resent_column(&mut world, (2, -3), &old, new, relight);
            let chunk = &world.chunks[&(2, -3)];
            assert_eq!(chunk.block(1, 10, 1).0, 2);
            // The packet's light is what the column shows.
            assert_eq!(chunk.sections[0].light.get(0), 0xF0);
            // The changed section remeshes either way.
            assert!(world.dirty_sections.contains(&(2, 0, -3)));
            // Only a Horizon bulk edit queues light work, for the column and
            // its eight neighbours.
            assert_eq!(world.dirty_light.len(), if relight { 9 } else { 0 });
        }
    }
}

#[cfg(test)]
mod cover_tests {
    use super::*;

    fn areas(seed: &mut u64, n: usize, spread: i32) -> Vec<((i32, i32), i32)> {
        let mut next = |m: i32| {
            *seed ^= *seed << 13;
            *seed ^= *seed >> 7;
            *seed ^= *seed << 17;
            (*seed % (2 * m as u64 + 1)) as i32 - m
        };
        (0..n)
            .map(|_| ((next(spread), next(spread)), 2 + next(14).abs()))
            .collect()
    }

    /// Every question streaming asks gets the same answer with the grid.
    ///
    /// A debug build checks every fourth cell of each row, shifted by row and case so the cases still cover every
    /// cell's position relative to the areas: the full check took 20 of the ~30 s of the crate's tests.
    /// `cargo test --release -p horizon-client --lib the_grid_answers_as_the_scan` checks every cell.
    #[test]
    #[ignore = "daily"]
    fn the_grid_answers_as_the_scan() {
        let stride = if cfg!(debug_assertions) { 4 } else { 1 };
        let mut seed = 0x9E37_79B9_7F4A_7C15u64;
        let forced: HashSet<(i32, i32)> = [(40, -40)].into();
        for case in 0..60 {
            let extra = areas(&mut seed, 2 + case % 20, [4, 30, 120][case % 3]);
            let cover = ExtraCover::new(&extra).expect("a grid");
            let ranges = |cover| Ranges {
                center: (3, -2),
                radius: 10,
                extra: &extra,
                forced: &forced,
                cover,
                forced_cover: None,
                band: None,
                alias: &NO_ALIAS,
            };
            let (scan, grid) = (ranges(None), ranges(Some(&cover)));
            let span = [4, 30, 120][case % 3] + 40;
            for z in -span..=span {
                let first = -span + (z + case as i32).rem_euclid(stride);
                for x in (first..=span).step_by(stride as usize) {
                    for m in 0..=ExtraCover::REACH + 2 {
                        assert_eq!(
                            scan.in_extra(x, z, m),
                            grid.in_extra(x, z, m),
                            "case {case} ({x}, {z}) {m}"
                        );
                    }
                    for d in [false, true] {
                        assert_eq!(scan.unloaded(x, z, d), grid.unloaded(x, z, d));
                        assert_eq!(scan.requested(x, z, d), grid.requested(x, z, d));
                        assert_eq!(scan.chunk_kept(x, z, d), grid.chunk_kept(x, z, d));
                    }
                }
            }
        }
    }

    /// Players thousands of blocks apart: no grid fits them, and the buckets
    /// answer what a scan of every area does, the nearest centre included.
    #[test]
    #[ignore = "daily"]
    fn the_buckets_answer_as_the_scan() {
        let mut seed = 0x51_7CC1_B727_220Au64;
        let forced: HashSet<(i32, i32)> = HashSet::new();
        for case in 0..12 {
            // Spread over 6000 columns (96 000 blocks), some side by side.
            let mut extra = areas(&mut seed, 2 + case * 9, 3000);
            extra.push((extra[0].0, 10));
            extra.push(((extra[1].0.0 + 5, extra[1].0.1 - 70), 4));
            let cover = ExtraCover::new(&extra).expect("buckets");
            let ranges = |cover| Ranges {
                center: (3, -2),
                radius: 10,
                extra: &extra,
                forced: &forced,
                cover,
                forced_cover: None,
                band: None,
                alias: &NO_ALIAS,
            };
            let (scan, buckets) = (ranges(None), ranges(Some(&cover)));
            // Around each area, and on a coarse lattice over the whole spread. A debug build
            // takes every third lattice point, shifted by case so the points still fall at
            // different positions against the 64-block bucket edges.
            let step = if cfg!(debug_assertions) { 21 } else { 7 };
            let shift = if cfg!(debug_assertions) {
                (case % 21) as i32
            } else {
                0
            };
            let near = extra.iter().flat_map(move |&((cx, cz), _)| {
                (-80 + shift..=80).step_by(step).flat_map(move |dz| {
                    (-80 + shift..=80)
                        .step_by(step)
                        .map(move |dx| (cx + dx, cz + dz))
                })
            });
            let lattice = (-3200..=3200)
                .step_by(97)
                .flat_map(|z| (-3200..=3200).step_by(89).map(move |x| (x, z)));
            for (x, z) in near.chain(lattice) {
                assert_eq!(
                    scan.distance(x, z),
                    buckets.distance(x, z),
                    "case {case} ({x}, {z})"
                );
                for m in 0..=ExtraCover::REACH {
                    assert_eq!(
                        scan.in_extra(x, z, m),
                        buckets.in_extra(x, z, m),
                        "case {case} ({x}, {z}) {m}"
                    );
                }
            }
        }
    }

    #[test]
    fn a_stale_or_impossible_grid_is_not_used() {
        let mut cover = None;
        ExtraCover::refresh(&mut cover, &[((0, 0), 11), ((5, 5), 11)]);
        assert!(ExtraCover::matching(&cover, &[((0, 0), 11), ((5, 5), 11)]).is_some());
        assert!(ExtraCover::matching(&cover, &[((0, 0), 11), ((5, 6), 11)]).is_none());
        // Too far apart for a mebibyte of grid: buckets alone. One area alone: scans.
        let far = ExtraCover::new(&[((0, 0), 11), ((100_000, 0), 11)]).expect("buckets");
        assert!(far.grid.is_none());
        assert!(ExtraCover::new(&[((0, 0), 11)]).is_none());
        assert!(ExtraCover::new(&[((i32::MAX - 1, 0), 11), ((i32::MAX - 3, 0), 11)]).is_none());
        assert!(ExtraCover::new(&[((0, i32::MAX - 1), 11), ((0, i32::MAX - 3), 11)]).is_none());
        assert!(ExtraCover::new(&[((0, i32::MIN + 1), 11), ((0, i32::MIN + 3), 11)]).is_none());
    }

    /// cargo test --release -p horizon-client --lib cover_tests::cover_cost -- --ignored --nocapture
    #[test]
    #[ignore]
    fn cover_cost() {
        let forced = HashSet::new();
        for players in [10usize, 25, 50] {
            // The benchmark's bots: most near spawn, a fifth flying outwards.
            let extra: Vec<_> = (0..players)
                .map(|i| {
                    let a = i as f64 * 2.399;
                    let d = if i % 5 == 0 { 30.0 } else { 3.0 };
                    (((a.cos() * d) as i32, (a.sin() * d) as i32), 11)
                })
                .collect();
            let cover = ExtraCover::new(&extra).unwrap();
            let ranges = |cover| Ranges {
                center: (0, 0),
                radius: 10,
                extra: &extra,
                forced: &forced,
                cover,
                forced_cover: None,
                band: None,
                alias: &NO_ALIAS,
            };
            // The columns streaming asks about: everything kept, and the
            // generation scan's ring past it.
            let columns: Vec<(i32, i32)> = (-60..=60)
                .flat_map(|z| (-60..=60).map(move |x| (x, z)))
                .filter(|&(x, z)| {
                    ranges(None).requested(x, z, true) || !ranges(None).unloaded(x, z, true)
                })
                .collect();
            let rounds = 100;
            let time = |r: &Ranges| {
                let t = std::time::Instant::now();
                let mut n = 0usize;
                for _ in 0..rounds {
                    for &(x, z) in &columns {
                        n += usize::from(r.unloaded(x, z, true));
                        n += usize::from(r.requested(x, z, true));
                        n += usize::from(r.in_range(x, z, 1));
                    }
                }
                std::hint::black_box(n);
                t.elapsed().as_secs_f64() * 1e3 / f64::from(rounds)
            };
            let t = std::time::Instant::now();
            for _ in 0..rounds {
                std::hint::black_box(ExtraCover::new(std::hint::black_box(&extra)));
            }
            let build = t.elapsed().as_secs_f64() * 1e3 / f64::from(rounds);
            println!(
                "{players} players, {} columns, 3 questions each: scan {:.3} ms, grid {:.3} ms (+ {build:.3} ms to build)",
                columns.len(),
                time(&ranges(None)),
                time(&ranges(Some(&cover))),
            );
        }
    }
}

#[cfg(test)]
mod reload_tests {
    use super::*;
    use horizon_world::registry::BlockStateId;
    use std::{sync::atomic::Ordering, time::Duration};

    #[test]
    fn reload_marks_every_section_of_loaded_lit_columns() {
        let mut world = World::new(BlockStateId(0), 0);
        world.chunks.insert((2, -3), Arc::new(Chunk::empty(2, -3)));
        world.chunks.insert((4, 5), Arc::new(Chunk::empty(4, 5)));
        let lit = FxHashSet::from_iter([(2, -3), (99, 99)]);

        Streaming::mark_loaded_sections_dirty(&mut world, &lit);

        let sections = world.layout().sections() as i32;
        assert_eq!(world.dirty_sections.len(), sections as usize);
        for sy in 0..sections {
            assert!(world.dirty_sections.contains(&(2, sy, -3)));
            assert!(!world.dirty_sections.contains(&(4, sy, 5)));
        }
    }

    #[test]
    fn reload_keeps_existing_work_and_ignores_unloaded_lit_columns() {
        let mut world = World::new(BlockStateId(0), 0);
        world.chunks.insert((4, 5), Arc::new(Chunk::empty(4, 5)));
        world.dirty_sections.insert((4, 3, 5));
        let lit = FxHashSet::from_iter([(99, 99)]);

        Streaming::mark_loaded_sections_dirty(&mut world, &lit);

        assert_eq!(world.dirty_sections.len(), 1);
        assert!(world.dirty_sections.contains(&(4, 3, 5)));
    }

    #[test]
    fn chunk_pos_is_valid_matches_max_chunk_coordinate() {
        assert!(chunk_pos_is_valid(0, 0));
        assert!(chunk_pos_is_valid(
            MAX_CHUNK_COORDINATE,
            -MAX_CHUNK_COORDINATE
        ));
        assert!(chunk_pos_is_valid(
            -MAX_CHUNK_COORDINATE,
            MAX_CHUNK_COORDINATE
        ));
        assert!(!chunk_pos_is_valid(MAX_CHUNK_COORDINATE + 1, 0));
        assert!(!chunk_pos_is_valid(0, -MAX_CHUNK_COORDINATE - 1));
        assert!(!chunk_pos_is_valid(i32::MIN, 0));
        assert!(!chunk_pos_is_valid(0, i32::MAX));
    }

    #[test]
    fn unknown_ticket_survives_one_purge_and_expires_on_the_second() {
        let mut tickets = UnknownTickets::default();
        tickets.add((7, -3));
        tickets.touch_recent((7, -3));
        assert!(tickets.contains((7, -3)));
        assert!(tickets.is_recent((7, -3)));

        // Tick T+1: purge clears recent cache and decrements timeout 1 -> 0, so ticket survives.
        tickets.purge();
        assert!(!tickets.is_recent((7, -3)));
        assert!(tickets.contains((7, -3)));

        // Re-adding resets timeout back to 1, so it survives another purge.
        tickets.add((7, -3));
        tickets.purge();
        assert!(tickets.contains((7, -3)));

        // Next purge decrements 0 -> -1, so the ticket expires.
        tickets.purge();
        assert!(tickets.is_empty());
    }

    #[test]
    fn disabled_radius_streams_only_ticket_areas_without_origin_work() {
        use std::sync::atomic::AtomicUsize;

        struct PortalLevel {
            portals: Vec<(i32, i32)>,
            origin_work: AtomicUsize,
            saved_loads: AtomicUsize,
        }
        impl PortalLevel {
            fn in_saved_portal(&self, x: i32, z: i32) -> bool {
                self.portals
                    .iter()
                    .any(|&(px, pz)| (x - px).abs().max((z - pz).abs()) <= 5)
            }
        }
        impl ChunkGenerator for PortalLevel {
            type Worker = ();
            fn worker(&self) {}
            fn decorates(&self) -> bool {
                true
            }
            fn load(&self, x: i32, z: i32) -> Option<Chunk> {
                if self.in_saved_portal(x, z) {
                    self.saved_loads.fetch_add(1, Ordering::Relaxed);
                    let mut chunk = Chunk::empty(x, z);
                    chunk.lit = true;
                    chunk.light_loaded = true;
                    Some(chunk)
                } else {
                    if x.abs() <= 16 && z.abs() <= 16 {
                        self.origin_work.fetch_add(1, Ordering::Relaxed);
                    }
                    None
                }
            }
            fn proto(&self, _: &mut (), x: i32, z: i32) -> Proto {
                if x.abs() <= 16 && z.abs() <= 16 {
                    self.origin_work.fetch_add(1, Ordering::Relaxed);
                }
                Box::new((x, z))
            }
            fn finish(&self, proto: Proto) -> Chunk {
                let (x, z) = *proto.downcast::<(i32, i32)>().unwrap();
                let mut chunk = Chunk::empty(x, z);
                chunk.lit = true;
                chunk.light_loaded = true;
                chunk
            }
        }

        // Priority ignores `(0, 0)` when `radius < 0` and extra ticket areas are active,
        // both without an `ExtraCover` (single area) and with one (multiple areas).
        let extra = [((4, 0), 2)];
        let forced = HashSet::new();
        let ranges = Ranges {
            center: (0, 0),
            radius: -1,
            extra: &extra,
            forced: &forced,
            cover: None,
            forced_cover: None,
            band: None,
            alias: &NO_ALIAS,
        };
        assert_eq!(ranges.priority(4, 0), 0);
        assert_eq!(ranges.priority(1, 0), 9);

        let two_areas = [((4, 0), 2), ((20, 0), 2)];
        let cover = ExtraCover::new(&two_areas).expect("two areas build an ExtraCover");
        let covered_ranges = Ranges {
            center: (0, 0),
            radius: -1,
            extra: &two_areas,
            forced: &forced,
            cover: Some(&cover),
            forced_cover: None,
            band: None,
            alias: &NO_ALIAS,
        };
        assert_eq!(covered_ranges.priority(4, 0), 0);
        assert_eq!(covered_ranges.priority(20, 0), 0);
        assert_eq!(covered_ranges.priority(1, 0), 9);

        horizon_threads::jobs::configure(3);
        let (_scratch, context) = worker_fixture();

        let make_dim = |portals: Vec<(i32, i32)>| {
            let generator = Arc::new(PortalLevel {
                portals: portals.clone(),
                origin_work: AtomicUsize::new(0),
                saved_loads: AtomicUsize::new(0),
            });
            let mut streaming = Streaming::new(generator.clone(), context.clone(), 3);
            streaming.mesh = false;
            streaming.radius = -1;
            streaming.center = (0, 0);
            streaming.extra = portals.iter().map(|&p| (p, 2)).collect();
            let world = World::new(BlockStateId(0), 0);
            (generator, streaming, world, portals)
        };

        let mut dims = [
            make_dim(vec![(40, 40), (-35, 30)]),
            make_dim(vec![(30, -30), (-40, -25)]),
        ];
        let ready = |world: &World, portals: &[(i32, i32)]| {
            portals.iter().all(|&(cx, cz)| {
                (cz - 2..=cz + 2).all(|z| {
                    (cx - 2..=cx + 2).all(|x| {
                        world.chunks.get(&(x, z)).is_some_and(|c| c.lit)
                            && world.chunks.surrounded((x, z))
                    })
                })
            })
        };

        for (_, streaming, world, _) in &mut dims {
            let _ = streaming.update(world);
        }
        let deadline = Instant::now() + Duration::from_secs(10);
        while dims.iter().any(|(_, _, w, p)| !ready(w, p)) {
            assert!(
                Instant::now() < deadline,
                "portal ticket chunks did not finish loading"
            );
            if !dims.iter().any(|(_, s, _, _)| s.has_done()) {
                dims[0].1.wait(Duration::from_millis(1));
            }
            for (_, streaming, world, portals) in &mut dims {
                if !ready(world, portals) {
                    let _ = streaming.update(world);
                }
            }
        }

        for (generator, _, world, portals) in &dims {
            assert!(ready(world, portals));
            assert_eq!(
                generator.origin_work.load(Ordering::Relaxed),
                0,
                "radius = -1 must not schedule or generate chunks around (0, 0)"
            );
            assert!(generator.saved_loads.load(Ordering::Relaxed) >= 98);
        }
    }

    /// A level's save that several streamers write, and one streamer's hold on its chunk (1, 0).
    struct SharedLevel {
        /// The block chunk (1, 0) was saved with last.
        saved: std::sync::Mutex<Option<u32>>,
        /// The entities saved for it, apart from its terrain.
        entities: std::sync::Mutex<Vec<horizon_core::nbt::Tag>>,
        hold: std::sync::Mutex<Option<Tenure>>,
        /// Reads of (1, 0) that found what was saved, and wait to hand it over while `closed`.
        read: std::sync::atomic::AtomicUsize,
        closed: std::sync::atomic::AtomicBool,
        /// How often (1, 0) was finished from its proto chunk, which waits while `finish_closed`.
        finished: std::sync::atomic::AtomicUsize,
        finish_closed: std::sync::atomic::AtomicBool,
        /// Whether a look for what somebody saved in (1, 0) fails.
        unreadable: std::sync::atomic::AtomicBool,
        /// The thread that ticks: it reads nothing from the save.
        tick: std::thread::ThreadId,
    }
    impl SharedLevel {
        fn new(saved: Option<u32>, hold: Option<Tenure>, closed: bool) -> Self {
            Self {
                saved: std::sync::Mutex::new(saved),
                entities: Default::default(),
                hold: std::sync::Mutex::new(hold),
                read: Default::default(),
                closed: std::sync::atomic::AtomicBool::new(closed),
                finished: Default::default(),
                finish_closed: Default::default(),
                unreadable: Default::default(),
                tick: std::thread::current().id(),
            }
        }
        fn wait_while(gate: &std::sync::atomic::AtomicBool) {
            let deadline = std::time::Instant::now() + std::time::Duration::from_secs(20);
            while gate.load(std::sync::atomic::Ordering::SeqCst)
                && std::time::Instant::now() < deadline
            {
                std::thread::sleep(std::time::Duration::from_millis(1));
            }
        }
    }
    fn entity(id: &str) -> horizon_core::nbt::Tag {
        horizon_core::nbt::Tag::compound([("id", horizon_core::nbt::Tag::String(id.into()))])
    }
    impl ChunkGenerator for SharedLevel {
        type Worker = ();
        fn worker(&self) {}
        fn proto(&self, _: &mut (), x: i32, z: i32) -> Proto {
            Box::new((x, z))
        }
        fn finish(&self, proto: Proto) -> Chunk {
            let (x, z) = *proto.downcast::<(i32, i32)>().unwrap();
            let mut chunk = Chunk::empty(x, z);
            if (x, z) == (1, 0) {
                self.finished
                    .fetch_add(1, std::sync::atomic::Ordering::SeqCst);
                Self::wait_while(&self.finish_closed);
                chunk.entities.push(entity("placed"));
            }
            chunk
        }
        fn read_entities(&self, chunk: &mut Chunk) {
            let (x, z) = (chunk.x, chunk.z);
            let stored = if (x, z) == (1, 0) {
                self.entities.lock().unwrap().clone()
            } else {
                Vec::new()
            };
            chunk.entities.extend(stored);
        }
        fn load(&self, x: i32, z: i32) -> Option<Chunk> {
            assert_ne!(
                std::thread::current().id(),
                self.tick,
                "a chunk read from the save on the thread that ticks"
            );
            let mut chunk = Chunk::empty(x, z);
            chunk.lit = true;
            chunk.light_loaded = true;
            if (x, z) == (1, 0) {
                let block = *self.saved.lock().unwrap();
                self.read.fetch_add(1, Ordering::SeqCst);
                Self::wait_while(&self.closed);
                chunk.set(0, 64, 0, block?);
            }
            Some(chunk)
        }
        fn load_again(&self, x: i32, z: i32) -> (Option<Chunk>, bool) {
            let unread = (x, z) == (1, 0) && self.unreadable.load(Ordering::SeqCst);
            (self.load(x, z).filter(|_| !unread), unread)
        }
        /// As high as its X.
        fn lod_surface(&self, _: &mut (), x: i32, _z: i32) -> Option<crate::lod::Surface> {
            Some(crate::lod::Surface {
                height: x,
                state: horizon_world::registry::BlockStateId(0),
                water: None,
                biome: 0,
            })
        }
    }

    /// A streamer of `level` that holds chunk (1, 0) as the level says, and has it asked for.
    fn streamer_of(level: &Arc<SharedLevel>) -> Streaming {
        horizon_threads::jobs::configure(3);
        let (_scratch, context) = worker_fixture();
        let mut streaming = Streaming::new(level.clone(), context, 2);
        streaming.mesh = false;
        streaming.radius = -1;
        streaming.extra = vec![((1, 0), 0)];
        let own = level.clone();
        streaming.set_own(Some(Arc::new(move |x, z| {
            if (x, z) == (1, 0) {
                *own.hold.lock().unwrap()
            } else {
                Some(Tenure {
                    since: 1,
                    open: true,
                })
            }
        })));
        streaming
    }

    /// A column whose proto chunk is still being made counts as begun, and so do a proto chunk out
    /// on a job and a decorated column.
    #[test]
    fn begun_columns_are_those_generating_the_proto_chunks_and_the_decorated_ones() {
        let mut streaming = streamer_of(&Arc::new(SharedLevel::new(None, None, false)));
        streaming.generating.insert((1, 2));
        streaming.protos.insert((3, 4), None);
        streaming.decorated.insert((5, 6));
        let begun: Vec<_> = streaming.columns_begun().collect();
        assert_eq!(begun, [(1, 2), (3, 4), (5, 6)]);
    }

    /// On a 5-chunk X repeat the square out to 3 round the origin is stored at X 0..=4, and X 4 only as raw
    /// X -1: between two chunks 4 apart.
    #[test]
    fn an_aliased_square_holds_ground_stored_between_every_fourth_chunk() {
        let mut streaming = streamer_of(&Arc::new(SharedLevel::new(None, None, false)));
        streaming.set_alias(LevelAlias::new(Some(Arc::new(
            horizon_core::chunk_alias::RepeatX(5),
        ))));
        let owns = |column| -> Own {
            Arc::new(move |x, _| {
                (x == column).then_some(Tenure {
                    since: 1,
                    open: true,
                })
            })
        };
        streaming.set_own(Some(owns(4)));
        assert!(streaming.holds_any((0, 0), 3));
        streaming.set_own(Some(owns(7)));
        assert!(!streaming.holds_any((0, 0), 3));
    }

    /// The alias a level opens with is the one its chunk map has, so no plan update sees it change.
    #[test]
    fn far_terrain_follows_the_alias_the_level_opened_with() {
        let mut streaming = streamer_of(&Arc::new(SharedLevel::new(None, None, false)));
        let source = streaming.lod_source();
        streaming.set_alias(LevelAlias::new(Some(Arc::new(
            horizon_core::chunk_alias::RepeatX(5),
        ))));
        // X repeats every 80 blocks.
        let surface = source.sampler().sample(83, 7).unwrap();
        assert_eq!(surface.height, 3);
    }

    /// Streams a level of `saved` with `hold` on chunk (1, 0) until `until`, then hands the chunk over: the
    /// holder before saved it with block 42, and it is this streamer's under `then`. The block it gets.
    fn block_after_a_hand_over(
        saved: Option<u32>,
        hold: Option<Tenure>,
        closed: bool,
        until: impl Fn(&Streaming, &SharedLevel) -> bool,
        then: Tenure,
    ) -> u32 {
        let level = Arc::new(SharedLevel::new(saved, hold, closed));
        let mut streaming = streamer_of(&level);
        let mut world = World::new(BlockStateId(0), 0);
        let deadline = Instant::now() + Duration::from_secs(20);
        while !until(&streaming, &level) {
            assert!(Instant::now() < deadline, "nothing to hand over");
            let _ = streaming.update(&mut world);
            streaming.wait(Duration::from_millis(5));
        }
        assert!(!world.chunks.contains_key(&(1, 0)));
        *level.saved.lock().unwrap() = Some(42);
        *level.hold.lock().unwrap() = Some(then);
        level
            .closed
            .store(false, std::sync::atomic::Ordering::SeqCst);
        while !world.chunks.contains_key(&(1, 0)) {
            assert!(Instant::now() < deadline, "the chunk never came");
            let _ = streaming.update(&mut world);
            streaming.wait(Duration::from_millis(5));
        }
        world.block(16, 64, 0).0
    }

    /// A read of a chunk that began before the chunk was this streamer's brings what an earlier holder has saved
    /// over since: it is read again.
    #[test]
    fn a_read_from_before_a_hand_over_is_not_used_after_it() {
        let tenure = |since, open| Tenure { since, open };
        for (name, hold, then) in [
            ("somebody else's", None, tenure(3, true)),
            (
                "claimed, still held",
                Some(tenure(3, false)),
                tenure(3, true),
            ),
            ("given up and back", Some(tenure(2, true)), tenure(4, true)),
        ] {
            let started = |_: &Streaming, l: &SharedLevel| l.read.load(Ordering::SeqCst) == 1;
            let got = block_after_a_hand_over(Some(7), hold, true, started, then);
            assert_eq!(got, 42, "{name}");
        }
    }

    /// The same for a chunk that was not saved yet when this streamer made its proto chunk, for the chunks beside
    /// it: finishing that one would undo what was built in the chunk since.
    #[test]
    fn a_proto_from_before_a_hand_over_does_not_replace_the_chunk_saved_since() {
        let made = |s: &Streaming, _: &SharedLevel| s.protos.contains_key(&(1, 0));
        let then = Tenure {
            since: 3,
            open: true,
        };
        assert_eq!(block_after_a_hand_over(None, None, false, made, then), 42);
    }

    /// A chunk that changed hands while it was generated is looked for in the save by a worker, and once for each
    /// change: what nobody saved is kept as it was generated, and what somebody did is taken instead. The
    /// entities saved for it alone join the ones it was generated with, as the last holder left them.
    #[test]
    fn a_chunk_generated_across_a_hand_over_is_checked_off_the_tick_and_not_generated_again() {
        let held = |since| Some(Tenure { since, open: true });
        for (name, saved, reads) in [("nobody saved it", None, 1), ("somebody did", Some(42), 2)] {
            let level = Arc::new(SharedLevel::new(None, held(2), false));
            level.finish_closed.store(true, Ordering::SeqCst);
            *level.entities.lock().unwrap() = vec![entity("left"), entity("stays")];
            let mut streaming = streamer_of(&level);
            let mut world = World::new(BlockStateId(0), 0);
            let deadline = Instant::now() + Duration::from_secs(20);
            let mut run = |until: &dyn Fn(&World) -> bool| {
                while !until(&world) {
                    assert!(Instant::now() < deadline, "{name}: it never came");
                    let _ = streaming.update(&mut world);
                    streaming.wait(Duration::from_millis(5));
                }
                world.block(16, 64, 0).0
            };
            run(&|_| level.finished.load(Ordering::SeqCst) == 1);
            let before = level.read.load(Ordering::SeqCst);
            *level.hold.lock().unwrap() = held(4);
            level.closed.store(true, Ordering::SeqCst);
            level.finish_closed.store(false, Ordering::SeqCst);
            run(&|_| level.read.load(Ordering::SeqCst) == before + 1);
            *level.entities.lock().unwrap() = vec![entity("stays"), entity("came")];
            // It changes hands once more under that look at the save.
            if saved.is_some() {
                *level.saved.lock().unwrap() = saved;
                *level.hold.lock().unwrap() = held(6);
            }
            level.closed.store(false, Ordering::SeqCst);
            let got = run(&|w| w.chunks.contains_key(&(1, 0)));
            assert_eq!(got, saved.unwrap_or(0), "{name}");
            assert_eq!(level.read.load(Ordering::SeqCst) - before, reads, "{name}");
            assert_eq!(level.finished.load(Ordering::SeqCst), 1, "{name}");
            // `load` above brings no entities with the terrain somebody saved.
            let expected = match saved {
                None => vec![entity("placed"), entity("stays"), entity("came")],
                Some(_) => Vec::new(),
            };
            let got: Vec<_> = std::mem::take(&mut world.loaded_entities)
                .into_iter()
                .filter(|(key, _)| *key == (1, 0))
                .flat_map(|(_, entities)| entities)
                .map(|e| e.into_parts().0)
                .collect();
            assert_eq!(got, expected, "{name}");
        }
    }

    /// A chunk is a stand-in when the look for what another holder saved in it fails: as it is
    /// finished from its proto chunk, and as it is checked after changing hands once finished. It
    /// brings only the entities stored for it, not the ones generation placed.
    #[test]
    fn a_generated_chunk_is_a_stand_in_when_the_look_for_a_saved_one_fails() {
        let held = |since| Some(Tenure { since, open: true });
        for (name, fails_finishing, expected) in [
            ("both read", None, false),
            ("finishing", Some(true), true),
            ("checked after", Some(false), true),
        ] {
            let level = Arc::new(SharedLevel::new(None, held(2), false));
            level.finish_closed.store(true, Ordering::SeqCst);
            level
                .unreadable
                .store(fails_finishing == Some(true), Ordering::SeqCst);
            *level.entities.lock().unwrap() = vec![entity("stored")];
            let mut streaming = streamer_of(&level);
            let mut world = World::new(BlockStateId(0), 0);
            let deadline = Instant::now() + Duration::from_secs(20);
            let mut run = |until: &dyn Fn(&World) -> bool| {
                while !until(&world) {
                    assert!(Instant::now() < deadline, "{name}: it never came");
                    let _ = streaming.update(&mut world);
                    streaming.wait(Duration::from_millis(5));
                }
                world.chunks.get(&(1, 0)).map(|chunk| chunk.stand_in)
            };
            run(&|_| level.finished.load(Ordering::SeqCst) == 1);
            level
                .unreadable
                .store(fails_finishing == Some(false), Ordering::SeqCst);
            // It changes hands while it is finished, so it is looked for once more.
            *level.hold.lock().unwrap() = held(4);
            level.finish_closed.store(false, Ordering::SeqCst);
            let got = run(&|w| w.chunks.contains_key(&(1, 0)));
            assert_eq!(got, Some(expected), "{name}");
            let (_, entities) = (world.loaded_entities.iter())
                .find(|(key, _)| *key == (1, 0))
                .unwrap();
            assert_eq!(entities.len(), if expected { 1 } else { 2 }, "{name}");
        }
    }

    struct ReleaseGuard {
        release: Arc<(Mutex<bool>, Condvar)>,
    }
    impl ReleaseGuard {
        fn release(&self) {
            let (lock, cvar) = &*self.release;
            *lock.lock().unwrap() = true;
            cvar.notify_all();
        }
    }
    impl Drop for ReleaseGuard {
        fn drop(&mut self) {
            self.release();
        }
    }

    fn block_column_job(entered: &(Mutex<bool>, Condvar), release: &(Mutex<bool>, Condvar)) {
        {
            let (lock, cvar) = entered;
            *lock.lock().unwrap() = true;
            cvar.notify_all();
        }
        let (lock, cvar) = release;
        let mut released = lock.lock().unwrap();
        while !*released {
            released = cvar.wait(released).unwrap();
        }
    }

    fn isolate_column_job(
        streaming: &mut Streaming,
        world: &mut World,
        entered: &(Mutex<bool>, Condvar),
        job: &str,
    ) {
        let _ = streaming.update(world);

        // Wait until the target job is actively running on a worker thread.
        {
            let (lock, cvar) = entered;
            let mut started = lock.lock().unwrap();
            let deadline = Instant::now() + Duration::from_secs(5);
            while !*started {
                let left = deadline.saturating_duration_since(Instant::now());
                assert!(!left.is_zero(), "{job}(1, 0) did not start in time");
                let (guard, _) = cvar.wait_timeout(started, left).unwrap();
                started = guard;
            }
        }

        // Cancel unstarted sibling jobs still sitting in the queue (required on 1-worker
        // pools where `(1, 0)` occupies the sole worker) and drain any sibling jobs already
        // running on other workers, so `(1, 0)` is the sole in-flight job when released.
        streaming.extra.clear();
        {
            let mut queue = streaming.shared.queue.lock().unwrap();
            for queued in queue.pending.drain() {
                if let Job::Generate(x, z, _) = queued.job {
                    streaming.generating.remove(&(x, z));
                }
            }
        }
        let deadline = Instant::now() + Duration::from_secs(5);
        loop {
            let _ = streaming.update(world);
            if streaming.generating.iter().all(|&k| k == (1, 0))
                && streaming.pending() == 0
                && !streaming.has_done()
            {
                break;
            }
            assert!(
                Instant::now() < deadline,
                "neighbor jobs did not drain before releasing {job}(1, 0)"
            );
            streaming.wait(Duration::from_millis(5));
        }
    }

    #[test]
    fn receive_generated_ignores_stale_disk_chunk_adopted_while_in_flight() {
        use horizon_core::nbt::Tag;
        use std::sync::atomic::AtomicBool;

        struct GatedLoad {
            entered: Arc<(Mutex<bool>, Condvar)>,
            release: Arc<(Mutex<bool>, Condvar)>,
            finished: Arc<AtomicBool>,
        }
        impl ChunkGenerator for GatedLoad {
            type Worker = ();
            fn worker(&self) {}
            fn proto(&self, _: &mut (), x: i32, z: i32) -> Proto {
                Box::new((x, z))
            }
            fn finish(&self, proto: Proto) -> Chunk {
                let (x, z) = *proto.downcast::<(i32, i32)>().unwrap();
                Chunk::empty(x, z)
            }
            fn load(&self, x: i32, z: i32) -> Option<Chunk> {
                if (x, z) == (1, 0) {
                    block_column_job(&self.entered, &self.release);
                    let mut stale = Chunk::empty(1, 0);
                    stale.set(0, 64, 0, 99);
                    stale
                        .block_entities
                        .push(((16, 64, 0), crate::containers::BlockEntity::Chest(vec![])));
                    stale
                        .entities
                        .push(Tag::compound([("id", Tag::String("minecraft:pig".into()))]));
                    stale.lit = true;
                    stale.light_loaded = true;
                    self.finished.store(true, Ordering::Release);
                    return Some(stale);
                }
                let mut chunk = Chunk::empty(x, z);
                chunk.lit = true;
                chunk.light_loaded = true;
                Some(chunk)
            }
        }

        horizon_threads::jobs::configure(3);
        let (_scratch, context) = worker_fixture();

        let entered = Arc::new((Mutex::new(false), Condvar::new()));
        let release = Arc::new((Mutex::new(false), Condvar::new()));
        let finished = Arc::new(AtomicBool::new(false));
        let generator = Arc::new(GatedLoad {
            entered: entered.clone(),
            release: release.clone(),
            finished: finished.clone(),
        });
        let owns_one = Arc::new(AtomicBool::new(false));
        let owns_one_cb = owns_one.clone();

        let mut streaming = Streaming::new(generator, context, 2);
        // Declared after `streaming` so unwind always opens `release` before
        // `Streaming`'s `Registration::drop` waits on worker threads.
        let release_guard = ReleaseGuard {
            release: release.clone(),
        };
        streaming.mesh = false;
        streaming.radius = -1;
        streaming.center = (0, 0);
        streaming.extra = vec![((1, 0), 0)];
        streaming.set_own(Some(Arc::new(move |x, _| {
            (x <= 0 || owns_one_cb.load(Ordering::Acquire)).then_some(Tenure {
                since: 1,
                open: true,
            })
        })));

        let mut world = World::new(BlockStateId(0), 0);
        isolate_column_job(&mut streaming, &mut world, &entered, "load");

        // Simulate `absorb_region`: live column `(1, 0)` is installed and adopted,
        // `(1, 0)` stays in range, and ownership flips to this region while `load(1, 0)`
        // is still in flight.
        streaming.extra = vec![((1, 0), 0)];
        let mut live_chunk = Chunk::empty(1, 0);
        live_chunk.set(0, 64, 0, 42);
        live_chunk.lit = true;
        live_chunk.light_loaded = true;
        let live = Arc::new(live_chunk);
        world.chunks.insert((1, 0), live.clone());
        world.block_entities.insert(
            (16, 64, 0),
            crate::containers::BlockEntity::Chest(vec![None; 27]),
        );
        streaming.adopt_columns(std::iter::once(&live));
        owns_one.store(true, Ordering::Release);
        assert!(streaming.generating.is_empty());
        assert!(!streaming.has_done());

        // Release the stale disk load; since it is the sole in-flight job, `has_done()`
        // guarantees `Done::Generated(1, 0)` is queued for the next `update`.
        release_guard.release();
        let deadline = Instant::now() + Duration::from_secs(5);
        while !finished.load(Ordering::Acquire) || !streaming.has_done() {
            assert!(
                Instant::now() < deadline,
                "stale Done::Generated(1, 0) did not arrive in time"
            );
            streaming.wait(Duration::from_millis(5));
        }
        let _ = streaming.update(&mut world);

        assert!(finished.load(Ordering::Acquire));
        assert!(
            world.loaded_entities.is_empty(),
            "stale disk chunk must not queue duplicate entities: {:?}",
            world.loaded_entities
        );
        assert_eq!(
            world.block(16, 64, 0),
            BlockStateId(42),
            "live adopted chunk block must not be overwritten by stale disk chunk"
        );
        assert!(
            matches!(
                world.block_entities.get(&(16, 64, 0)),
                Some(crate::containers::BlockEntity::Chest(slots)) if slots.len() == 27
            ),
            "live adopted block entity must not be overwritten by stale disk chunk"
        );
    }

    #[test]
    fn done_proto_ignores_column_adopted_while_in_flight() {
        use std::sync::atomic::AtomicBool;

        struct GatedProto {
            entered: Arc<(Mutex<bool>, Condvar)>,
            release: Arc<(Mutex<bool>, Condvar)>,
            finished: Arc<AtomicBool>,
        }
        impl ChunkGenerator for GatedProto {
            type Worker = ();
            fn worker(&self) {}
            fn proto(&self, _: &mut (), x: i32, z: i32) -> Proto {
                if (x, z) == (1, 0) {
                    block_column_job(&self.entered, &self.release);
                    self.finished.store(true, Ordering::Release);
                }
                Box::new((x, z))
            }
            fn finish(&self, proto: Proto) -> Chunk {
                let (x, z) = *proto.downcast::<(i32, i32)>().unwrap();
                Chunk::empty(x, z)
            }
        }

        horizon_threads::jobs::configure(3);
        let (_scratch, context) = worker_fixture();

        let entered = Arc::new((Mutex::new(false), Condvar::new()));
        let release = Arc::new((Mutex::new(false), Condvar::new()));
        let finished = Arc::new(AtomicBool::new(false));
        let generator = Arc::new(GatedProto {
            entered: entered.clone(),
            release: release.clone(),
            finished: finished.clone(),
        });

        let mut streaming = Streaming::new(generator, context, 2);
        // Declared after `streaming` so unwind always opens `release` before
        // `Streaming`'s `Registration::drop` waits on worker threads.
        let release_guard = ReleaseGuard {
            release: release.clone(),
        };
        streaming.mesh = false;
        streaming.radius = -1;
        streaming.center = (0, 0);
        streaming.extra = vec![((1, 0), 0)];

        let mut world = World::new(BlockStateId(0), 0);
        isolate_column_job(&mut streaming, &mut world, &entered, "proto");

        // Adopt `(1, 0)` into `world.chunks` while its proto generation is in flight,
        // keeping `(1, 0)` in range so only the `world.chunks` guard drops `Done::Proto`.
        streaming.extra = vec![((1, 0), 0)];
        let mut live_chunk = Chunk::empty(1, 0);
        live_chunk.lit = true;
        live_chunk.light_loaded = true;
        let live = Arc::new(live_chunk);
        world.chunks.insert((1, 0), live.clone());
        streaming.adopt_columns(std::iter::once(&live));
        assert!(streaming.generating.is_empty());
        assert!(!streaming.has_done());

        // Release `proto(1, 0)` and drain its `Done::Proto` result.
        release_guard.release();
        let deadline = Instant::now() + Duration::from_secs(5);
        while !finished.load(Ordering::Acquire) || !streaming.has_done() {
            assert!(
                Instant::now() < deadline,
                "stale Done::Proto(1, 0) did not arrive in time"
            );
            streaming.wait(Duration::from_millis(5));
        }
        let _ = streaming.update(&mut world);

        assert!(finished.load(Ordering::Acquire));
        assert!(
            !streaming.protos.contains_key(&(1, 0)),
            "stale Done::Proto for an already-adopted column must not enter streaming.protos"
        );
        assert!(!streaming.light_views.contains_key(&(1, 0)));
        assert!(!streaming.generating.contains(&(1, 0)));
    }

    #[test]
    fn shrink_to_fit_releases_generation_plan_foreign_and_failed() {
        struct NoopGen;
        impl ChunkGenerator for NoopGen {
            type Worker = ();
            fn worker(&self) {}
            fn proto(&self, _: &mut (), x: i32, z: i32) -> Proto {
                Box::new((x, z))
            }
            fn finish(&self, proto: Proto) -> Chunk {
                let (x, z) = *proto.downcast::<(i32, i32)>().unwrap();
                Chunk::empty(x, z)
            }
        }

        let (_scratch, context) = worker_fixture();
        let mut streaming = Streaming::new(Arc::new(NoopGen), context, 1);

        for i in 0..1024 {
            streaming.generation_scan.plan.push((i64::from(i), i, 0));
            streaming.foreign.insert((i, 0));
            streaming.failed.insert((i, 1));
        }
        streaming.generation_scan.exhausted = true;
        streaming.foreign.clear();
        streaming.failed.clear();
        streaming
            .decoration_order
            .reassign((0, 0), 16, &LevelAlias::NONE, |_, _| false);
        streaming.decoration_order.retain(|_, _| false);

        let plan_cap = streaming.generation_scan.plan.capacity();
        let foreign_cap = streaming.foreign.capacity();
        let failed_cap = streaming.failed.capacity();
        assert!(plan_cap >= 1024);
        assert!(foreign_cap >= 1024);
        assert!(failed_cap >= 1024);

        streaming.shrink_to_fit();

        assert_eq!(streaming.generation_scan.plan.capacity(), 0);
        assert_eq!(streaming.generation_scan.next, 0);
        assert!(streaming.foreign.capacity() < foreign_cap);
        assert!(streaming.failed.capacity() < failed_cap);
    }

    #[test]
    fn a_streamer_and_its_forks_keep_one_generator_worker_per_pool_worker() {
        /// The thread each generator worker was made on: a pool worker is one thread.
        #[derive(Default)]
        struct Made(std::sync::Mutex<Vec<std::thread::ThreadId>>);
        impl ChunkGenerator for Made {
            type Worker = ();
            fn worker(&self) {
                self.0.lock().unwrap().push(std::thread::current().id());
            }
            fn proto(&self, _: &mut (), x: i32, z: i32) -> Proto {
                Box::new((x, z))
            }
            fn finish(&self, _: Proto) -> Chunk {
                Chunk::empty(0, 0)
            }
            fn load(&self, x: i32, z: i32) -> Option<Chunk> {
                Some(Chunk::empty(x, z))
            }
        }
        let (_scratch, context) = worker_fixture();
        let generator = Arc::new(Made::default());
        let mut level = Streaming::new(generator.clone(), context, 2);
        level.mesh = false;
        level.radius = 3;
        let regions: Vec<_> = (0..8).map(|_| level.fork()).collect();
        for mut streaming in regions {
            let mut world = World::new(BlockStateId(0), 0);
            let deadline = std::time::Instant::now() + Duration::from_secs(30);
            while !world.chunks.contains_key(&(3, 3)) || !world.chunks.contains_key(&(-3, -3)) {
                assert!(std::time::Instant::now() < deadline, "columns not loaded");
                let _ = streaming.update(&mut world);
                std::thread::sleep(Duration::from_millis(1));
            }
        }
        let made = generator.0.lock().unwrap();
        let threads: std::collections::HashSet<_> = made.iter().collect();
        assert_eq!(made.len(), threads.len(), "{made:?}");
    }

    #[test]
    fn decorated_mark_of_a_column_that_left_the_world_is_dropped_on_the_next_update() {
        struct NoopGen;
        impl ChunkGenerator for NoopGen {
            type Worker = ();
            fn worker(&self) {}
            fn proto(&self, _: &mut (), x: i32, z: i32) -> Proto {
                Box::new((x, z))
            }
            fn finish(&self, proto: Proto) -> Chunk {
                let (x, z) = *proto.downcast::<(i32, i32)>().unwrap();
                Chunk::empty(x, z)
            }
        }
        let (_scratch, context) = worker_fixture();
        let mut streaming = Streaming::new(Arc::new(NoopGen), context, 1);
        streaming.mesh = false;
        streaming.radius = -1;
        streaming.center = (0, 0);
        streaming.extra = vec![((40, 40), 0)];
        let mut world = World::new(BlockStateId(0), 0);
        world
            .chunks
            .insert((40, 40), Arc::new(Chunk::empty(40, 40)));
        streaming.decorated.insert((40, 40));
        // Several quiet updates: the column is resident, so its mark stays.
        for _ in 0..3 {
            let _ = streaming.update(&mut world);
            assert!(streaming.decorated.contains(&(40, 40)));
        }
        // The column leaves the world without the streamer being told.
        streaming.extra.clear();
        world.chunks.remove(&(40, 40));
        let _ = streaming.update(&mut world);
        assert!(!streaming.decorated.contains(&(40, 40)));
    }
}
