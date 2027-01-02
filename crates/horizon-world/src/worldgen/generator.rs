//! Production noise-chunk generation for one dimension of a world preset.
//!
//! `GeneratorData` holds seed-independent resources parsed once from a bundle
//! directory (see `GeneratorData::load`). `OverworldGenerator` binds a world seed
//! and is shared across threads; each thread owns a `GeneratorWorker`.
//! `generate_proto` runs vanilla's BIOMES and TERRAIN statuses (noise fill with
//! aquifers, material surface, carvers) and primes the post-terrain heightmaps.
//! `decorate` runs the FEATURES status for the center of a 3×3 neighborhood with
//! whatever feature algorithms are implemented; structures are not generated.
use super::{
    DecodeError,
    anchor::WorldGenerationContext,
    aquifer::{
        AquiferConfig, AquiferField, AquiferSamplers, DisabledAquifer, GlobalFluidPicker,
        NoiseBasedAquifer, RegistryAquiferBlockStates,
    },
    biome::BiomeId,
    biome_chunk::{BiomeChunk, BiomeRegionError, BlockBiomeChunk, bake_biome_columns},
    biome_chunks::BiomeChunks,
    biome_source::{BiomeSourceCatalog, ResolvedBiomeSource, regions::RegionLayout},
    biome_temperature::{BiomeTemperature, BiomeTemperatureSettings, Precipitation},
    carver::{CarverCatalog, CarverPaths, MaskGenerationError, WorldCarver, carving_mask},
    carving::{CarvingBlocks, apply_carving_mask_shared},
    climate::{ClimateSampler, ClimateSearch, decode_parameter, quantize},
    decode_noise,
    density::DensityRegistry,
    generator_structures::Starts,
    material_condition::{
        CompiledSurfaceRule, MaterialConditionRegistry, MaterialConditions, MaterialDensitySources,
        MaterialRule, MaterialRuleError, MaterialRuleLibrary, MaterialSurfaceQueries,
    },
    material_extensions::{ExtensionBlocks, ExtensionNoises, MaterialExtensions},
    material_stage::{
        FusedTerrainInputs, SurfaceInputs, TopMaterialInputs, build_surface_shared,
        build_terrain_fused,
    },
    material_surface::{ClayBandBlocks, MaterialSurface, SurfaceGrid},
    overrides::{self, WorldgenOverrides},
    router::{NoiseRouter, RouterField, RouterSamplers},
    settings::NoiseSettings,
    spawn_finder::{SpawnTargetPoint, find_spawn_position},
    tags::TagDefinitions,
    terrain::{PreLightChunkStage, TerrainAquifer, TerrainBlockStates, TerrainChunk, fill_noise},
};
use crate::{
    heightmap::{HeightmapState, HeightmapType},
    registry::{BlockRegistry, BlockStateId},
    retrogen::BelowZeroRetrogen,
};
use horizon_core::chunk_alias::LevelAlias;
use horizon_core::{
    biome::{BiomeZoom, obfuscate_seed},
    density::{DensitySampler, LatticeSamples, SamplerContext},
    fast_hash::FxHashMap,
    noise::{DensityVolume, Noise},
    position::{BlockPos, ChunkPos},
    random::{LegacyRandom, PositionalRandom, RandomSource, XoroshiroRandom},
};
use serde_json::Value;
use std::{
    any::Any,
    collections::{BTreeMap, BTreeSet},
    fs, io,
    path::Path,
    sync::{Arc, Mutex, OnceLock, RwLock},
};

#[derive(Debug)]
pub enum GeneratorError {
    Io(io::Error),
    Decode(DecodeError),
    /// A resource is missing or inconsistent with the block registry.
    Resource(String),
    /// A world names a resource (its kind and id) that nothing loaded has.
    Missing(&'static str, String),
    /// A mod's or a data pack's dimension type whose build range is not usable.
    BuildRange(String),
    /// A generation stage failed; the chunk is incomplete.
    Stage(&'static str, String),
}
impl std::fmt::Display for GeneratorError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::Io(e) => e.fmt(f),
            Self::Decode(e) => e.fmt(f),
            Self::Resource(e) => write!(f, "invalid generator resources: {e}"),
            Self::Missing(kind, id) => {
                write!(f, "invalid generator resources: missing {kind} {id}")?;
                if let Some(namespace) = added_namespace(id) {
                    write!(
                        f,
                        ": the mod or data pack that adds \"{namespace}\" is not installed, \
                         or its file was left out (see horizon-mod-content-warnings.txt)"
                    )?;
                }
                Ok(())
            }
            Self::BuildRange(id) => write!(
                f,
                "invalid generator resources: dimension type {id} has no valid min_y and height: \
                 update or fix the mod or data pack that adds it"
            ),
            Self::Stage(stage, e) => write!(f, "{stage} failed: {e}"),
        }
    }
}
impl std::error::Error for GeneratorError {}
impl GeneratorError {
    /// Whether what is missing or unusable is a mod's or a data pack's, not the game's.
    pub fn is_added_resource(&self) -> bool {
        match self {
            Self::Missing(_, id) => added_namespace(id).is_some(),
            Self::BuildRange(_) => true,
            _ => false,
        }
    }
}
/// The build range of a level stem's `type`. One that is gone with its mod, or
/// unusable, must not give the level another build height: its saved chunks would
/// be cut to it. A vanilla type that a pack breaks keeps vanilla's.
pub(super) fn checked_height(
    types: &BTreeMap<String, String>,
    ty: &Value,
) -> Result<overrides::LevelHeight, GeneratorError> {
    overrides::LevelHeight::of_level_type(ty, types).ok_or_else(|| match ty {
        Value::String(id) => {
            let id = horizon_core::identifier::parse_or_keep(id);
            if types.contains_key(&id) {
                GeneratorError::BuildRange(id)
            } else {
                GeneratorError::Missing("dimension type", id)
            }
        }
        Value::Object(_) => GeneratorError::BuildRange("(inline)".to_owned()),
        _ => GeneratorError::BuildRange(ty.to_string()),
    })
}
/// The namespace of `id` when it is not vanilla's (which an empty one is).
pub fn added_namespace(id: &str) -> Option<&str> {
    let (namespace, _) = id.split_once(':')?;
    (!matches!(namespace, "" | "minecraft")).then_some(namespace)
}
impl From<io::Error> for GeneratorError {
    fn from(e: io::Error) -> Self {
        Self::Io(e)
    }
}
impl From<DecodeError> for GeneratorError {
    fn from(e: DecodeError) -> Self {
        Self::Decode(e)
    }
}
impl From<serde_json::Error> for GeneratorError {
    fn from(e: serde_json::Error) -> Self {
        Self::Decode(e.into())
    }
}
fn stage<E: std::fmt::Display>(name: &'static str) -> impl FnOnce(E) -> GeneratorError {
    move |e| GeneratorError::Stage(name, e.to_string())
}
fn resource(message: impl Into<String>) -> GeneratorError {
    GeneratorError::Resource(message.into())
}

mod proto_chunk;

/// Heightmap-relevant block behavior, one entry per registry state.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct GenBlockState {
    pub air: bool,
    pub air_block: bool,
    pub fluid: bool,
    pub motion: bool,
    pub no_leaves: bool,
}
/// Shared, cheaply cloned state table bound into every generated chunk.
#[derive(Clone, Debug)]
pub struct GenBlockStates(Arc<[GenBlockState]>);

/// A generated chunk with its quart biomes. Blocks and heightmaps live in
/// `terrain`; after `generate_proto` it is at the TERRAIN status with the
/// WORLD_SURFACE(_WG), OCEAN_FLOOR(_WG) and MOTION_BLOCKING(_NO_LEAVES)
/// heightmaps primed. Fluid positions scheduled for postprocessing are kept in
/// `terrain.postprocessing()`.
pub struct ProtoChunk {
    pub terrain: TerrainChunk<GenBlockStates>,
    biomes: Arc<BiomeChunk<BiomeId>>,
    baked_biomes: Arc<BlockBiomeChunk<BiomeId>>,
    /// Whether `biomes` changed after `baked_biomes` was worked out from them.
    biomes_replaced: bool,
    data: Arc<GeneratorData>,
    decorated: bool,
    /// Block-entity data placed by structures and template features, in
    /// placement order (positions are absolute block coordinates).
    pub block_entities: Vec<([i32; 3], horizon_core::nbt::Compound)>,
    /// Structure starts referencing this chunk (STRUCTURE_REFERENCES).
    pub(super) structure_starts: Vec<Arc<super::structure::start::StructureStart>>,
    /// The starts made in this chunk (STRUCTURE_STARTS), also those none of
    /// whose pieces reach it (a giant ruined portal next door).
    own_starts: Starts,
    /// Starts across an aliased edge that reach this chunk ([`Self::add_across_references`]).
    across_references: Vec<Arc<super::structure::start::StructureStart>>,
    /// Entities placed by structures (`ProtoChunk.addEntity`), as NBT with
    /// absolute `Pos`.
    pub entities: Vec<horizon_core::nbt::Compound>,
    /// Unmodelled root keys retained from a saved proto chunk.
    pub saved_root: horizon_core::nbt::Compound,
    full: bool,
}

/// The seed-independent resources, at the path the internals list names.
pub mod data;
pub use data::{GeneratorData, TectonicWorldgenSettings};
#[doc(hidden)]
pub mod gpu;
#[cfg(test)]
use data::{RING_CACHE_LIMIT, build_tags};
mod noise_settings;
use noise_settings::DecodedNoiseSettings;
/// Convert a data-generator `biome_parameters` report into the quantized
/// preset table format, using vanilla's float `quantizeCoord`.
pub(crate) fn quantize_parameter_report(json: &str) -> Result<String, GeneratorError> {
    let report: Value = serde_json::from_str(json)?;
    let float = |v: &Value| -> Result<i64, GeneratorError> {
        let text = v.to_string();
        text.parse::<f32>()
            .map(quantize)
            .map_err(|_| resource("biome parameter value"))
    };
    let mut entries = Vec::new();
    for entry in report["biomes"]
        .as_array()
        .ok_or_else(|| resource("biome parameter report"))?
    {
        let parameters = &entry["parameters"];
        let mut coordinates = Vec::new();
        for key in [
            "temperature",
            "humidity",
            "continentalness",
            "erosion",
            "depth",
            "weirdness",
        ] {
            let value = &parameters[key];
            coordinates.push(match value.as_array() {
                Some(range) if range.len() == 2 => {
                    serde_json::json!([float(&range[0])?, float(&range[1])?])
                }
                None if value.is_number() => {
                    let v = float(value)?;
                    serde_json::json!([v, v])
                }
                _ => return Err(resource("biome parameter interval")),
            });
        }
        entries.push(serde_json::json!({
            "coordinates": coordinates,
            "offset": float(&parameters["offset"])?,
            "biome": entry["biome"],
        }));
    }
    Ok(Value::Array(entries).to_string())
}
/// `load` on a thread of its own ("Worldgen loader").
fn loading<T: Send + 'static>(
    load: impl FnOnce() -> T + Send + 'static,
) -> io::Result<std::thread::JoinHandle<T>> {
    std::thread::Builder::new()
        .name("Worldgen loader".into())
        .spawn(load)
}
/// A loading thread's result; its panic goes on in this thread.
fn joined<T>(thread: std::thread::JoinHandle<T>) -> T {
    thread
        .join()
        .unwrap_or_else(|panic| std::panic::resume_unwind(panic))
}

/// Per-noise-settings values resolved from the dimension's generator JSON.
struct Settings {
    noise_min_y: i32,
    noise_height: i32,
    /// The dimension type's build range (LevelHeightAccessor): proto chunks,
    /// their heightmaps and the decoration region span it, while the noise
    /// only fills `noise_min_y..noise_min_y + noise_height`.
    level_min_y: i32,
    level_height: i32,
    sea_level: i32,
    default_block: BlockStateId,
    default_fluid: BlockStateId,
    legacy: bool,
    /// `NoiseGeneratorSettings.disableMobGeneration`: whether the generator
    /// spawns the creature packs it would otherwise add to every chunk it
    /// builds (`spawnOriginalMobs`). The End's preset is the only shipped one
    /// that turns it on.
    disable_mob_generation: bool,
}

/// What a [`Pipeline`] and its siblings share: the level's seeded samplers, rules and data, which
/// never change once the level is built, and the caches of what those compute (a chunk's biomes,
/// the density lattice and the carver origins' biomes depend on the seed and the position alone).
struct PipelineCore<R: RandomSource> {
    data: Arc<GeneratorData>,
    seed: i64,
    /// The level's dimension id (`minecraft:overworld`), threaded into decoration.
    dimension: Option<String>,
    settings: Settings,
    root: R::Positional,
    router: RouterSamplers,
    climate: ClimateSampler,
    external_density: bool,
    aquifer: Option<[Arc<dyn DensitySampler>; 6]>,
    rule: MaterialRule,
    preliminary: Arc<dyn DensitySampler>,
    source: ResolvedBiomeSource,
    surface: MaterialSurface<R::Positional>,
    noises: BTreeMap<String, Arc<dyn Noise>>,
    extensions: MaterialExtensions<R::Positional>,
    /// The level's coordinate map (`coordinate_map::coordinate_map_for`), for what reads chunks, not columns.
    coordinate_map: Option<Arc<dyn horizon_core::density::CoordinateMap>>,
    picker: GlobalFluidPicker,
    zoom: BiomeZoom,
    biome_cache: BiomeCache,
    /// The terrain density's cell lattice each biome chunk's climate volume
    /// sampled, for the noise fill of this chunk and its -X/-Z neighbours.
    lattice_cache: LatticeCache,
    /// Preliminary surface levels the aquifers of neighbouring chunks share.
    surface_levels: Arc<super::aquifer::SurfaceLevels>,
    biome_work: ChunkWork,
    carver_cache: CarverCache,
    pub(super) decoration: Option<Arc<super::generator_decoration::Decoration>>,
    /// The structure pieces alone, for the chunks a mod owns that run structures but no features
    /// while the level's decoration is vanilla's whole.
    pub(super) decoration_pieces: Option<Arc<super::generator_decoration::Decoration>>,
    /// The noise settings' `spawn_target` points.
    spawn_target: Vec<SpawnTargetPoint>,
    /// Optional server salt mixed into placed-feature decoration seeding (`0` = vanilla).
    feature_seed_salt: std::sync::atomic::AtomicI64,
    /// The noise settings' `debug_functions`: label and sampler.
    debug_density: Vec<(String, Arc<dyn DensitySampler>)>,
    corner_densities: BTreeMap<String, Arc<dyn DensitySampler>>,
    spawn_position: std::sync::OnceLock<[i32; 2]>,
    /// A superflat world: its layers stand where the noise terrain would.
    flat: Option<FlatLayers>,
    /// A mod's chunk generator: its terrain stands where the noise would.
    mod_terrain: Option<mod_terrain::ModTerrain>,
    /// What the level was built from, so the same level can be built again under another seed
    /// ([`OverworldGenerator::reseeded`]). Unset for a flat or a mod's terrain.
    recipe: std::sync::OnceLock<Arc<Recipe>>,
}
/// The seed-bound pipeline for one random-source kind.
///
/// The level (`core`) is shared by [`Pipeline::sibling`]s: they are separate generators over the
/// same level, as if each were built from scratch, but hold the samplers, tables and caches once.
/// What stays a pipeline's own is what generation changes in ways a neighbour must not see: its
/// structure starts (their pieces carry one-shot placement flags) and its manual structure
/// definitions. The old world it blends with is given once, before it has siblings.
struct Pipeline<R: RandomSource> {
    core: Arc<PipelineCore<R>>,
    pub(super) structures: Option<super::generator_structures::StructureState>,
    /// Definitions for explicit placement when automatic structure starts are off.
    manual_structures: std::sync::OnceLock<Option<super::generator_structures::StructureState>>,
    /// The chunks an older version generated, which new chunks blend with.
    old_world: std::sync::OnceLock<Arc<dyn super::blending::OldWorld>>,
}
impl<R: RandomSource> std::ops::Deref for Pipeline<R> {
    type Target = PipelineCore<R>;
    fn deref(&self) -> &PipelineCore<R> {
        &self.core
    }
}
/// Changing the level is for building it: once a sibling holds it the level is fixed.
impl<R: RandomSource> std::ops::DerefMut for Pipeline<R> {
    fn deref_mut(&mut self) -> &mut PipelineCore<R> {
        Arc::get_mut(&mut self.core).expect("a pipeline is only changed before it has siblings")
    }
}
/// The inputs of [`OverworldGenerator::from_stem`] other than the data and the seed.
struct Recipe {
    stem: Value,
    with_structures: bool,
    regions: Option<Arc<RegionLayout>>,
    coordinate_map: Option<Arc<dyn horizon_core::density::CoordinateMap>>,
    /// The level's dimension, so a reseeded generator asks for its chunk shaper again
    /// (`chunk_shaper::chunk_shaper_for`) under the new seed.
    dimension: Option<String>,
}
mod caches;
use caches::{BiomeCache, CarverCache, LatticeCache, WORKER_CARVER_LIMIT};
#[cfg(test)]
use caches::{CACHE_SHARDS, CARVER_CACHE_LIMIT, LATTICE_CACHE_LIMIT};
pub(super) use caches::{SurfaceBiomeRegion, shard_of};

/// What a generator's shared caches hold ([`OverworldGenerator::cache_census`]).
#[derive(Clone, Copy, Debug, Default)]
pub struct CacheCensus {
    /// Chunks in the biome cache, and their bytes.
    pub biome_chunks: usize,
    pub biome_bytes: usize,
    /// Carver origins whose biome is cached.
    pub carver_entries: usize,
    /// Chunks in the structure start cache, and how many of them hold starts.
    pub start_chunks: usize,
    pub start_lists: usize,
}
/// One shard on a cache line of its own so adjacent shards do not false-share
/// a 64-byte line when workers lock distinct neighbourhoods concurrently.
#[repr(align(64))]
pub(super) struct CachePadded<T>(pub(super) T);

/// Coordinates only equal missing neighbour keys. Weak entries retain no
/// computed values across eviction or explicit invalidation. Only one work
/// lock may be held at a time; finish shared prerequisites before acquiring it.
/// Sharded by key: every worker asks for the locks of the same neighbourhoods.
pub(super) struct ChunkWork(
    Box<[CachePadded<Mutex<FxHashMap<(i32, i32), std::sync::Weak<Mutex<()>>>>>]>,
);
/// The carver walks from an origin chunk, None when no carver starts there.
type OriginPaths = Option<Arc<CarverPaths>>;

/// What [`GeneratorWorker::upgrade_proto`] keeps of the old chunk while it generates.
pub(super) struct Upgrade {
    retrogen: BelowZeroRetrogen,
    saved_biomes: Vec<[Option<BiomeId>; 64]>,
}
mod pipeline;
use pipeline::state;
mod structure_queries;
pub(super) use structure_queries::StructureQueries;
mod surface;
use surface::{Biomes, SurfaceQueries};

// Per quart cell of a block-biome lookup: a lazy equality proof for its
// eight corners, or (when they differ) their jitter and biomes, so the blocks
// of the cell only redo the distance comparison.
#[derive(Clone, Copy, PartialEq)]
enum SurfaceCell {
    Unknown,
    /// A corner lookup failed: only the original lookup may report errors.
    Lookup,
    Uniform(BiomeId),
    Mixed(u32),
}
struct MixedCell {
    jitter: [[f64; 3]; 8],
    biomes: [BiomeId; 8],
}
struct UniformSurfaceBiomes {
    origin: [i32; 3],
    height: i32,
    cells: Vec<SurfaceCell>,
    mixed: Vec<MixedCell>,
    /// The cell of the previous lookup (columns are walked down in y).
    last: ([i32; 3], SurfaceCell),
}

/// Cumulative wall time spent by one worker in each proto-chunk stage.
#[derive(Clone, Copy, Debug, Default)]
pub struct StageTimings {
    pub chunks: u64,
    pub biomes: std::time::Duration,
    /// Noise fill including aquifer setup.
    pub noise: std::time::Duration,
    pub surface: std::time::Duration,
    /// Structure starts/references and terrain adaptation.
    pub structures: std::time::Duration,
    /// Carving mask generation/application and final heightmap priming.
    pub carvers: std::time::Duration,
}
/// Worker-owned mutable caches. Biome temperature caches mirror vanilla's
/// thread-local caches and never change results.
pub(super) struct WorkerState {
    /// Set for [`GeneratorWorker::resume_proto`].
    unfilled: bool,
    /// Set for [`GeneratorWorker::upgrade_proto`].
    upgrade: Option<Upgrade>,
    pub(super) temperatures: Vec<BiomeTemperature>,
    terrain_context: SamplerContext,
    biome_context: SamplerContext,
    carver_context: SamplerContext,
    column_context: SamplerContext,
    column_density: Vec<f32>,
    /// Reusable 6-field climate volume buffers.
    climate_buffers: [Vec<f32>; 6],
    /// Seed/dimension-bound lookups avoid the shared mutex for overlapping
    /// carver neighborhoods. Bounded independently of the shared cache.
    carver_paths: FxHashMap<(i32, i32), OriginPaths>,
    /// Noise biomes asked one at a time by structure placement checks
    /// (`StartContext::noise_biome`): several structures test the same
    /// quarts, column checks whole columns, and each is a full climate sample.
    structure_biomes: FxHashMap<[i32; 3], BiomeId>,
    timings: StageTimings,
    heights: FxHashMap<(i32, i32, u8), i32>,
    /// Decorate with structure pieces only (for structure parity checks).
    pub(super) structures_only: bool,
    /// The level's chunk alias: only stored chunks own structure starts
    /// (`StartContext::alias`).
    pub(super) alias: LevelAlias,
    pub(super) structure_mobs: Option<Arc<dyn StructureMobs>>,
    /// The world's surface rule compiled once for this worker's chunks: a
    /// `CompiledSurfaceRule` of the pipeline's random.
    surface_rule: Option<Box<dyn Any + Send>>,
    /// Reusable per-chunk uniform biome cell cache for the surface stage.
    uniform_biomes: UniformSurfaceBiomes,
    /// Empty stand-in chunks recycled across decorated chunks so decoration
    /// does not allocate 9 throwaway `TerrainChunk`s per chunk.
    pub(super) decor_standins: Vec<TerrainChunk<GenBlockStates>>,
}
/// `Mob.finalizeSpawn(level, difficulty, STRUCTURE, null)` of the entities a
/// structure places with finalizeEntities, run by the game, which owns mobs.
pub trait StructureMobs: Send + Sync {
    /// Finalizes the entity in `nbt` if it is a mob, drawing from the
    /// region's random. `biome` is the biome at its block, `structures` the
    /// structures with a piece there. False when it could not: the entity
    /// keeps its `horizon:finalize` for the game to finish on load.
    fn finalize(
        &self,
        nbt: &mut horizon_core::nbt::Compound,
        biome: &str,
        structures: &[String],
        random: &mut dyn super::structure::legacy::PieceRandom,
    ) -> bool;
}

/// A start chunk's saved `structures.starts`, including pending writes.
pub type SavedStructureStarts =
    dyn Fn(ChunkPos) -> Option<horizon_core::nbt::Compound> + Send + Sync;

mod seeded;

trait SeededPipeline: Send + Sync {
    fn set_saved_starts(&self, source: Arc<SavedStructureStarts>);
    /// Trims the structure starts built from now on to the pieces `shaper` keeps.
    fn set_piece_filter(&self, shaper: Arc<dyn horizon_core::chunk_shape::ChunkShaper>);
    /// Install optional random-spread seed selection before workers run.
    fn set_spread_seed(&self, selector: std::sync::Arc<dyn super::structure::start::SpreadSeed>);
    fn generate(
        &self,
        worker: &mut WorkerState,
        pos: ChunkPos,
    ) -> Result<ProtoChunk, GeneratorError>;
    fn decorate(
        &self,
        worker: &mut WorkerState,
        region: &mut [ProtoChunk; 9],
    ) -> Result<DecorateStats, GeneratorError>;
    /// Whether a mod's code makes some of the terrain.
    fn has_mod_terrain(&self) -> bool;
    fn data(&self) -> &Arc<GeneratorData>;
    /// What the shared caches hold, for `horizon-ctl memory`.
    fn cache_census(&self) -> CacheCensus {
        CacheCensus::default()
    }
    /// Empty the caches that only spare work ([`OverworldGenerator::release_caches`]).
    fn release_caches(&self) {}
    /// [`OverworldGenerator::gpu_parts`].
    fn gpu_parts(&self) -> Result<gpu::Parts<'_>, String>;
    fn gpu_prepare(&self, worker: &mut WorkerState, pos: ChunkPos) -> Option<gpu::Prepared>;
    fn gpu_proto(
        &self,
        tile: &gpu::Tile,
        pos: ChunkPos,
        prepared: gpu::Prepared,
    ) -> Result<ProtoChunk, GeneratorError>;
    /// The exact `end_island_decorated` origins in a chunk, without terrain.
    fn end_island_origins(&self, chunk: ChunkPos) -> Vec<[i32; 3]>;
    fn sea_level(&self) -> i32;
    /// The level built again under `seed`, when it has a recipe.
    fn reseeded(&self, seed: i64) -> Option<Result<OverworldGenerator, GeneratorError>>;
    /// [`OverworldGenerator::sibling`].
    fn sibling(&self) -> Arc<dyn SeededPipeline>;
    /// A mod's terrain's answer for the chunk at `pos`: whether it gets vanilla's creature packs.
    fn mod_mobs_at(&self, pos: ChunkPos) -> Option<bool>;
    /// `NoiseGeneratorSettings.disableMobGeneration`, which
    /// `NoiseBasedChunkGenerator.spawnOriginalMobs` reads.
    fn disable_mob_generation(&self) -> bool;
    /// Whether the level is superflat (`FlatLevelSource`), whose `spawnOriginalMobs` places
    /// nothing.
    fn flat(&self) -> bool;
    /// Whether the level is superflat with `features` off: its biome's own features, trees
    /// among them, never decorate it.
    fn flat_without_features(&self) -> bool;
    /// The level's build range (minimum Y, height).
    fn level(&self) -> (i32, i32);
    fn surface_sample(
        &self,
        worker: &mut WorkerState,
        x: i32,
        z: i32,
        spans: Option<&mut Vec<(i32, i32, BlockStateId)>>,
    ) -> Option<SurfaceSample>;
    fn lod_grid(
        &self,
        worker: &mut WorkerState,
        x: i32,
        z: i32,
        width: i32,
        side: usize,
        approximate: bool,
    ) -> Result<Vec<LodColumn>, GeneratorError>;
    fn structure_starts(
        &self,
        worker: &mut WorkerState,
        pos: ChunkPos,
    ) -> Vec<Arc<super::structure::start::StructureStart>>;
    /// The starts whose pieces reach chunk `pos` (STRUCTURE_REFERENCES).
    fn structure_references(
        &self,
        worker: &mut WorkerState,
        pos: ChunkPos,
    ) -> Vec<Arc<super::structure::start::StructureStart>>;
    /// `structure_starts` from the cache alone: None when they aren't cached.
    fn cached_structure_starts(
        &self,
        pos: ChunkPos,
    ) -> Option<Vec<Arc<super::structure::start::StructureStart>>>;
    /// `Structure.generate` for one structure in one chunk (`/place
    /// structure`), outside any structure set's placement.
    fn structure_start(
        &self,
        worker: &mut WorkerState,
        structure: &str,
        chunk: ChunkPos,
    ) -> Option<Arc<super::structure::start::StructureStart>>;
    fn unsupported_features(&self) -> Vec<(String, String)>;
    fn use_saved_start(
        &self,
        worker: &mut WorkerState,
        chunk: ChunkPos,
        structure: &str,
        pieces: &[serde_json::Value],
    ) -> Result<(), String>;
    fn forget_structure_starts(&self);
    fn forget_structure_starts_of(&self, which: &dyn Fn(i32, i32) -> bool);
    fn forget_samples_of(&self, which: &dyn Fn(i32, i32) -> bool);
    fn ring_positions(
        &self,
        worker: &mut WorkerState,
        set: &str,
        keep_searching: &dyn Fn() -> bool,
    ) -> Option<Vec<ChunkPos>>;
    fn nearest_ring_position(
        &self,
        worker: &mut WorkerState,
        set: &str,
        at: [i32; 2],
    ) -> Option<ChunkPos>;
    /// The structures whose random-spread set may start in `chunk`, each with whether a
    /// search's start check lets it start there.
    #[cfg(test)]
    fn may_start_answers(
        &self,
        _worker: &mut WorkerState,
        _chunk: ChunkPos,
    ) -> Vec<(String, bool)> {
        Vec::new()
    }
    fn spawn_position(&self) -> Result<[i32; 2], GeneratorError>;
    fn region_random(&self, center: ChunkPos) -> Box<dyn super::structure::legacy::PieceRandom>;
    fn locate(
        &self,
        worker: &mut WorkerState,
        names: &[String],
        from: [i32; 3],
        radius: i32,
        skip: &dyn Fn(&str, ChunkPos) -> bool,
    ) -> Option<(String, [i32; 3])>;
    fn camp_map_candidates(&self, center: ChunkPos) -> Vec<ChunkPos>;
    /// The chunks an older version generated, for `Blender.of`.
    fn set_old_world(&self, world: Arc<dyn super::blending::OldWorld>);
    /// Optional server salt mixed into placed-feature decoration seeding (`0` = vanilla).
    fn set_feature_seed_salt(&self, salt: i64);
    fn feature_seed_salt(&self) -> i64;
    /// `NoiseBasedChunkGenerator.addDebugScreenInfo`.
    fn debug_density_facts(&self, feet: [i32; 3]) -> Vec<(String, String)>;
    /// `BiomeSource.addDebugInfo`.
    fn debug_climate_facts(&self, feet: [i32; 3]) -> Vec<(String, String)>;
    fn find_closest_biome(
        &self,
        worker: &mut WorkerState,
        search: &BiomeSearch<'_>,
    ) -> Option<(String, [i32; 3])>;
    fn map_climate(&self) -> Option<(&ClimateSampler, ClimateSearch<'_, String>)>;
    /// `BiomeSource.getNoiseBiome` at each quart position (unloaded chunks).
    fn noise_biomes(&self, worker: &mut WorkerState, quarts: &[[i32; 3]]) -> Vec<Option<String>>;
    fn jigsaw_pieces(
        &self,
        worker: &mut WorkerState,
        query: &JigsawQuery<'_>,
    ) -> Option<JigsawPieces>;
}

mod flat;
mod mod_terrain;
mod queries;
use flat::FlatLayers;
pub use flat::FlatSettings;
pub use queries::{
    BiomeSearch, DecorateStats, JigsawPieces, JigsawQuery, out_from_origin, spiral_around,
};

/// A seed-bound generator for one dimension, shareable across worker threads.
#[derive(Clone)]
pub struct OverworldGenerator {
    pipeline: Arc<dyn SeededPipeline>,
    /// The noise range the settings asked for and the build height's part
    /// of it that generates, when they differ.
    noise_clamped: Option<(NoiseSettings, NoiseSettings)>,
    /// What a mod lays over each finished chunk (`chunk_shaper::chunk_shaper_for`).
    chunk_shaper: Option<Arc<dyn horizon_core::chunk_shape::ChunkShaper>>,
}
impl OverworldGenerator {
    /// What a mod lays over each chunk this generator finishes, before it is lit, saved or sent
    /// (`chunk_shaper::chunk_shaper_for`); the caller applies it with [`ProtoChunk::shape`].
    pub fn chunk_shaper(&self) -> Option<&Arc<dyn horizon_core::chunk_shape::ChunkShaper>> {
        self.chunk_shaper.as_ref()
    }
    /// `sample` (column `x`, `z` as [`GeneratorWorker::surface_sample`] read it) with the chunk
    /// shaper's runs laid over it, as the finished chunk has them: the highest solid block is the
    /// surface and fluid over it the water. `None` when the shaped column holds no solid block.
    /// Where a run of air cuts into the ground, the ground it bares below is taken to be of the
    /// generator's surface block: the sample says nothing of the blocks under its surface.
    pub fn shaped_surface(&self, x: i32, z: i32, sample: SurfaceSample) -> Option<SurfaceSample> {
        let Some(shaper) = &self.chunk_shaper else {
            return Some(sample);
        };
        let data = self.data();
        // Runs as `ProtoChunk::shape` lays them: clipped to the level's build range, and none
        // where nothing of a run is inside it.
        let (floor, height) = self.pipeline.level();
        let ceiling = i64::from(floor) + i64::from(height);
        let mut runs = Vec::new();
        shaper.shape(x >> 4, z >> 4, &mut |run| {
            let bottom = i64::from(run.y).max(i64::from(floor));
            let top = (i64::from(run.y) + i64::from(run.height)).min(ceiling);
            if run.x == x
                && run.z == z
                && bottom < top
                && let Some(state) = data.registry.default_state(run.block)
            {
                runs.push((bottom as i32, top as i32, state));
            }
        });
        if runs.is_empty() {
            return Some(sample);
        }
        let air = data
            .registry
            .default_state("minecraft:air")
            .unwrap_or(BlockStateId(0));
        // Later runs go over earlier ones; below them, the generator's column.
        let block = |y: i32| {
            if let Some(&(_, _, state)) = runs.iter().rev().find(|(b, t, _)| (*b..*t).contains(&y))
            {
                return state;
            }
            match sample.water {
                _ if y < sample.height => sample.state,
                Some((top, water)) if y < top => water,
                _ => air,
            }
        };
        // The column is the same block between these heights: runs' ends and the sample's tops.
        let mut tops: Vec<i32> = runs.iter().flat_map(|&(b, t, _)| [t, b]).collect();
        tops.push(sample.height);
        tops.extend(sample.water.map(|(top, _)| top));
        tops.sort_unstable_by(|a, b| b.cmp(a));
        tops.dedup();
        // Nothing stands below the level's floor.
        let mut water = None;
        for top in tops.into_iter().filter(|&top| top > floor) {
            let state = block(top.saturating_sub(1));
            let properties = data.states.get(state);
            if properties.is_air() {
                // Fluid over air holds no surface under it.
                water = None;
            } else if properties.has_fluid() {
                water.get_or_insert((top, state));
            } else {
                return Some(SurfaceSample {
                    height: top,
                    state,
                    water,
                    biome: sample.biome,
                    snows: sample.snows,
                });
            }
        }
        None
    }
    /// The structure starts a chunk owns when they are cached already, else None: no save is
    /// read and nothing is built, for reads that may load no chunk.
    pub fn cached_structure_starts(
        &self,
        pos: ChunkPos,
    ) -> Option<Vec<Arc<super::structure::start::StructureStart>>> {
        self.pipeline.cached_structure_starts(pos)
    }
    /// Install before workers run, so every cache miss can consult the save before generation.
    pub fn set_saved_starts(&self, source: Arc<SavedStructureStarts>) {
        self.pipeline.set_saved_starts(source);
    }
    /// Storage hints only. These chunks need not contain a start, and a
    /// search must still consider candidates outside this window.
    pub fn camp_map_candidates(&self, center: ChunkPos) -> Vec<ChunkPos> {
        self.pipeline.camp_map_candidates(center)
    }
    /// Install optional random-spread seed selection before workers run.
    pub fn set_spread_seed(
        &self,
        selector: std::sync::Arc<dyn super::structure::start::SpreadSeed>,
    ) {
        self.pipeline.set_spread_seed(selector);
    }
    /// What the shared caches hold, for `horizon-ctl memory`.
    pub fn cache_census(&self) -> CacheCensus {
        self.pipeline.cache_census()
    }
    /// Empty the chunk biome and carver biome caches, while nothing generates:
    /// they keep every chunk generated (up to 16384, 6 KB each) and only spare
    /// computing a chunk's biomes again. The biomes come out the same: the
    /// caches are emptied whole at their limit too.
    pub fn release_caches(&self) {
        self.pipeline.release_caches();
    }
    /// Drop the cached structure starts while no chunk near them is loaded (an empty server):
    /// a start is read again from the chunk that saved it, or built again from the seed.
    pub fn forget_structure_starts(&self) {
        self.pipeline.forget_structure_starts();
    }
    /// [`Self::forget_structure_starts`] for the chunks `which` names.
    pub fn forget_structure_starts_of(&self, which: &dyn Fn(i32, i32) -> bool) {
        self.pipeline.forget_structure_starts_of(which);
    }
    /// Drop the biomes kept for the chunks `which` names. A chunk that needs one after all only
    /// samples it again.
    pub fn forget_samples_of(&self, which: &dyn Fn(i32, i32) -> bool) {
        self.pipeline.forget_samples_of(which);
    }
    /// The chunks an older version generated, which new chunks blend with
    /// (`Blender.of`); set once, before chunks are generated.
    pub fn set_old_world(&self, world: Arc<dyn super::blending::OldWorld>) {
        self.pipeline.set_old_world(world);
    }
    /// Optional server salt mixed into placed-feature decoration seeding (`0` = vanilla).
    /// Set once before chunks are generated so newly generated chunks use salted feature RNG
    /// without altering terrain, biomes, or structures.
    pub fn set_feature_seed_salt(&self, salt: i64) {
        self.pipeline.set_feature_seed_salt(salt);
    }
    /// The active placed-feature decoration seed salt (`0` = vanilla).
    pub fn feature_seed_salt(&self) -> i64 {
        self.pipeline.feature_seed_salt()
    }
    /// The `minecraft:overworld` dimension of the `minecraft:normal` world preset.
    pub fn new(data: Arc<GeneratorData>, seed: i64) -> Result<Self, GeneratorError> {
        Self::for_dimension(data, seed, "minecraft:normal", "minecraft:overworld")
    }
    /// The overworld without structures (no starts, terrain adaptation or
    /// structure pieces), as in a world with structure generation disabled.
    pub fn without_structures(data: Arc<GeneratorData>, seed: i64) -> Result<Self, GeneratorError> {
        Self::build(data, seed, "minecraft:normal", "minecraft:overworld", false)
    }
    /// Any noise-generator dimension of a bundled world preset.
    pub fn for_dimension(
        data: Arc<GeneratorData>,
        seed: i64,
        preset: &str,
        dimension: &str,
    ) -> Result<Self, GeneratorError> {
        Self::build(data, seed, preset, dimension, true)
    }
    /// A dimension of a world preset, with or without structures (the
    /// world's `generate_structures`: without, no starts, terrain adaptation,
    /// structure pieces or structure locating).
    pub fn for_world(
        data: Arc<GeneratorData>,
        seed: i64,
        preset: &str,
        dimension: &str,
        structures: bool,
    ) -> Result<Self, GeneratorError> {
        Self::build(data, seed, preset, dimension, structures)
    }
    fn build(
        data: Arc<GeneratorData>,
        seed: i64,
        preset: &str,
        dimension: &str,
        with_structures: bool,
    ) -> Result<Self, GeneratorError> {
        Self::for_world_with_settings(data, seed, preset, dimension, with_structures, None, None)
    }
    /// A saved level stem supplies the generator and dimension type when no data
    /// pack replaces that dimension. Worlds without one use the preset's stem.
    /// `regions` is the dimension's saved region layout, if it has one.
    pub fn for_world_with_settings(
        data: Arc<GeneratorData>,
        seed: i64,
        preset: &str,
        dimension: &str,
        with_structures: bool,
        saved_stem: Option<&Value>,
        regions: Option<Arc<RegionLayout>>,
    ) -> Result<Self, GeneratorError> {
        let stem = if let Some(json) = data.dimensions.get(dimension) {
            serde_json::from_str(json)?
        } else if let Some(stem) = saved_stem {
            stem.clone()
        } else {
            data.preset_stem(preset, dimension)?
        };
        checked_height(&data.dimension_types, &stem["type"])?;
        match stem["generator"]["type"].as_str() {
            Some("minecraft:noise") => {}
            // `FlatLevelSource`: a data pack's or mod's level stem may be superflat too.
            Some("minecraft:flat") => {
                return Self::flat_of_stem(data, seed, dimension, &stem, with_structures);
            }
            other => {
                return Err(resource(format!(
                    "{dimension}'s generator {} is neither minecraft:noise nor minecraft:flat",
                    other.unwrap_or("(none)")
                )));
            }
        }
        let coordinate_map = super::coordinate_map::coordinate_map_for(dimension, seed);
        Ok(Self::from_stem(
            data,
            seed,
            &stem,
            with_structures,
            regions,
            None,
            coordinate_map,
            Some(dimension),
        )?
        .with_chunk_shaper(dimension, seed))
    }
    /// This generator with level `dimension`'s chunk shaper (`chunk_shaper::chunk_shaper_for`),
    /// on the chunks it finishes and on its new structure starts. Every kind of level asks.
    pub(super) fn with_chunk_shaper(mut self, dimension: &str, seed: i64) -> Self {
        self.chunk_shaper = super::chunk_shaper::chunk_shaper_for(dimension, seed);
        if let Some(shaper) = &self.chunk_shaper {
            self.pipeline.set_piece_filter(shaper.clone());
        }
        self
    }
    /// The pipeline of level `stem` over its noise settings, with a mod's `terrain` in place of
    /// the noise when it has one.
    fn from_stem(
        data: Arc<GeneratorData>,
        seed: i64,
        stem: &Value,
        with_structures: bool,
        regions: Option<Arc<RegionLayout>>,
        terrain: Option<mod_terrain::ModTerrain>,
        coordinate_map: Option<Arc<dyn horizon_core::density::CoordinateMap>>,
        dimension: Option<&str>,
    ) -> Result<Self, GeneratorError> {
        let generator = &stem["generator"];
        // The level's build range: its dimension type's, a data pack's
        // over the vanilla one.
        let height = checked_height(&data.dimension_types, &stem["type"])?;
        let level = Some((height.min_y, height.height));
        let mut settings_json: Value = match &generator["settings"] {
            Value::String(name) => serde_json::from_str(
                data.settings
                    .get(name)
                    .ok_or_else(|| GeneratorError::Missing("noise settings", name.clone()))?,
            )?,
            inline => inline.clone(),
        };
        // NoiseSettings.clampToHeightAccessor: noise past the build height
        // (a data pack's taller terrain over a dimension type it left as it
        // was) fills only the part inside it.
        let mut noise_clamped = None;
        if let Some((level_min_y, level_height)) = level
            && let (Some(min_y), Some(height)) = (
                settings_json["noise"]["min_y"].as_i64(),
                settings_json["noise"]["height"].as_i64(),
            )
        {
            let noise = NoiseSettings::new(min_y as i32, height as i32);
            let clamped = noise.clamp_to_height(level_min_y, level_height);
            if clamped != noise {
                settings_json["noise"]["min_y"] = clamped.min_y.into();
                settings_json["noise"]["height"] = clamped.height.into();
                noise_clamped = Some((noise, clamped));
            }
        }
        let recipe = terrain.is_none().then(|| {
            Arc::new(Recipe {
                stem: stem.clone(),
                with_structures,
                regions: regions.clone(),
                coordinate_map: coordinate_map.clone(),
                dimension: dimension.map(str::to_owned),
            })
        });
        let pipeline: Arc<dyn SeededPipeline> = if settings_json["legacy_random_source"]
            .as_bool()
            .unwrap_or(false)
        {
            Arc::new(
                Pipeline::new_mapped(
                    data,
                    seed,
                    LegacyRandom::new(seed),
                    generator,
                    &settings_json,
                    with_structures,
                    level,
                    regions.as_deref(),
                    coordinate_map,
                )?
                .with_structure_candidates(dimension, generator)?
                .with_mod_terrain(terrain)?
                .with_dimension(dimension)
                .with_recipe(recipe),
            )
        } else {
            Arc::new(
                Pipeline::new_mapped(
                    data,
                    seed,
                    XoroshiroRandom::new(seed),
                    generator,
                    &settings_json,
                    with_structures,
                    level,
                    regions.as_deref(),
                    coordinate_map,
                )?
                .with_structure_candidates(dimension, generator)?
                .with_mod_terrain(terrain)?
                .with_dimension(dimension)
                .with_recipe(recipe),
            )
        };
        Ok(Self {
            pipeline,
            noise_clamped,
            chunk_shaper: None,
        })
    }
    pub fn data(&self) -> &Arc<GeneratorData> {
        self.pipeline.data()
    }
    /// A generator over the same level that shares this one's seeded samplers, tables and caches
    /// (a chunk's biomes, the density lattice, the carvers' biomes). Its structure starts are its
    /// own and empty: their pieces carry one-shot placement flags, which a neighbour decorating
    /// another region must not consume. It has no saved starts. The cached biomes are blended
    /// with the old world, so [`Self::set_old_world`] comes before the first sibling.
    pub fn sibling(&self) -> Self {
        Self {
            pipeline: self.pipeline.sibling(),
            noise_clamped: self.noise_clamped,
            chunk_shaper: self.chunk_shaper.clone(),
        }
    }
    /// The same level generated under `seed`, as a world made with that seed would: its own noise
    /// terrain, biomes, structures and features. None for a generator that cannot be built again
    /// from its level (a superflat world, a mod's chunk generator), and for a level whose stem the
    /// new seed fails to build. Builds the whole pipeline: cache the result when asking often.
    pub fn reseeded(&self, seed: i64) -> Option<Result<Self, GeneratorError>> {
        self.pipeline.reseeded(seed)
    }
    /// Whether the chunk at `pos` gets vanilla's creature packs for a new chunk: Some for a
    /// level of a mod's chunk generator (its choice, or always for a chunk it declines), None for
    /// every other level.
    pub fn mod_mobs_at(&self, pos: ChunkPos) -> Option<bool> {
        self.pipeline.mod_mobs_at(pos)
    }
    /// Whether the level is superflat (`FlatLevelSource`): a superflat preset's or a level
    /// stem's `minecraft:flat` generator.
    pub fn is_flat(&self) -> bool {
        self.pipeline.flat()
    }
    /// Whether the level is superflat with `features` off, so no biome feature (trees among
    /// them) decorates it.
    pub fn flat_without_features(&self) -> bool {
        self.pipeline.flat_without_features()
    }
    /// The noise range the noise settings asked for and the part of it
    /// inside the dimension's build height, when the settings reach past it.
    pub fn noise_clamped(&self) -> Option<(NoiseSettings, NoiseSettings)> {
        self.noise_clamped
    }
    /// The exact `end_island_decorated` origins in a chunk, without terrain.
    pub fn end_island_origins(&self, chunk: ChunkPos) -> Vec<[i32; 3]> {
        self.pipeline.end_island_origins(chunk)
    }
    pub fn sea_level(&self) -> i32 {
        self.pipeline.sea_level()
    }
    /// `NoiseGeneratorSettings.disableMobGeneration`: the End's preset asks for
    /// no creature packs at generation, every other shipped one does.
    pub fn disable_mob_generation(&self) -> bool {
        self.pipeline.disable_mob_generation()
    }
    /// The dimension's build range (minimum Y, height): what its chunks span.
    pub fn level(&self) -> (i32, i32) {
        self.pipeline.level()
    }
    /// Placed features of this dimension's biomes that decoration skips because
    /// their algorithm or bindings are not implemented, with the decode error.
    pub fn unsupported_features(&self) -> Vec<(String, String)> {
        self.pipeline.unsupported_features()
    }
    /// NoiseBasedChunkGenerator.getOrigin: the chunk a new world's spawn
    /// search starts from (NoiseSpawnFinder over the `spawn_target` points).
    pub fn origin(&self) -> Result<ChunkPos, GeneratorError> {
        let [x, z] = self.spawn_position()?;
        Ok(ChunkPos::new(x >> 4, z >> 4))
    }
    /// NoiseSpawnFinder.findSpawnPosition: the column `origin` is the chunk of.
    pub fn spawn_position(&self) -> Result<[i32; 2], GeneratorError> {
        self.pipeline.spawn_position()
    }
    /// A new `WorldGenRegion` random centred on the chunk: what its generation
    /// steps draw from (`level.getRandom()`).
    pub fn region_random(
        &self,
        center: ChunkPos,
    ) -> Box<dyn super::structure::legacy::PieceRandom> {
        self.pipeline.region_random(center)
    }
    /// `NoiseBasedChunkGenerator.addDebugScreenInfo`: F3's chunk generation
    /// facts, each of the noise settings' `debug_functions` at the feet (none
    /// without them). It reads the pipeline's samplers only, so it needs no worker.
    pub fn debug_density_facts(&self, feet: [i32; 3]) -> Vec<(String, String)> {
        self.pipeline.debug_density_facts(feet)
    }
    /// `BiomeSource.addDebugInfo`: the biome builder's bands at the feet, for
    /// a multi-noise biome source only. Needs no worker either.
    pub fn debug_climate_facts(&self, feet: [i32; 3]) -> Vec<(String, String)> {
        self.pipeline.debug_climate_facts(feet)
    }
    /// Create per-thread state. Workers are cheap; keep one per thread.
    pub fn worker(&self) -> GeneratorWorker {
        let data = self.pipeline.data();
        GeneratorWorker {
            pipeline: self.pipeline.clone(),
            state: WorkerState {
                unfilled: false,
                upgrade: None,
                temperatures: data
                    .temperatures
                    .iter()
                    .map(|s| {
                        BiomeTemperature::for_generation_with_snow_start_offset(
                            *s,
                            data.tectonic_settings().snow_start_offset,
                        )
                    })
                    .collect(),
                terrain_context: SamplerContext::cached(),
                biome_context: SamplerContext::cached(),
                carver_context: SamplerContext::default(),
                column_context: SamplerContext::cached(),
                column_density: Vec::new(),
                climate_buffers: Default::default(),
                carver_paths: FxHashMap::default(),
                structure_biomes: FxHashMap::default(),
                timings: StageTimings::default(),
                structures_only: false,
                alias: LevelAlias::NONE,
                structure_mobs: None,
                heights: FxHashMap::default(),
                surface_rule: None,
                uniform_biomes: UniformSurfaceBiomes::empty(),
                decor_standins: Vec::new(),
            },
        }
    }
}

/// A surface-only noise column for far terrain. Heights are exclusive top faces.
#[derive(Clone, Copy, Debug)]
pub struct SurfaceSample {
    pub height: i32,
    pub state: BlockStateId,
    pub water: Option<(i32, BlockStateId)>,
    pub biome: BiomeId,
    /// Snow falls on it: it stands in the open, where its biome is cold enough.
    pub snows: bool,
}

pub type LodColumn = (Option<SurfaceSample>, Vec<(i32, i32, BlockStateId)>);

/// Per-thread generation state.
pub struct GeneratorWorker {
    pipeline: Arc<dyn SeededPipeline>,
    state: WorkerState,
}
impl GeneratorWorker {
    /// Biomes, noise fill and aquifers, material surface and carvers: the
    /// vanilla statuses up to TERRAIN. Independent of neighbor chunks' state.
    pub fn generate_proto(&mut self, pos: ChunkPos) -> Result<ProtoChunk, GeneratorError> {
        let result = self.pipeline.generate(&mut self.state, pos);
        self.state.timings.chunks += 1;
        result
    }
    /// [`Self::generate_proto`] for a chunk a saved record is about to overwrite: biomes and
    /// structure starts and references, with the terrain left air.
    pub fn resume_proto(&mut self, pos: ChunkPos) -> Result<ProtoChunk, GeneratorError> {
        self.state.unfilled = true;
        self.generate_proto(pos)
    }
    /// [`Self::generate_proto`] for a chunk saved before the world reached below y 0: terrain
    /// and carvers only there (`RetroGen.UPGRADE_HEIGHT_ACCESSOR`), and above it the saved noise
    /// biomes (`RetroGen.getBiomeResolver`; `None` where the record has none this level knows).
    /// The caller lays the saved blocks over it, then changes the old bedrock.
    pub fn upgrade_proto(
        &mut self,
        pos: ChunkPos,
        retrogen: BelowZeroRetrogen,
        saved_biomes: Vec<[Option<BiomeId>; 64]>,
    ) -> Result<ProtoChunk, GeneratorError> {
        self.state.upgrade = Some(Upgrade {
            retrogen,
            saved_biomes,
        });
        self.generate_proto(pos)
    }
    /// Noise/aquifer surface and its material rule, without chunks, structures or features.
    pub fn surface_sample(&mut self, x: i32, z: i32) -> Option<SurfaceSample> {
        self.pipeline.surface_sample(&mut self.state, x, z, None)
    }
    /// Noise/aquifer material runs, excluding air; bounds are half-open.
    /// Features and carvers still require generated chunks.
    pub fn surface_column(
        &mut self,
        x: i32,
        z: i32,
    ) -> (Option<SurfaceSample>, Vec<(i32, i32, BlockStateId)>) {
        let mut spans = Vec::new();
        let surface = self
            .pipeline
            .surface_sample(&mut self.state, x, z, Some(&mut spans));
        (surface, spans)
    }
    /// `/locate structure`: the nearest start of one of `names`.
    pub fn locate(
        &mut self,
        names: &[String],
        from: [i32; 3],
        radius: i32,
    ) -> Option<(String, [i32; 3])> {
        self.locate_skipping(names, from, radius, &|_, _| false)
    }
    /// `ChunkGenerator.findNearestMapStructure`: like `locate`, past the
    /// starts `skip` says can't be referenced again (an explorer map that
    /// skips known structures).
    pub fn locate_skipping(
        &mut self,
        names: &[String],
        from: [i32; 3],
        radius: i32,
        skip: &dyn Fn(&str, ChunkPos) -> bool,
    ) -> Option<(String, [i32; 3])> {
        self.pipeline
            .locate(&mut self.state, names, from, radius, skip)
    }
    /// Direct far sampling: work scales with rendered vertical resolution,
    /// without allocating chunks, carving masks or propagated aquifers.
    /// `approximate` (Reduced far detail) trades the exact tile for speed in
    /// wide cells: one biome per 4x4 columns, a coarser vertical lattice, and
    /// density only around the surface.
    pub fn lod_grid(
        &mut self,
        x: i32,
        z: i32,
        width: i32,
        side: usize,
        approximate: bool,
    ) -> Result<Vec<LodColumn>, GeneratorError> {
        self.pipeline
            .lod_grid(&mut self.state, x, z, width, side, approximate)
    }
    /// Only plain multi-noise terrain can sample the climate separately
    /// from choosing biomes. Other sources keep their own resolver.
    pub fn map_climate(&self) -> Option<(&ClimateSampler, ClimateSearch<'_, String>)> {
        self.pipeline.map_climate()
    }
    pub fn noise_biomes(&mut self, quarts: &[[i32; 3]]) -> Vec<Option<String>> {
        self.pipeline.noise_biomes(&mut self.state, quarts)
    }
    /// [`Generator::debug_density_facts`] from a worker.
    pub fn debug_density_facts(&self, feet: [i32; 3]) -> Vec<(String, String)> {
        self.pipeline.debug_density_facts(feet)
    }
    /// `BiomeSource.findClosestBiome3d`: the first sampled position whose
    /// noise biome passes `allowed`, spiralling out from the origin.
    pub fn find_closest_biome(&mut self, search: &BiomeSearch<'_>) -> Option<(String, [i32; 3])> {
        self.pipeline.find_closest_biome(&mut self.state, search)
    }
    /// `JigsawPlacement.addPieces` for `/place jigsaw`, drawing from the
    /// generation context's random (level seed and the position's chunk).
    pub fn jigsaw_pieces(&mut self, query: &JigsawQuery<'_>) -> Option<JigsawPieces> {
        self.pipeline.jigsaw_pieces(&mut self.state, query)
    }
    /// ConcentricRingsStructurePlacement chunks of a structure set (such as
    /// `minecraft:strongholds`), searched for now if nothing needed them yet.
    pub fn ring_positions(&mut self, set: &str) -> Option<Vec<ChunkPos>> {
        self.ring_positions_while(set, &|| true)
    }

    /// The one of [`Self::ring_positions`] nearest to block `at` (x, z), the first of them when
    /// several are as near. Searches only those that can be it, while the rest are not known.
    pub fn nearest_ring_position(&mut self, set: &str, at: [i32; 2]) -> Option<ChunkPos> {
        self.pipeline
            .nearest_ring_position(&mut self.state, set, at)
    }

    /// Like ring_positions, but an idle worker may stop between searches
    /// when the world closes. No partial table is returned.
    pub fn ring_positions_while(
        &mut self,
        set: &str,
        keep_searching: &dyn Fn() -> bool,
    ) -> Option<Vec<ChunkPos>> {
        self.pipeline
            .ring_positions(&mut self.state, set, keep_searching)
    }
    /// STRUCTURE_STARTS: the structure starts owned by a chunk (cached).
    pub fn structure_starts(
        &mut self,
        pos: ChunkPos,
    ) -> Vec<Arc<super::structure::start::StructureStart>> {
        self.pipeline.structure_starts(&mut self.state, pos)
    }
    /// `Structure.generate` for `/place structure`: the start `structure`
    /// builds in `chunk`, whatever its placement set says about that chunk.
    pub fn structure_start(
        &mut self,
        structure: &str,
        chunk: ChunkPos,
    ) -> Option<Arc<super::structure::start::StructureStart>> {
        self.pipeline
            .structure_start(&mut self.state, structure, chunk)
    }
    /// Puts a saved start of `structure` (its pieces as a save lists them, in
    /// JSON) in `chunk`, in place of the one generation builds there, until
    /// the starts are forgotten. Harnesses place another game's layout.
    pub fn use_saved_start(
        &mut self,
        chunk: ChunkPos,
        structure: &str,
        pieces: &[serde_json::Value],
    ) -> Result<(), String> {
        (self.pipeline).use_saved_start(&mut self.state, chunk, structure, pieces)
    }
    /// Forget the cached structure starts: chunks generated afterwards get
    /// fresh starts, as in a new level that has not loaded the old chunks.
    pub fn forget_structure_starts(&mut self) {
        self.pipeline.forget_structure_starts();
    }
    #[cfg(test)]
    fn may_start_answers(&mut self, chunk: ChunkPos) -> Vec<(String, bool)> {
        self.pipeline.may_start_answers(&mut self.state, chunk)
    }
    pub fn stage_timings(&self) -> StageTimings {
        self.state.timings
    }
    /// FEATURES status for `region[4]`. The region is a 3×3 neighborhood in
    /// row-major order: index `(dz + 1) * 3 + (dx + 1)` around the center.
    /// Writes may reach the neighbors, as in vanilla. Unsupported features are
    /// skipped and counted. On error, chunks keep partial writes.
    pub fn decorate(
        &mut self,
        region: &mut [ProtoChunk; 9],
    ) -> Result<DecorateStats, GeneratorError> {
        self.pipeline.decorate(&mut self.state, region)
    }
    /// Skip placed features when decorating and keep structure pieces only
    /// (for structure placement parity checks).
    pub fn set_structures_only(&mut self, only: bool) {
        self.state.structures_only = only;
    }
    /// The level's chunk alias: only stored chunks own structure starts, and a chunk beside an
    /// aliased edge takes the starts reaching its aliases into its terrain.
    pub fn set_alias(&mut self, alias: LevelAlias) {
        self.state.alias = alias;
    }
    /// Whether a chunk's terrain is the same however often it is generated, so that a copy
    /// ([`ProtoChunk::copy_without_starts`]) can stand for generating it again: not vouched for
    /// when a mod's code makes some of it.
    pub fn repeats_terrain(&self) -> bool {
        !self.pipeline.has_mod_terrain()
    }
    /// Gives `chunk` the structure starts reaching it, as [`Self::generate_proto`] would now.
    pub fn renew_structure_starts(&mut self, chunk: &mut ProtoChunk) {
        chunk.structure_starts = self.structure_references(chunk.position());
    }
    /// The structure starts whose pieces reach chunk `pos`, as its proto chunk keeps them (of
    /// stored chunks only, with an alias): a chunk beside an aliased edge asks at its aliases for
    /// the starts across it.
    pub fn structure_references(
        &mut self,
        pos: ChunkPos,
    ) -> Vec<Arc<super::structure::start::StructureStart>> {
        self.pipeline.structure_references(&mut self.state, pos)
    }
    pub fn set_structure_mobs(&mut self, mobs: Arc<dyn StructureMobs>) {
        self.state.structure_mobs = Some(mobs);
    }
    /// Give back the density scratch buffers and the lookup caches, which only
    /// speed up the next chunks (a generating worker holds megabytes of them).
    /// Results do not change: they are made again on demand.
    pub fn release(&mut self) {
        let state = &mut self.state;
        for temperature in &mut state.temperatures {
            temperature.release_generation_cache();
        }
        for context in [
            &mut state.terrain_context,
            &mut state.biome_context,
            &mut state.carver_context,
            &mut state.column_context,
        ] {
            context.clear_scratch();
        }
        state.column_density = Vec::new();
        state.climate_buffers = Default::default();
        state.carver_paths = FxHashMap::default();
        state.structure_biomes = FxHashMap::default();
        state.heights = FxHashMap::default();
        state.surface_rule = None;
        state.uniform_biomes = UniformSurfaceBiomes::empty();
        state.decor_standins = Vec::new();
        super::terrain::release_scratch();
        super::material_condition::release_density_scratch();
        super::material_stage::release_scratch();
    }
}

#[cfg(test)]
#[path = "generator/tests/missing_resource.rs"]
mod missing_resource_tests;
#[cfg(test)]
mod mod_density_tests;
#[cfg(test)]
mod mod_feature_tests;
#[cfg(test)]
mod region_tests;
#[cfg(test)]
mod sibling_tests;
#[cfg(test)]
#[path = "generator/tests/synthetic.rs"]
mod synthetic_tests;
#[cfg(test)]
mod tests;
