//! Chunk streaming: a worker pool generates, lights and meshes chunk columns
//! around the player, closest first. The game thread owns the world and only
//! hands immutable `Arc` snapshots to workers; results carry a sequence number
//! so stale work is dropped.
use crate::fast_hash::{FxHashMap, FxHashSet};
use crate::ghost_blocks::DrawnRegion;
#[cfg(test)]
use crate::mesher::MeshTables;
#[cfg(test)]
use crate::mod_chunk_tickets::ModTicket;
use crate::mod_chunk_tickets::ModTickets;
use crate::section_map::SectionMap;
use crate::section_mask::SectionMask;
use crate::{
    chunk::Chunk,
    chunk::block_entity::BlockEntity,
    chunk_map::ChunkMembershipDelta,
    graphics::LeafCullingMode,
    light::LightTables,
    mesher::{MeshScratch, Region, SectionMesh},
    world::World,
};
use horizon_core::biome::BiomeZoom;
use horizon_core::chunk_alias::LevelAlias;
use horizon_threads::jobs::Registration;
#[cfg(test)]
use horizon_threads::jobs::{PerWorker, Source};
use horizon_world::worldgen::decoration_order::DecorationOrder;
use smallvec::SmallVec;
use std::{
    collections::{BinaryHeap, HashSet, VecDeque},
    sync::Arc,
};
#[cfg(test)]
use std::{
    sync::{Condvar, Mutex},
    time::Instant,
};

/// Worker CPU time and job counts by kind, for benchmarks
/// (`examples/gen_light_bench.rs`). Off unless enabled: a relaxed load per
/// job then.
pub mod job_stats;

mod alias_lod;
mod band_ranks;
#[cfg(test)]
mod band_tests;
mod bounded;
mod commit;
mod deferred;
mod distant_detail;
mod dynamic_emission;
mod forced;
mod forced_cover;
mod forced_ring;
mod generation_scan;
pub mod immediate_mesh;
mod job_order;
mod light_backlog;
mod light_four;
mod lit_columns;
mod mesh_job;
mod queue_census;
mod ranges;
mod ready_columns;
mod regenerate;
mod relight_now;
mod save;
mod traits;
mod uploads;
mod viewed_meshing;
mod workers;

use commit::*;
pub use commit::{PlanResume, PlanStep, SaveStep, StreamingCommit, StreamingUpdate};
pub use deferred::NEAR_CHUNKS;
use forced::*;
pub use forced::{FullColumnStart, MAX_CHUNK_COORDINATE, PumpColumn, chunk_pos_is_valid};
use generation_scan::*;
pub use immediate_mesh::IMMEDIATE_MESH_LIMIT;
pub use queue_census::QueueCensus;
use ranges::*;
pub use ranges::{Band, ViewArrival, in_view_distance};
use save::CRASH_POLL;
use traits::*;
pub use traits::{
    ChunkGenerator, IDLE_RELEASE, LodDetail, LodSampler, LodSource, Own, Proto, ProtoAccess,
    ProtoSave, ProtoSnapshot, Tenure, WorkerContext,
};
#[cfg(test)]
use uploads::section_distance_sq;
pub use uploads::{PendingUploads, upload_mesh_bytes};
pub use viewed_meshing::{
    MAX_VIEWED_SECTIONS, MeshSource, VIEWED_LINGER, VIEWED_MESH_WORKERS, VIEWED_UPLOADS_PER_FRAME,
    ViewedLevel, ViewedMeshing,
};
use workers::*;
pub use workers::{Done, FinalWrites};

use bounded::nearest_first;
use distant_detail::DistantDetail;
use dynamic_emission::light_region_ready;
use forced_cover::ForcedCover;
use job_order::{AFTER_PLAYERS, queued_priority};
use lit_columns::LitColumns;
use mesh_job::{Faces, mesh_section};
use ready_columns::{ReadyColumns, present_protos};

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

    /// Clear streaming state even when the remote column keeps its storage slot.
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
        let mut removed_snapshot = false;
        for &(x, z) in gone {
            self.lit.remove(&(x, z));
            self.meshed.remove(&(x, z));
            self.deferral.built.remove(&(x, z));
            self.lighting.remove(&(x, z));
            removed_snapshot |= self.light_snapshots.remove(&(x, z)).is_some();
            self.light_raced.remove(&(x, z));
            world.dirty_light.remove(&(x, z));
            world.dirty_sections.take_column(x, z);
            world.entities_pending.remove(&(x, z));
        }
        if removed_snapshot {
            self.prune_light_log();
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
        // An abandoned load clears the counter while a decoration is still out
        // (`abandon_generation`): its late result must not take it below zero.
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
            // Nothing comes back for it: with its entry kept it would never be asked for again.
            self.protos.remove(key);
            self.decorated_scan.dirty = true;
            self.generation_scan.invalidate();
            if !world.chunks.contains_key(key) {
                self.failed.insert(*key);
            }
        }
        if writes.incomplete {
            // Keep the centre's terrain and any writes from earlier neighbours for
            // the next attempt. The live final neighbour itself is still usable.
            if !world.chunks.contains_key(&(x, z)) {
                self.failed.insert((x, z));
                self.ready.touch((x, z), ready_columns::LOST);
            }
            return;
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
                // A retained remote slot can hold a light source that was
                // removed while away. Wait for its replacement even on retries.
                if self.remote && !self.lit.contains(&n) {
                    return None;
                }
                region[dz][dx] = match world.chunks.get(&n) {
                    Some(chunk) => Some(chunk.clone()),
                    None if !self.in_range(n.0, n.1, 1) && self.decorated.contains(&n) => {
                        if let Some(view) = self.light_views.get(&n) {
                            Some(view.clone())
                        } else if self
                            .shared
                            .aborted
                            .load(std::sync::atomic::Ordering::Relaxed)
                        {
                            // No worker would make the view: the proto chunk stays for the save.
                            return None;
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
        if self.remote {
            return (-1..=1).all(|dz| {
                (-1..=1).all(|dx| {
                    let n = world.chunks.canonical((x + dx, z + dz));
                    self.lit.contains(&n)
                        && world.chunks.get(&n).is_some_and(|c| !c.dynamic_pending)
                })
            });
        }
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
    /// Whether the pregeneration band is done with chunk (`x`, `z`): it is lit, and so far as the band
    /// decorates them, the two rows after it are decorated. A row can be lit while the band is still
    /// before it. Left for the next strip then, those rows would be decorated after chunks of that
    /// strip, or before them, as the workers' timing had it.
    pub fn is_swept(&self, world: &World, x: i32, z: i32) -> bool {
        // A region's edge waits for ground that is another's, and an aliased level's band has moved
        // to the stored chunks, away from the ones asked about here.
        let ranked =
            self.decorates && self.own.is_none() && self.lent.is_none() && !self.alias.is_some();
        let Some(band) = self.band.filter(|_| ranked) else {
            return self.is_lit(x, z);
        };
        let ranges = self.ranges();
        let wait = self.decoration_wait(&ranges, world);
        self.is_lit(x, z)
            && z <= band.z1
            && !(1..=2).any(|dz| (-2..=2).any(|dx| wait.waits_for(x + dx, z + dz)))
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
#[path = "streaming/tests/cover_tests.rs"]
mod cover_tests;
#[cfg(test)]
#[path = "streaming/tests/reload_tests.rs"]
mod reload_tests;
#[cfg(test)]
mod tests;
