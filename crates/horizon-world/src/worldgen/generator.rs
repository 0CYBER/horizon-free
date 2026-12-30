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
    climate::{ClimateSampler, decode_parameter, quantize},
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

/// Heightmap-relevant block behavior, one entry per registry state.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct GenBlockState {
    pub air: bool,
    pub air_block: bool,
    pub fluid: bool,
    pub motion: bool,
    pub no_leaves: bool,
}
impl HeightmapState for GenBlockState {
    fn is_air(self) -> bool {
        self.air
    }
    fn is_air_block(self) -> bool {
        self.air_block
    }
    fn has_fluid(self) -> bool {
        self.fluid
    }
    fn blocks_motion_in_heightmap(self) -> bool {
        self.motion
    }
    fn blocks_motion_in_heightmap_no_leaves(self) -> bool {
        self.no_leaves
    }
}
/// Shared, cheaply cloned state table bound into every generated chunk.
#[derive(Clone, Debug)]
pub struct GenBlockStates(Arc<[GenBlockState]>);
impl GenBlockStates {
    pub fn get(&self, id: BlockStateId) -> GenBlockState {
        self.0.get(id.0 as usize).copied().unwrap_or_default()
    }
}
impl TerrainBlockStates for GenBlockStates {
    type State = GenBlockState;
    fn heightmap_state(&self, id: BlockStateId) -> GenBlockState {
        self.get(id)
    }
}

/// The seed-independent resources, at the path the internals list names.
pub mod data;
pub use data::{GeneratorData, TectonicWorldgenSettings};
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
impl ProtoChunk {
    /// Its own heap bytes by part (`horizon-ctl memory`): packed blocks,
    /// section palettes and lists, heightmaps, other terrain data, biomes,
    /// and the box with its structure lists (the starts it shares not counted).
    pub fn heap_bytes(&self) -> [usize; 6] {
        let [storage, lists, heightmaps, other] = self.terrain.heap_bytes();
        [
            storage,
            lists,
            heightmaps,
            other,
            self.biomes.heap_bytes() + self.baked_biomes.heap_bytes(),
            std::mem::size_of::<Self>()
                + self.block_entities.capacity()
                    * std::mem::size_of::<([i32; 3], horizon_core::nbt::Compound)>()
                + self.structure_starts.capacity() * std::mem::size_of::<usize>()
                + self.entities.capacity() * std::mem::size_of::<horizon_core::nbt::Compound>(),
        ]
    }
    /// A copy of a chunk fresh from [`GeneratorWorker::generate_proto`] for another decoration
    /// region of its level, without its structure starts: a start remembers what placing it did,
    /// so each region takes its own ([`GeneratorWorker::renew_structure_starts`]).
    pub fn copy_without_starts(&self) -> Self {
        Self {
            terrain: self.terrain.copy(),
            biomes: self.biomes.clone(),
            baked_biomes: self.baked_biomes.clone(),
            biomes_replaced: self.biomes_replaced,
            data: self.data.clone(),
            decorated: self.decorated,
            block_entities: self.block_entities.clone(),
            structure_starts: Vec::new(),
            own_starts: Starts::default(),
            across_references: Vec::new(),
            entities: self.entities.clone(),
            saved_root: self.saved_root.clone(),
            full: self.full,
        }
    }
    pub fn position(&self) -> ChunkPos {
        self.terrain.position()
    }
    pub fn block(&self, x: i32, y: i32, z: i32) -> BlockStateId {
        self.terrain.block(x, y, z)
    }
    /// Move this chunk `[dx, dz]` chunks with everything it holds at absolute positions (ticks,
    /// block entity data, entities): a stored chunk stands in for an alias of itself while a
    /// region across an aliased edge decorates, then moves back.
    pub fn shift_chunks(&mut self, [dx, dz]: [i32; 2]) {
        if dx == 0 && dz == 0 {
            return;
        }
        self.terrain.shift_chunks([dx, dz]);
        Arc::make_mut(&mut self.biomes).shift_chunks([dx, dz]);
        let (bx, bz) = (dx * 16, dz * 16);
        for (pos, _) in &mut self.block_entities {
            pos[0] += bx;
            pos[2] += bz;
        }
        for entity in &mut self.entities {
            if let Some(horizon_core::nbt::Tag::List(pos)) = entity.get_mut(&"Pos".into()) {
                for (i, by) in [(0, bx), (2, bz)] {
                    if let Some(horizon_core::nbt::Tag::Double(bits)) = pos.get_mut(i) {
                        *bits = (f64::from_bits(*bits) + f64::from(by)).to_bits();
                    }
                }
            }
            // A hanging entity's attachment moves with it (`block_pos`, or the old `TileX`/`TileZ`).
            if let Some(horizon_core::nbt::Tag::IntArray(at)) = entity.get_mut(&"block_pos".into())
                && at.len() == 3
            {
                at[0] += bx;
                at[2] += bz;
            }
            for (key, by) in [("TileX", bx), ("TileZ", bz)] {
                if let Some(horizon_core::nbt::Tag::Int(at)) = entity.get_mut(&key.into()) {
                    *at += by;
                }
            }
        }
    }
    /// Lay `shaper`'s runs over this chunk (`chunk_shaper::chunk_shaper_for`), as its last
    /// generation step: each block of a run is set to its block's default state, the parts
    /// outside the chunk or its height are left out, and a block the registry doesn't know is
    /// skipped. The block entity data of a block a run covers goes, even where a later run
    /// puts the same block back.
    pub fn shape(&mut self, shaper: &dyn horizon_core::chunk_shape::ChunkShaper) {
        let pos = self.position();
        let data = Arc::clone(&self.data);
        let (x0, z0) = (pos.x * 16, pos.z * 16);
        let (min_y, max_y) = (
            self.terrain.min_y(),
            self.terrain.min_y() + self.terrain.height(),
        );
        // The block entity data positions a run covers.
        let mut covered = vec![false; self.block_entities.len()];
        let entities = &self.block_entities;
        let terrain = &mut self.terrain;
        shaper.shape(pos.x, pos.z, &mut |run| {
            if !(x0..x0 + 16).contains(&run.x) || !(z0..z0 + 16).contains(&run.z) {
                return;
            }
            let Some(state) = data.registry.default_state(run.block) else {
                return;
            };
            let top = (i64::from(run.y) + i64::from(run.height)).min(i64::from(max_y)) as i32;
            let bottom = run.y.max(min_y);
            for y in bottom..top {
                let _ = terrain.set_block_worldgen(run.x, y, run.z, state);
            }
            for (covered, (p, _)) in covered.iter_mut().zip(entities) {
                *covered |= p[0] == run.x && p[2] == run.z && (bottom..top).contains(&p[1]);
            }
        });
        let mut covered = covered.into_iter();
        self.block_entities
            .retain(|_| !covered.next().unwrap_or(false));
    }
    pub fn block_name(&self, x: i32, y: i32, z: i32) -> &str {
        &self
            .data
            .registry
            .state(self.block(x, y, z))
            .expect("registered state")
            .name
    }
    /// Stored quart biome (4×4×4 cell) containing this block, without the
    /// client's biome zoom. X/Z wrap to this chunk; Y clamps to its range.
    pub fn biome_id_at(&self, x: i32, y: i32, z: i32) -> BiomeId {
        *self.biomes.noise_biome([x >> 2, y >> 2, z >> 2])
    }
    pub fn biome_at(&self, x: i32, y: i32, z: i32) -> &str {
        self.data.biome_name(self.biome_id_at(x, y, z))
    }
    pub fn biomes(&self) -> &BiomeChunk<BiomeId> {
        &self.biomes
    }
    pub(super) fn biome_snapshot(&self) -> Arc<BiomeChunk<BiomeId>> {
        Arc::clone(&self.biomes)
    }
    pub fn noise_biome_sections(&self) -> impl Iterator<Item = &[BiomeId; 64]> {
        (0..).map_while(|index| self.biomes.section(index))
    }
    pub fn replace_noise_biomes(&mut self, sections: Vec<[BiomeId; 64]>) {
        let mut replacement = BiomeChunk::new(
            self.position(),
            self.biomes.quart_range().0 * 4,
            self.terrain.height(),
            BiomeId(0),
        )
        .expect("existing biome bounds");
        for (index, values) in sections.into_iter().enumerate() {
            replacement.set_section(index, values);
        }
        self.biomes = Arc::new(replacement);
        self.biomes_replaced = true;
    }
    pub fn baked_biomes(&self) -> &BlockBiomeChunk<BiomeId> {
        &self.baked_biomes
    }
    /// [`Self::baked_biomes`], unless the quart biomes were replaced since or this chunk stands
    /// in for an alias of itself: the zoom's answers belong to the place they were baked at.
    pub(super) fn current_block_biomes(&self) -> Option<Arc<BlockBiomeChunk<BiomeId>>> {
        (!self.biomes_replaced && self.baked_biomes.position() == self.biomes.position())
            .then(|| self.baked_biomes.clone())
    }
    pub fn data(&self) -> &Arc<GeneratorData> {
        &self.data
    }
    /// Structure starts referencing this chunk: (structure id, start chunk,
    /// inclusive bounding box min/max).
    pub fn structures(&self) -> Vec<(&str, ChunkPos, [i32; 3], [i32; 3])> {
        self.structure_starts
            .iter()
            .chain(&self.across_references)
            .map(|s| {
                (
                    s.name.as_str(),
                    s.chunk,
                    s.bounding_box.min,
                    s.bounding_box.max,
                )
            })
            .collect()
    }
    pub fn is_decorated(&self) -> bool {
        self.decorated
    }
    /// The structure starts this chunk holds itself (`structures.starts`).
    pub fn own_starts(&self) -> Vec<Arc<super::structure::start::StructureStart>> {
        self.own_starts.to_vec()
    }
    /// Also restores a saved proto chunk that was decorated before it was saved.
    pub fn set_decorated(&mut self) {
        self.decorated = true;
    }
    /// Undoes [`Self::set_decorated`] after a structures-only pass, so the full decoration still
    /// runs (the pass for the starts across an aliased edge).
    pub fn clear_decorated(&mut self) {
        self.decorated = false;
    }
    /// Keeps a reference to each of `starts`, which reach this chunk from across an aliased
    /// edge. Decoration and terrain don't read these: the structures-only pass places them.
    pub fn add_across_references(
        &mut self,
        starts: Vec<Arc<super::structure::start::StructureStart>>,
    ) {
        for start in starts {
            let known = self.structure_starts.iter().chain(&self.across_references);
            if !known
                .into_iter()
                .any(|s| s.name == start.name && s.chunk == start.chunk)
            {
                self.across_references.push(start);
            }
        }
    }
    /// Puts `starts` in place of the starts referencing this chunk, returning the old ones.
    pub fn replace_structure_starts(
        &mut self,
        starts: Vec<Arc<super::structure::start::StructureStart>>,
    ) -> Vec<Arc<super::structure::start::StructureStart>> {
        std::mem::replace(&mut self.structure_starts, starts)
    }
    /// Whether this stands for a full chunk in a decoration region ([`Self::set_full`]).
    pub fn is_full(&self) -> bool {
        self.full
    }
    /// Marks this as a full chunk standing in a decoration region (`ImposterProtoChunk`
    /// with `allowWrites` false): ordinary feature writes leave it as it is.
    pub fn set_full(&mut self) {
        self.full = true;
    }
    /// Highest non-air block + 1 in the column (WORLD_SURFACE).
    pub fn surface_height(&self, x: i32, z: i32) -> i32 {
        self.terrain
            .heightmap(HeightmapType::WorldSurface)
            .and_then(|map| map.first_available(x & 15, z & 15).ok())
            .unwrap_or(self.terrain.min_y())
    }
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
/// Carver origins whose biome is kept.
/// Origin chunks. A chunk reads 289, its neighbours almost the same ones.
const CARVER_CACHE_LIMIT: usize = 4096;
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

impl<T: Default> Default for CachePadded<T> {
    fn default() -> Self {
        Self(T::default())
    }
}

impl<T> std::ops::Deref for CachePadded<T> {
    type Target = T;
    fn deref(&self) -> &T {
        &self.0
    }
}

/// Coordinates only equal missing neighbour keys. Weak entries retain no
/// computed values across eviction or explicit invalidation. Only one work
/// lock may be held at a time; finish shared prerequisites before acquiring it.
/// Sharded by key: every worker asks for the locks of the same neighbourhoods.
pub(super) struct ChunkWork(
    Box<[CachePadded<Mutex<FxHashMap<(i32, i32), std::sync::Weak<Mutex<()>>>>>]>,
);
const WORK_SHARDS: usize = 64;
/// The shard of `key` among `shards` (a power of two).
pub(super) fn shard_of(key: (i32, i32), shards: usize) -> usize {
    let hash = (key.0 as u32).wrapping_mul(0x9E37_79B9) ^ (key.1 as u32).wrapping_mul(0x85EB_CA6B);
    (hash >> (32 - shards.trailing_zeros())) as usize
}
impl ChunkWork {
    pub(super) fn new() -> Self {
        Self((0..WORK_SHARDS).map(|_| CachePadded::default()).collect())
    }
    pub(super) fn at(&self, key: (i32, i32)) -> Arc<Mutex<()>> {
        let mut work = self.0[shard_of(key, WORK_SHARDS)].lock().unwrap();
        if let Some(lock) = work.get(&key).and_then(std::sync::Weak::upgrade) {
            return lock;
        }
        if work.len() >= 4096 / WORK_SHARDS {
            // Keep every active builder/waiter on its original lock, including
            // when the result cache was cleared while it was in flight.
            work.retain(|_, lock| lock.strong_count() > 0);
        }
        let lock = Arc::new(Mutex::new(()));
        work.insert(key, Arc::downgrade(&lock));
        lock
    }
}

/// Origin chunks a worker keeps for itself, to read them without a lock.
const WORKER_CARVER_LIMIT: usize = 1024;
const CACHE_SHARDS: usize = 64;
/// ~33 KB a chunk in To The Max; misses only resample.
const LATTICE_CACHE_LIMIT: usize = 1024;

struct BiomeCache(Box<[CachePadded<RwLock<BiomeChunks>>]>);
impl BiomeCache {
    fn new() -> Self {
        let per = (super::biome_chunks::CACHE_LIMIT / CACHE_SHARDS).max(2);
        Self(
            (0..CACHE_SHARDS)
                .map(|_| CachePadded(RwLock::new(BiomeChunks::with_limit(per))))
                .collect(),
        )
    }
    fn get(&self, key: &(i32, i32)) -> Option<Arc<BiomeChunk<BiomeId>>> {
        let shard = &self.0[shard_of(*key, CACHE_SHARDS)];
        {
            let read = shard.read().unwrap();
            if let Some(chunk) = read.get_now(key) {
                return Some(chunk.clone());
            }
            if !read.has_old(key) {
                return None;
            }
        }
        shard.write().unwrap().get(key).cloned()
    }
    fn insert(&self, key: (i32, i32), chunk: Arc<BiomeChunk<BiomeId>>) {
        self.0[shard_of(key, CACHE_SHARDS)]
            .write()
            .unwrap()
            .insert(key, chunk);
    }
    fn forget(&self, which: &dyn Fn(i32, i32) -> bool) {
        for shard in &self.0 {
            let gone = shard.write().unwrap().forget(which);
            drop(gone);
        }
    }
    fn clear(&self) {
        let mut dropped = Vec::with_capacity(CACHE_SHARDS);
        for shard in &self.0 {
            let mut guard = shard.write().unwrap();
            let old = std::mem::replace(
                &mut *guard,
                BiomeChunks::with_limit((super::biome_chunks::CACHE_LIMIT / CACHE_SHARDS).max(2)),
            );
            dropped.push(old);
        }
        drop(dropped);
    }
    #[cfg(test)]
    fn len(&self) -> usize {
        self.0.iter().map(|shard| shard.read().unwrap().len()).sum()
    }
    fn census(&self) -> (usize, usize) {
        let mut chunks = 0;
        let mut bytes = 0;
        for shard in &self.0 {
            let guard = shard.read().unwrap();
            chunks += guard.len();
            bytes += guard
                .values()
                .map(|b| std::mem::size_of::<BiomeChunk<BiomeId>>() + b.heap_bytes())
                .sum::<usize>()
                + guard.capacity() * std::mem::size_of::<((i32, i32), usize)>();
        }
        (chunks, bytes)
    }
}

type LatticeCache = PositionCache<Arc<Vec<LatticeSamples>>, LATTICE_CACHE_LIMIT>;
/// The carver walks from an origin chunk, None when no carver starts there.
type OriginPaths = Option<Arc<CarverPaths>>;
type CarverCache = PositionCache<OriginPaths, CARVER_CACHE_LIMIT>;

struct PositionCache<V, const LIMIT: usize>(Box<[CachePadded<RwLock<FxHashMap<(i32, i32), V>>>]>);
impl<V: Clone, const LIMIT: usize> PositionCache<V, LIMIT> {
    fn new() -> Self {
        Self((0..CACHE_SHARDS).map(|_| CachePadded::default()).collect())
    }
    fn get(&self, key: &(i32, i32)) -> Option<V> {
        self.0[shard_of(*key, CACHE_SHARDS)]
            .read()
            .unwrap()
            .get(key)
            .cloned()
    }
    fn insert(&self, key: (i32, i32), value: V) {
        let mut shard = self.0[shard_of(key, CACHE_SHARDS)].write().unwrap();
        let evicted =
            (shard.len() >= (LIMIT / CACHE_SHARDS).max(1)).then(|| std::mem::take(&mut *shard));
        let replaced = shard.insert(key, value);
        drop(shard);
        drop((evicted, replaced));
    }
    fn forget(&self, which: &dyn Fn(i32, i32) -> bool) {
        for shard in &self.0 {
            let gone: Vec<_> = {
                let mut shard = shard.write().unwrap();
                shard.extract_if(|&(x, z), _| which(x, z)).collect()
            };
            drop(gone);
        }
    }
    fn clear(&self) {
        let mut dropped = Vec::with_capacity(CACHE_SHARDS);
        for shard in &self.0 {
            let old = std::mem::take(&mut *shard.write().unwrap());
            dropped.push(old);
        }
        drop(dropped);
    }
    fn len(&self) -> usize {
        self.0.iter().map(|shard| shard.read().unwrap().len()).sum()
    }
}

/// Zero-copy 3x3 chunk biome neighborhood backed directly by shared `Arc<BiomeChunk>`.
pub(super) struct SurfaceBiomeRegion {
    center: ChunkPos,
    chunks: [Arc<BiomeChunk<BiomeId>>; 9],
    zoom: BiomeZoom,
}
impl SurfaceBiomeRegion {
    pub(super) fn new(
        center: ChunkPos,
        chunks: [Arc<BiomeChunk<BiomeId>>; 9],
        zoom: BiomeZoom,
    ) -> Result<Self, BiomeRegionError> {
        let min_y = chunks[4].min_y();
        let height = chunks[4].height();
        for (i, chunk) in chunks.iter().enumerate() {
            let expected = ChunkPos::new(
                center.x.wrapping_add((i % 3) as i32 - 1),
                center.z.wrapping_add((i / 3) as i32 - 1),
            );
            if chunk.position() != expected || chunk.min_y() != min_y || chunk.height() != height {
                return Err(BiomeRegionError::InvalidChunks);
            }
        }
        Ok(Self {
            center,
            chunks,
            zoom,
        })
    }
    #[inline]
    pub(super) fn chunk(&self, pos: ChunkPos) -> Option<&BiomeChunk<BiomeId>> {
        let dx = pos.x.wrapping_sub(self.center.x).wrapping_add(1) as u32;
        let dz = pos.z.wrapping_sub(self.center.z).wrapping_add(1) as u32;
        if dx >= 3 || dz >= 3 {
            return None;
        }
        let chunk = &self.chunks[(dz * 3 + dx) as usize];
        (chunk.position() == pos).then_some(chunk.as_ref())
    }
    #[inline]
    pub(super) fn noise_biome(&self, quart: [i32; 3]) -> Option<BiomeId> {
        let chunk = self.chunk(ChunkPos::new(quart[0] >> 2, quart[2] >> 2))?;
        Some(*chunk.noise_biome(quart))
    }
    #[inline]
    pub(super) fn biome(&self, pos: BlockPos) -> Option<BiomeId> {
        self.noise_biome(self.zoom.quart_at_block(pos))
    }
    #[inline]
    pub(super) fn zoom(&self) -> BiomeZoom {
        self.zoom
    }
}

/// What [`GeneratorWorker::upgrade_proto`] keeps of the old chunk while it generates.
pub(super) struct Upgrade {
    retrogen: BelowZeroRetrogen,
    saved_biomes: Vec<[Option<BiomeId>; 64]>,
}
/// `ProtoChunk.fillNoiseBiomesFromNoise` of an upgrading chunk: only y -64..-1 is sampled,
/// where a biome that is not one of the new cave biomes gives way to the old one at y 0.
fn upgrading_biomes(
    saved: &[[Option<BiomeId>; 64]],
    generated: &BiomeChunk<BiomeId>,
    level_min_y: i32,
    names: &[Arc<str>],
) -> Result<BiomeChunk<BiomeId>, String> {
    let mut out = generated.clone();
    for (index, saved) in saved.iter().enumerate() {
        let Some(mut values) = out.section(index).copied() else {
            break;
        };
        for (value, saved) in values.iter_mut().zip(saved) {
            *value = saved.unwrap_or(*value);
        }
        out.set_section(index, values);
    }
    let min_y = level_min_y.max(-64);
    if min_y < 0 {
        out.fill_with_retrogen(
            min_y,
            -1,
            true,
            |quart| Ok::<_, String>(*generated.noise_biome(quart)),
            |id| names.get(id.0 as usize).map(AsRef::as_ref),
        )
        .map_err(|e| format!("{e:?}"))?;
    }
    Ok(out)
}

/// `NoiseGeneratorSettings`' `default_block` and `default_fluid`: a block state
/// in 26.3's form, the id alone or `{"id", "properties"}`.
fn state(
    codec: &crate::registry::BlockStateJsonCodec,
    raw: &Value,
) -> Result<BlockStateId, GeneratorError> {
    codec
        .decode(&raw.to_string(), false)
        .map_err(|e| resource(format!("block state {raw}: {e}")))
}

impl<R: RandomSource + 'static> Pipeline<R>
where
    R::Positional: Clone + Send + Sync,
{
    fn new(
        data: Arc<GeneratorData>,
        seed: i64,
        random: R,
        generator: &Value,
        settings_json: &Value,
        with_structures: bool,
        level: Option<(i32, i32)>,
        regions: Option<&RegionLayout>,
    ) -> Result<Self, GeneratorError> {
        Self::new_mapped(
            data,
            seed,
            random,
            generator,
            settings_json,
            with_structures,
            level,
            regions,
            None,
        )
    }
    /// [`Self::new`] for a level whose noises read at `coordinate_map`'s columns.
    fn new_mapped(
        data: Arc<GeneratorData>,
        seed: i64,
        mut random: R,
        generator: &Value,
        settings_json: &Value,
        with_structures: bool,
        level: Option<(i32, i32)>,
        regions: Option<&RegionLayout>,
        coordinate_map: Option<std::sync::Arc<dyn horizon_core::density::CoordinateMap>>,
    ) -> Result<Self, GeneratorError> {
        let registry = data.registry();
        let root = random.fork_positional();
        let DecodedNoiseSettings {
            external_density,
            settings,
            router,
            debug_density,
            aquifer,
            rule,
            spawn_target,
        } =
            data.decode_noise_settings_mapped(settings_json, seed, level, coordinate_map.clone())?;
        let preliminary = router.get(RouterField::ChunkSurfaceLevel).clone();
        let mut source_json = generator["biome_source"].to_string();
        let definition = data.source_catalog.decode(&source_json)?;
        let source = definition
            .resolve(&data.presets, seed)
            .map_err(|e| resource(format!("biome source: {e}")))?;
        // Only the multi-noise presets (Overworld, Nether) take regions, not inline point lists.
        let source = if definition.uses_regions() {
            source
                .with_regions(regions, &root)
                .map_err(|e| resource(format!("biome regions: {e}")))?
        } else {
            source
        };
        // Regions add biomes, so their decoration is cached apart from the bare preset's.
        if let ResolvedBiomeSource::Regions(layered) = &source {
            for biome in layered.biomes() {
                source_json.push(' ');
                source_json.push_str(biome);
            }
        }
        let climate = router.climate_sampler();
        let mut noises = BTreeMap::new();
        for (name, json) in &data.noises {
            let noise: Arc<dyn Noise> = Arc::new(
                decode_noise(json)?
                    .create(&mut root.from_hash_of(name))
                    .map_err(DecodeError::from)?,
            );
            noises.insert(name.clone(), noise);
        }
        let noise = |name: &str| -> Result<Arc<dyn Noise>, GeneratorError> {
            noises
                .get(name)
                .cloned()
                .ok_or_else(|| resource(format!("missing noise {name}")))
        };
        // The surface's noises read block columns as they are, so a coordinate map wraps them
        // whole; the extensions scale theirs first and map the column themselves.
        let mapped = |noise: Arc<dyn Noise>| -> Arc<dyn Noise> {
            match &coordinate_map {
                Some(map) => Arc::new(super::mapped_noise::MappedNoise::new(noise, map.clone())),
                None => noise,
            }
        };
        let surface = MaterialSurface::new(
            root.clone(),
            ClayBandBlocks::from_registry(registry).ok_or_else(|| resource("clay bands"))?,
            mapped(noise("minecraft:clay_bands_offset")?),
            mapped(noise("minecraft:surface")?),
            mapped(noise("minecraft:surface_secondary")?),
        );
        let default = |name: &str| {
            registry
                .default_state(name)
                .ok_or_else(|| resource(format!("missing block {name}")))
        };
        let extensions = MaterialExtensions::new(
            root.clone(),
            ExtensionBlocks {
                default: settings.default_block,
                water: default("minecraft:water")?,
                packed_ice: default("minecraft:packed_ice")?,
                snow: default("minecraft:snow_block")?,
            },
            ExtensionNoises {
                badlands_surface: noise("minecraft:badlands_surface")?,
                badlands_pillar: noise("minecraft:badlands_pillar")?,
                badlands_roof: noise("minecraft:badlands_pillar_roof")?,
                iceberg_surface: noise("minecraft:iceberg_surface")?,
                iceberg_pillar: noise("minecraft:iceberg_pillar")?,
                iceberg_roof: noise("minecraft:iceberg_pillar_roof")?,
            },
            settings.sea_level,
        )
        .with_coordinate_map(coordinate_map.clone());
        // Surface rules' `noise_threshold` conditions read these at block columns too.
        let noises: BTreeMap<String, Arc<dyn Noise>> = noises
            .into_iter()
            .map(|(name, noise)| (name, mapped(noise)))
            .collect();
        let picker = GlobalFluidPicker::new(
            settings.sea_level,
            settings.default_fluid,
            default("minecraft:lava")?,
            default("minecraft:air")?,
        );
        let core = PipelineCore {
            external_density,
            coordinate_map,
            zoom: BiomeZoom::new(obfuscate_seed(seed)),
            data,
            seed,
            settings,
            root,
            router,
            climate,
            aquifer,
            rule,
            preliminary,
            source,
            surface,
            noises,
            extensions,
            picker,
            biome_cache: BiomeCache::new(),
            lattice_cache: LatticeCache::new(),
            surface_levels: Default::default(),
            biome_work: ChunkWork::new(),
            carver_cache: CarverCache::new(),
            decoration: None,
            decoration_pieces: None,
            spawn_target,
            feature_seed_salt: std::sync::atomic::AtomicI64::new(0),
            debug_density,
            spawn_position: std::sync::OnceLock::new(),
            flat: None,
            mod_terrain: None,
            recipe: std::sync::OnceLock::new(),
            dimension: None,
        };
        let mut pipeline = Self {
            core: Arc::new(core),
            structures: None,
            manual_structures: std::sync::OnceLock::new(),
            old_world: std::sync::OnceLock::new(),
        };
        pipeline.decoration = pipeline
            .data
            .decoration_for(&source_json, &pipeline.source)?;
        if with_structures {
            let possible = pipeline
                .source
                .possible_biomes()
                .into_iter()
                .filter_map(|name| pipeline.data.biome_id(name))
                .collect();
            // The ring searches read the level's biomes, which a coordinate map moves: a mapped
            // level keeps its own rings, not the ones shared by seed and generator.
            let rings = if pipeline.coordinate_map.is_some() {
                Arc::new(std::sync::OnceLock::new())
            } else {
                pipeline.data.rings_for(seed, generator)
            };
            pipeline.structures =
                super::generator_structures::StructureState::new(&pipeline.data, &possible, rings)?;
            if let Some(state) = pipeline.structures.as_mut() {
                state.fixed_biome = generator["biome_source"]["type"] == "minecraft:fixed";
            }
            // ChunkGenerator.createState reads getOrigin: a noise generator
            // answers the chunk of its NoiseSpawnFinder position, others
            // chunk 0 0. Only a dimension-origin structure set reads it.
            if pipeline
                .structures
                .as_ref()
                .is_some_and(|state| state.needs_dimension_origin())
                && let Ok([x, z]) = pipeline.spawn_column()
            {
                let origin = ChunkPos::new(x >> 4, z >> 4);
                if let Some(state) = pipeline.structures.as_mut() {
                    state.set_dimension_origin(origin);
                }
            }
        }
        Ok(pipeline)
    }
    fn with_structure_candidates(
        mut self,
        level: Option<&str>,
        generator: &Value,
    ) -> Result<Self, GeneratorError> {
        if let (Some(level), Some(state)) = (level, &mut self.structures) {
            state.registry.bind_candidate_selectors(level, generator)?;
        }
        Ok(self)
    }
    pub(super) fn with_dimension(mut self, dimension: Option<&str>) -> Self {
        self.dimension = dimension.map(str::to_owned);
        self
    }
    /// `NoiseBasedChunkGenerator.getOrigin`'s spawn column: the
    /// NoiseSpawnFinder position, or 0 0 when the noise settings have no
    /// spawn target (`ChunkGenerator.getOrigin`). Cached.
    fn spawn_column(&self) -> Result<[i32; 2], GeneratorError> {
        if let Some(position) = self.spawn_position.get() {
            return Ok(*position);
        }
        // ChunkGenerator.getOrigin is 0 0 without a spawn target.
        let position = if self.spawn_target.is_empty() {
            [0, 0]
        } else {
            find_spawn_position(&self.spawn_target, &mut SamplerContext::cached())
                .map_err(|e| GeneratorError::Stage("spawn search", e.to_string()))?
        };
        Ok(*self.spawn_position.get_or_init(|| position))
    }
    /// Manual placement reads the registry without enabling the automatic
    /// structure state, its placement sets, starts or locate searches.
    fn placement_structures(&self) -> Option<&super::generator_structures::StructureState> {
        self.structures.as_ref().or_else(|| {
            self.manual_structures
                .get_or_init(|| {
                    super::generator_structures::StructureState::new(
                        &self.data,
                        &BTreeSet::new(),
                        Arc::new(std::sync::OnceLock::new()),
                    )
                    .ok()
                    .flatten()
                })
                .as_ref()
        })
    }
    fn generation(&self) -> WorldGenerationContext {
        // `new WorldGenerationContext(generator, level)`: the larger minimum Y and the smaller
        // height of the generator and the level (`FlatLevelSource`: 0 and 384).
        if self.flat.is_some() {
            return WorldGenerationContext::new(
                self.settings.level_min_y.max(0),
                self.settings.level_height.min(384),
                self.settings.sea_level,
            );
        }
        WorldGenerationContext::new(
            self.settings.noise_min_y,
            self.settings.noise_height,
            self.settings.sea_level,
        )
    }
    /// `Blender.of(region)` for the chunk at `pos`.
    fn blender_at(&self, pos: ChunkPos) -> Arc<super::blending::Blender> {
        fn empty_blender() -> Arc<super::blending::Blender> {
            static EMPTY: OnceLock<Arc<super::blending::Blender>> = OnceLock::new();
            EMPTY
                .get_or_init(|| Arc::new(super::blending::Blender::empty()))
                .clone()
        }
        // `SharedConstants.DEBUG_DISABLE_BLENDING`.
        static DISABLED: OnceLock<bool> = OnceLock::new();
        if *DISABLED.get_or_init(|| std::env::var_os("HORIZON_DISABLE_BLENDING").is_some()) {
            return empty_blender();
        }
        let Some(world) = self.old_world.get() else {
            return empty_blender();
        };
        let blender = super::blending::Blender::of(world.as_ref(), pos);
        if blender.is_empty() {
            empty_blender()
        } else {
            Arc::new(blender)
        }
    }
    fn biome_chunk(
        &self,
        worker: &mut WorkerState,
        pos: ChunkPos,
    ) -> Result<Arc<BiomeChunk<BiomeId>>, GeneratorError> {
        self.biome_chunk_or_busy(worker, pos, true)
            .map(|chunk| chunk.expect("waited for the builder"))
    }
    /// The chunk's biomes, built here if no other thread is building them.
    /// With `wait` false, None when another thread is building them now.
    fn biome_chunk_or_busy(
        &self,
        worker: &mut WorkerState,
        pos: ChunkPos,
        wait: bool,
    ) -> Result<Option<Arc<BiomeChunk<BiomeId>>>, GeneratorError> {
        if let Some(chunk) = self.biome_cache.get(&(pos.x, pos.z)) {
            return Ok(Some(chunk));
        }
        // An old chunk keeps the biomes it was saved with.
        if let Some(old) = self
            .old_world
            .get()
            .and_then(|world| world.old_biomes(pos.x, pos.z))
        {
            return Ok(Some(old));
        }
        let work = self.biome_work.at((pos.x, pos.z));
        let _work = if wait {
            work.lock().unwrap()
        } else {
            match work.try_lock() {
                Ok(guard) => guard,
                Err(std::sync::TryLockError::WouldBlock) => return Ok(None),
                Err(std::sync::TryLockError::Poisoned(error)) => panic!("{error}"),
            }
        };
        if let Some(chunk) = self.biome_cache.get(&(pos.x, pos.z)) {
            return Ok(Some(chunk));
        }
        let (min, height) = (self.settings.level_min_y, self.settings.level_height);
        let mut chunk = BiomeChunk::new(pos, min, height, BiomeId(0)).map_err(stage("biomes"))?;
        let mut resolver = self.source.resolver(
            &self.climate,
            self.router.get(RouterField::Erosion).as_ref(),
        );
        let context = &mut worker.biome_context;
        let climate_buffers = &mut worker.climate_buffers;
        context.capture_lattice();
        let volume = resolver.prepare_volume_with_buffers(
            context,
            [
                pos.x.wrapping_shl(4) >> 2,
                min >> 2,
                pos.z.wrapping_shl(4) >> 2,
            ],
            [4, height >> 2, 4],
            climate_buffers,
        );
        let lattice = context.take_lattice_capture();
        let volume = volume.map_err(stage("biomes"))?;
        if !lattice.is_empty() {
            self.lattice_cache.insert((pos.x, pos.z), Arc::new(lattice));
        }
        let ids = &self.data.biome_ids;
        let blender = self.blender_at(pos);
        // Names point into the source's parameter list: neighbouring quarts
        // mostly resolve to the same entry, so skip the map lookup for it.
        let mut last: Option<(*const str, BiomeId)> = None;
        let fill_result = chunk.fill(min, min + height - 1, |quart| -> Result<BiomeId, String> {
            // `Blender.getBiomeResolver`: an old chunk's biome near it.
            if !blender.is_empty()
                && let Some(old) = blender.blend_biome(quart[0], quart[1], quart[2])
            {
                return Ok(old);
            }
            let name = resolver
                .sample_prepared(context, volume.as_ref(), quart)
                .map_err(|e| e.to_string())?;
            if let Some((pointer, id)) = last
                && std::ptr::eq(pointer, name)
            {
                return Ok(id);
            }
            let id = ids.get(name).copied().ok_or_else(|| name.to_owned())?;
            last = Some((name as *const str, id));
            Ok(id)
        });
        if let Some(volume) = volume {
            volume.recycle(climate_buffers);
        }
        fill_result.map_err(stage("biomes"))?;
        self.apply_mod_biomes(pos, &mut chunk)
            .map_err(stage("biomes"))?;
        // `upscaleBiomes` and the surface of the chunks beside an old one read what its upgrade
        // makes of its biomes, not what would generate there.
        if let Some(saved) = self
            .old_world
            .get()
            .and_then(|world| world.upgrading_biomes(pos.x, pos.z))
        {
            chunk = upgrading_biomes(&saved, &chunk, min, &self.data.biome_names)
                .map_err(stage("biomes"))?;
        }
        let chunk = Arc::new(chunk);
        self.biome_cache.insert((pos.x, pos.z), chunk.clone());
        Ok(Some(chunk))
    }
    /// The walks of the carvers that start in `origin`, for every chunk around it.
    fn carver_paths(
        &self,
        worker: &mut WorkerState,
        origin: ChunkPos,
    ) -> Result<OriginPaths, MaskGenerationError<String>> {
        let key = (origin.x, origin.z);
        if let Some(paths) = worker.carver_paths.get(&key) {
            return Ok(paths.clone());
        }
        if worker.carver_paths.len() >= WORKER_CARVER_LIMIT {
            worker.carver_paths.clear();
        }
        if let Some(paths) = self.carver_cache.get(&key) {
            worker.carver_paths.insert(key, paths.clone());
            return Ok(paths);
        }
        let biome = self
            .carver_biome(worker, origin)
            .map_err(MaskGenerationError::Source)?;
        let seeded = match &self.coordinate_map {
            Some(map) => {
                let [x, z] = map.seed_chunk(origin.x, origin.z);
                ChunkPos::new(x, z)
            }
            None => origin,
        };
        let paths = CarverPaths::from_origin(
            self.seed,
            self.generation(),
            origin,
            seeded,
            &self.data.biome_carvers[biome.0 as usize],
        )?
        .map(Arc::new);
        self.carver_cache.insert(key, paths.clone());
        worker.carver_paths.insert(key, paths.clone());
        Ok(paths)
    }
    fn carver_biome(&self, worker: &mut WorkerState, origin: ChunkPos) -> Result<BiomeId, String> {
        let mut resolver = self.source.resolver(
            &self.climate,
            self.router.get(RouterField::Erosion).as_ref(),
        );
        let quart = [
            origin.x.wrapping_shl(4) >> 2,
            0,
            origin.z.wrapping_shl(4) >> 2,
        ];
        let name = resolver
            .sample(&mut worker.carver_context, quart)
            .map_err(|e| e.to_string())?;
        self.data.biome_id(name).ok_or_else(|| name.to_owned())
    }
    fn generate(
        &self,
        worker: &mut WorkerState,
        pos: ChunkPos,
    ) -> Result<ProtoChunk, GeneratorError> {
        let mut context = std::mem::take(&mut worker.terrain_context);
        let result = self.generate_with_context(worker, pos, &mut context);
        // Release chunk-specific bindings and caches even after a sampling error.
        context.reset();
        worker.terrain_context = context;
        result
    }
    /// The block biomes of an upgrading center chunk from the noise biomes the 3x3 holds. Its
    /// old neighbours have their saved ones, which the generator did not know when it baked them.
    fn bake_beside_neighbours(&self, region: &mut [ProtoChunk; 9]) -> Result<(), GeneratorError> {
        let pos = region[4].position();
        let around = region.each_ref().map(|chunk| chunk.biomes.clone());
        let biomes = SurfaceBiomeRegion::new(pos, around, self.zoom).map_err(stage("biomes"))?;
        let baked = bake_biome_columns(
            pos,
            self.settings.level_min_y,
            self.settings.level_height,
            obfuscate_seed(self.seed),
            |[x, z], bottom, count, out| match biomes.chunk(ChunkPos::new(x >> 2, z >> 2)) {
                Some(chunk) => chunk.extend_column([x, z], bottom, count, out),
                None => out.extend((0..count).map(|_| BiomeId(0))),
            },
        )
        .map_err(stage("biomes"))?;
        region[4].baked_biomes = Arc::new(baked);
        region[4].biomes_replaced = false;
        Ok(())
    }
    /// With the native End source there are no badlands/iceberg extensions.
    /// Disabled aquifers with air as their default fluid can only add lava or
    /// air to the default solid, so this constant rule would rewrite each solid
    /// with the state it already has. Check their imported material flags too.
    /// Noise filling already built the WG maps; these writes add no fluid marks.
    fn identity_end_surface(&self, pos: ChunkPos) -> bool {
        // A mod's terrain is not the noise's default block.
        if self.mod_terrain.is_some()
            || !matches!(self.source, ResolvedBiomeSource::End(_))
            // At wrapped block coordinates the ordinary biome-region lookup
            // can fail; retain that lookup and its error outside this range.
            || ![pos.x, pos.z].into_iter().all(|c| {
                c.checked_mul(16).is_some_and(|b| {
                    b.checked_sub(16).is_some() && b.checked_add(31).is_some()
                })
            })
            || self.aquifer.is_some()
            || Some(self.settings.default_block)
                != self.data.registry.default_state("minecraft:end_stone")
            || Some(self.settings.default_fluid)
                != self.data.registry.default_state("minecraft:air")
            || !self.data.states.get(self.settings.default_fluid).air
            || !self
                .data
                .registry
                .default_state("minecraft:lava")
                .is_some_and(|lava| self.data.states.get(lava).fluid)
        {
            return false;
        }
        let mut rule = &self.rule;
        // Restrict the shortcut to shallow block references; other rules still
        // run their normal compilation, queries and error handling.
        for _ in 0..32 {
            match rule {
                MaterialRule::Reference(next) => rule = next,
                MaterialRule::Block(state) => return *state == self.settings.default_block,
                _ => return false,
            }
        }
        false
    }
    fn generate_with_context(
        &self,
        worker: &mut WorkerState,
        pos: ChunkPos,
        context: &mut SamplerContext,
    ) -> Result<ProtoChunk, GeneratorError> {
        // Taken before anything can panic: the worker outlives a failed job.
        let unfilled = std::mem::take(&mut worker.unfilled);
        let upgrade = worker.upgrade.take();
        let data = &self.data;
        let (mut min, mut height) = (self.settings.noise_min_y, self.settings.noise_height);
        if upgrade.is_some() {
            // `NoiseSettings.clampToHeightAccessor`.
            let top = min.saturating_add(height).min(0);
            min = min.max(-64);
            height = (top - min).max(0);
        }
        let mut clock = std::time::Instant::now();
        // The biome ids present, as a bitset: ascending like a sorted set. The
        // registry's ordinary ids fit in the stack array; retain a spill only
        // for unusually large modded registries.
        let mut seen = [0u64; 128];
        let mut seen_spill = Vec::new();
        // Build the neighbours no other thread is building first, then wait
        // for the rest (each is built once, by whichever thread gets it).
        let around =
            |i: i32| ChunkPos::new(pos.x.wrapping_add(i % 3 - 1), pos.z.wrapping_add(i / 3 - 1));
        let mut ready: [Option<Arc<BiomeChunk<BiomeId>>>; 9] = Default::default();
        for (i, slot) in ready.iter_mut().enumerate() {
            *slot = self.biome_chunk_or_busy(worker, around(i as i32), false)?;
        }
        let mut neighbors_opt: [Option<Arc<BiomeChunk<BiomeId>>>; 9] = Default::default();
        for (i, slot) in ready.iter_mut().enumerate() {
            let mut chunk = match slot.take() {
                Some(chunk) => chunk,
                None => self.biome_chunk(worker, around(i as i32))?,
            };
            if i == 4
                && let Some(upgrade) = &upgrade
            {
                chunk = Arc::new(
                    upgrading_biomes(
                        &upgrade.saved_biomes,
                        &chunk,
                        self.settings.level_min_y,
                        &data.biome_names,
                    )
                    .map_err(stage("biomes"))?,
                );
            }
            let mut last = None;
            for &id in chunk.distinct_sections().iter().flatten() {
                if last == Some(id) {
                    continue;
                }
                last = Some(id);
                let word = id.0 as usize / 64;
                if let Some(bits) = seen.get_mut(word) {
                    *bits |= 1 << (id.0 % 64);
                } else {
                    let spill_word = word - seen.len();
                    if seen_spill.len() <= spill_word {
                        seen_spill.resize(spill_word + 1, 0);
                    }
                    seen_spill[spill_word] |= 1 << (id.0 % 64);
                }
            }
            neighbors_opt[i] = Some(chunk);
        }
        let possible_ids_spill: Vec<u64>;
        let possible_ids: &[u64] = if seen_spill.is_empty() {
            &seen
        } else {
            possible_ids_spill = seen.iter().copied().chain(seen_spill).collect();
            &possible_ids_spill
        };
        let neighbors = neighbors_opt.map(Option::unwrap);
        let center = Arc::clone(&neighbors[4]);
        let biomes = SurfaceBiomeRegion::new(pos, neighbors, self.zoom).map_err(stage("biomes"))?;
        let baked_biomes = bake_biome_columns(
            pos,
            self.settings.level_min_y,
            self.settings.level_height,
            obfuscate_seed(self.seed),
            |[x, z], bottom, count, out| match biomes.chunk(ChunkPos::new(x >> 2, z >> 2)) {
                Some(chunk) => chunk.extend_column([x, z], bottom, count, out),
                None => out.extend((0..count).map(|_| BiomeId(0))),
            },
        )
        .map_err(stage("biomes"))?;
        let baked_biomes = Arc::new(baked_biomes);
        worker.timings.biomes += lap(&mut clock);
        let mut chunk = TerrainChunk::new(
            pos,
            self.settings.level_min_y,
            self.settings.level_height,
            data.registry(),
            data.states.clone(),
        )
        .map_err(stage("noise"))?;
        let upgrading = upgrade.is_some();
        chunk.set_below_zero_retrogen(upgrade.map(|upgrade| upgrade.retrogen));
        chunk.update_retro_gen_status(PreLightChunkStage::Biomes.status());
        chunk.set_generation_stage(PreLightChunkStage::Biomes);
        let (references, own_starts, across) = match &self.structures {
            Some(structures)
                if self
                    .mod_terrain
                    .as_ref()
                    .is_none_or(|terrain| terrain.stages_at(pos).structures) =>
            {
                let alias = worker.alias.clone();
                let mut queries = StructureQueries {
                    pipeline: self,
                    worker,
                    valid: BTreeSet::new(),
                };
                // Across an aliased edge, the starts reaching an alias of this chunk shape its
                // terrain too, moved back by the alias's offset (they are placed there as well).
                let mut across = Vec::new();
                alias.aliases_near(pos.x, pos.z, 8, |(x, z)| {
                    let starts = structures.references(&mut queries, ChunkPos::new(x, z));
                    if !starts.is_empty() {
                        across.push((starts, [(x - pos.x) * 16, (z - pos.z) * 16]));
                    }
                });
                (
                    structures.references(&mut queries, pos),
                    structures.starts_at(&mut queries, pos),
                    across,
                )
            }
            _ => (Vec::new(), Starts::default(), Vec::new()),
        };
        // `FlatLevelSource.buildTerrain`: the layers, and nothing else (no noise, surface or carvers).
        // A saved chunk replaces every block: nothing is filled, carved or surfaced under it.
        // A mod's terrain stages run as they always did.
        let unfilled = unfilled && self.mod_terrain.is_none();
        if self.flat.is_some() || unfilled {
            if let Some(flat) = self.flat.as_ref().filter(|_| !unfilled) {
                for (i, &state) in flat.states.iter().enumerate() {
                    let y = flat.min_y + i as i32;
                    if y >= self.settings.level_min_y + self.settings.level_height {
                        break;
                    }
                    if flat.null[i] || data.states.get(state).is_air() {
                        continue;
                    }
                    for z in 0..16 {
                        for x in 0..16 {
                            chunk
                                .set_block_raw(
                                    pos.x.wrapping_shl(4) + x,
                                    y,
                                    pos.z.wrapping_shl(4) + z,
                                    state,
                                )
                                .map_err(stage("flat"))?;
                        }
                    }
                }
                // As for the noise fill below: vanilla's terrain post-step
                // (ChunkStatusTasks.buildTerrain) primes the final maps and copies
                // WORLD_SURFACE/OCEAN_FLOOR onto the `*_WG` ones, freezing them over the
                // finished layers for decoration.
            }
            chunk
                .prime_heightmaps(&[
                    HeightmapType::MotionBlocking,
                    HeightmapType::MotionBlockingNoLeaves,
                    HeightmapType::OceanFloor,
                    HeightmapType::WorldSurface,
                    HeightmapType::OceanFloorWg,
                    HeightmapType::WorldSurfaceWg,
                ])
                .map_err(stage("heightmaps"))?;
            chunk.update_retro_gen_status(PreLightChunkStage::Terrain.status());
            chunk.set_generation_stage(PreLightChunkStage::Terrain);
            return Ok(ProtoChunk {
                terrain: chunk,
                biomes: center,
                baked_biomes,
                biomes_replaced: false,
                data: data.clone(),
                decorated: false,
                block_entities: Vec::new(),
                structure_starts: references,
                own_starts,
                across_references: Vec::new(),
                entities: Vec::new(),
                saved_root: Default::default(),
                full: false,
            });
        }
        let volume = DensityVolume::new(
            [16, height, 16],
            [pos.x.wrapping_shl(4), min, pos.z.wrapping_shl(4)],
            [1; 3],
        )
        .map_err(stage("noise"))?;
        let blender = self.blender_at(pos);
        let beard = self
            .structures
            .as_ref()
            .and_then(|s| s.beardifier(&references, &across, pos));
        // Keep external callbacks lazy. Only this level's compiled functions matter.
        let plain_density =
            !self.external_density && self.mod_terrain.is_none() && self.coordinate_map.is_none();
        // World fields belong to this chunk.
        let shares_surfaces = !upgrading && beard.is_none() && blender.is_empty() && plain_density;
        if beard.is_some() || !blender.is_empty() {
            let mut fields = horizon_core::density::WorldFields::default();
            if let Some(beard) = beard {
                fields = fields.with_field(
                    horizon_core::density::WorldField::Beardifier,
                    Arc::new(beard),
                );
            }
            if !blender.is_empty() {
                let buffer = Arc::new(blender.output_buffer(volume));
                for (field, offset) in [
                    (horizon_core::density::WorldField::BlendAlpha, false),
                    (horizon_core::density::WorldField::BlendOffset, true),
                ] {
                    fields = fields.with_field(
                        field,
                        Arc::new(super::blending::BlendFieldSampler {
                            buffer: buffer.clone(),
                            offset,
                        }),
                    );
                }
                fields = fields.with_blender(blender.clone());
            }
            *context = std::mem::take(context).with_world_fields(fields);
        }
        worker.timings.structures += lap(&mut clock);
        worker.timings.noise += lap(&mut clock);
        let mut aquifer: Box<dyn TerrainAquifer> = match &self.aquifer {
            Some(samplers) => Box::new(
                NoiseBasedAquifer::sharing(
                    AquiferSamplers::new(samplers.clone()),
                    self.picker,
                    self.root
                        .from_hash_of("minecraft:aquifer")
                        .fork_positional(),
                    RegistryAquiferBlockStates::new(data.registry()).map_err(stage("aquifer"))?,
                    volume,
                    context,
                    shares_surfaces.then(|| self.surface_levels.clone()),
                )
                .map_err(stage("aquifer"))?
                .for_terrain(plain_density),
            ),
            None => Box::new(DisabledAquifer::new(
                self.picker,
                data.registry.default_state("minecraft:air").unwrap(),
            )),
        };
        worker.timings.noise += lap(&mut clock);
        // The density cells this fill needs are mostly in the climate volumes
        // of this chunk and its +X/+Z neighbours, sampled for their biomes.
        let mut lattice = Vec::new();
        for (dx, dz) in [(0, 0), (1, 0), (0, 1), (1, 1)] {
            if let Some(samples) = self
                .lattice_cache
                .get(&(pos.x.wrapping_add(dx), pos.z.wrapping_add(dz)))
            {
                lattice.extend(samples.iter().cloned());
            }
        }
        context.set_lattice(lattice);
        let mut block_entities = Vec::new();
        let generation = self.generation();
        // Carvers reach the top of an upgrade's height, which bounds them.
        let carving = if upgrading {
            WorldGenerationContext::new(min, height, self.settings.sea_level)
        } else {
            generation
        };
        // The surface rule, compiled by this worker's first chunk.
        let mut shared = worker
            .surface_rule
            .take()
            .and_then(|cache| cache.downcast::<CompiledSurfaceRule<R>>().ok())
            .map(|cache| *cache);
        let stages = self
            .mod_terrain
            .as_ref()
            .map(|terrain| terrain.stages_at(pos));
        let mod_owned = self
            .mod_terrain
            .as_ref()
            .is_some_and(|terrain| terrain.owns(pos));
        if !mod_owned && !self.identity_end_surface(pos) {
            // Vanilla 26.4 `buildTerrain`: the carving mask is generated
            // before `ChunkTerrainBuilder.fillChunk`'s fused per-column
            // fill, surface and carving. A mod's own terrain (and the End
            // identity shortcut) keeps the separate stages below.
            worker.timings.noise += lap(&mut clock);
            let mask = carving_mask(pos, carving, upgrading, |origin| {
                self.carver_paths(worker, origin)
            })
            .map_err(stage("carvers"))?;
            worker.timings.carvers += lap(&mut clock);
            worker
                .uniform_biomes
                .reset(pos, self.settings.level_min_y, self.settings.level_height);
            let water_block = data
                .registry
                .default_state("minecraft:water")
                .ok_or_else(|| stage("surface")("missing minecraft:water"))?;
            // The sky bound holds without world fields and in unmapped columns.
            let rows = match (self.router.sky(), aquifer.air_above_y()) {
                (Some((bound, cell)), Some(limit))
                    if shares_surfaces && self.coordinate_map.is_none() =>
                {
                    context
                        .rows_below_sky(bound, cell, volume, limit)
                        .map_err(stage("noise"))?
                }
                _ => height as usize,
            };
            build_terrain_fused(
                &mut chunk,
                &self.rule,
                &mut shared,
                FusedTerrainInputs::<R, _> {
                    generation,
                    noise_volume: volume,
                    root: self.root.clone(),
                    surface: SurfaceQueries {
                        pipeline: self,
                        temperatures: &mut worker.temperatures,
                        biome: Biomes::Region(&biomes),
                        uniform_biomes: Some(&mut worker.uniform_biomes),
                        grid: Some(&mut SurfaceGrid::new(&self.surface, pos)),
                        possible_ids: Some(possible_ids),
                    },
                    preliminary_surface: self.preliminary.clone(),
                    density_context: context,
                    rows,
                },
                &self.extensions,
                water_block,
                self.router.get(RouterField::FinalDensity).as_ref(),
                aquifer.as_mut(),
                &mask,
                &data.carving_blocks,
                |[x, y, z]| blender.carving_filter(x, y, z).unwrap_or(true),
            )
            .map_err(stage("noise"))?;
            context.clear_lattice();
            worker.timings.noise += lap(&mut clock);
        } else {
            let filled = self
                .try_fill_mod_terrain(pos, &mut chunk, &mut block_entities, [min, height], &center)
                .unwrap_or_else(|| {
                    fill_noise(
                        &mut chunk,
                        volume,
                        self.router.get(RouterField::FinalDensity).as_ref(),
                        context,
                        aquifer.as_mut(),
                        self.settings.default_block,
                    )
                });
            context.clear_lattice();
            filled.map_err(stage("noise"))?;
            worker.timings.noise += lap(&mut clock);
            if stages.is_none_or(|stages| stages.surface) && !self.identity_end_surface(pos) {
                worker.uniform_biomes.reset(
                    pos,
                    self.settings.level_min_y,
                    self.settings.level_height,
                );
                build_surface_shared(
                    &mut chunk,
                    &self.rule,
                    &mut shared,
                    SurfaceInputs::<R, _> {
                        generation,
                        noise_volume: volume,
                        root: self.root.clone(),
                        surface: SurfaceQueries {
                            pipeline: self,
                            temperatures: &mut worker.temperatures,
                            biome: Biomes::Region(&biomes),
                            uniform_biomes: Some(&mut worker.uniform_biomes),
                            grid: Some(&mut SurfaceGrid::new(&self.surface, pos)),
                            possible_ids: Some(possible_ids),
                        },
                        preliminary_surface: self.preliminary.clone(),
                        density_context: context,
                        write_min_y: min,
                        write_max_y: min + height - 1,
                    },
                    &self.extensions,
                )
                .map_err(stage("surface"))?;
            }
            worker.timings.surface += lap(&mut clock);
            let carves = stages.is_none_or(|stages| stages.carvers);
            let mask = carving_mask(pos, carving, upgrading, |origin| {
                if !carves {
                    return Ok(None);
                }
                self.carver_paths(worker, origin)
            })
            .map_err(stage("carvers"))?;
            worker.timings.carvers += lap(&mut clock);
            if !mask.is_empty() {
                let mut resolver = self.source.resolver(
                    &self.climate,
                    self.router.get(RouterField::Erosion).as_ref(),
                );
                let mut biome_context = SamplerContext::default();
                apply_carving_mask_shared(
                    &mut chunk,
                    &mask,
                    &self.rule,
                    &mut shared,
                    TopMaterialInputs::<R, _> {
                        generation,
                        root: self.root.clone(),
                        surface: SurfaceQueries {
                            pipeline: self,
                            temperatures: &mut worker.temperatures,
                            biome: Biomes::Resolver(&mut resolver, &mut biome_context),
                            uniform_biomes: None,
                            grid: None,
                            possible_ids: None,
                        },
                        preliminary_surface: self.preliminary.clone(),
                        density_context: context,
                    },
                    aquifer.as_mut(),
                    &data.carving_blocks,
                    |[x, y, z]| blender.carving_filter(x, y, z).unwrap_or(true),
                )
                .map_err(stage("carvers"))?;
            }
        }
        worker.surface_rule = shared.map(|rule| Box::new(rule) as Box<dyn Any + Send>);
        worker.timings.carvers += lap(&mut clock);
        // Vanilla's terrain post-step (ChunkStatusTasks.buildTerrain) primes the
        // final heightmaps and copies WORLD_SURFACE/OCEAN_FLOOR onto their `*_WG`
        // counterparts, freezing the WG maps over the finished terrain for
        // decoration. Priming them here, over the terrain as assembled, is that copy.
        chunk
            .prime_heightmaps(&[
                HeightmapType::MotionBlocking,
                HeightmapType::MotionBlockingNoLeaves,
                HeightmapType::OceanFloor,
                HeightmapType::WorldSurface,
                HeightmapType::OceanFloorWg,
                HeightmapType::WorldSurfaceWg,
            ])
            .map_err(stage("heightmaps"))?;
        chunk.update_retro_gen_status(PreLightChunkStage::Terrain.status());
        chunk.set_generation_stage(PreLightChunkStage::Terrain);
        Ok(ProtoChunk {
            terrain: chunk,
            biomes: center,
            baked_biomes,
            biomes_replaced: false,
            data: data.clone(),
            decorated: false,
            block_entities,
            structure_starts: references,
            own_starts,
            across_references: Vec::new(),
            entities: Vec::new(),
            saved_root: Default::default(),
            full: false,
        })
    }
}

impl<R: RandomSource> Pipeline<R>
where
    R::Positional: Clone + Send + Sync,
{
    /// Whether generation lays snow on top of a far sample, but for what the block there is:
    /// `Biome.shouldSnow`, in a biome that has the feature asking it.
    fn snows_on(&self, worker: &mut WorkerState, sample: &SurfaceSample, x: i32, z: i32) -> bool {
        sample.water.is_none()
            && self.data.freezes_top(sample.biome)
            && worker.temperatures[sample.biome.0 as usize]
                .precipitation_at(BlockPos::new(x, sample.height, z), self.settings.sea_level)
                == Precipitation::Snow
    }
    /// WorldGenRegion's level random, positioned at the center chunk.
    fn region_random_at(&self, center: ChunkPos) -> R {
        self.root
            .from_hash_of("minecraft:worldgen_region_random")
            .fork_positional()
            .at(BlockPos::new(
                center.x.wrapping_shl(4),
                0,
                center.z.wrapping_shl(4),
            ))
    }
    /// The Y range `getBaseColumn` answers for: the noise's, or a superflat world's whole level
    /// (its layers are not bound by any noise settings).
    fn column_range(&self) -> (i32, i32) {
        if self.flat.is_some() {
            (self.settings.level_min_y, self.settings.level_height)
        } else {
            (self.settings.noise_min_y, self.settings.noise_height)
        }
    }
    /// `NoiseBasedChunkGenerator.getBaseHeight`: the first free Y above the noise column
    /// (with aquifers, without terrain adaptation) for a heightmap type. A column with no
    /// block that counts answers the level's minimum Y (`heightAccessor.getMinY()`), not the
    /// noise's: a data pack's noise may start above its dimension's floor.
    ///
    /// `FlatLevelSource.getBaseHeight` starts its scan at layer index
    /// `min(layers.size() - 1, getMaxY())`: the level's top Y read as an index, so in a level
    /// with a negative minimum Y the layers above `min_y + max_y` are never read (Y 256 at
    /// most in the Overworld). `getBaseColumn` reads them all.
    fn base_height(&self, worker: &mut WorkerState, x: i32, z: i32, kind: HeightmapType) -> i32 {
        let (min, height) = self.column_range();
        let top = match &self.flat {
            Some(_) => min.saturating_add(min.saturating_add(height - 1)),
            None => i32::MAX,
        };
        let mut found = self.settings.level_min_y;
        self.noise_column(worker, x, z, &mut |y, state| {
            if y <= top && kind.is_opaque(self.data.states.get(state)) {
                found = y + 1;
                return true;
            }
            false
        });
        found
    }
    /// ChunkGenerator.getBaseColumn: opacity of each noise-column state for
    /// a heightmap type, indexed from the minimum Y.
    fn base_column(
        &self,
        worker: &mut WorkerState,
        x: i32,
        z: i32,
        kind: HeightmapType,
    ) -> Vec<bool> {
        self.base_columns_by(worker, x, z, 1, &|_| kind)
            .pop()
            .unwrap_or_default()
    }
    /// One noise-column pass, as opacities for each heightmap kind.
    fn base_columns_by(
        &self,
        worker: &mut WorkerState,
        x: i32,
        z: i32,
        count: usize,
        kind: &dyn Fn(usize) -> HeightmapType,
    ) -> Vec<Vec<bool>> {
        let (min, height) = self.column_range();
        let mut columns = vec![vec![false; height as usize]; count];
        self.noise_column(worker, x, z, &mut |y, state| {
            let state = self.data.states.get(state);
            for (index, column) in columns.iter_mut().enumerate() {
                column[(y - min) as usize] = kind(index).is_opaque(state);
            }
            false
        });
        columns
    }
    /// ChunkGenerator.getBaseColumn's blocks, by what structures test
    /// (BlockState.isSolid is blocksMotion for the noise's blocks, which
    /// are never cobwebs or bamboo saplings).
    fn noise_blocks_into(
        &self,
        worker: &mut WorkerState,
        x: i32,
        z: i32,
        column: &mut dyn super::structure::start::NoiseColumnTarget,
    ) {
        use super::structure::start::NoiseBlock;
        let (min, height) = self.column_range();
        column.resize(min, height as usize);
        let registry = self.data.registry();
        self.noise_column(worker, x, z, &mut |y, state| {
            let props = self.data.states.get(state);
            let block = if props.is_air() {
                NoiseBlock::Air
            } else {
                match registry.state(state).map(|s| s.name.as_str()) {
                    Some("minecraft:water") => NoiseBlock::Water,
                    Some("minecraft:lava") => NoiseBlock::Lava,
                    _ if props.blocks_motion_in_heightmap() => NoiseBlock::Solid,
                    _ => NoiseBlock::Other,
                }
            };
            column.set((y - min) as usize, block);
            false
        });
    }
    /// iterateNoiseColumn from the top down until `visit` returns true.
    fn noise_column(
        &self,
        worker: &mut WorkerState,
        x: i32,
        z: i32,
        visit: &mut dyn FnMut(i32, BlockStateId) -> bool,
    ) {
        // `FlatLevelSource.getBaseHeight` and `getBaseColumn`: the layers, and air above them.
        if let Some(flat) = &self.flat {
            let air = self.data.registry.default_state("minecraft:air");
            let top = self.settings.level_min_y + self.settings.level_height;
            for y in (self.settings.level_min_y..top).rev() {
                let i = (y - flat.min_y) as usize;
                let state = match flat.states.get(i) {
                    Some(&state) if !flat.null[i] => state,
                    _ => match air {
                        Some(air) => air,
                        None => return,
                    },
                };
                if visit(y, state) {
                    return;
                }
            }
            return;
        }
        let (min, height) = (self.settings.noise_min_y, self.settings.noise_height);
        let Ok(volume) = DensityVolume::new([1, height, 1], [x, min, z], [1; 3]) else {
            return;
        };
        let context = &mut worker.column_context;
        context.reset();
        let mut aquifer: Box<dyn TerrainAquifer> = match &self.aquifer {
            Some(samplers) => match RegistryAquiferBlockStates::new(self.data.registry())
                .ok()
                .and_then(|blocks| {
                    NoiseBasedAquifer::new(
                        AquiferSamplers::new(samplers.clone()),
                        self.picker,
                        self.root
                            .from_hash_of("minecraft:aquifer")
                            .fork_positional(),
                        blocks,
                        volume,
                        context,
                    )
                    .ok()
                }) {
                Some(aquifer) => Box::new(aquifer),
                None => {
                    context.reset();
                    return;
                }
            },
            None => Box::new(DisabledAquifer::new(
                self.picker,
                self.data.registry.default_state("minecraft:air").unwrap(),
            )),
        };
        let density = &mut worker.column_density;
        density.clear();
        density.resize(height as usize, 0.0);
        if self
            .router
            .get(RouterField::FinalDensity)
            .sample_volume(context, density, volume)
            .is_ok()
        {
            for y in (0..height).rev() {
                let state = aquifer
                    .compute_substance(context, [x, min + y, z], f64::from(density[y as usize]))
                    .ok()
                    .flatten()
                    .unwrap_or(self.settings.default_block);
                if visit(min + y, state) {
                    break;
                }
            }
        }
        context.reset();
    }
}
/// Biome and height queries for structure generation on one worker.
pub(super) struct StructureQueries<'a, R: RandomSource> {
    pipeline: &'a Pipeline<R>,
    worker: &'a mut WorkerState,
    valid: BTreeSet<BiomeId>,
}
impl<R: RandomSource> super::structure::jigsaw::JigsawContext for StructureQueries<'_, R>
where
    R::Positional: Clone + Send + Sync,
{
    // Structure.GenerationContext.heightAccessor: the chunk, so the level's range.
    fn min_y(&self) -> i32 {
        self.pipeline.settings.level_min_y
    }
    fn max_y(&self) -> i32 {
        self.pipeline.settings.level_min_y + self.pipeline.settings.level_height - 1
    }
    fn base_height(&mut self, x: i32, z: i32, kind: HeightmapType) -> i32 {
        if let Some(h) = self.worker.heights.get(&(x, z, kind as u8)) {
            return *h;
        }
        let h = self.pipeline.base_height(self.worker, x, z, kind);
        if self.worker.heights.len() > 65536 {
            self.worker.heights.clear();
        }
        self.worker.heights.insert((x, z, kind as u8), h);
        h
    }
    /// JigsawPlacement.couldStructureExistInColumn: one resolver for the
    /// column (createResolverForChunk, a bulk climate volume of 1 x n x 1
    /// quarts, as the biome stage samples a chunk), then each quart from the
    /// bottom. One volume costs about what a few single climate samples do;
    /// a column without a valid biome took one sample per quart (~500 in To
    /// The Max).
    fn column_has_valid_biome(&mut self, x: i32, z: i32, min_y: i32, max_y: i32) -> bool {
        let (qx, qz, qmin, qmax) = (x >> 2, z >> 2, min_y >> 2, max_y >> 2);
        if qmin > qmax {
            return false;
        }
        let pipeline = self.pipeline;
        let mut resolver = pipeline.source.resolver(
            &pipeline.climate,
            pipeline.router.get(RouterField::Erosion).as_ref(),
        );
        let context = &mut self.worker.biome_context;
        let climate_buffers = &mut self.worker.climate_buffers;
        let volume = resolver
            .prepare_volume_with_buffers(
                context,
                [qx, qmin, qz],
                [1, qmax - qmin + 1, 1],
                climate_buffers,
            )
            .ok()
            .flatten();
        let found = (qmin..=qmax).any(|qy| {
            let id = resolver
                .sample_prepared(context, volume.as_ref(), [qx, qy, qz])
                .ok()
                .and_then(|name| pipeline.data.biome_id(name))
                .unwrap_or(BiomeId(0));
            self.valid.contains(&id)
        });
        if let Some(volume) = volume {
            volume.recycle(climate_buffers);
        }
        found
    }
}
impl<R: RandomSource + 'static> super::structure::start::StartContext for StructureQueries<'_, R>
where
    R::Positional: Clone + Send + Sync,
{
    fn alias(&self) -> LevelAlias {
        self.worker.alias.clone()
    }
    fn is_old_chunk(&self, chunk: ChunkPos) -> bool {
        self.pipeline
            .old_world
            .get()
            .is_some_and(|world| world.is_old_chunk(chunk.x, chunk.z))
    }
    fn prefetch_old_chunks(&self, chunks: &mut [ChunkPos]) {
        if let Some(world) = self.pipeline.old_world.get() {
            world.prefetch_old_chunks(chunks);
        }
    }
    fn may_have_saved_start(&self, chunk: ChunkPos, names: &[String]) -> bool {
        self.pipeline
            .old_world
            .get()
            .is_none_or(|world| world.may_have_saved_start(chunk.x, chunk.z, names))
    }
    fn saved_starts(&self, chunk: ChunkPos) -> Vec<super::blending::SavedStart> {
        self.pipeline
            .old_world
            .get()
            .map(|world| world.saved_starts(chunk.x, chunk.z))
            .unwrap_or_default()
    }
    fn seed(&self) -> i64 {
        self.pipeline.seed
    }
    fn sea_level(&self) -> i32 {
        self.pipeline.settings.sea_level
    }
    fn monument_offset(&self) -> Option<i32> {
        self.pipeline.data.tectonic_settings().monument_offset
    }
    fn generator_min_y(&self) -> i32 {
        if self.pipeline.flat.is_some() {
            0
        } else {
            self.pipeline.settings.noise_min_y
        }
    }
    fn base_column(&mut self, x: i32, z: i32, kind: HeightmapType) -> Vec<bool> {
        self.pipeline.base_column(self.worker, x, z, kind)
    }
    fn base_columns_by(
        &mut self,
        x: i32,
        z: i32,
        count: usize,
        kind: &dyn Fn(usize) -> HeightmapType,
    ) -> Vec<Vec<bool>> {
        self.pipeline
            .base_columns_by(self.worker, x, z, count, kind)
    }
    fn noise_column_into(
        &mut self,
        x: i32,
        z: i32,
        column: &mut dyn super::structure::start::NoiseColumnTarget,
    ) {
        self.pipeline.noise_blocks_into(self.worker, x, z, column)
    }
    fn cold_enough_to_snow(&mut self, biome: BiomeId, pos: [i32; 3]) -> bool {
        let sea = self.pipeline.settings.sea_level;
        self.worker.temperatures[biome.0 as usize]
            .cold_enough_to_snow(BlockPos::new(pos[0], pos[1], pos[2]), sea)
    }
    fn generation(&self) -> WorldGenerationContext {
        self.pipeline.generation()
    }
    fn noise_biome(&mut self, quart: [i32; 3]) -> BiomeId {
        if let Some(&id) = self.worker.structure_biomes.get(&quart) {
            return id;
        }
        let id = self.noise_biomes(&[quart])[0];
        if self.worker.structure_biomes.len() >= 1 << 13 {
            self.worker.structure_biomes.clear();
        }
        self.worker.structure_biomes.insert(quart, id);
        id
    }
    fn noise_biomes(&mut self, quarts: &[[i32; 3]]) -> Vec<BiomeId> {
        let mut resolver = self.pipeline.source.resolver(
            &self.pipeline.climate,
            self.pipeline.router.get(RouterField::Erosion).as_ref(),
        );
        quarts
            .iter()
            .map(|&quart| {
                resolver
                    .sample(&mut self.worker.carver_context, quart)
                    .ok()
                    .and_then(|name| self.pipeline.data.biome_id(name))
                    .unwrap_or(BiomeId(0))
            })
            .collect()
    }
    /// `None` is `/place structure`'s `biome -> true`: every biome the bundle
    /// knows counts as valid.
    fn set_valid_biomes(&mut self, biomes: Option<&BTreeSet<BiomeId>>) {
        self.valid = match biomes {
            Some(biomes) => biomes.clone(),
            None => (0..self.pipeline.data.biome_names().len() as u32)
                .map(BiomeId)
                .collect(),
        };
    }
}

enum Biomes<'a, 'b> {
    Region(&'a SurfaceBiomeRegion),
    Resolver(
        &'a mut super::biome_source::BiomeSourceResolver<'b>,
        &'a mut SamplerContext,
    ),
    /// A resolver whose answers are kept per quart: far sampling paints eight
    /// depths of every column, and neighbouring columns share quarts, so most
    /// queries repeat one (each is a full climate sample and parameter search).
    Memo(
        &'a mut super::biome_source::BiomeSourceResolver<'b>,
        &'a mut SamplerContext,
        &'a mut BiomeMemo,
    ),
}
/// Resolved biomes by quart (`Biomes::Memo`).
struct BiomeMemo {
    biomes: FxHashMap<[i32; 3], BiomeId>,
    /// Quarts per side of the columns sharing one biome, the first one asked
    /// (its surface's); 0 for one per quart. Far cells wider than a quart
    /// don't show a biome change a few blocks down, and climate changes over
    /// hundreds of blocks: a far tile shares one per 4x4 of its columns, in
    /// cells up to 64 blocks wide.
    /// (Painting asks through the biome zoom, which strays into neighbouring
    /// quarts: per quart, those strays were most of the climate samples.)
    cell: i32,
}
/// The biome at `quart`, resolved once per quart (`Biomes::Memo`).
fn memo_biome(
    data: &GeneratorData,
    resolver: &mut super::biome_source::BiomeSourceResolver<'_>,
    context: &mut SamplerContext,
    memo: &mut BiomeMemo,
    quart: [i32; 3],
) -> Result<BiomeId, MaterialRuleError> {
    let key = if memo.cell > 0 {
        [
            quart[0].div_euclid(memo.cell),
            0,
            quart[2].div_euclid(memo.cell),
        ]
    } else {
        quart
    };
    if let Some(&id) = memo.biomes.get(&key) {
        return Ok(id);
    }
    let name = resolver
        .sample(context, quart)
        .map_err(|_| MaterialRuleError::BiomeQueryFailed)?;
    let id = data.biome_id(name).ok_or(MaterialRuleError::MissingBiome)?;
    memo.biomes.insert(key, id);
    Ok(id)
}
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
trait BiomeGrid {
    fn noise_biome_opt(&self, quart: [i32; 3]) -> Option<BiomeId>;
    fn zoom(&self) -> BiomeZoom;
}
impl BiomeGrid for SurfaceBiomeRegion {
    #[inline]
    fn noise_biome_opt(&self, quart: [i32; 3]) -> Option<BiomeId> {
        self.noise_biome(quart)
    }
    #[inline]
    fn zoom(&self) -> BiomeZoom {
        SurfaceBiomeRegion::zoom(self)
    }
}
#[cfg(test)]
impl BiomeGrid for super::biome_chunk::BiomeRegion<BiomeId> {
    fn noise_biome_opt(&self, quart: [i32; 3]) -> Option<BiomeId> {
        self.noise_biome(quart).ok().copied()
    }
    fn zoom(&self) -> BiomeZoom {
        super::biome_chunk::BiomeRegion::zoom(self)
    }
}

struct UniformSurfaceBiomes {
    origin: [i32; 3],
    height: i32,
    cells: Vec<SurfaceCell>,
    mixed: Vec<MixedCell>,
    /// The cell of the previous lookup (columns are walked down in y).
    last: ([i32; 3], SurfaceCell),
}
impl UniformSurfaceBiomes {
    fn empty() -> Self {
        Self {
            origin: [0; 3],
            height: 0,
            cells: Vec::new(),
            mixed: Vec::new(),
            last: ([0; 3], SurfaceCell::Unknown),
        }
    }
    #[cfg(test)]
    fn new(pos: ChunkPos, min_y: i32, height: i32) -> Self {
        let mut cache = Self::empty();
        cache.reset(pos, min_y, height);
        cache
    }
    fn reset(&mut self, pos: ChunkPos, min_y: i32, height: i32) {
        let height = (height >> 2) + 1;
        self.origin = [
            pos.x.wrapping_shl(4).wrapping_sub(2) >> 2,
            min_y.wrapping_sub(2) >> 2,
            pos.z.wrapping_shl(4).wrapping_sub(2) >> 2,
        ];
        self.height = height;
        let len = 25 * height as usize;
        self.cells.clear();
        self.cells.resize(len, SurfaceCell::Unknown);
        self.mixed.clear();
        self.last = ([0; 3], SurfaceCell::Unknown);
    }
    #[inline]
    fn get(&mut self, region: &impl BiomeGrid, p: BlockPos) -> Option<BiomeId> {
        let base = [p.x, p.y, p.z].map(|v| v.wrapping_sub(2) >> 2);
        let cell = if self.last.0 == base && self.last.1 != SurfaceCell::Unknown {
            self.last.1
        } else {
            let cell = self.cell(region, base);
            self.last = (base, cell);
            cell
        };
        match cell {
            SurfaceCell::Uniform(id) => Some(id),
            SurfaceCell::Mixed(index) => {
                let mixed = &self.mixed[index as usize];
                Some(mixed.biomes[BiomeZoom::select_corner(p, &mixed.jitter)])
            }
            SurfaceCell::Unknown | SurfaceCell::Lookup => None,
        }
    }
    fn cell(&mut self, region: &impl BiomeGrid, base: [i32; 3]) -> SurfaceCell {
        let d: [i32; 3] = std::array::from_fn(|i| base[i].wrapping_sub(self.origin[i]));
        if !(0..5).contains(&d[0]) || !(0..self.height).contains(&d[1]) || !(0..5).contains(&d[2]) {
            return SurfaceCell::Lookup;
        }
        let slot = &mut self.cells[((d[0] * 5 + d[2]) * self.height + d[1]) as usize];
        if *slot != SurfaceCell::Unknown {
            return *slot;
        }
        // These are immutable stored lookups, in quart_at_block's corner order.
        let mut biomes = [BiomeId(0); 8];
        for (corner, biome) in biomes.iter_mut().enumerate() {
            let offsets = [(corner >> 2) & 1, (corner >> 1) & 1, corner & 1];
            match region.noise_biome_opt(std::array::from_fn(|i| {
                base[i].wrapping_add(offsets[i] as i32)
            })) {
                Some(id) => *biome = id,
                None => {
                    *slot = SurfaceCell::Lookup;
                    return SurfaceCell::Lookup;
                }
            }
        }
        let value = if biomes.iter().all(|id| *id == biomes[0]) {
            SurfaceCell::Uniform(biomes[0])
        } else {
            self.mixed.push(MixedCell {
                jitter: region.zoom().corner_jitter(base),
                biomes,
            });
            SurfaceCell::Mixed(self.mixed.len() as u32 - 1)
        };
        *slot = value;
        value
    }
}
/// Material-rule world queries for one chunk: shared seed-bound noises, the
/// worker's temperature caches and either stored or raw-resolver biomes.
struct SurfaceQueries<'a, 'b, R: RandomSource> {
    pipeline: &'a Pipeline<R>,
    temperatures: &'a mut [BiomeTemperature],
    biome: Biomes<'a, 'b>,
    grid: Option<&'a mut SurfaceGrid>,
    possible_ids: Option<&'a [u64]>,
    uniform_biomes: Option<&'a mut UniformSurfaceBiomes>,
}
impl<R: RandomSource> SurfaceQueries<'_, '_, R> {
    fn temperature(&mut self, name: &str) -> Result<&mut BiomeTemperature, MaterialRuleError> {
        let id = self
            .pipeline
            .data
            .biome_id(name)
            .ok_or(MaterialRuleError::MissingBiome)?;
        Ok(&mut self.temperatures[id.0 as usize])
    }
}
impl<R: RandomSource> MaterialSurfaceQueries for SurfaceQueries<'_, '_, R> {
    fn surface_depth(&mut self, x: i32, z: i32) -> i32 {
        match &self.grid {
            Some(grid) => grid.depth(&self.pipeline.surface, x, z),
            None => self.pipeline.surface.surface_depth(x, z),
        }
    }
    fn surface_secondary(&mut self, x: i32, z: i32) -> f64 {
        match &mut self.grid {
            Some(grid) => grid.secondary(&self.pipeline.surface, x, z),
            None => self.pipeline.surface.surface_secondary(x, z),
        }
    }
    fn band(&mut self, p: BlockPos) -> Result<BlockStateId, MaterialRuleError> {
        self.pipeline
            .surface
            .band([p.x, p.y, p.z])
            .ok_or(MaterialRuleError::InvalidBandIndex)
    }
    fn bind_noise(&mut self, name: &str) -> Result<Arc<dyn Noise>, DecodeError> {
        self.pipeline
            .noises
            .get(&super::tags::identifier(name)?)
            .cloned()
            .ok_or(DecodeError::Field("unknown material noise"))
    }
    fn possible_biomes(&self) -> Option<BTreeSet<String>> {
        self.possible_ids.map(|ids| {
            ids.iter()
                .enumerate()
                .flat_map(|(word, &bits)| {
                    let mut bits = bits;
                    std::iter::from_fn(move || {
                        (bits != 0).then(|| {
                            let bit = bits.trailing_zeros();
                            bits &= bits - 1;
                            self.pipeline
                                .data
                                .biome_name(BiomeId(word as u32 * 64 + bit))
                                .to_owned()
                        })
                    })
                })
                .collect()
        })
    }
    fn possible_biome_ids(&self) -> Option<&[u64]> {
        self.possible_ids
    }
    fn biome(&mut self, p: BlockPos) -> Result<Option<Arc<str>>, MaterialRuleError> {
        Ok(self
            .biome_id(p)?
            .map(|id| self.pipeline.data.biome_names[id as usize].clone()))
    }
    fn biome_index(&self, name: &str) -> Option<Option<u32>> {
        Some(self.pipeline.data.biome_id(name).map(|id| id.0))
    }
    fn biome_id(&mut self, p: BlockPos) -> Result<Option<u32>, MaterialRuleError> {
        let data = &self.pipeline.data;
        let id = match &mut self.biome {
            Biomes::Region(region) => match self
                .uniform_biomes
                .as_deref_mut()
                .and_then(|cache| cache.get(*region, p))
            {
                Some(id) => id,
                None => region.biome(p).ok_or(MaterialRuleError::MissingBiome)?,
            },
            Biomes::Resolver(resolver, context) => {
                let name = resolver
                    .sample(context, self.pipeline.zoom.quart_at_block(p))
                    .map_err(|_| MaterialRuleError::BiomeQueryFailed)?;
                data.biome_id(name).ok_or(MaterialRuleError::MissingBiome)?
            }
            Biomes::Memo(resolver, context, memo) => memo_biome(
                data,
                resolver,
                context,
                memo,
                self.pipeline.zoom.quart_at_block(p),
            )?,
        };
        Ok(Some(id.0))
    }
    fn cold_enough_to_snow(
        &mut self,
        name: &str,
        p: BlockPos,
        sea: i32,
    ) -> Result<bool, MaterialRuleError> {
        Ok(self.temperature(name)?.cold_enough_to_snow(p, sea))
    }
    fn melts_frozen_ocean(
        &mut self,
        name: &str,
        p: BlockPos,
        sea: i32,
    ) -> Result<bool, MaterialRuleError> {
        Ok(self
            .temperature(name)?
            .should_melt_frozen_ocean_iceberg_slightly(p, sea))
    }
}

fn lap(clock: &mut std::time::Instant) -> std::time::Duration {
    let now = std::time::Instant::now();
    let elapsed = now - *clock;
    *clock = now;
    elapsed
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
    /// `BiomeSource.getNoiseBiome` at each quart position (unloaded chunks).
    fn noise_biomes(&self, worker: &mut WorkerState, quarts: &[[i32; 3]]) -> Vec<Option<String>>;
    fn jigsaw_pieces(
        &self,
        worker: &mut WorkerState,
        query: &JigsawQuery<'_>,
    ) -> Option<JigsawPieces>;
}
impl<R: RandomSource + 'static> SeededPipeline for Pipeline<R>
where
    R::Positional: Clone + Send + Sync,
{
    fn generate(
        &self,
        worker: &mut WorkerState,
        pos: ChunkPos,
    ) -> Result<ProtoChunk, GeneratorError> {
        Pipeline::generate(self, worker, pos)
    }
    fn decorate(
        &self,
        worker: &mut WorkerState,
        region: &mut [ProtoChunk; 9],
    ) -> Result<DecorateStats, GeneratorError> {
        // A chunk a declining generator owns that asks for no features places no biome features:
        // its structure pieces alone, or nothing.
        let center = region[4].position();
        let stages = self
            .mod_terrain
            .as_ref()
            .and_then(|terrain| terrain.decoration_stages(&worker.alias, center));
        let decoration = match stages.filter(|s| !s.features) {
            Some(s) if s.structures => &self.decoration_pieces,
            Some(_) => &None,
            None => &self.decoration,
        };
        if region[4].terrain.is_upgrading() {
            self.bake_beside_neighbours(region)?;
        }
        match decoration {
            Some(decoration) => {
                // The center's stages already selected the pass. A neighbouring chunk may
                // keep different stages, even if the generator declined the center.
                let mut clip = super::generator_decoration::DecorationClip::default();
                if let Some(terrain) = &self.mod_terrain {
                    for (slot, chunk) in region.iter().enumerate() {
                        if slot != 4
                            && let Some(stages) =
                                terrain.decoration_stages(&worker.alias, chunk.position())
                        {
                            clip.restrict(slot, stages);
                        }
                    }
                }
                // An aliased edge can supply extra references for a structures-only pass.
                let structures = self
                    .structures
                    .as_ref()
                    .filter(|_| stages.is_none_or(|s| s.structures));
                let mut random = self.region_random_at(center);
                decoration.decorate(
                    &self.data,
                    self.seed,
                    self.feature_seed_salt(),
                    self.dimension.as_deref(),
                    self.generation(),
                    worker,
                    region,
                    clip,
                    &mut random,
                    structures,
                )
            }
            // A mod's level that asks for neither structures nor features has nothing to place.
            None if self.mod_terrain.is_some() => {
                region[4]
                    .terrain
                    .update_retro_gen_status(PreLightChunkStage::Features.status());
                region[4]
                    .terrain
                    .set_generation_stage(PreLightChunkStage::Features);
                region[4].set_decorated();
                Ok(DecorateStats::default())
            }
            None => Err(resource("decoration resources were not loaded")),
        }
    }
    fn has_mod_terrain(&self) -> bool {
        self.mod_terrain.is_some()
    }
    fn data(&self) -> &Arc<GeneratorData> {
        &self.data
    }
    fn release_caches(&self) {
        self.biome_cache.clear();
        self.lattice_cache.clear();
        self.surface_levels.clear();
        self.carver_cache.clear();
    }
    fn cache_census(&self) -> CacheCensus {
        let (biome_chunks, biome_bytes) = self.biome_cache.census();
        let (start_chunks, start_lists) = self
            .structures
            .as_ref()
            .map_or((0, 0), |s| s.start_census());
        CacheCensus {
            biome_chunks,
            biome_bytes,
            carver_entries: self.carver_cache.len(),
            start_chunks,
            start_lists,
        }
    }
    fn end_island_origins(&self, chunk: ChunkPos) -> Vec<[i32; 3]> {
        let Some(decoration) = &self.decoration else {
            return Vec::new();
        };
        let mut resolver = self.source.resolver(
            &self.climate,
            self.router.get(RouterField::Erosion).as_ref(),
        );
        let mut context = SamplerContext::cached();
        let feature_seed = self.seed ^ self.feature_seed_salt();
        decoration.origins(feature_seed, chunk, |position| {
            let quart = [position[0] >> 2, position[1] >> 2, position[2] >> 2];
            resolver.sample(&mut context, quart).ok() == Some("minecraft:small_end_islands")
        })
    }
    fn sea_level(&self) -> i32 {
        self.settings.sea_level
    }
    fn sibling(&self) -> Arc<dyn SeededPipeline> {
        Arc::new(Pipeline {
            core: self.core.clone(),
            structures: self
                .structures
                .as_ref()
                .map(super::generator_structures::StructureState::sibling),
            manual_structures: std::sync::OnceLock::new(),
            // The shared biome cache holds biomes blended with it.
            old_world: self.old_world.clone(),
        })
    }
    fn reseeded(&self, seed: i64) -> Option<Result<OverworldGenerator, GeneratorError>> {
        let recipe = self.recipe.get()?;
        let built = OverworldGenerator::from_stem(
            self.data.clone(),
            seed,
            &recipe.stem,
            recipe.with_structures,
            recipe.regions.clone(),
            None,
            recipe.coordinate_map.clone(),
            recipe.dimension.as_deref(),
        );
        let salt = self.feature_seed_salt();
        Some(built.map(|generator| {
            let generator = match &recipe.dimension {
                Some(dimension) => generator.with_chunk_shaper(dimension, seed),
                None => generator,
            };
            if salt != 0 {
                generator.set_feature_seed_salt(salt);
            }
            if let Some(selector) = self
                .structures
                .as_ref()
                .and_then(|s| s.registry.spread_seed.get())
            {
                generator.set_spread_seed(selector.clone());
            }
            generator
        }))
    }
    fn mod_mobs_at(&self, pos: ChunkPos) -> Option<bool> {
        self.mod_terrain
            .as_ref()
            .map(|terrain| terrain.mobs_at(pos))
    }
    fn disable_mob_generation(&self) -> bool {
        self.settings.disable_mob_generation
    }
    fn flat(&self) -> bool {
        self.flat.is_some()
    }
    fn flat_without_features(&self) -> bool {
        self.flat.as_ref().is_some_and(|flat| !flat.features)
    }
    fn level(&self) -> (i32, i32) {
        (self.settings.level_min_y, self.settings.level_height)
    }
    fn structure_references(
        &self,
        worker: &mut WorkerState,
        pos: ChunkPos,
    ) -> Vec<Arc<super::structure::start::StructureStart>> {
        match &self.structures {
            Some(structures) => structures.references(
                &mut StructureQueries {
                    pipeline: self,
                    worker,
                    valid: BTreeSet::new(),
                },
                pos,
            ),
            None => Vec::new(),
        }
    }
    fn structure_starts(
        &self,
        worker: &mut WorkerState,
        pos: ChunkPos,
    ) -> Vec<Arc<super::structure::start::StructureStart>> {
        match &self.structures {
            Some(structures) => structures
                .starts_at(
                    &mut StructureQueries {
                        pipeline: self,
                        worker,
                        valid: BTreeSet::new(),
                    },
                    pos,
                )
                .to_vec(),
            None => Vec::new(),
        }
    }
    fn cached_structure_starts(
        &self,
        pos: ChunkPos,
    ) -> Option<Vec<Arc<super::structure::start::StructureStart>>> {
        match &self.structures {
            Some(structures) => structures
                .cached_starts_at(pos)
                .map(|starts| starts.to_vec()),
            None => Some(Vec::new()),
        }
    }
    fn structure_start(
        &self,
        worker: &mut WorkerState,
        structure: &str,
        chunk: ChunkPos,
    ) -> Option<Arc<super::structure::start::StructureStart>> {
        self.placement_structures()?
            .structure_start(
                &mut StructureQueries {
                    pipeline: self,
                    worker,
                    valid: BTreeSet::new(),
                },
                structure,
                chunk,
            )
            .map(Arc::new)
    }
    fn unsupported_features(&self) -> Vec<(String, String)> {
        self.decoration
            .as_ref()
            .map(|decoration| decoration.unsupported())
            .unwrap_or_default()
    }
    fn use_saved_start(
        &self,
        worker: &mut WorkerState,
        chunk: ChunkPos,
        structure: &str,
        pieces: &[serde_json::Value],
    ) -> Result<(), String> {
        let structures = (self.structures.as_ref()).ok_or("structures were not loaded")?;
        let mut queries = StructureQueries {
            pipeline: self,
            worker,
            valid: BTreeSet::new(),
        };
        structures.use_saved_start(&mut queries, chunk, structure, pieces)
    }
    fn set_saved_starts(&self, source: Arc<SavedStructureStarts>) {
        if let Some(structures) = &self.structures {
            structures.set_saved_starts(source);
        }
    }
    fn set_piece_filter(&self, shaper: Arc<dyn horizon_core::chunk_shape::ChunkShaper>) {
        if let Some(structures) = &self.structures {
            structures.set_piece_filter(shaper);
        }
    }
    fn set_spread_seed(&self, selector: std::sync::Arc<dyn super::structure::start::SpreadSeed>) {
        if let Some(structures) = &self.structures {
            let _ = structures.registry.spread_seed.set(selector);
        }
    }
    fn forget_structure_starts(&self) {
        if let Some(structures) = &self.structures {
            structures.forget_starts();
        }
    }
    fn forget_structure_starts_of(&self, which: &dyn Fn(i32, i32) -> bool) {
        if let Some(structures) = &self.structures {
            structures.forget_starts_of(which);
        }
    }
    fn forget_samples_of(&self, which: &dyn Fn(i32, i32) -> bool) {
        self.biome_cache.forget(which);
        self.carver_cache.forget(which);
    }
    #[cfg(test)]
    fn may_start_answers(&self, worker: &mut WorkerState, chunk: ChunkPos) -> Vec<(String, bool)> {
        match &self.structures {
            Some(structures) => structures.may_start_answers(
                &mut StructureQueries {
                    pipeline: self,
                    worker,
                    valid: BTreeSet::new(),
                },
                chunk,
            ),
            None => Vec::new(),
        }
    }
    fn ring_positions(
        &self,
        worker: &mut WorkerState,
        set: &str,
        keep_searching: &dyn Fn() -> bool,
    ) -> Option<Vec<ChunkPos>> {
        self.structures.as_ref()?.ring_positions(
            &mut StructureQueries {
                pipeline: self,
                worker,
                valid: BTreeSet::new(),
            },
            set,
            keep_searching,
        )
    }
    fn nearest_ring_position(
        &self,
        worker: &mut WorkerState,
        set: &str,
        at: [i32; 2],
    ) -> Option<ChunkPos> {
        self.structures.as_ref()?.nearest_ring_position(
            &mut StructureQueries {
                pipeline: self,
                worker,
                valid: BTreeSet::new(),
            },
            set,
            at,
        )
    }
    fn region_random(&self, center: ChunkPos) -> Box<dyn super::structure::legacy::PieceRandom> {
        Box::new(self.region_random_at(center))
    }
    fn spawn_position(&self) -> Result<[i32; 2], GeneratorError> {
        self.spawn_column()
    }
    fn locate(
        &self,
        worker: &mut WorkerState,
        names: &[String],
        from: [i32; 3],
        radius: i32,
        skip: &dyn Fn(&str, ChunkPos) -> bool,
    ) -> Option<(String, [i32; 3])> {
        self.structures.as_ref()?.locate(
            &mut StructureQueries {
                pipeline: self,
                worker,
                valid: BTreeSet::new(),
            },
            names,
            from,
            radius,
            skip,
        )
    }
    fn set_old_world(&self, world: Arc<dyn super::blending::OldWorld>) {
        let _ = self.old_world.set(world);
    }
    fn set_feature_seed_salt(&self, salt: i64) {
        self.feature_seed_salt
            .store(salt, std::sync::atomic::Ordering::Relaxed);
    }
    fn feature_seed_salt(&self) -> i64 {
        self.feature_seed_salt
            .load(std::sync::atomic::Ordering::Relaxed)
    }
    /// `NoiseBasedChunkGenerator.addDebugScreenInfo`: the labelled values of
    /// the settings' `debug_functions` at `feet`, three decimals each.
    fn debug_density_facts(&self, feet: [i32; 3]) -> Vec<(String, String)> {
        let mut context = SamplerContext::cached();
        self.debug_density
            .iter()
            .map(|(label, sampler)| {
                let value = sampler.sample_value(&mut context, feet).ok()?;
                Some((label.to_string(), format!("{:.3}", f64::from(value))))
            })
            .collect::<Option<_>>()
            .unwrap_or_default()
    }
    /// `BiomeSource.addDebugInfo`: a multi-noise source's biome builder bands
    /// (`MultiNoiseBiomeSource.addDebugInfo`), the climate sampled at the
    /// feet's quart with a caching context; the other sources add nothing.
    fn debug_climate_facts(&self, feet: [i32; 3]) -> Vec<(String, String)> {
        if !matches!(
            self.source,
            ResolvedBiomeSource::MultiNoise(_) | ResolvedBiomeSource::Regions(_)
        ) {
            return Vec::new();
        }
        let quart = feet.map(|v| v >> 2);
        self.climate
            .sample(&mut SamplerContext::cached(), quart)
            .map_or_else(
                |_| Vec::new(),
                |target| {
                    super::climate::biome_builder_facts(target)
                        .map(|(name, value)| (name.to_owned(), value))
                        .into()
                },
            )
    }
    fn find_closest_biome(
        &self,
        worker: &mut WorkerState,
        search: &BiomeSearch<'_>,
    ) -> Option<(String, [i32; 3])> {
        // BiomeSource.findClosestBiome3d.
        let candidates: BTreeSet<&str> = self
            .source
            .possible_biomes()
            .into_iter()
            .filter(|name| (search.allowed)(name))
            .collect();
        if candidates.is_empty() {
            return None;
        }
        let mut resolver = self.source.resolver(
            &self.climate,
            self.router.get(RouterField::Erosion).as_ref(),
        );
        let ys = out_from_origin(
            search.origin[1],
            search.min_y + 1,
            search.max_y + 1,
            search.vertical,
        );
        let radius = search.radius.div_euclid(search.horizontal);
        for [sx, sz] in spiral_around(radius) {
            let x = search.origin[0].wrapping_add(sx.wrapping_mul(search.horizontal));
            let z = search.origin[2].wrapping_add(sz.wrapping_mul(search.horizontal));
            for &y in &ys {
                let quart = [x >> 2, y >> 2, z >> 2];
                let Ok(name) = resolver.sample(&mut worker.carver_context, quart) else {
                    continue;
                };
                if candidates.contains(name) {
                    return Some((name.to_owned(), [x, y, z]));
                }
            }
        }
        None
    }
    fn surface_sample(
        &self,
        worker: &mut WorkerState,
        x: i32,
        z: i32,
        mut spans: Option<&mut Vec<(i32, i32, BlockStateId)>>,
    ) -> Option<SurfaceSample> {
        let mut top = None;
        let mut water = None;
        let mut below = 0;
        let mut surface_complete = false;
        let mut visit = |y, state| {
            let properties = self.data.states.get(state);
            if let Some(spans) = spans.as_mut()
                && !properties.is_air()
            {
                if let Some((min, _, previous)) = spans.last_mut()
                    && *min == y + 1
                    && *previous == state
                {
                    *min = y;
                } else {
                    spans.push((y, y + 1, state));
                }
            }
            if surface_complete {
                return false;
            }
            if properties.is_air() || properties.has_fluid() {
                if top.is_some() {
                    surface_complete = true;
                    return spans.is_none();
                }
                if properties.has_fluid() {
                    water.get_or_insert((y + 1, state));
                } else {
                    // Match the material traversal's water reset across air gaps.
                    water = None;
                }
            } else {
                top.get_or_insert((y + 1, state));
                below += 1;
            }
            false
        };
        self.noise_column(worker, x, z, &mut visit);
        let (height, state) = top?;
        // A superflat surface is its top layer, with its one biome.
        if self.flat.is_some() {
            let biome = self
                .source
                .possible_biomes()
                .into_iter()
                .find_map(|name| self.data.biome_id(name))?;
            return Some(SurfaceSample {
                height,
                state,
                water,
                biome,
                snows: false,
            });
        }
        let y = height - 1;
        let position = BlockPos::new(x, y, z);
        let mut resolver = self.source.resolver(
            &self.climate,
            self.router.get(RouterField::Erosion).as_ref(),
        );
        // Use a fresh bounded context: far samples must not grow the chunk/structure caches.
        let mut biome_context = SamplerContext::default();
        let biome = resolver
            .sample(&mut biome_context, self.zoom.quart_at_block(position))
            .ok()?;
        let biome = self.data.biome_id(biome)?;
        let volume = DensityVolume::new([1; 3], [x, y, z], [1; 3]).ok()?;
        let queries = SurfaceQueries {
            pipeline: self,
            temperatures: &mut worker.temperatures,
            biome: Biomes::Resolver(&mut resolver, &mut biome_context),
            uniform_biomes: None,
            grid: None,
            possible_ids: None,
        };
        let sources = MaterialDensitySources::new(
            queries,
            volume,
            self.preliminary.clone(),
            SamplerContext::default(),
        )
        .ok()?;
        let mut material =
            MaterialConditions::<R, _>::new(self.generation(), self.root.clone(), sources);
        let rule = material.add_rule(self.rule.clone()).ok()?;
        // shortcut: distant surfaces omit slope rules and column extensions; nearby chunks provide full terrain.
        material.update_xz(x, z, 0, 0);
        material.update_y(1, below, water.map_or(i32::MIN, |(height, _)| height), y);
        let state = material.try_apply(rule, position).ok()?.unwrap_or(state);
        if let Some(spans) = spans
            && let Some(index) = spans.iter().position(|&(min, max, _)| min <= y && y < max)
            && spans[index].2 != state
        {
            let (min, max, _) = spans[index];
            if min == y {
                spans[index].2 = state;
            } else {
                spans[index].1 = y;
                spans.insert(index, (y, max, state));
            }
        }
        drop(material);
        let mut sample = SurfaceSample {
            height,
            state,
            water,
            biome,
            snows: false,
        };
        sample.snows = self.snows_on(worker, &sample, x, z);
        Some(sample)
    }
    fn lod_grid(
        &self,
        worker: &mut WorkerState,
        x: i32,
        z: i32,
        width: i32,
        side: usize,
        approximate: bool,
    ) -> Result<Vec<LodColumn>, GeneratorError> {
        if width <= 0 || side == 0 || side > 64 {
            return Err(resource("far sample dimensions"));
        }
        // A superflat world's columns are its layers: the surface sample, and its spans.
        if self.flat.is_some() {
            let mut columns = Vec::with_capacity(side * side);
            for dz in 0..side {
                for dx in 0..side {
                    let (wx, wz) = (x + dx as i32 * width, z + dz as i32 * width);
                    let mut spans = Vec::new();
                    let sample =
                        SeededPipeline::surface_sample(self, worker, wx, wz, Some(&mut spans));
                    columns.push((sample, spans));
                }
            }
            return Ok(columns);
        }
        let mut geometry = Vec::with_capacity(side * side);
        // The coarse and band passes below share the 2D (x/z-only) parts.
        let mut context = if approximate {
            SamplerContext::sparse().with_planes()
        } else {
            SamplerContext::sparse()
        };
        let (min, height) = (self.settings.noise_min_y, self.settings.noise_height);
        let step_xz = width.max(4);
        let ox = x.div_euclid(4) * 4;
        let oz = z.div_euclid(4) * 4;
        let nx = ((x - ox + (side as i32 - 1) * width + step_xz - 1) / step_xz) + 1;
        let nz = ((z - oz + (side as i32 - 1) * width + step_xz - 1) / step_xz) + 1;
        // Reduced far detail: how many blocks down surface rules paint a far
        // column. Vanilla's rules reach eight blocks (dirt under grass, sand
        // under a beach, powder snow over a peak), but a tile this wide draws
        // at most a block or two of each column's vertical face, so painting
        // the six below it is work no view resolves. Depth 1 is always painted,
        // so the surface the tile shows -- its height, its top state, its
        // biome -- is exactly what Full detail gives; only the interior of a
        // span, seen on a cliff, loses its vanilla material. Narrow tiles keep
        // all eight: their faces are tall enough in view to show them.
        let material_depth = if approximate && width >= 16 { 2 } else { 8 };
        // Approximate: cells many blocks wide keep their interpolated shape on
        // a coarser vertical lattice, for a fraction of the density work.
        let step_y = match width {
            _ if !approximate => 8,
            ..32 => 8,
            32..128 => 16,
            _ => 32,
        };
        let final_density = self.router.get(RouterField::FinalDensity);
        // Approximate: far tiles show the surface, so find its band on a
        // coarse lattice (its points are the fine lattice's), then sample the
        // fine lattice only inside it. Most of a tall world's column is sky or
        // deep rock. Parts thinner than the coarse step above an air sample
        // (floating islands, overhang lips) can be missed; below the band, a
        // column is one span of the default block.
        let (band_min, band_max) = if approximate {
            const COARSE: i32 = 64;
            let coarse_layers = (height + COARSE - 1) / COARSE + 1;
            let coarse = DensityVolume::new(
                [nx, coarse_layers, nz],
                [ox, min, oz],
                [step_xz, COARSE, step_xz],
            )
            .map_err(stage("far density"))?;
            let mut coarse_densities = vec![0.; coarse.size()];
            final_density
                .sample_volume(&mut context, &mut coarse_densities, coarse)
                .map_err(stage("far density"))?;
            let (mut lowest, mut highest) = (i32::MAX, i32::MIN);
            for iz in 0..nz as usize {
                for ix in 0..nx as usize {
                    let solid = (0..coarse_layers as usize)
                        .rev()
                        .find(|&iy| coarse_densities[coarse.index([ix, iy, iz]).unwrap()] > 0.);
                    if let Some(iy) = solid {
                        let y = min + iy as i32 * COARSE;
                        lowest = lowest.min(y - COARSE);
                        highest = highest.max(y + 2 * COARSE);
                    }
                }
            }
            if lowest > highest {
                (min, min + height)
            } else {
                let lowest = lowest.max(min);
                (
                    min + (lowest - min) / step_y * step_y,
                    highest
                        .max(self.settings.sea_level + COARSE)
                        .min(min + height),
                )
            }
        } else {
            (min, min + height)
        };
        let ny = (band_max - band_min + step_y - 1) / step_y + 1;
        let volume =
            DensityVolume::new([nx, ny, nz], [ox, band_min, oz], [step_xz, step_y, step_xz])
                .map_err(stage("far density"))?;
        let mut densities = vec![0.; volume.size()];
        final_density
            .sample_volume(&mut context, &mut densities, volume)
            .map_err(stage("far density"))?;
        let aquifer = DisabledAquifer::new(
            self.picker,
            self.data.registry.default_state("minecraft:air").unwrap(),
        );
        // Interpolate the supplied lattice, never the physical bounding volume.
        let value = |wx: i32, iy: usize, wz: i32| {
            let rx = (wx - ox) as f32 / step_xz as f32;
            let rz = (wz - oz) as f32 / step_xz as f32;
            let ix = rx.floor() as usize;
            let iz = rz.floor() as usize;
            let at = |dx: usize, dz: usize| {
                densities[volume
                    .index([
                        (ix + dx).min(nx as usize - 1),
                        iy,
                        (iz + dz).min(nz as usize - 1),
                    ])
                    .unwrap()]
            };
            let mix = |a: f32, b: f32, t: f32| a + (b - a) * t;
            mix(
                mix(at(0, 0), at(1, 0), rx - ix as f32),
                mix(at(0, 1), at(1, 1), rx - ix as f32),
                rz - iz as f32,
            )
        };
        // Columns between lattice points whose corners stand far apart in height are sampled on
        // their own: the chunk generator evaluates the parts of the graph outside `interpolated`
        // at each block, so a step there (a cliff, a mod's wall) blended across a lattice 4 blocks
        // wide drew up to 3 columns of terrain that chunks don't have, or left out ones they do.
        // Sampling every column instead cost a hundred times as much (`lod_grid_bench`, level 0:
        // 2.6 ms a tile against 261); this costs only where the corners differ, and only in the
        // layers between the lowest and highest corner's surface, where the step can be.
        let lattice_top = |ix: usize, iz: usize| {
            (0..ny as usize)
                .rev()
                .find(|&iy| densities[volume.index([ix, iy, iz]).unwrap()] > 0.)
                .map_or(i32::MIN, |iy| iy as i32 * step_y)
        };
        let tops: Vec<i32> = (0..nz as usize)
            .flat_map(|iz| (0..nx as usize).map(move |ix| (ix, iz)))
            .map(|(ix, iz)| lattice_top(ix, iz))
            .collect();
        // The lattice layers to sample on their own, if any.
        let steep = |wx: i32, wz: i32| -> Option<(usize, usize)> {
            if (wx - ox) % step_xz == 0 && (wz - oz) % step_xz == 0 {
                return None;
            }
            let ix = ((wx - ox) / step_xz) as usize;
            let iz = ((wz - oz) / step_xz) as usize;
            let corner = |dx: usize, dz: usize| {
                tops[(iz + dz).min(nz as usize - 1) * nx as usize + (ix + dx).min(nx as usize - 1)]
            };
            let corners = [corner(0, 0), corner(1, 0), corner(0, 1), corner(1, 1)];
            let (low, high) = (
                *corners.iter().min().unwrap(),
                *corners.iter().max().unwrap(),
            );
            // Tops sit on the lattice, so a step of two layers (16 blocks) already shows.
            if i64::from(high) - i64::from(low) < i64::from(2 * step_y) {
                return None;
            }
            // The column's surface lies between the lowest corner's top layer and the layer above
            // the highest one's: the layers whose values place it.
            let layer = |top: i32| (top.max(0) / step_y) as usize;
            let last = ny as usize - 1;
            Some((layer(low), (layer(high) + 1).min(last)))
        };
        let mut own = vec![0.; ny as usize];
        let mut profile = vec![0.; ny as usize];
        let mut resolver = self.source.resolver(
            &self.climate,
            self.router.get(RouterField::Erosion).as_ref(),
        );
        let mut biome_context = SamplerContext::cached();
        let mut biome_memo = BiomeMemo {
            biomes: FxHashMap::default(),
            // Columns `width` blocks apart are width / 4 quarts apart; cells
            // stop at 64 blocks (wider ones moved a third of level 6's biomes).
            cell: if approximate && width >= 4 {
                width.min(16)
            } else {
                0
            },
        };
        for dz in 0..side {
            for dx in 0..side {
                let (wx, wz) = (x + dx as i32 * width, z + dz as i32 * width);
                let mut top = None;
                let mut water = None;
                let mut below = 0;
                let mut complete = false;
                let mut spans: Vec<(i32, i32, BlockStateId)> = Vec::new();
                for (iy, density) in profile.iter_mut().enumerate() {
                    *density = value(wx, iy, wz);
                }
                if let Some((lo, hi)) = steep(wx, wz) {
                    let layers = hi - lo + 1;
                    let column = DensityVolume::new(
                        [1, layers as i32, 1],
                        [wx, band_min + lo as i32 * step_y, wz],
                        [1, step_y, 1],
                    )
                    .map_err(stage("far density"))?;
                    final_density
                        .sample_volume(&mut context, &mut own[..layers], column)
                        .map_err(stage("far density"))?;
                    profile[lo..=hi].copy_from_slice(&own[..layers]);
                }
                for y in (band_min..band_max).rev() {
                    let iy = ((y - band_min) / step_y) as usize;
                    let alpha = ((y - band_min) % step_y) as f32 / step_y as f32;
                    let density = profile[iy] + (profile[iy + 1] - profile[iy]) * alpha;
                    let state = aquifer
                        .compute_substance([wx, y, wz], f64::from(density))
                        .unwrap_or(self.settings.default_block);
                    let properties = self.data.states.get(state);
                    if !properties.is_air() {
                        if let Some((min, _, old)) = spans.last_mut()
                            && *min == y + 1
                            && *old == state
                        {
                            *min = y;
                        } else {
                            spans.push((y, y + 1, state));
                        }
                    }
                    if !complete {
                        if properties.is_air() || properties.has_fluid() {
                            if top.is_some() {
                                complete = true;
                            } else if properties.has_fluid() {
                                water.get_or_insert((y + 1, state));
                            } else {
                                water = None;
                            }
                        } else {
                            top.get_or_insert((y + 1, state));
                            below += 1;
                        }
                    }
                }
                if band_min > min {
                    let fill = self.settings.default_block;
                    if top.is_some() && !complete {
                        below += band_min - min;
                    }
                    match spans.last_mut() {
                        Some((low, _, state)) if *low == band_min && *state == fill => *low = min,
                        _ => spans.push((min, band_min, fill)),
                    }
                }
                // Void cells still need a biome: the End's small islands are
                // features over the void, and their biome is 2D there.
                let biome = if let Some((height, _)) = top {
                    memo_biome(
                        &self.data,
                        &mut resolver,
                        &mut biome_context,
                        &mut biome_memo,
                        self.zoom.quart_at_block(BlockPos::new(wx, height - 1, wz)),
                    )
                    .map_err(stage("far biome"))?
                } else {
                    BiomeId(0)
                };
                geometry.push((top, water, below, spans, biome));
            }
        }
        if geometry.iter().all(|column| column.0.is_none()) {
            return Ok(geometry
                .into_iter()
                .map(|(_, _, _, spans, _)| (None, spans))
                .collect());
        }
        let volume =
            DensityVolume::new([1; 3], [x, 0, z], [1; 3]).map_err(stage("far material"))?;
        let queries = SurfaceQueries {
            pipeline: self,
            temperatures: &mut worker.temperatures,
            biome: Biomes::Memo(&mut resolver, &mut biome_context, &mut biome_memo),
            uniform_biomes: None,
            grid: None,
            possible_ids: None,
        };
        let sources = MaterialDensitySources::new(
            queries,
            volume,
            self.preliminary.clone(),
            SamplerContext::cached(),
        )
        .map_err(stage("far material"))?;
        let mut material =
            MaterialConditions::<R, _>::new(self.generation(), self.root.clone(), sources);
        let rule = material
            .add_rule(self.rule.clone())
            .map_err(stage("far material"))?;
        let mut result = Vec::with_capacity(side * side);
        for (index, (top, water, below, mut spans, biome)) in geometry.into_iter().enumerate() {
            let (wx, wz) = (
                x + (index % side) as i32 * width,
                z + (index / side) as i32 * width,
            );
            let Some((height, mut state)) = top else {
                result.push((None, spans));
                continue;
            };
            material.update_xz(wx, wz, 0, 0);
            for depth in 1..=below.min(material_depth) {
                let y = height - depth;
                material.update_y(
                    depth,
                    below - depth + 1,
                    water.map_or(i32::MIN, |(height, _)| height),
                    y,
                );
                let Some(index) = spans.iter().position(|&(min, max, _)| min <= y && y < max)
                else {
                    continue;
                };
                let (min, max, old) = spans[index];
                let painted = material
                    .try_apply(rule, BlockPos::new(wx, y, wz))
                    .map_err(stage("far material"))?
                    .unwrap_or(old);
                if depth == 1 {
                    state = painted;
                }
                if old == painted {
                    continue;
                }
                let mut replacement = Vec::with_capacity(3);
                if y + 1 < max {
                    replacement.push((y + 1, max, old));
                }
                replacement.push((y, y + 1, painted));
                if min < y {
                    replacement.push((min, y, old));
                }
                spans.splice(index..=index, replacement);
            }
            result.push((
                Some(SurfaceSample {
                    height,
                    state,
                    water,
                    biome,
                    snows: false,
                }),
                spans,
            ));
        }
        drop(material);
        for (index, (sample, _)) in result.iter_mut().enumerate() {
            if let Some(sample) = sample {
                let wx = x + (index % side) as i32 * width;
                let wz = z + (index / side) as i32 * width;
                sample.snows = self.snows_on(worker, sample, wx, wz);
            }
        }
        Ok(result)
    }
    fn noise_biomes(&self, worker: &mut WorkerState, quarts: &[[i32; 3]]) -> Vec<Option<String>> {
        let mut resolver = self.source.resolver(
            &self.climate,
            self.router.get(RouterField::Erosion).as_ref(),
        );
        quarts
            .iter()
            .map(|&quart| {
                resolver
                    .sample(&mut worker.carver_context, quart)
                    .ok()
                    .map(str::to_owned)
            })
            .collect()
    }
    fn jigsaw_pieces(
        &self,
        worker: &mut WorkerState,
        query: &JigsawQuery<'_>,
    ) -> Option<JigsawPieces> {
        // JigsawPlacement.generateJigsaw: addPieces with no heightmap
        // projection, MaxDistance(128), no aliases, no padding and
        // waterlogging applied. The pieces draw from the GenerationContext's
        // random, seeded from the level seed and the position's chunk, not
        // from the level random.
        let structures = self.placement_structures()?;
        let mut random = horizon_core::random::WorldgenRandom::new(LegacyRandom::new(0));
        random.set_large_feature_seed(self.seed, query.position[0] >> 4, query.position[2] >> 4);
        let aliases = BTreeMap::new();
        let config = super::structure::jigsaw::JigsawConfig {
            start_pool: query.pool,
            start_jigsaw: Some(query.target),
            max_depth: query.max_depth,
            use_expansion_hack: false,
            project_to: None,
            max_distance: [128, 128],
            aliases: &aliases,
            padding: [0, 0],
            waterlogging: true,
        };
        let (_, pieces) = super::structure::jigsaw::assemble(
            &config,
            &mut StructureQueries {
                pipeline: self,
                worker,
                valid: BTreeSet::new(),
            },
            &structures.registry.pools,
            &structures.resources,
            &structures.bindings,
            &mut random,
            query.position,
        )?;
        Some(JigsawPieces {
            pieces,
            resources: structures.resources.clone(),
        })
    }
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
mod mod_density_tests;
#[cfg(test)]
mod mod_feature_tests;
#[cfg(test)]
mod region_tests;
#[cfg(test)]
mod sibling_tests;
#[cfg(test)]
mod tests {
    use super::super::biome_chunk::BiomeRegion;
    use super::super::biome_chunks::CACHE_LIMIT;
    use super::super::live::LiveFeatures;
    use super::*;
    use std::collections::HashMap;
    #[test]
    fn out_from_origin_preserves_order_and_handles_extreme_positive_steps() {
        assert_eq!(out_from_origin(4, 0, 8, 2), [4, 6, 2, 8, 0]);
        assert_eq!(out_from_origin(0, 0, 8, 3), [0, 3, 6]);
        assert_eq!(out_from_origin(8, 0, 8, 3), [8, 5, 2]);
        for (lower, upper) in [(-63, 320), (1, 256)] {
            for origin in [i32::MIN, 64, i32::MAX] {
                assert_eq!(
                    out_from_origin(origin, lower, upper, i32::MAX),
                    [origin.clamp(lower, upper)]
                );
            }
        }
        assert_eq!(
            out_from_origin(0, i32::MIN, i32::MAX, i32::MAX),
            [0, i32::MAX, -i32::MAX]
        );
        assert!(std::panic::catch_unwind(|| out_from_origin(0, 0, 8, 0)).is_err());
        assert!(std::panic::catch_unwind(|| out_from_origin(0, 8, 0, 1)).is_err());
    }

    #[test]
    fn settings_default_states_read_the_26_3_block_state_form() {
        let facts = br#"{"states": [
            ["minecraft:stone", false, false, "x", "minecraft:stone"],
            ["minecraft:jigsaw", false, false, "x", {"id": "minecraft:jigsaw", "properties": {"orientation": "north_up"}}],
            ["minecraft:jigsaw", false, false, "x", {"id": "minecraft:jigsaw", "properties": {"orientation": "down_north"}}]
        ], "defaults": {"minecraft:stone": 0, "minecraft:jigsaw": 1}}"#;
        let (registry, _) = BlockRegistry::from_facts_json_bytes(facts).unwrap();
        let codec =
            crate::registry::BlockStateJsonCodec::new(&registry, Default::default()).unwrap();
        let read = |raw: Value| state(&codec, &raw).map(|id| id.0);
        assert_eq!(read(Value::from("minecraft:stone")).unwrap(), 0);
        assert_eq!(
            read(serde_json::json!({"id": "minecraft:jigsaw", "properties": {"orientation": "down_north"}}))
                .unwrap(),
            2
        );
        assert_eq!(
            read(serde_json::json!({"id": "minecraft:jigsaw"})).unwrap(),
            1
        );
        assert!(read(serde_json::json!({"properties": {}})).is_err());
    }
    #[test]
    fn pack_tags_join_the_prepared_ones_and_broken_ones_are_dropped() {
        let raw = BTreeMap::from([(
            "minecraft:hill".to_owned(),
            r#"{"values":["minecraft:a"]}"#.to_owned(),
        )]);
        let known = |id: &str| id != "minecraft:gone";
        let mut ov = WorldgenOverrides::default();
        ov.add_tag(
            "biome_tags",
            "minecraft:hill",
            "file/p",
            r#"{"values":["minecraft:b"]}"#.into(),
        );
        ov.add_tag(
            "biome_tags",
            "p:broken",
            "file/p",
            r#"{"values":["minecraft:gone"]}"#.into(),
        );
        let mut dropped = Vec::new();
        let tags = build_tags(&raw, &ov, "biome_tags", &mut dropped, known).unwrap();
        assert_eq!(tags["minecraft:hill"], ["minecraft:a", "minecraft:b"]);
        assert!(!tags.contains_key("p:broken"));
        assert_eq!(dropped.len(), 1, "{dropped:?}");
        assert!(dropped[0].contains("p:broken"));
        // Without packs the prepared tags must all resolve.
        let broken = BTreeMap::from([(
            "p:broken".to_owned(),
            r#"{"values":["minecraft:gone"]}"#.to_owned(),
        )]);
        let none = WorldgenOverrides::default();
        assert!(build_tags(&broken, &none, "biome_tags", &mut dropped, known).is_err());
    }
    #[test]
    fn colliding_pack_biome_tags_resolve_without_losing_missing_references() {
        let mut ov = WorldgenOverrides::default();
        let mut references = Vec::new();
        // `an` and `c0` have the same Java hash. Eleven distinct combinations
        // force a tree bin both for the tags and for the parent's dependencies.
        for mask in 0..11 {
            let suffix: String = (0..4)
                .map(|bit| if mask & (1 << bit) == 0 { "an" } else { "c0" })
                .collect();
            let id = format!("p:{suffix}");
            ov.add_tag(
                "biome_tags",
                &id,
                "file/p",
                format!(r#"{{"values":["p:biome{mask}"]}}"#),
            );
            references.push(format!("#{id}"));
        }
        ov.add_tag(
            "biome_tags",
            "p:all",
            "file/p",
            serde_json::json!({"values": references}).to_string(),
        );
        ov.add_tag(
            "biome_tags",
            "p:broken",
            "file/p",
            r##"{"values":["#p:missing"]}"##.into(),
        );
        let mut dropped = Vec::new();
        let tags = build_tags(&BTreeMap::new(), &ov, "biome_tags", &mut dropped, |_| true).unwrap();
        let expected: Vec<_> = (0..11).map(|i| format!("p:biome{i}")).collect();
        assert_eq!(tags["p:all"], expected);
        assert!(!tags.contains_key("p:broken"));
        assert_eq!(dropped.len(), 1);
        assert!(dropped[0].contains("p:missing"));
    }
    /// A pack's filter may hide a tag another one names: that one is dropped, and the world loads.
    #[test]
    fn a_tag_naming_one_a_pack_hides_is_dropped() {
        let raw = BTreeMap::from([
            ("c:stones".to_owned(), r#"{"values":["a"]}"#.to_owned()),
            (
                "p:uses".to_owned(),
                r##"{"values":["#c:stones"]}"##.to_owned(),
            ),
            ("p:own".to_owned(), r#"{"values":["a"]}"#.to_owned()),
        ]);
        let meta = serde_json::json!({"filter": {"block": [{"namespace": "c"}]}});
        let filter = crate::pack_filter::PackFilter::from_meta("file/p", &meta).unwrap();
        let mut ov = WorldgenOverrides::default();
        ov.hide_mod_terrain(&filter, "block_tags", raw.keys());
        let mut dropped = Vec::new();
        let raw = ov.apply("block_tags", raw);
        let tags = build_tags(&raw, &ov, "block_tags", &mut dropped, |_| true).unwrap();
        assert_eq!(tags.keys().collect::<Vec<_>>(), ["p:own"]);
        assert_eq!(dropped.len(), 1, "{dropped:?}");
    }
    #[test]
    fn malformed_pack_block_tag_layers_are_skipped_without_clearing_valid_ones() {
        let raw = BTreeMap::from([
            (
                "minecraft:valid".to_owned(),
                r#"{"values":["minecraft:a"]}"#.to_owned(),
            ),
            (
                "minecraft:target".to_owned(),
                r#"{"values":["minecraft:x"]}"#.to_owned(),
            ),
        ]);
        let known = |id: &str| id != "minecraft:gone";
        let mut ov = WorldgenOverrides::default();
        ov.add_tag(
            "block_tags",
            "minecraft:valid",
            "file/p",
            r#"{"values":["minecraft:b"]}"#.into(),
        );
        ov.add_tag(
            "block_tags",
            "minecraft:target",
            "file/p",
            r#"{"replace":true,"values":[false]}"#.into(),
        );
        ov.add_tag(
            "block_tags",
            "p:broken",
            "file/p",
            r#"{"values":["minecraft:gone"]}"#.into(),
        );
        let mut dropped = Vec::new();
        let tags = build_tags(&raw, &ov, "block_tags", &mut dropped, known).unwrap();
        assert_eq!(tags["minecraft:valid"], ["minecraft:a", "minecraft:b"]);
        // The skipped replace layer cleared nothing.
        assert_eq!(tags["minecraft:target"], ["minecraft:x"]);
        // The unresolved tag is omitted on its own; its siblings built.
        assert!(!tags.contains_key("p:broken"));
        assert_eq!(dropped.len(), 2, "{dropped:?}");
        assert!(
            dropped
                .iter()
                .any(|w| w.contains("file/p") && w.contains("minecraft:target")),
            "{dropped:?}"
        );
        assert!(
            dropped.iter().any(|w| w.contains("p:broken")),
            "{dropped:?}"
        );
    }
    #[test]
    fn malformed_prepared_biome_tags_are_skipped_and_valid_ones_still_load() {
        let raw = BTreeMap::from([
            (
                "minecraft:valid".to_owned(),
                r#"{"values":["minecraft:a"]}"#.to_owned(),
            ),
            // Not JSON at all: skipped, and no tag is left behind.
            ("minecraft:broken_json".to_owned(), "{".to_owned()),
            // Valid JSON whose file codec rejects it: skipped, leaving the
            // empty tag the loader created before decoding.
            (
                "minecraft:broken_codec".to_owned(),
                r#"{"values":[false]}"#.to_owned(),
            ),
        ]);
        let none = WorldgenOverrides::default();
        let mut dropped = Vec::new();
        let tags = build_tags(&raw, &none, "biome_tags", &mut dropped, |_| true).unwrap();
        assert_eq!(tags["minecraft:valid"], ["minecraft:a"]);
        assert!(!tags.contains_key("minecraft:broken_json"), "{tags:?}");
        assert!(tags["minecraft:broken_codec"].is_empty(), "{tags:?}");
        assert_eq!(dropped.len(), 2, "{dropped:?}");
        for id in ["minecraft:broken_json", "minecraft:broken_codec"] {
            assert!(
                dropped
                    .iter()
                    .any(|w| w.contains(id) && w.contains("vanilla")),
                "{dropped:?}"
            );
        }
        // A skipped file a sibling tag requires still trips the no-packs
        // unresolved check, naming the tag that cannot resolve.
        let referencing = BTreeMap::from([
            (
                "minecraft:uses".to_owned(),
                r##"{"values":["#minecraft:broken_json"]}"##.to_owned(),
            ),
            ("minecraft:broken_json".to_owned(), "{".to_owned()),
        ]);
        let error = build_tags(&referencing, &none, "biome_tags", &mut Vec::new(), |_| true)
            .unwrap_err()
            .to_string();
        assert!(error.contains("unresolved tag entries"), "{error}");
        assert!(error.contains("minecraft:uses"), "{error}");
    }
    #[test]
    fn malformed_pack_biome_tag_layers_are_skipped_without_clearing_valid_ones() {
        let raw = BTreeMap::from([
            (
                "minecraft:valid".to_owned(),
                r#"{"values":["minecraft:a"]}"#.to_owned(),
            ),
            (
                "minecraft:target".to_owned(),
                r#"{"values":["minecraft:x"]}"#.to_owned(),
            ),
        ]);
        let mut ov = WorldgenOverrides::default();
        ov.add_tag(
            "biome_tags",
            "minecraft:valid",
            "file/p",
            r#"{"values":["minecraft:b"]}"#.into(),
        );
        ov.add_tag(
            "biome_tags",
            "minecraft:target",
            "file/p",
            r#"{"replace":true,"values":[false]}"#.into(),
        );
        ov.add_tag("biome_tags", "p:broken_json", "file/p", "{".into());
        let mut dropped = Vec::new();
        let tags = build_tags(&raw, &ov, "biome_tags", &mut dropped, |_| true).unwrap();
        assert_eq!(tags["minecraft:valid"], ["minecraft:a", "minecraft:b"]);
        // The skipped replace layer cleared nothing.
        assert_eq!(tags["minecraft:target"], ["minecraft:x"]);
        assert!(!tags.contains_key("p:broken_json"), "{tags:?}");
        assert_eq!(dropped.len(), 2, "{dropped:?}");
        for id in ["minecraft:target", "p:broken_json"] {
            assert!(
                dropped
                    .iter()
                    .any(|w| w.contains(id) && w.contains("file/p")),
                "{dropped:?}"
            );
        }
    }

    /// A worldgen fluid tag binds against every registered fluid, not the five
    /// vanilla ids: a registered mod fluid (source and flowing) survives
    /// `GeneratorData` loading intact, an unregistered id is dropped with the
    /// tag builder's warning, and vanilla fluids still resolve.
    #[test]
    fn a_worldgen_fluid_tag_binds_against_registered_fluids() {
        crate::fluid::register_mod_fluid(crate::fluid::ModFluidType {
            id: "fluidtag:oil".into(),
            flowing_id: "fluidtag:flowing_oil".into(),
            bucket: None,
            rules: crate::fluid::ModFluidRules {
                tick_delay: 5,
                drop_off: 1,
                slope_find_distance: 4,
                converts_to_source: true,
            },
        })
        .expect("register test mod fluid");

        let dir = TempDirGuard::create("horizon-wg-fluid-tags");
        let block_specs: [(&str, bool, bool); 6] = [
            ("minecraft:air", true, false),
            ("minecraft:stone", false, false),
            ("minecraft:grass_block", false, false),
            ("minecraft:mycelium", false, false),
            ("minecraft:dirt", false, false),
            ("minecraft:bedrock", false, false),
        ];
        let states_json: Vec<Value> = block_specs
            .iter()
            .map(|&(name, air, fluid)| serde_json::json!([name, air, fluid, "x", name]))
            .collect();
        let defaults_json: serde_json::Map<String, Value> = block_specs
            .iter()
            .enumerate()
            .map(|(i, &(name, _, _))| (name.to_owned(), Value::from(i)))
            .collect();
        let facts_bytes = serde_json::to_vec(&serde_json::json!({
            "states": states_json,
            "defaults": defaults_json,
        }))
        .expect("serialize synthetic block facts");
        let (registry, _) =
            BlockRegistry::from_facts_json_bytes(&facts_bytes).expect("build block registry");
        let registry: &'static BlockRegistry = Box::leak(Box::new(registry));

        let flags: Vec<(bool, bool)> = block_specs
            .iter()
            .map(|&(_, air, fluid)| (air, fluid))
            .collect();
        dir.write_json("block_flags.json", &serde_json::json!(flags));
        dir.write_bundle(
            "block_tags.json",
            &[
                (
                    "minecraft:blocks_motion_in_heightmap",
                    serde_json::json!({"values": ["minecraft:stone"]}),
                ),
                (
                    "minecraft:blocks_motion_in_heightmap_no_leaves",
                    serde_json::json!({"values": ["minecraft:stone"]}),
                ),
                (
                    "minecraft:uncarvable",
                    serde_json::json!({"values": ["minecraft:bedrock"]}),
                ),
            ],
        );
        dir.write_bundle("biome_tags.json", &[]);
        dir.write_bundle("conditions.json", &[]);
        dir.write_bundle("carvers.json", &[]);
        dir.write_bundle("noises.json", &[]);
        dir.write_bundle("densities.json", &[]);
        dir.write_bundle("rules.json", &[]);
        dir.write_bundle("settings.json", &[]);
        dir.write_bundle("world_presets.json", &[]);
        dir.write_bundle("features.json", &[]);
        dir.write_bundle("placed_features.json", &[]);
        dir.write_bundle(
            "biomes.json",
            &[(
                "test:one",
                serde_json::json!({
                    "temperature": 0.5,
                    "downfall": 0.5,
                    "has_precipitation": true,
                    "carvers": []
                }),
            )],
        );
        dir.write_bundle(
            "fluid_tags.json",
            &[
                (
                    "test:all_fluids",
                    serde_json::json!({
                        "values": [
                            "minecraft:water",
                            "fluidtag:oil",
                            "fluidtag:flowing_oil"
                        ]
                    }),
                ),
                (
                    "test:gone_fluids",
                    serde_json::json!({"values": ["fluidtag:gone"]}),
                ),
            ],
        );

        // A pack fluid tag makes the builder drop (not fail on) the
        // unregistered entry, leaving the warning this load reports.
        let mut ov = WorldgenOverrides::default();
        ov.add_tag(
            "fluid_tags",
            "test:extra",
            "file/p",
            r#"{"values":["minecraft:lava"]}"#.into(),
        );
        let data =
            GeneratorData::load_with(dir.path(), registry, &ov).expect("load synthetic data");

        let resources = data.feature_resources.as_ref().expect("feature resources");
        assert_eq!(
            resources.fluid_tags["test:all_fluids"],
            ["minecraft:water", "fluidtag:oil", "fluidtag:flowing_oil"]
        );
        assert_eq!(resources.fluid_tags["test:extra"], ["minecraft:lava"]);
        assert!(!resources.fluid_tags.contains_key("test:gone_fluids"));
        assert!(
            data.warnings()
                .iter()
                .any(|w| w.contains("fluid_tags") && w.contains("fluidtag:gone")),
            "{:?}",
            data.warnings()
        );
    }
    /// A pack's level on a generator nobody registered: opening it is an
    /// error for the caller to report, and the noise levels still build.
    #[test]
    #[ignore = "daily"]
    fn a_level_stem_naming_an_unknown_generator_is_an_error() {
        let root = crate::test_prepared::mandatory_prepared_root("worldgen/world_presets.json");
        let registry = Box::leak(Box::new(crate::level::data::load_registry(&root).unwrap()));
        let mut ov = WorldgenOverrides::default();
        ov.set(
            overrides::DIMENSIONS,
            "test:gone",
            r#"{"type":"minecraft:overworld","generator":{"type":"test:gone"}}"#.to_owned(),
        );
        let data = GeneratorData::load_with(&root.join("worldgen"), registry, &ov).unwrap();
        let open = |dimension| {
            OverworldGenerator::for_world(data.clone(), 0, "minecraft:normal", dimension, false)
        };
        let error = open("test:gone").err().expect("no such generator");
        assert!(
            error
                .to_string()
                .contains("test:gone's generator test:gone is neither")
        );
        assert!(open("minecraft:overworld").is_ok());
    }
    #[test]
    #[ignore = "daily"]
    fn a_pack_level_stem_names_taller_noise_which_clamps_to_the_build_height() {
        let root = crate::test_prepared::mandatory_prepared_root("worldgen/world_presets.json");
        let registry = Box::leak(Box::new(crate::level::data::load_registry(&root).unwrap()));
        let dir = root.join("worldgen");
        let vanilla = GeneratorData::load(&dir, registry).unwrap();
        let mut settings: Value =
            serde_json::from_str(&vanilla.settings["minecraft:overworld"]).unwrap();
        settings["noise"]["height"] = 2096.into();
        let preset: Value =
            serde_json::from_str(&vanilla.world_presets["minecraft:normal"]).unwrap();
        let mut stem = preset["dimensions"]["minecraft:overworld"].clone();
        stem["generator"]["settings"] = "horizon:tall".into();
        let mut ov = WorldgenOverrides::default();
        ov.set("settings", "horizon:tall", settings.to_string());
        ov.set(
            overrides::DIMENSIONS,
            "minecraft:overworld",
            stem.to_string(),
        );
        let packed = GeneratorData::load_with(&dir, registry, &ov).unwrap();
        assert!(packed.warnings().is_empty(), "{:?}", packed.warnings());
        let (asked, kept) = OverworldGenerator::new(packed, 0)
            .unwrap()
            .noise_clamped()
            .expect("the pack's noise reaches past the build height");
        assert_eq!((asked.min_y, asked.height), (-64, 2096));
        assert_eq!((kept.min_y, kept.height), (-64, 384));
        let plain = OverworldGenerator::new(vanilla, 0).unwrap();
        assert!(plain.noise_clamped().is_none());
    }
    /// `NoiseBasedChunkGenerator.getBaseHeight` falls back to the level's minimum Y: the
    /// floating islands' noise (from Y 0) in the Overworld's range (from Y -64), with a density
    /// that leaves every column air, answers -64 (#20696).
    #[test]
    #[ignore = "daily"]
    fn an_empty_noise_column_above_the_level_floor_has_the_level_min_y_as_base_height() {
        let root = crate::test_prepared::mandatory_prepared_root("worldgen/world_presets.json");
        let registry = Box::leak(Box::new(crate::level::data::load_registry(&root).unwrap()));
        let data = GeneratorData::load(&root.join("worldgen"), registry).unwrap();
        let preset: Value = serde_json::from_str(&data.world_presets["minecraft:normal"]).unwrap();
        let mut settings: Value =
            serde_json::from_str(&data.settings["minecraft:floating_islands"]).unwrap();
        assert_eq!(settings["noise"]["min_y"], 0);
        settings["noise_router"]["final_density"] = (-1.0).into();
        let pipeline = Arc::new(
            Pipeline::new(
                data,
                12345,
                XoroshiroRandom::new(12345),
                &preset["dimensions"]["minecraft:overworld"]["generator"],
                &settings,
                false,
                Some((-64, 384)),
                None,
            )
            .unwrap(),
        );
        let generator = OverworldGenerator {
            pipeline: pipeline.clone(),
            noise_clamped: None,
            chunk_shaper: None,
        };
        let mut worker = generator.worker();
        for kind in [HeightmapType::WorldSurfaceWg, HeightmapType::OceanFloorWg] {
            assert_eq!(pipeline.base_height(&mut worker.state, 8, 8, kind), -64);
        }
    }
    #[test]
    #[ignore = "daily"]
    fn end_identity_surface_matches_normal_surface_and_rejects_custom_rules() {
        let root = crate::test_prepared::mandatory_prepared_root("worldgen/world_presets.json");
        let registry = Box::leak(Box::new(crate::level::data::load_registry(&root).unwrap()));
        let data = GeneratorData::load(&root.join("worldgen"), registry).unwrap();
        let preset: Value = serde_json::from_str(&data.world_presets["minecraft:normal"]).unwrap();
        let settings: Value = serde_json::from_str(&data.settings["minecraft:end"]).unwrap();
        let mut pipeline = Pipeline::new(
            data.clone(),
            12345,
            LegacyRandom::new(12345),
            &preset["dimensions"]["minecraft:the_end"]["generator"],
            &settings,
            false,
            None,
            None,
        )
        .unwrap();
        let mut worker = OverworldGenerator::for_world(
            data.clone(),
            12345,
            "minecraft:normal",
            "minecraft:the_end",
            false,
        )
        .unwrap()
        .worker();
        // Packed as saves are, which drops the order the blocks joined the palette in.
        let saved = |terrain: &TerrainChunk<_>, section| {
            let tag = terrain.section(section).unwrap().to_nbt().unwrap();
            crate::chunk::PalettedContainer::from_nbt(&tag, 4096, 4)
                .unwrap()
                .to_nbt()
        };
        assert!(pipeline.identity_end_surface(ChunkPos::new(0, 0)));
        for pos in [
            ChunkPos::new(0, 0),
            ChunkPos::new(128, 128),
            ChunkPos::new(-128, 192),
            ChunkPos::new(1_875_000, -1_875_000),
        ] {
            let actual = pipeline.generate(&mut worker.state, pos).unwrap();
            let rule = pipeline.rule.clone();
            // A singleton sequence evaluates the same block rule through the full surface path.
            pipeline.rule = MaterialRule::Sequence(vec![rule.clone()]);
            assert!(!pipeline.identity_end_surface(ChunkPos::new(0, 0)));
            let expected = pipeline.generate(&mut worker.state, pos).unwrap();
            pipeline.rule = rule;
            assert_eq!(
                actual.terrain.generation_stage(),
                expected.terrain.generation_stage()
            );
            for section in 0..actual.terrain.height() as usize / 16 {
                assert_eq!(
                    saved(&actual.terrain, section),
                    saved(&expected.terrain, section)
                );
            }
            for kind in HeightmapType::ALL {
                assert_eq!(
                    actual.terrain.heightmap(kind).map(|m| m.raw_data()),
                    expected.terrain.heightmap(kind).map(|m| m.raw_data())
                );
            }
            assert_eq!(
                actual.terrain.postprocessing(),
                expected.terrain.postprocessing()
            );
            assert_eq!(
                actual.terrain.block_ticks().pack(0),
                expected.terrain.block_ticks().pack(0)
            );
            assert_eq!(
                actual.terrain.fluid_ticks().pack(0),
                expected.terrain.fluid_ticks().pack(0)
            );
            assert_eq!(actual.block_entities, expected.block_entities);
            assert_eq!(actual.entities, expected.entities);
            assert_eq!(actual.structures(), expected.structures());
        }
        assert!(!pipeline.identity_end_surface(ChunkPos::new(i32::MAX, 0)));
        let old_rule = pipeline.rule.clone();
        pipeline.rule = MaterialRule::Block(registry.default_state("minecraft:stone").unwrap());
        assert!(!pipeline.identity_end_surface(ChunkPos::new(0, 0)));
        pipeline.rule = old_rule;
        let old_fluid = pipeline.settings.default_fluid;
        pipeline.settings.default_fluid = registry.default_state("minecraft:stone").unwrap();
        assert!(!pipeline.identity_end_surface(ChunkPos::new(0, 0)));
        pipeline.settings.default_fluid = old_fluid;
        let old_source = std::mem::replace(
            &mut pipeline.source,
            ResolvedBiomeSource::Fixed(super::super::biome_source::FixedBiomeSource {
                biome: "minecraft:the_end".into(),
            }),
        );
        assert!(!pipeline.identity_end_surface(ChunkPos::new(0, 0)));
        pipeline.source = old_source;
        pipeline.aquifer = Some(std::array::from_fn(|_| {
            pipeline.router.get(RouterField::Erosion).clone()
        }));
        assert!(!pipeline.identity_end_surface(ChunkPos::new(0, 0)));
    }

    #[test]
    #[ignore = "daily"]
    fn uniform_surface_biomes_preserve_zoom_and_missing_corner_errors() {
        use super::super::biome_chunk::BiomeChunk;
        use std::convert::Infallible;

        for pos in [
            ChunkPos::new(0, 0),
            ChunkPos::new(-17, 23),
            ChunkPos::new(i32::MIN >> 4, i32::MAX >> 4),
        ] {
            for seed in [0, -1, i64::MIN] {
                for mixed in [false, true] {
                    let mut chunks = Vec::new();
                    for dz in -1..=1 {
                        for dx in -1..=1 {
                            let mut chunk = BiomeChunk::new(
                                ChunkPos::new(pos.x + dx, pos.z + dz),
                                -64,
                                128,
                                BiomeId(7),
                            )
                            .unwrap();
                            chunk
                                .fill(-64, 63, |[x, y, z]| {
                                    Ok::<_, Infallible>(if mixed {
                                        BiomeId(
                                            (x.div_euclid(3) + y.div_euclid(4) + z.div_euclid(2))
                                                .rem_euclid(5)
                                                as u32,
                                        )
                                    } else {
                                        BiomeId(7)
                                    })
                                })
                                .unwrap();
                            chunks.push(chunk);
                        }
                    }
                    let region = BiomeRegion::new(chunks, seed).unwrap();
                    let mut cache = UniformSurfaceBiomes::new(pos, -64, 128);
                    let mut hits = 0;
                    for x in 0..16 {
                        for z in 0..16 {
                            // Include clamped Y, out-of-cache Y, and revisit each
                            // cached proof in the ordinary descending traversal.
                            for y in (-70..70).rev() {
                                let p = BlockPos::new(pos.x * 16 + x, y, pos.z * 16 + z);
                                let shortcut = cache.get(&region, p);
                                hits += usize::from(shortcut.is_some());
                                let actual = shortcut.map_or_else(|| region.biome(p).copied(), Ok);
                                assert_eq!(actual, region.biome(p).copied());
                            }
                        }
                    }
                    if !mixed && pos.x != i32::MIN >> 4 {
                        assert!(hits > 0);
                    }
                }
            }
        }

        // Some unselected corners are missing. Probing them must neither invent
        // an error nor hide the original selected-corner error.
        let pos = ChunkPos::new(0, 0);
        let region =
            BiomeRegion::new(vec![BiomeChunk::new(pos, 0, 16, BiomeId(7)).unwrap()], -1).unwrap();
        let mut cache = UniformSurfaceBiomes::new(pos, 0, 16);
        let mut successes = 0;
        let mut failures = 0;
        for x in -2..18 {
            for z in -2..18 {
                let p = BlockPos::new(x, 7, z);
                let actual = cache
                    .get(&region, p)
                    .map_or_else(|| region.biome(p).copied(), Ok);
                assert_eq!(actual, region.biome(p).copied());
                successes += usize::from(actual.is_ok());
                failures += usize::from(actual.is_err());
            }
        }
        assert!(successes > 0 && failures > 0);
    }

    /// `SurfaceBiomeRegion::new` rejects neighbor chunks whose `(min_y, height)`
    /// differs from the center chunk (as old-world `old_biomes` can produce) or
    /// whose coordinates do not match their 3x3 slot, matching `BiomeRegion::new`.
    /// For accepted neighborhoods, `SurfaceBiomeRegion` and `UniformSurfaceBiomes`
    /// agree with `BiomeRegion` at every quart and block.
    #[test]
    fn surface_biome_region_rejects_mismatched_neighbor_ranges_and_matches_biome_region() {
        use std::convert::Infallible;

        let center = ChunkPos::new(-3, 5);
        let zoom = BiomeZoom::new(obfuscate_seed(42));
        let make_grid = |override_slot: Option<(usize, ChunkPos, i32, i32)>| {
            let mut slots: [Option<Arc<BiomeChunk<BiomeId>>>; 9] = Default::default();
            for (i, slot) in slots.iter_mut().enumerate() {
                let (pos, min_y, height) = match override_slot {
                    Some((target, p, min_y, height)) if target == i => (p, min_y, height),
                    _ => (
                        ChunkPos::new(center.x + (i % 3) as i32 - 1, center.z + (i / 3) as i32 - 1),
                        -64,
                        128,
                    ),
                };
                let mut chunk = BiomeChunk::new(pos, min_y, height, BiomeId(0)).unwrap();
                chunk
                    .fill(min_y, min_y + height - 1, |[qx, qy, qz]| {
                        Ok::<_, Infallible>(BiomeId(
                            (qx.wrapping_mul(3) + qy.wrapping_mul(7) + qz.wrapping_mul(5))
                                .rem_euclid(11) as u32,
                        ))
                    })
                    .unwrap();
                *slot = Some(Arc::new(chunk));
            }
            slots.map(Option::unwrap)
        };

        // Neighbor with different min_y (e.g. pre-1.18 old chunk starting at y = 0).
        let diff_min = make_grid(Some((0, ChunkPos::new(center.x - 1, center.z - 1), 0, 128)));
        assert_eq!(
            SurfaceBiomeRegion::new(center, diff_min, zoom).err(),
            Some(BiomeRegionError::InvalidChunks)
        );

        // Neighbor with different height (same min_y, taller or shorter build height).
        let diff_height = make_grid(Some((5, ChunkPos::new(center.x + 1, center.z), -64, 64)));
        assert_eq!(
            SurfaceBiomeRegion::new(center, diff_height, zoom).err(),
            Some(BiomeRegionError::InvalidChunks)
        );

        // Neighbor with both min_y and height differing (0..256 next to -64..64).
        let old_range = make_grid(Some((8, ChunkPos::new(center.x + 1, center.z + 1), 0, 256)));
        assert_eq!(
            SurfaceBiomeRegion::new(center, old_range, zoom).err(),
            Some(BiomeRegionError::InvalidChunks)
        );

        // Neighbor placed in the wrong slot (duplicate center position).
        let misplaced = make_grid(Some((1, center, -64, 128)));
        assert_eq!(
            SurfaceBiomeRegion::new(center, misplaced, zoom).err(),
            Some(BiomeRegionError::InvalidChunks)
        );

        // Matching 3x3 neighborhood agrees with BiomeRegion and UniformSurfaceBiomes
        // across every quart (including neighbor chunks and clamped Y) and every block.
        let valid = make_grid(None);
        let reference = BiomeRegion::new(
            valid.iter().map(|chunk| (**chunk).clone()).collect(),
            obfuscate_seed(42),
        )
        .unwrap();
        let region = SurfaceBiomeRegion::new(center, valid, zoom).unwrap();
        let mut cache = UniformSurfaceBiomes::new(center, -64, 128);
        for qx in (center.x - 1) * 4..(center.x + 2) * 4 {
            for qz in (center.z - 1) * 4..(center.z + 2) * 4 {
                for qy in -20..20 {
                    assert_eq!(
                        region.noise_biome([qx, qy, qz]),
                        reference.noise_biome([qx, qy, qz]).ok().copied()
                    );
                }
            }
        }
        for x in 0..16 {
            for z in 0..16 {
                for y in (-70..70).rev() {
                    let p = BlockPos::new(center.x * 16 + x, y, center.z * 16 + z);
                    let expected = *reference.biome(p).unwrap();
                    assert_eq!(region.biome(p), Some(expected));
                    let cached = cache.get(&region, p).or_else(|| region.biome(p));
                    assert_eq!(cached, Some(expected));
                }
            }
        }
    }

    /// Reduced far detail paints only the top two blocks of a wide column
    /// (`material_depth`). Vanilla's surface rules reach eight blocks down, so
    /// Full detail layers dirt under grass; a tile 256 blocks across draws at
    /// most a block or two of each column's face, so Reduced leaves the rest as
    /// the default block. The second half of this test samples the same tile at
    /// Full detail to prove the first half is discriminating, not vacuous.
    #[test]
    #[ignore = "daily"]
    fn reduced_far_detail_paints_only_the_top_of_a_wide_column() {
        let root = crate::test_prepared::mandatory_prepared_root("worldgen/world_presets.json");
        let registry: &'static BlockRegistry = Box::leak(Box::new(
            crate::level::data::load_registry(&root).expect("registry"),
        ));
        let data = GeneratorData::load(&root.join("worldgen"), registry).expect("worldgen data");
        let generator = OverworldGenerator::without_structures(data, 1234).expect("generator");
        let mut worker = generator.worker();
        // The block a column holds at `y`, where its spans cover it.
        let at = |spans: &[(i32, i32, BlockStateId)], y: i32| {
            spans
                .iter()
                .find(|&&(low, high, _)| low <= y && y < high)
                .map(|&(_, _, state)| state)
        };
        // Two depths inside the eight vanilla rules reach, both below the two
        // Reduced keeps. Only columns whose spans cover both are compared, so a
        // cave or an overhang between them is never read as a painted layer.
        let layered = |grid: &[LodColumn]| {
            let mut compared = 0;
            let mut differing = 0;
            for (surface, spans) in grid {
                let Some(surface) = surface else { continue };
                let (Some(shallow), Some(deep)) =
                    (at(spans, surface.height - 4), at(spans, surface.height - 8))
                else {
                    continue;
                };
                compared += 1;
                differing += usize::from(shallow != deep);
            }
            (compared, differing)
        };
        // 16 columns 16 blocks apart: a level 4 tile, which the gate covers.
        let (compared, differing) = layered(&worker.lod_grid(0, 0, 16, 16, true).expect("reduced"));
        assert!(compared > 64, "only {compared} columns to compare");
        assert_eq!(
            differing, 0,
            "{differing} of {compared} reduced columns still carry a painted layer below depth 2"
        );
        let (compared, differing) = layered(&worker.lod_grid(0, 0, 16, 16, false).expect("full"));
        assert!(compared > 64, "only {compared} columns to compare");
        assert!(
            differing > 0,
            "Full detail painted no layer below depth 2 either, so the check above proves nothing"
        );
    }
    #[test]
    #[ignore = "daily"]
    fn far_surface_matches_undecorated_land_and_keeps_end_void() {
        let root = crate::test_prepared::mandatory_prepared_root("worldgen/world_presets.json");
        let registry: &'static BlockRegistry = Box::leak(Box::new(
            crate::level::data::load_registry(&root).expect("registry"),
        ));
        let data = GeneratorData::load(&root.join("worldgen"), registry).expect("worldgen data");
        let generator =
            OverworldGenerator::without_structures(data.clone(), 1234).expect("generator");
        let mut worker = generator.worker();
        let sample = worker.surface_sample(0, 0).expect("land");
        let (column_surface, spans) = worker.surface_column(0, 0);
        let column_surface = column_surface.expect("column land");
        assert_eq!(column_surface.height, sample.height);
        assert_eq!(column_surface.state, sample.state);
        assert_eq!(column_surface.water, sample.water);
        assert_eq!(column_surface.biome, sample.biome);
        assert!(spans.iter().all(|&(min, max, state)| {
            min < max && !generator.data().block_states().get(state).is_air()
        }));
        assert!(spans.windows(2).all(|pair| {
            pair[1].1 <= pair[0].0 && (pair[1].1 != pair[0].0 || pair[1].2 != pair[0].2)
        }));
        assert!(spans.iter().any(|&(min, max, state)| {
            min < sample.height && sample.height - 1 < max && state == sample.state
        }));
        assert!(sample.water.is_some_and(|(height, state)| {
            spans
                .iter()
                .any(|&(min, max, block)| min < height && height - 1 < max && block == state)
        }));
        let chunk = worker.generate_proto(ChunkPos::new(0, 0)).expect("terrain");
        assert_eq!(
            sample.water.map_or(sample.height, |(height, _)| height),
            chunk.surface_height(0, 0)
        );
        assert_eq!(sample.state, chunk.block(0, sample.height - 1, 0));
        assert!(
            sample.water.is_some(),
            "fixture includes underwater terrain"
        );
        let started = std::time::Instant::now();
        let mut exact = Vec::new();
        for z in 0..8 {
            for x in 0..8 {
                exact.push(worker.surface_column(-1024 + x * 32, z * 32));
            }
        }
        let dense_time = started.elapsed();
        let started = std::time::Instant::now();
        let direct = worker.lod_grid(-1024, 0, 32, 8, false).unwrap();
        for z in 0..8 {
            for x in 0..8 {
                let wx = -1024 + x * 32;
                let wz = z * 32;
                let (surface, spans) = &direct[(z * 8 + x) as usize];
                let expected = exact[(z * 8 + x) as usize].0;
                if let (Some(surface), Some(expected)) = (surface, expected) {
                    assert!(
                        (surface.height - expected.height).abs() <= 32,
                        "coarse height exceeds its vertical resolution at {wx} {wz}: {} vs {}",
                        surface.height,
                        expected.height
                    );
                    assert!(spans.iter().any(|&(min, max, state)| min < surface.height
                        && surface.height - 1 < max
                        && state == surface.state));
                }
                assert!(spans.iter().all(|&(min, max, _)| min < max));
                assert!(spans.windows(2).all(|pair| pair[1].1 <= pair[0].0));
            }
        }
        eprintln!(
            "64 far columns: dense={dense_time:?}, direct32={:?}",
            started.elapsed()
        );
        let end =
            OverworldGenerator::for_dimension(data, 1234, "minecraft:normal", "minecraft:the_end")
                .expect("End generator");
        let mut worker = end.worker();
        assert!(worker.surface_sample(0, 0).is_some());
        assert!(worker.surface_sample(256, 0).is_none());
        let (surface, spans) = worker.surface_column(256, 0);
        assert!(surface.is_none());
        assert!(spans.is_empty());
        let (surface, spans) = worker
            .lod_grid(256, 0, 32, 1, false)
            .unwrap()
            .pop()
            .unwrap();
        assert!(
            surface.is_none() && spans.is_empty(),
            "direct sampling retains End void"
        );
    }

    #[test]
    #[ignore = "daily"]
    fn local_carver_cache_is_worker_owned_and_eviction_preserves_terrain() {
        let root = crate::test_prepared::mandatory_prepared_root("worldgen/world_presets.json");
        let registry = Box::leak(Box::new(
            crate::level::data::load_registry(&root).expect("registry"),
        ));
        let data = GeneratorData::load(&root.join("worldgen"), registry).unwrap();
        let generator = OverworldGenerator::new(data.clone(), 12345).unwrap();
        let mut first = generator.worker();
        let mut second = generator.worker();
        let pos = ChunkPos::new(0, 0);
        let origins = |worker: &GeneratorWorker| {
            let mut origins: Vec<_> = worker.state.carver_paths.keys().copied().collect();
            origins.sort_unstable();
            origins
        };
        let before = first.generate_proto(pos).unwrap();
        assert!(!first.state.carver_paths.is_empty());
        assert!(second.state.carver_paths.is_empty());
        second.generate_proto(pos).unwrap();
        assert_eq!(origins(&first), origins(&second));
        let expected = origins(&first);
        first.state.carver_paths.clear();
        // Fill unrelated origins to force eviction on the next local miss.
        for x in 0..WORKER_CARVER_LIMIT as i32 {
            first.state.carver_paths.insert((x, 100_000), None);
        }
        let after = first.generate_proto(pos).unwrap();
        assert_eq!(origins(&first), expected);
        for y in -64..320 {
            for z in 0..16 {
                for x in 0..16 {
                    assert_eq!(before.block(x, y, z), after.block(x, y, z));
                    assert_eq!(before.biome_id_at(x, y, z), after.biome_id_at(x, y, z));
                }
            }
        }
        assert!(
            OverworldGenerator::new(data, -1)
                .unwrap()
                .worker()
                .state
                .carver_paths
                .is_empty()
        );
        assert_eq!(origins(&second), expected);
    }

    /// A level whose coordinate map moves every column 4096 blocks along X reads the terrain
    /// height and biome a level without one has 4096 blocks further on.
    #[test]
    #[ignore = "daily"]
    fn a_coordinate_map_moves_where_terrain_and_biomes_are_read() {
        let data = prepared_data();
        #[derive(Debug)]
        struct Shift;
        impl horizon_core::density::CoordinateMap for Shift {
            fn map(&self, x: i32, z: i32) -> [i32; 2] {
                [x + 4096, z]
            }
        }
        let preset: Value =
            serde_json::from_str(data.world_presets.get("minecraft:normal").unwrap()).unwrap();
        let stem = preset["dimensions"]["minecraft:overworld"].clone();
        let flat =
            OverworldGenerator::from_stem(data.clone(), 7, &stem, false, None, None, None, None)
                .expect("flat generator");
        let shifted = OverworldGenerator::from_stem(
            data,
            7,
            &stem,
            false,
            None,
            None,
            Some(Arc::new(Shift)),
            None,
        )
        .expect("mapped generator");
        let (mut flat, mut shifted) = (flat.worker(), shifted.worker());
        for x in [0, 37, 200, -515] {
            for z in [-50, 0, 80] {
                let a = flat
                    .surface_sample(x + 4096, z)
                    .map(|s| (s.height, s.biome));
                let b = shifted.surface_sample(x, z).map(|s| (s.height, s.biome));
                assert_eq!(a, b, "column {x} {z}");
                let quart = [[(x + 4096) >> 2, 16, z >> 2]];
                assert_eq!(
                    flat.noise_biomes(&quart),
                    shifted.noise_biomes(&[[x >> 2, 16, z >> 2]])
                );
            }
        }
    }

    /// The prepared worldgen data. Panics naming the missing bundle when this
    /// checkout has none: its callers are `#[ignore = "daily"]` tests.
    fn prepared_data() -> Arc<GeneratorData> {
        let root = crate::test_prepared::mandatory_prepared_root("worldgen/world_presets.json");
        let registry: &'static BlockRegistry = Box::leak(Box::new(
            crate::level::data::load_registry(&root).expect("registry"),
        ));
        GeneratorData::load(&root.join("worldgen"), registry).expect("worldgen data")
    }

    /// A superflat world decorates with what `adjustGenerationSettings` keeps of its biome
    /// (26.3 bytecode): the lava lakes of `createLakesList` in the lakes step (0 and 1) when
    /// `lakes` is on; the biome's own features with `features` on, but those of the two
    /// structure steps (plains' monster rooms are underground structures); nothing of the
    /// biome when every layer is air, unless the biome is the_void.
    #[test]
    #[ignore = "daily"]
    fn a_superflat_world_keeps_what_adjust_generation_settings_keeps() {
        let data = prepared_data();
        use super::super::generator_decoration::{Decoration, FlatDecoration};
        let plains = ResolvedBiomeSource::Fixed(super::super::biome_source::FixedBiomeSource {
            biome: "minecraft:plains".into(),
        });
        let kept = |layer: &str, features, lakes, name: &str| {
            let void_gen = layer == "minecraft:air";
            let adjust = FlatDecoration::new(features, lakes, void_gen, false);
            let decoration = Decoration::new_with(&data, &plains, Some(adjust))
                .unwrap()
                .expect("decoration");
            decoration.seed(name).map(|(_, index, step)| (index, step))
        };
        let grass = "minecraft:grass_block";
        // The Overworld preset: lakes and features.
        assert_eq!(
            kept(grass, true, true, "minecraft:lake_lava_underground"),
            Some((0, 1))
        );
        assert_eq!(
            kept(grass, true, true, "minecraft:lake_lava_surface"),
            Some((1, 1))
        );
        assert_eq!(
            kept(grass, true, true, "minecraft:trees_plains").map(|s| s.1),
            Some(9)
        );
        assert_eq!(
            kept(grass, true, true, "minecraft:freeze_top_layer").map(|s| s.1),
            Some(10)
        );
        assert_eq!(kept(grass, true, true, "minecraft:monster_room"), None);
        // Lakes alone: no tree, no flower, no ore.
        assert_eq!(
            kept(grass, false, true, "minecraft:lake_lava_surface"),
            Some((1, 1))
        );
        assert_eq!(kept(grass, false, true, "minecraft:trees_plains"), None);
        assert_eq!(kept(grass, false, true, "minecraft:ore_iron_upper"), None);
        // Features alone: plains' own lakes step stays.
        assert_eq!(
            kept(grass, true, false, "minecraft:lake_lava_surface").map(|s| s.1),
            Some(1)
        );
        assert_eq!(
            kept(grass, true, false, "minecraft:ore_iron_upper").map(|s| s.1),
            Some(6)
        );
        // Neither: the steps run for structures, with no feature in them.
        assert_eq!(
            kept(grass, false, false, "minecraft:lake_lava_surface"),
            None
        );
        // Every layer air (`voidGen`) and a biome other than the_void: no biome features.
        assert_eq!(
            kept("minecraft:air", true, false, "minecraft:trees_plains"),
            None
        );
    }

    /// A data pack's level stem with a `minecraft:flat` generator opens as `FlatLevelSource`:
    /// superflat (so `spawnOriginalMobs` places nothing), over its own dimension type's build
    /// range, with no layers (a void) and over a type wholly above the Overworld's noise range.
    #[test]
    #[ignore = "daily"]
    fn a_pack_level_stem_with_a_flat_generator_opens_over_its_dimension_type() {
        let root = test_root();
        let registry: &'static BlockRegistry = Box::leak(Box::new(
            crate::level::data::load_registry(&root).expect("registry"),
        ));
        let mut ov = WorldgenOverrides::default();
        ov.set(
            overrides::DIMENSION_TYPES,
            "test:deep",
            r#"{"min_y":-128,"height":384,"logical_height":384}"#.to_owned(),
        );
        ov.set(
            overrides::DIMENSION_TYPES,
            "test:high",
            r#"{"min_y":512,"height":256,"logical_height":256}"#.to_owned(),
        );
        let flat = |ty: &str, layers: &str| {
            format!(
                r#"{{"type":"{ty}","generator":{{"type":"minecraft:flat","settings":{{"biome":"plains","layers":[{layers}]}}}}}}"#
            )
        };
        let stone = r#"{"block":"stone","height":1}"#;
        ov.set(
            overrides::DIMENSIONS,
            "test:floor",
            flat("test:deep", stone),
        );
        ov.set(overrides::DIMENSIONS, "test:void", flat("test:deep", ""));
        ov.set(overrides::DIMENSIONS, "test:high", flat("test:high", stone));
        let data = GeneratorData::load_with(&root.join("worldgen"), registry, &ov).unwrap();
        let open = |dimension| {
            OverworldGenerator::for_world(data.clone(), 0, "minecraft:normal", dimension, false)
        };
        let floor = open("test:floor").expect("a flat level stem opens");
        assert!(floor.is_flat(), "a flat stem's level is superflat");
        assert_eq!(
            floor.pipeline.level(),
            (-128, 384),
            "the stem's own build range"
        );
        assert!(
            open("test:void").is_ok(),
            "a flat stem with no layers opens"
        );
        let high = open("test:high").expect("a flat stem above the noise range opens");
        assert_eq!(high.pipeline.level(), (512, 256));
        assert!(
            !open("minecraft:overworld").unwrap().is_flat(),
            "the noise Overworld is not superflat"
        );
    }

    /// `FlatLevelGeneratorSettings.CODEC` over a level stem's settings: ids may leave out
    /// `minecraft:`, `lakes`/`features` default to false and the biome to Plains; `layers` is
    /// required, a layer's height is in `0..=4064` and their sum is at most 4064.
    #[test]
    fn flat_stem_settings_read_as_the_codec_reads_them() {
        let read =
            |json: &str| OverworldGenerator::flat_settings_of(&serde_json::from_str(json).unwrap());
        let s = read(
            r#"{"layers":[{"block":"bedrock","height":1},{"block":"minecraft:dirt","height":2}],
                "structure_overrides":"villages"}"#,
        )
        .unwrap();
        assert_eq!(
            s.layers,
            [
                ("minecraft:bedrock".into(), 1),
                ("minecraft:dirt".into(), 2)
            ]
        );
        assert_eq!(s.biome, "minecraft:plains");
        assert_eq!(
            s.structure_overrides,
            Some(vec!["minecraft:villages".into()])
        );
        assert!(!s.lakes && !s.features);
        assert_eq!(
            read(r#"{"layers":[],"biome":"the_void"}"#).unwrap().biome,
            "minecraft:the_void"
        );
        for refused in [
            r#"{}"#,
            r#"{"layers":[{"height":1}]}"#,
            r#"{"layers":[{"block":"stone"}]}"#,
            r#"{"layers":[{"block":"stone","height":-1}]}"#,
            r#"{"layers":[{"block":"stone","height":2147483647}]}"#,
            r#"{"layers":[{"block":"stone","height":4000},{"block":"dirt","height":65}]}"#,
        ] {
            assert!(read(refused).is_err(), "{refused}");
        }
        assert!(read(r#"{"layers":[{"block":"stone","height":4064}]}"#).is_ok());
    }

    /// A superflat Overworld of 331 layers (`bedrock,329*stone,grass_block`, top at Y 267):
    /// `FlatLevelSource.getBaseHeight` reads layer indices up to `getMaxY()` (319) only, so a
    /// structure's base height is Y 256, inside the stone (26.3 bytecode, #20690).
    #[test]
    #[ignore = "daily"]
    fn a_superflat_base_height_reads_layers_up_to_the_top_y_as_an_index() {
        let root = test_root();
        let registry: &'static BlockRegistry = Box::leak(Box::new(
            crate::level::data::load_registry(&root).expect("registry"),
        ));
        let data = GeneratorData::load(&root.join("worldgen"), registry).expect("worldgen data");
        let settings = FlatSettings {
            layers: vec![
                ("minecraft:bedrock".into(), 1),
                ("minecraft:stone".into(), 329),
                ("minecraft:grass_block".into(), 1),
            ],
            biome: "minecraft:plains".into(),
            structure_overrides: None,
            structure_candidates: None,
            features: false,
            lakes: false,
        };
        let pipeline =
            Arc::new(OverworldGenerator::flat_pipeline(data, 0, &settings, true).expect("flat"));
        let mut worker = OverworldGenerator {
            pipeline: pipeline.clone(),
            noise_clamped: None,
            chunk_shaper: None,
        }
        .worker();
        for kind in [HeightmapType::WorldSurfaceWg, HeightmapType::OceanFloorWg] {
            assert_eq!(pipeline.base_height(&mut worker.state, 3, -7, kind), 256);
        }
        // `getBaseColumn` has no cap: the grass on top is still there.
        let column = pipeline.base_column(&mut worker.state, 3, -7, HeightmapType::WorldSurfaceWg);
        assert_eq!(column.iter().rposition(|&opaque| opaque), Some(330));
    }

    /// A superflat world's `*_WG` heightmaps stand primed over its layers when
    /// the terrain stage ends (`FlatLevelSource.buildTerrain` writes through
    /// `ChunkAccess.setBlockState` at `BIOMES`, whose `heightmapsAfter` is the
    /// `*_WG` set), unlike a noise world's, which the section-writing fill
    /// leaves unprimed for the first decoration read. A decoration-stage write
    /// above the layers therefore leaves the `*_WG` maps (but not the final
    /// maps) at the layer top.
    #[test]
    #[ignore = "daily"]
    fn a_superflat_worldgen_heightmaps_are_primed_over_the_layers() {
        let root = test_root();
        let registry: &'static BlockRegistry = Box::leak(Box::new(
            crate::level::data::load_registry(&root).expect("registry"),
        ));
        let data = GeneratorData::load(&root.join("worldgen"), registry).expect("worldgen data");
        let settings = FlatSettings {
            layers: vec![
                ("minecraft:bedrock".into(), 1),
                ("minecraft:stone".into(), 3),
                ("minecraft:grass_block".into(), 1),
            ],
            biome: "minecraft:plains".into(),
            structure_overrides: None,
            structure_candidates: None,
            features: false,
            lakes: false,
        };
        let pipeline =
            Arc::new(OverworldGenerator::flat_pipeline(data, 0, &settings, false).expect("flat"));
        let mut worker = OverworldGenerator {
            pipeline,
            noise_clamped: None,
            chunk_shaper: None,
        }
        .worker();
        let mut chunk = worker
            .generate_proto(ChunkPos::new(0, 0))
            .expect("flat proto chunk generates");
        // Bedrock, three stone and the grass top occupy -64..=-60.
        let top = chunk
            .terrain
            .heightmap(HeightmapType::WorldSurfaceWg)
            .expect("superflat terrain primes the worldgen heightmaps")
            .first_available(0, 0)
            .unwrap();
        assert_eq!(top, -59);
        let stone = registry.default_state("minecraft:stone").unwrap();
        chunk.terrain.set_block_worldgen(0, -59, 0, stone).unwrap();
        assert_eq!(
            chunk
                .terrain
                .heightmap(HeightmapType::WorldSurfaceWg)
                .unwrap()
                .first_available(0, 0)
                .unwrap(),
            -59
        );
        assert_eq!(
            chunk
                .terrain
                .heightmap(HeightmapType::WorldSurface)
                .unwrap()
                .first_available(0, 0)
                .unwrap(),
            -58
        );
    }

    /// A recursive exclusion can visit the same set more than once.
    /// Its ordered scan needs the whole table, even for a single start.
    #[test]
    #[ignore = "daily"]
    fn mutually_excluding_rings_keep_all_candidates() {
        let mut data = prepared_data();
        let raw = Arc::get_mut(&mut data)
            .unwrap()
            .structure_resources
            .as_mut()
            .unwrap();
        let set = |distance: i32, other: &str| {
            serde_json::json!({
                "structures": [{"structure": "minecraft:stronghold", "weight": 1}],
                "placement": {
                    "type": "minecraft:concentric_rings", "distance": distance,
                    "spread": 3, "count": 3, "salt": 0, "preferred_biomes": [],
                    "exclusion_zone": {"other_set": other, "chunk_count": 2}
                }
            })
            .to_string()
        };
        raw.sets = BTreeMap::from([
            ("test:inner".into(), set(32, "test:outer")),
            ("test:outer".into(), set(64, "test:inner")),
        ]);
        let generator = OverworldGenerator::new(data, 1234).expect("generator");
        let mut worker = generator.worker();
        // With no preferred biomes the positions stay at the ring centres.
        let first = ChunkPos::new(-99, -131);
        worker.structure_starts(first);
        let inner = worker
            .ring_positions_while("test:inner", &|| false)
            .expect("all candidates available without another search");
        assert_eq!(inner[0], first);
        assert_eq!(inner[1], ChunkPos::new(124, -16));
        assert_eq!(
            worker
                .ring_positions_while("test:outer", &|| false)
                .unwrap()
                .len(),
            3
        );
    }

    /// Seed 1234's strongholds where vanilla 26.3 puts them
    /// (VanillaStructureStartOracle with HORIZON_RINGS). Each search sampled
    /// its quarts through fresh resolvers, which broke climate ties their own
    /// way: three of the 128 were up to 6 chunks off.
    #[test]
    #[ignore = "daily"]
    fn stronghold_rings_match_vanilla() {
        let data = prepared_data();
        let generator = OverworldGenerator::new(data.clone(), 1234).expect("generator");
        let mut worker = generator.worker();
        // Generating one known stronghold must not force the entire table.
        let first = ChunkPos::new(-100, -125);
        let has_stronghold = |worker: &mut GeneratorWorker| {
            worker
                .structure_starts(first)
                .iter()
                .any(|s| s.name == "minecraft:stronghold")
        };
        assert!(has_stronghold(&mut worker));
        assert!(data.ring_cache.lock().unwrap()[0].1.get().is_none());
        let rings = worker
            .ring_positions("minecraft:strongholds")
            .expect("ring positions");
        assert_eq!(rings.len(), 128);
        for (i, x, z) in [
            (0, -100, -125),
            (1, 131, -12),
            (111, 1190, -560),
            (113, 1305, -112),
        ] {
            assert_eq!(rings[i], ChunkPos::new(x, z), "stronghold {i}");
        }
        worker.forget_structure_starts();
        assert!(has_stronghold(&mut worker));
    }

    /// An eye of ender and `/locate` find the same stronghold before the rings are known as after,
    /// from many places in several worlds, and don't make the whole table for it.
    #[test]
    #[ignore = "daily"]
    fn the_nearest_stronghold_is_the_same_before_the_rings_are_known() {
        const SET: &str = "minecraft:strongholds";
        let names = ["minecraft:stronghold".to_owned()];
        for seed in [1234, 0, -77, 8675309, 4321, i64::MAX] {
            let data = prepared_data();
            let generator = OverworldGenerator::new(data.clone(), seed).expect("generator");
            let mut full = generator.worker();
            let rings = full.ring_positions(SET).expect("ring positions");
            for at in [
                [0, 0],
                [-1500, 900],
                [2600, 2600],
                [9000, -40],
                [-20_000, 11_000],
            ] {
                data.ring_cache.lock().unwrap().clear();
                let generator = OverworldGenerator::new(data.clone(), seed).expect("generator");
                let mut fresh = generator.worker();
                let eye = fresh.nearest_ring_position(SET, at);
                let first = (rings.iter()).min_by_key(|c| {
                    super::super::structure::stronghold::ring_distance(**c, at[0], at[1])
                });
                assert_eq!(eye.as_ref(), first, "seed {seed} from {at:?}");
                assert_eq!(full.nearest_ring_position(SET, at), eye);
                let from = [at[0], 64, at[1]];
                let found = fresh.locate(&names, from, 100);
                assert!(found.is_some());
                assert_eq!(
                    found,
                    full.locate(&names, from, 100),
                    "seed {seed} from {at:?}"
                );
                let shared = data.ring_cache.lock().unwrap();
                assert!(
                    shared.iter().all(|r| r.1.get().is_none()),
                    "the whole table was made"
                );
            }
        }
    }

    /// Seed 8675309's giant ruined portal starts in chunk (-26, 23) and lies
    /// wholly in (-26, 24): its own chunk still holds the start, as vanilla's
    /// getAllStarts does, though no piece reaches it.
    #[test]
    #[ignore = "daily"]
    fn a_chunk_holds_its_starts_whose_pieces_lie_elsewhere() {
        let data = prepared_data();
        let generator = OverworldGenerator::new(data, 8675309).expect("generator");
        let mut worker = generator.worker();
        let proto = worker
            .generate_proto(ChunkPos::new(-26, 23))
            .expect("proto");
        let own: Vec<_> = proto.own_starts().iter().map(|s| s.name.clone()).collect();
        assert!(
            own.iter().any(|n| n == "minecraft:ruined_portal_mountain"),
            "{own:?}"
        );
    }

    /// Chunks no ring search can end near are decided without the rings,
    /// which stay unsearched, and get the starts they get with them.
    #[test]
    #[ignore = "daily"]
    fn chunks_far_from_the_rings_do_not_search_them() {
        let data = prepared_data();
        let generator = OverworldGenerator::new(data.clone(), 4321).expect("generator");
        let mut worker = generator.worker();
        let summary = |worker: &mut GeneratorWorker, c: ChunkPos| -> Vec<(String, i32, i32)> {
            worker
                .structure_starts(c)
                .iter()
                .map(|s| (s.name.clone(), s.chunk.x, s.chunk.z))
                .collect()
        };
        let chunks: Vec<ChunkPos> = (-24..=24)
            .step_by(3)
            .flat_map(|x| (-24..=24).step_by(3).map(move |z| ChunkPos::new(x, z)))
            .collect();
        let before: Vec<_> = chunks.iter().map(|&c| summary(&mut worker, c)).collect();
        assert!(before.iter().any(|s| !s.is_empty()), "no starts to compare");
        let searched = || data.ring_cache.lock().unwrap()[0].1.get().is_some();
        assert!(!searched());
        let rings = worker
            .ring_positions("minecraft:strongholds")
            .expect("ring positions");
        assert_eq!(rings.len(), 128);
        assert!(searched());
        worker.forget_structure_starts();
        let after: Vec<_> = chunks.iter().map(|&c| summary(&mut worker, c)).collect();
        assert_eq!(before, after);
    }

    /// A map's structure search skips a chunk's starts when no wanted structure's start
    /// piece and biome fit there (#8669). Over the candidate chunks of every random-spread
    /// set around the camp TiesB2007's map went looking from, a skipped structure is never
    /// one the chunk's full starts hold, and some are skipped.
    #[test]
    #[ignore = "daily"]
    fn may_start_never_skips_a_start_the_chunk_holds() {
        let data = prepared_data();
        let generator = OverworldGenerator::new(data, -3292718948513116954).expect("generator");
        let mut worker = generator.worker();
        let (mut held, mut skipped) = (0, 0);
        for x in 212..332 {
            for z in -481..-361 {
                let chunk = ChunkPos::new(x, z);
                let checks = worker.may_start_answers(chunk);
                if checks.is_empty() {
                    continue;
                }
                let starts: Vec<String> = (worker.structure_starts(chunk).iter())
                    .map(|s| s.name.clone())
                    .collect();
                for (name, may_start) in checks {
                    if starts.contains(&name) {
                        assert!(
                            may_start,
                            "{name} starts in {chunk:?}, but its check skips it"
                        );
                        held += 1;
                    } else if !may_start {
                        skipped += 1;
                    }
                }
            }
        }
        assert!(held > 0 && skipped > 0, "held {held}, skipped {skipped}");
    }

    /// Generators of one seed and dimension share their ring positions;
    /// another seed or generator gets its own, and old entries go.
    #[test]
    #[ignore = "daily"]
    fn ring_positions_are_shared_by_seed_and_dimension() {
        let data = prepared_data();
        let first = OverworldGenerator::new(data.clone(), 1234).expect("generator");
        let again = OverworldGenerator::new(data.clone(), 1234).expect("generator");
        {
            let cache = data.ring_cache.lock().unwrap();
            assert_eq!(cache.len(), 1);
            // The cache's handle and the two generators'.
            assert_eq!(Arc::strong_count(&cache[0].1), 3);
        }
        drop((first, again));
        let a = data.rings_for(1, &serde_json::json!({ "settings": "a" }));
        assert!(Arc::ptr_eq(
            &a,
            &data.rings_for(1, &serde_json::json!({ "settings": "a" }))
        ));
        assert!(!Arc::ptr_eq(
            &a,
            &data.rings_for(2, &serde_json::json!({ "settings": "a" }))
        ));
        assert!(!Arc::ptr_eq(
            &a,
            &data.rings_for(1, &serde_json::json!({ "settings": "b" }))
        ));
        for seed in 10..10 + RING_CACHE_LIMIT as i64 {
            data.rings_for(seed, &serde_json::json!({ "settings": "a" }));
        }
        assert_eq!(data.ring_cache.lock().unwrap().len(), RING_CACHE_LIMIT);
        assert!(!Arc::ptr_eq(
            &a,
            &data.rings_for(1, &serde_json::json!({ "settings": "a" }))
        ));
    }

    /// Generators of every seed share their biome source's decoration, the
    /// one the world screens' preload built; another dimension gets its own.
    #[test]
    #[ignore = "daily"]
    fn decoration_is_shared_by_biome_source() {
        let data = prepared_data();
        data.prepare_decoration("minecraft:normal", "minecraft:overworld")
            .expect("decoration");
        let built = |i: usize| {
            let cache = data.decorations.lock().unwrap();
            let slot = cache[i].1.get().expect("built").clone();
            slot.expect("decoration").expect("feature resources")
        };
        let prepared = built(0);
        // The cache's handle and ours.
        assert_eq!(Arc::strong_count(&prepared), 2);
        let first = OverworldGenerator::new(data.clone(), 1234).expect("generator");
        let other = OverworldGenerator::new(data.clone(), -7).expect("generator");
        assert_eq!(Arc::strong_count(&prepared), 4);
        assert_eq!(data.decorations.lock().unwrap().len(), 1);
        let nether = OverworldGenerator::for_dimension(
            data.clone(),
            1234,
            "minecraft:normal",
            "minecraft:the_nether",
        )
        .expect("generator");
        assert_eq!(data.decorations.lock().unwrap().len(), 2);
        assert!(!Arc::ptr_eq(&prepared, &built(1)));
        drop((first, other, nether));
        assert_eq!(Arc::strong_count(&prepared), 2);
    }

    #[test]
    fn parameter_reports_quantize_like_vanilla() {
        let report = r#"{"biomes":[{"biome":"minecraft:plains","parameters":{
            "temperature":[-0.45,-0.15],"humidity":[-1.0,-0.35],"continentalness":[-0.11,0.03],
            "erosion":[0.45,0.55],"depth":0.0,"weirdness":[-0.2633,-0.05],"offset":0.0}}]}"#;
        let table: Value =
            serde_json::from_str(&quantize_parameter_report(report).unwrap()).unwrap();
        assert_eq!(
            table,
            serde_json::json!([{"coordinates":[[-4500,-1500],[-10000,-3500],[-1100,300],
                [4500,5500],[0,0],[-2633,-500]],"offset":0,"biome":"minecraft:plains"}])
        );
        assert!(
            quantize_parameter_report(r#"{"biomes":[{"parameters":{"temperature":"x"}}]}"#)
                .is_err()
        );
    }
    #[test]
    fn neighbour_work_cleanup_keeps_active_keys_and_releases_idle_keys() {
        let work = ChunkWork::new();
        let first = work.at((0, 0));
        let held = first.lock().unwrap();
        let same = work.at((0, 0));
        assert!(Arc::ptr_eq(&first, &same));
        assert!(!Arc::ptr_eq(&first, &work.at((1, 0))));
        // Sweep many expired weak entries while a builder and a prospective
        // waiter retain their key. Cleanup must not split their coordination.
        for x in 1..8192 {
            drop(work.at((x, 1)));
        }
        assert!(
            work.0
                .iter()
                .map(|s| s.lock().unwrap().len())
                .sum::<usize>()
                <= 4096
        );
        assert!(Arc::ptr_eq(&same, &work.at((0, 0))));
        let weak = Arc::downgrade(&first);
        drop(held);
        drop((first, same));
        assert!(weak.upgrade().is_none());
        let next = work.at((0, 0));
        assert_eq!(Arc::strong_count(&next), 1);
    }

    /// Emptying the shared caches (every worker idle) changes no chunk: the
    /// chunks generated after it have the same blocks and biomes.
    #[test]
    #[ignore = "daily"]
    fn released_caches_generate_the_same_chunks() {
        let root = crate::test_prepared::mandatory_prepared_root("worldgen/world_presets.json");
        let registry = Box::leak(Box::new(
            crate::level::data::load_registry(&root).expect("registry"),
        ));
        let data = GeneratorData::load(&root.join("worldgen"), registry).expect("worldgen data");
        let preset: Value = serde_json::from_str(&data.world_presets["minecraft:normal"]).unwrap();
        let generator_json = &preset["dimensions"]["minecraft:overworld"]["generator"];
        let settings: Value =
            serde_json::from_str(&data.settings[generator_json["settings"].as_str().unwrap()])
                .unwrap();
        let generator = OverworldGenerator {
            pipeline: Arc::new(
                Pipeline::new(
                    data,
                    12345,
                    XoroshiroRandom::new(12345),
                    generator_json,
                    &settings,
                    true,
                    Some((-64, 384)),
                    None,
                )
                .expect("pipeline"),
            ),
            noise_clamped: None,
            chunk_shaper: None,
        };
        let contents = |chunk: &ProtoChunk| {
            let (x0, z0) = (chunk.position().x * 16, chunk.position().z * 16);
            let mut out = Vec::new();
            for y in (-64..320).step_by(3) {
                for z in 0..16 {
                    for x in 0..16 {
                        out.push(chunk.block(x0 + x, y, z0 + z).0);
                        out.push(chunk.biome_id_at(x0 + x, y, z0 + z).0);
                    }
                }
            }
            out
        };
        let mut worker = generator.worker();
        let chunks = [
            ChunkPos::new(11, -11),
            ChunkPos::new(12, -11),
            ChunkPos::new(-3, 7),
        ];
        let before: Vec<_> = chunks
            .iter()
            .map(|&p| contents(&worker.generate_proto(p).unwrap()))
            .collect();
        assert!(generator.cache_census().biome_chunks > 0);
        generator.release_caches();
        worker.release();
        let census = generator.cache_census();
        assert_eq!((census.biome_chunks, census.carver_entries), (0, 0));
        // The other way round, so a neighbour's biomes come from the cache
        // where they were made before, and the reverse.
        for (&p, before) in chunks.iter().zip(&before).rev() {
            assert_eq!(
                &contents(&worker.generate_proto(p).unwrap()),
                before,
                "chunk {p:?}"
            );
        }
    }

    /// A chunk shaper's `keeps_piece` trims the structure starts: refused pieces are left out,
    /// and a start whose first piece is refused goes.
    #[test]
    #[ignore = "daily"]
    fn a_chunk_shaper_keeps_structures_out_of_its_shape() {
        let root = crate::test_prepared::mandatory_prepared_root("worldgen/world_presets.json");
        let registry = Box::leak(Box::new(
            crate::level::data::load_registry(&root).expect("registry"),
        ));
        let pipeline = || {
            let data =
                GeneratorData::load(&root.join("worldgen"), registry).expect("worldgen data");
            let preset: Value =
                serde_json::from_str(&data.world_presets["minecraft:normal"]).unwrap();
            let generator_json = preset["dimensions"]["minecraft:overworld"]["generator"].clone();
            let settings: Value =
                serde_json::from_str(&data.settings[generator_json["settings"].as_str().unwrap()])
                    .unwrap();
            Arc::new(
                Pipeline::new(
                    data,
                    12345,
                    XoroshiroRandom::new(12345),
                    &generator_json,
                    &settings,
                    true,
                    Some((-64, 384)),
                    None,
                )
                .expect("pipeline"),
            )
        };
        #[derive(Debug)]
        struct Below(i32);
        impl horizon_core::chunk_shape::ChunkShaper for Below {
            fn shape(
                &self,
                _: i32,
                _: i32,
                _: &mut dyn FnMut(horizon_core::chunk_shape::ShapedRun<'_>),
            ) {
            }
            fn keeps_piece(&self, _: [i32; 3], max: [i32; 3]) -> bool {
                max[2] <= self.0
            }
        }
        let starts = |filter: Option<i32>| {
            let pipeline = pipeline();
            if let Some(z) = filter {
                pipeline.set_piece_filter(Arc::new(Below(z)));
            }
            let generator = OverworldGenerator {
                pipeline: pipeline.clone(),
                noise_clamped: None,
                chunk_shaper: None,
            };
            let mut worker = generator.worker();
            pipeline.structure_starts(&mut worker.state, ChunkPos::new(11, -11)) // ancient city
        };
        let all = starts(None);
        let city = all.first().expect("fixture must have a start");
        let first = city.pieces[0].bounding_box();
        let reach = city
            .pieces
            .iter()
            .map(|p| p.bounding_box().max[2])
            .max()
            .unwrap();
        assert!(
            reach > first.max[2],
            "fixture must reach past its first piece"
        );
        // Cut just past the first piece: it stays, the pieces beyond go.
        let cut = starts(Some(first.max[2]));
        let trimmed = cut
            .iter()
            .find(|s| s.name == city.name)
            .expect("start kept");
        assert!(trimmed.pieces.len() < city.pieces.len());
        assert!(
            trimmed
                .pieces
                .iter()
                .all(|p| p.bounding_box().max[2] <= first.max[2])
        );
        // Cut before the first piece: the start goes.
        let gone = starts(Some(first.max[2] - 1 - (first.max[2] - first.min[2])));
        assert!(gone.iter().all(|s| s.name != city.name));

        // A saved start stays whole wherever it falls among the chunk's starts: here the
        // ancient city, whose set comes first, is saved in a chunk that generates a start of a
        // later set, and a shaper that refuses every piece leaves the saved start alone and
        // drops the new one.
        let search = pipeline();
        let mut searcher = OverworldGenerator {
            pipeline: search.clone(),
            noise_clamped: None,
            chunk_shaper: None,
        }
        .worker();
        let (chunk, new) = (0..64)
            .flat_map(|i| (0..64).map(move |j| ChunkPos::new(i - 32, j - 32)))
            .find_map(|chunk| {
                let found = search.structure_starts(&mut searcher.state, chunk);
                let new = found.first()?.clone();
                (found.len() == 1 && new.name != city.name).then_some((chunk, new))
            })
            .expect("a chunk with a start");
        // The city's saved tag, as if this chunk owned it (its pieces stay where they are).
        let saved = {
            let mut tag = city.save().unwrap();
            if let horizon_core::nbt::Tag::Compound(map) = &mut tag {
                map.insert("ChunkX".into(), horizon_core::nbt::Tag::Int(chunk.x));
                map.insert("ChunkZ".into(), horizon_core::nbt::Tag::Int(chunk.z));
            }
            let mut tags = horizon_core::nbt::Compound::new();
            tags.insert(city.name.as_str().into(), tag);
            tags
        };
        let tags = saved.clone();
        let filtered = pipeline();
        filtered.set_saved_starts(Arc::new(move |pos| (pos == chunk).then(|| tags.clone())));
        let generator = OverworldGenerator {
            pipeline: filtered.clone(),
            noise_clamped: None,
            chunk_shaper: None,
        };
        // Without a shaper both are there, the saved one first.
        let got = filtered.structure_starts(&mut generator.worker().state, chunk);
        let names: Vec<_> = got.iter().map(|s| s.name.as_str()).collect();
        assert_eq!(names, [city.name.as_str(), new.name.as_str()]);
        let filtered = pipeline();
        let tags = saved;
        filtered.set_saved_starts(Arc::new(move |pos| (pos == chunk).then(|| tags.clone())));
        filtered.set_piece_filter(Arc::new(Below(i32::MIN)));
        let generator = OverworldGenerator {
            pipeline: filtered.clone(),
            noise_clamped: None,
            chunk_shaper: None,
        };
        let got = filtered.structure_starts(&mut generator.worker().state, chunk);
        let names: Vec<_> = got.iter().map(|s| s.name.as_str()).collect();
        assert_eq!(names, [city.name.as_str()], "new {} trimmed", new.name);
        assert_eq!(
            got[0].pieces.len(),
            city.pieces.len(),
            "the saved start keeps every piece"
        );

        // A column's sampled surface carries the shaper's runs, as the finished chunk does.
        #[derive(Debug)]
        struct Columns;
        impl horizon_core::chunk_shape::ChunkShaper for Columns {
            fn shape(
                &self,
                cx: i32,
                cz: i32,
                fill: &mut dyn FnMut(horizon_core::chunk_shape::ShapedRun<'_>),
            ) {
                use horizon_core::chunk_shape::ShapedRun;
                if (cx, cz) != (0, 0) {
                    return;
                }
                let run = |x, y, height, block| ShapedRun {
                    x,
                    z: 0,
                    y,
                    height,
                    block,
                };
                // x 0: cleared, then a stone block from 10 to 20.
                fill(run(0, -64, 448, "minecraft:air"));
                fill(run(0, 10, 10, "minecraft:stone"));
                // x 1: cleared, then water from 30 to 40 over a stone floor at 29.
                fill(run(1, -64, 448, "minecraft:air"));
                fill(run(1, 29, 1, "minecraft:stone"));
                fill(run(1, 30, 10, "minecraft:water"));
                // x 3: nothing left.
                fill(run(3, -64, 448, "minecraft:air"));
                // x 4: stone above the build height (-64..320), which lays no block.
                fill(run(4, 400, 1, "minecraft:stone"));
            }
            fn keeps_piece(&self, _: [i32; 3], _: [i32; 3]) -> bool {
                true
            }
        }
        let pipeline = pipeline();
        let generator = OverworldGenerator {
            pipeline: pipeline.clone(),
            noise_clamped: None,
            chunk_shaper: Some(Arc::new(Columns)),
        };
        let mut worker = generator.worker();
        let registry = generator.data().registry();
        let state = |name| registry.default_state(name).unwrap();
        let shaped = |worker: &mut GeneratorWorker, x| {
            let sample = worker.surface_sample(x, 0).expect("generated surface");
            generator.shaped_surface(x, 0, sample)
        };
        let stone = shaped(&mut worker, 0).expect("a stone surface");
        assert_eq!(
            (stone.height, stone.state, stone.water),
            (20, state("minecraft:stone"), None)
        );
        let sea = shaped(&mut worker, 1).expect("a floor under water");
        assert_eq!((sea.height, sea.state), (30, state("minecraft:stone")));
        assert_eq!(sea.water, Some((40, state("minecraft:water"))));
        let plain = worker.surface_sample(2, 0).unwrap();
        let kept = shaped(&mut worker, 2).unwrap();
        assert_eq!(
            (kept.height, kept.state, kept.water),
            (plain.height, plain.state, plain.water)
        );
        assert!(
            shaped(&mut worker, 3).is_none(),
            "an emptied column has no surface"
        );
        let plain = worker.surface_sample(4, 0).unwrap();
        let above = shaped(&mut worker, 4).unwrap();
        assert_eq!(
            (above.height, above.state, above.water),
            (plain.height, plain.state, plain.water),
            "a run above the build height changes nothing"
        );
    }

    /// Equal concurrent misses share one biome volume and the same mutable
    /// structure pieces. Exercise cold ring startup before work coordination,
    /// then cache eviction and explicit start invalidation with old Arcs alive.
    #[test]
    #[ignore = "daily"]
    fn concurrent_neighbours_share_results_and_survive_invalidation() {
        let root = crate::test_prepared::mandatory_prepared_root("worldgen/world_presets.json");
        let registry = Box::leak(Box::new(
            crate::level::data::load_registry(&root).expect("registry"),
        ));
        let data = GeneratorData::load(&root.join("worldgen"), registry).expect("worldgen data");
        let preset: Value = serde_json::from_str(&data.world_presets["minecraft:normal"]).unwrap();
        let generator_json = &preset["dimensions"]["minecraft:overworld"]["generator"];
        let settings: Value =
            serde_json::from_str(&data.settings[generator_json["settings"].as_str().unwrap()])
                .unwrap();
        let pipeline = Arc::new(
            Pipeline::new(
                data,
                12345,
                XoroshiroRandom::new(12345),
                generator_json,
                &settings,
                true,
                Some((-64, 384)),
                None,
            )
            .expect("pipeline"),
        );
        let generator = OverworldGenerator {
            pipeline: pipeline.clone(),
            noise_clamped: None,
            chunk_shaper: None,
        };
        let barrier = std::sync::Barrier::new(6);
        let pos = ChunkPos::new(11, -11); // ancient city for this seed
        let results = std::thread::scope(|scope| {
            let handles: Vec<_> = (0..6)
                .map(|_| {
                    scope.spawn(|| {
                        let mut worker = generator.worker();
                        barrier.wait();
                        let biomes = pipeline.biome_chunk(&mut worker.state, pos).unwrap();
                        let starts = pipeline.structure_starts(&mut worker.state, pos);
                        (biomes, starts)
                    })
                })
                .collect();
            handles
                .into_iter()
                .map(|h| h.join().unwrap())
                .collect::<Vec<_>>()
        });
        let (biomes, starts) = &results[0];
        assert!(!starts.is_empty(), "fixture must exercise shared pieces");
        for (b, s) in &results[1..] {
            assert!(Arc::ptr_eq(biomes, b));
            assert_eq!(starts.len(), s.len());
            for (first, other) in starts.iter().zip(s) {
                assert!(Arc::ptr_eq(first, other));
            }
        }
        // Two generations of other chunks push this one out of its cache shard.
        {
            let target_shard = shard_of((pos.x, pos.z), CACHE_SHARDS);
            let per_shard = (CACHE_LIMIT / CACHE_SHARDS).max(2);
            let mut inserted = 0usize;
            for x in 0.. {
                if shard_of((x, 10000), CACHE_SHARDS) == target_shard {
                    pipeline.biome_cache.insert((x, 10000), biomes.clone());
                    inserted += 1;
                    if inserted >= per_shard {
                        break;
                    }
                }
            }
            assert!(pipeline.biome_cache.len() <= CACHE_LIMIT);
        }
        let mut worker = generator.worker();
        let rebuilt = pipeline.biome_chunk(&mut worker.state, pos).unwrap();
        assert!(!Arc::ptr_eq(biomes, &rebuilt));
        assert!(pipeline.biome_cache.len() <= CACHE_LIMIT);
        for section in 0..24 {
            assert_eq!(biomes.section(section), rebuilt.section(section));
        }
        worker.forget_structure_starts();
        let fresh = worker.structure_starts(pos);
        assert_eq!(starts.len(), fresh.len());
        for (old, new) in starts.iter().zip(&fresh) {
            assert!(!Arc::ptr_eq(old, new));
            assert_eq!(old.name, new.name);
            assert_eq!(old.bounding_box, new.bounding_box);
        }
        let again = worker.structure_starts(pos);
        for (first, hit) in fresh.iter().zip(&again) {
            assert!(Arc::ptr_eq(first, hit));
        }
    }

    /// The resources the worldgen tests read.
    fn test_root() -> std::path::PathBuf {
        std::env::var_os("HORIZON_TEST_RESOURCES")
            .or_else(|| std::env::var_os("HORIZON_RESOURCES"))
            .map(std::path::PathBuf::from)
            .unwrap_or_else(|| {
                Path::new(env!("CARGO_MANIFEST_DIR")).join("../../.local/horizon-client/26.4.1")
            })
    }
    #[test]
    #[ignore = "daily"]
    fn saved_starts_match_generated_layouts() {
        use super::super::structure::start::Piece;
        use horizon_core::nbt::Compound;
        let root = std::path::PathBuf::from(
            std::env::var_os("HORIZON_TEST_RESOURCES").expect("resources"),
        );
        let registry = Box::leak(Box::new(crate::level::data::load_registry(&root).unwrap()));
        let data = GeneratorData::load(&root.join("worldgen"), registry).unwrap();
        for seed in [12345, 1234] {
            for (dimension, names) in [
                (
                    "minecraft:overworld",
                    &[
                        "village_plains",
                        "village_desert",
                        "village_savanna",
                        "village_snowy",
                        "village_taiga",
                        "pillager_outpost",
                        "ancient_city",
                        "trail_ruins",
                        "trial_chambers",
                        "shipwreck",
                        "shipwreck_beached",
                        "ocean_ruin_warm",
                        "ocean_ruin_cold",
                        "igloo",
                        "ruined_portal",
                        "mansion",
                        "monument",
                        "mineshaft",
                        "stronghold",
                    ][..],
                ),
                (
                    "minecraft:the_nether",
                    &["bastion_remnant", "nether_fossil", "fortress"][..],
                ),
                ("minecraft:the_end", &["end_city"][..]),
            ] {
                let generator = OverworldGenerator::for_dimension(
                    data.clone(),
                    seed,
                    "minecraft:normal",
                    dimension,
                )
                .unwrap();
                let mut worker = generator.worker();
                let mut originals = Vec::new();
                // A naturally generated area, including unsupported starts sharing its chunks.
                if seed == 12345 && dimension == "minecraft:overworld" {
                    let starts = worker.structure_starts(ChunkPos::new(11, -11));
                    assert!(starts.iter().any(|s| s.name == "minecraft:ancient_city"));
                    originals.extend(starts);
                }
                for (i, name) in names.iter().enumerate() {
                    let name = format!("minecraft:{name}");
                    let pos = if dimension == "minecraft:the_end" {
                        ChunkPos::new(-15, -76)
                    } else {
                        ChunkPos::new(i as i32 * 3, 0)
                    };
                    // A monument needs open ocean around it, which this small area may not
                    // have: search a cell per spacing step. `structure_start` generates the
                    // structure wherever its own checks pass, not only in the set's chunk.
                    let search: Vec<ChunkPos> = if name == "minecraft:monument" {
                        (0..1024)
                            .map(|i| {
                                ChunkPos::new(
                                    pos.x + (i % 32 - 16) * 32,
                                    pos.z + (i / 32 - 16) * 32,
                                )
                            })
                            .collect()
                    } else {
                        std::iter::once(pos)
                            .chain((1..64).map(|i| ChunkPos::new(pos.x + i % 8, pos.z + i / 8)))
                            .collect()
                    };
                    originals.push(
                        search
                            .into_iter()
                            .find_map(|pos| worker.structure_start(&name, pos))
                            .unwrap_or_else(|| panic!("{seed} {name}")),
                    );
                }
                let mut saved = HashMap::<(i32, i32), Compound>::new();
                worker.forget_structure_starts();
                // A fortress start's first piece is built through the `BridgeCrossing`
                // constructor, so vanilla saves it as `nebcr`, which the registry reads
                // back as a plain bridge crossing: only the kind's name differs.
                let kinds = |s: String| s.replace("kind: Start,", "kind: BridgeCrossing,");
                for original in &mut originals {
                    // Locating a generated start can increment its count. A nonzero value also
                    // proves that loading did not silently fall back to seed-identical generation.
                    if original.pieces.iter().all(|p| {
                        matches!(p, Piece::Pool(_))
                            || matches!(
                                p.type_name(),
                                "minecraft:shipwreck"
                                    | "minecraft:orp"
                                    | "minecraft:iglu"
                                    | "minecraft:rupo"
                                    | "minecraft:wmp"
                                    | "minecraft:nefos"
                                    | "minecraft:ecp"
                                    | "minecraft:omb"
                            )
                            // The mineshaft, fortress and stronghold pieces read their own tags.
                            || ["minecraft:ms", "minecraft:ne", "minecraft:sh"]
                                .iter()
                                .any(|prefix| p.type_name().starts_with(prefix))
                    }) {
                        Arc::get_mut(original)
                            .expect("uncached placement start")
                            .references = 3;
                    }
                    saved
                        .entry((original.chunk.x, original.chunk.z))
                        .or_default()
                        .insert(original.name.as_str().into(), original.save().unwrap());
                }
                generator
                    .set_saved_starts(Arc::new(move |pos| saved.get(&(pos.x, pos.z)).cloned()));
                for original in &originals {
                    let starts = worker.structure_starts(original.chunk);
                    let loaded = starts
                        .iter()
                        .find(|s| s.name == original.name)
                        .expect("saved or fallback start");
                    assert_eq!(
                        loaded.save(),
                        original.save(),
                        "{seed} {}: every saved field",
                        original.name
                    );
                    assert_eq!(
                        kinds(format!("{loaded:?}")),
                        kinds(format!("{original:?}")),
                        "{seed} {}: every runtime field",
                        original.name
                    );
                    let again = generator.worker().structure_starts(original.chunk);
                    assert!(
                        again.iter().any(|s| Arc::ptr_eq(s, loaded)),
                        "workers share admitted starts"
                    );
                }
            }
        }
    }
    /// The block registry the worldgen bundle needs. `GeneratorData` keeps it
    /// for as long as the generator lives, so it is shared, not freed.
    static TEST_REGISTRY: std::sync::LazyLock<BlockRegistry> = std::sync::LazyLock::new(|| {
        crate::level::data::load_registry(&test_root()).expect("registry")
    });

    /// The world presets with their own noise settings generate the terrain
    /// those settings describe: the amplified and large-biome presets are not
    /// the overworld's terrain under another name.
    #[test]
    #[ignore = "daily"]
    fn world_presets_use_their_own_noise_settings() {
        let root = crate::test_prepared::mandatory_prepared_root("worldgen/world_presets.json");
        let data =
            GeneratorData::load(&root.join("worldgen"), &TEST_REGISTRY).expect("worldgen data");
        let surface = |preset: &str| {
            let generator = OverworldGenerator::for_world(
                data.clone(),
                1234,
                preset,
                "minecraft:overworld",
                false,
            )
            .expect("generator");
            let mut worker = generator.worker();
            (0..32)
                .map(|i| {
                    worker
                        .surface_sample(i * 137, i * 91)
                        .expect("surface")
                        .height
                })
                .collect::<Vec<_>>()
        };
        let normal = surface("minecraft:normal");
        assert!(normal.iter().all(|height| (0..384).contains(height)));
        assert_ne!(normal, surface("minecraft:amplified"));
        assert_ne!(normal, surface("minecraft:large_biomes"));
    }

    struct ProtoSnapshot {
        position: ChunkPos,
        stage: PreLightChunkStage,
        decorated: bool,
        min_y: i32,
        height: i32,
        sections: Vec<horizon_core::nbt::Tag>,
        biomes: Vec<[BiomeId; 64]>,
        heightmaps: Vec<Option<Vec<u64>>>,
        postprocessing: Vec<Vec<u16>>,
        block_ticks: Vec<horizon_core::ticks::SavedTick>,
        fluid_ticks: Vec<horizon_core::ticks::SavedTick>,
        block_entities: Vec<([i32; 3], horizon_core::nbt::Compound)>,
        entities: Vec<horizon_core::nbt::Compound>,
        structure_starts_len: usize,
    }

    impl ProtoSnapshot {
        fn of(chunk: &ProtoChunk) -> Self {
            let section_count = (chunk.terrain.height() / 16) as usize;
            assert!(
                chunk.terrain.section(section_count).is_none(),
                "unexpected extra terrain section"
            );
            let mut sections = Vec::with_capacity(section_count);
            let mut biomes = Vec::with_capacity(section_count);
            for idx in 0..section_count {
                sections.push(chunk.terrain.section(idx).unwrap().to_nbt().unwrap());
                biomes.push(*chunk.biomes.section(idx).unwrap());
            }
            let heightmaps = HeightmapType::ALL
                .into_iter()
                .map(|kind| chunk.terrain.heightmap(kind).map(|m| m.raw_data().to_vec()))
                .collect();
            Self {
                position: chunk.position(),
                stage: chunk.terrain.generation_stage(),
                decorated: chunk.decorated,
                min_y: chunk.terrain.min_y(),
                height: chunk.terrain.height(),
                sections,
                biomes,
                heightmaps,
                postprocessing: chunk.terrain.postprocessing().to_vec(),
                block_ticks: chunk.terrain.block_ticks().pack(0).to_vec(),
                fluid_ticks: chunk.terrain.fluid_ticks().pack(0).to_vec(),
                block_entities: chunk.block_entities.clone(),
                entities: chunk.entities.clone(),
                structure_starts_len: chunk.structure_starts.len(),
            }
        }
    }

    fn assert_proto_snapshot_equal(a: &ProtoSnapshot, b: &ProtoSnapshot, label: &str) {
        assert_eq!(a.position, b.position, "{label}: chunk position");
        assert_eq!(a.stage, b.stage, "{label}: generation stage");
        assert_eq!(a.decorated, b.decorated, "{label}: decorated flag");
        assert_eq!(a.min_y, b.min_y, "{label}: min_y");
        assert_eq!(a.height, b.height, "{label}: height");
        assert_eq!(a.sections.len(), b.sections.len(), "{label}: section count");
        for (idx, ((sa, sb), (ba, bb))) in a
            .sections
            .iter()
            .zip(&b.sections)
            .zip(a.biomes.iter().zip(&b.biomes))
            .enumerate()
        {
            assert_eq!(sa, sb, "{label}: section {idx} NBT");
            assert_eq!(ba, bb, "{label}: biome section {idx}");
        }
        for ((ha, hb), kind) in a
            .heightmaps
            .iter()
            .zip(&b.heightmaps)
            .zip(HeightmapType::ALL)
        {
            assert_eq!(ha, hb, "{label}: heightmap {kind:?}");
        }
        assert_eq!(
            a.postprocessing, b.postprocessing,
            "{label}: postprocessing"
        );
        assert_eq!(a.block_ticks, b.block_ticks, "{label}: block ticks");
        assert_eq!(a.fluid_ticks, b.fluid_ticks, "{label}: fluid ticks");
        assert_eq!(
            a.block_entities, b.block_entities,
            "{label}: block entities"
        );
        assert_eq!(a.entities, b.entities, "{label}: entities");
        assert_eq!(
            a.structure_starts_len, b.structure_starts_len,
            "{label}: structure starts count"
        );
    }

    fn assert_proto_chunk_byte_equal(a: &ProtoChunk, b: &ProtoChunk, label: &str) {
        assert_proto_snapshot_equal(&ProtoSnapshot::of(a), &ProtoSnapshot::of(b), label);
    }

    /// Private temporary directory created atomically with a non-recursive
    /// `DirBuilder` (`0o700` on Unix) so a test fixture never reuses or deletes
    /// a directory it did not create.
    struct TempDirGuard(std::path::PathBuf);

    impl TempDirGuard {
        fn create(prefix: &str) -> Self {
            use std::collections::hash_map::RandomState;
            use std::hash::BuildHasher;
            use std::sync::atomic::{AtomicU64, Ordering};
            use std::time::{SystemTime, UNIX_EPOCH};

            static SEQ: AtomicU64 = AtomicU64::new(0);

            let base = std::env::temp_dir();
            let pid = std::process::id();
            Self::create_with(&base, |attempt| {
                let seq = SEQ.fetch_add(1, Ordering::Relaxed);
                let nanos = SystemTime::now()
                    .duration_since(UNIX_EPOCH)
                    .unwrap_or_default()
                    .as_nanos();
                let nonce = RandomState::new().hash_one((pid, seq, attempt, nanos));
                format!("{prefix}-{pid}-{seq}-{nanos:x}-{nonce:016x}")
            })
        }

        fn create_with(base: &Path, mut next_name: impl FnMut(u64) -> String) -> Self {
            let builder = Self::private_dir_builder();
            for attempt in 0..1024u64 {
                let path = base.join(next_name(attempt));
                match builder.create(&path) {
                    Ok(()) => return Self(path),
                    Err(err) if err.kind() == io::ErrorKind::AlreadyExists => continue,
                    Err(err) => panic!(
                        "failed to create temporary directory {}: {err}",
                        path.display()
                    ),
                }
            }
            panic!(
                "failed to create a unique temporary directory under {} after 1024 attempts",
                base.display()
            );
        }

        fn private_dir_builder() -> fs::DirBuilder {
            #[cfg(unix)]
            {
                use std::os::unix::fs::DirBuilderExt;
                let mut builder = fs::DirBuilder::new();
                builder.mode(0o700);
                builder
            }
            #[cfg(not(unix))]
            {
                fs::DirBuilder::new()
            }
        }

        fn path(&self) -> &Path {
            &self.0
        }

        fn create_subdir(&self, name: &str) -> std::path::PathBuf {
            let path = self.0.join(name);
            Self::private_dir_builder()
                .create(&path)
                .unwrap_or_else(|err| {
                    panic!(
                        "failed to create temporary subdirectory {}: {err}",
                        path.display()
                    )
                });
            path
        }

        fn write_json(&self, rel: &str, value: &Value) {
            fs::write(
                self.path().join(rel),
                serde_json::to_vec(value).expect("serialize bundle file"),
            )
            .expect("write bundle file");
        }

        fn write_bundle(&self, rel: &str, entries: &[(&str, Value)]) {
            let map: serde_json::Map<String, Value> = entries
                .iter()
                .map(|(k, v)| {
                    (
                        (*k).to_owned(),
                        Value::String(serde_json::to_string(v).expect("serialize bundle entry")),
                    )
                })
                .collect();
            self.write_json(rel, &Value::Object(map));
        }
    }

    impl Drop for TempDirGuard {
        fn drop(&mut self) {
            let _ = fs::remove_dir_all(&self.0);
        }
    }

    pub(super) struct SyntheticReuseFixture {
        pub(super) data: Arc<GeneratorData>,
        registry: &'static BlockRegistry,
        _dir: TempDirGuard,
    }

    impl SyntheticReuseFixture {
        fn overworld(&self) -> Result<OverworldGenerator, GeneratorError> {
            OverworldGenerator::for_world(
                Arc::clone(&self.data),
                12345,
                "minecraft:normal",
                "minecraft:overworld",
                false,
            )
        }

        pub(super) fn set_features(
            &mut self,
            name: &str,
            steps: Value,
        ) -> (BiomeId, &mut data::FeatureResources) {
            let id = self.data.biome_id(name).unwrap();
            let data = Arc::get_mut(&mut self.data).unwrap();
            let json = &mut data.biome_json[id.0 as usize];
            let mut biome: Value = serde_json::from_str(json).unwrap();
            biome["features"] = steps;
            *json = biome.to_string();
            (id, data.feature_resources.as_mut().unwrap())
        }

        fn live_features(&self) -> LiveFeatures {
            LiveFeatures::new(&self.data).unwrap().unwrap()
        }
    }

    pub(super) fn build_synthetic_reuse_data() -> SyntheticReuseFixture {
        use horizon_core::geometry::{Axis, VoxelShape};
        use horizon_core::nbt::{JavaString, Limits, NamedTag, Tag, write_named};
        static REGISTRY: OnceLock<&'static BlockRegistry> = OnceLock::new();
        static META: OnceLock<(
            Vec<Tag>,
            Vec<(bool, bool)>,
            Vec<i32>,
            Vec<(&'static str, i8)>,
        )> = OnceLock::new();

        let (states_nbt, flags, cached_shapes, block_props) = META.get_or_init(|| {
            let mut states_nbt = Vec::new();
            let mut defaults: Vec<(&'static str, i32)> = Vec::new();
            let mut flags = Vec::new();
            let mut cached_shapes = Vec::new();
            let mut block_props: Vec<(&'static str, i8)> = Vec::new();

            let mut add_simple =
                |name: &'static str, is_air: bool, is_solid: bool, prop_flags: i8| {
                    let idx = states_nbt.len() as i32;
                    states_nbt.push(Tag::compound([("id", Tag::String(name.into()))]));
                    defaults.push((name, idx));
                    flags.push((is_air, false));
                    cached_shapes.push(i32::from(is_solid));
                    block_props.push((name, prop_flags));
                };

            // Bit flags for block-properties.nbt:
            // 4 = replaceable, 8 = liquid, 16 = can_occlude.
            add_simple("minecraft:air", true, false, 4);
            add_simple("minecraft:void_air", true, false, 4);
            add_simple("minecraft:cave_air", true, false, 4);

            for solid_name in [
                "minecraft:stone",
                "minecraft:deepslate",
                "minecraft:bedrock",
                "minecraft:dirt",
                "minecraft:sand",
                "minecraft:gravel",
                "minecraft:coal_ore",
                "minecraft:iron_ore",
                "minecraft:raw_iron_block",
                "minecraft:tuff",
                "minecraft:cobblestone",
                "minecraft:end_stone",
                "minecraft:obsidian",
                "minecraft:ice",
                "minecraft:packed_ice",
                "minecraft:snow_block",
                "minecraft:chest",
                "minecraft:terracotta",
                "minecraft:orange_terracotta",
                "minecraft:yellow_terracotta",
                "minecraft:brown_terracotta",
                "minecraft:red_terracotta",
                "minecraft:white_terracotta",
                "minecraft:light_gray_terracotta",
            ] {
                add_simple(solid_name, false, true, 16);
            }

            add_simple("minecraft:torch", false, false, 0);

            for fluid_name in ["minecraft:water", "minecraft:lava"] {
                let first = states_nbt.len() as i32;
                defaults.push((fluid_name, first));
                for level in 0..16 {
                    states_nbt.push(Tag::compound([
                        ("id", Tag::String(fluid_name.into())),
                        (
                            "properties",
                            Tag::compound([(
                                "level",
                                Tag::String(level.to_string().as_str().into()),
                            )]),
                        ),
                    ]));
                    flags.push((false, true));
                    cached_shapes.push(0);
                }
                block_props.push((fluid_name, 4 | 8));
            }

            for snowy_name in [
                "minecraft:grass_block",
                "minecraft:mycelium",
                "minecraft:podzol",
            ] {
                let first = states_nbt.len() as i32;
                defaults.push((snowy_name, first));
                for snowy in ["false", "true"] {
                    states_nbt.push(Tag::compound([
                        ("id", Tag::String(snowy_name.into())),
                        (
                            "properties",
                            Tag::compound([("snowy", Tag::String(snowy.into()))]),
                        ),
                    ]));
                    flags.push((false, false));
                    cached_shapes.push(1);
                }
                block_props.push((snowy_name, 16));
            }

            // minecraft:snow (layers 1..=8)
            {
                let first = states_nbt.len() as i32;
                defaults.push(("minecraft:snow", first));
                for layers in 1..=8 {
                    states_nbt.push(Tag::compound([
                        ("id", Tag::String("minecraft:snow".into())),
                        (
                            "properties",
                            Tag::compound([(
                                "layers",
                                Tag::String(layers.to_string().as_str().into()),
                            )]),
                        ),
                    ]));
                    flags.push((false, false));
                    cached_shapes.push(0);
                }
                block_props.push(("minecraft:snow", 4));
            }

            // minecraft:pale_moss_carpet (required by BlockPlacementBindings)
            {
                let mut default_idx = states_nbt.len() as i32;
                for bottom in ["false", "true"] {
                    for north in ["none", "low", "tall"] {
                        for east in ["none", "low", "tall"] {
                            for south in ["none", "low", "tall"] {
                                for west in ["none", "low", "tall"] {
                                    if bottom == "true"
                                        && north == "none"
                                        && east == "none"
                                        && south == "none"
                                        && west == "none"
                                    {
                                        default_idx = states_nbt.len() as i32;
                                    }
                                    states_nbt.push(Tag::compound([
                                        ("id", Tag::String("minecraft:pale_moss_carpet".into())),
                                        (
                                            "properties",
                                            Tag::compound([
                                                ("bottom", Tag::String(bottom.into())),
                                                ("east", Tag::String(east.into())),
                                                ("north", Tag::String(north.into())),
                                                ("south", Tag::String(south.into())),
                                                ("west", Tag::String(west.into())),
                                            ]),
                                        ),
                                    ]));
                                    flags.push((false, false));
                                    cached_shapes.push(0);
                                }
                            }
                        }
                    }
                }
                defaults.push(("minecraft:pale_moss_carpet", default_idx));
                block_props.push(("minecraft:pale_moss_carpet", 0));
            }

            let registry = BlockRegistry::from_nbt(&Tag::compound([
                ("DataVersion", Tag::Int(crate::DATA_VERSION)),
                ("states", Tag::List(states_nbt.clone())),
                (
                    "defaults",
                    Tag::compound(defaults.into_iter().map(|(k, v)| (k, Tag::Int(v)))),
                ),
            ]))
            .unwrap();
            let _ = REGISTRY.set(Box::leak(Box::new(registry)));
            (states_nbt, flags, cached_shapes, block_props)
        });
        let registry = *REGISTRY.get().unwrap();

        let guard = TempDirGuard::create("horizon-worker-reuse-test");
        let dir = guard.path();
        let blocks_dir = guard.create_subdir("blocks");

        let write_nbt = |path: &Path, tag: Tag| {
            let out = write_named(
                &NamedTag {
                    name: JavaString::default(),
                    tag,
                },
                Limits::default(),
            )
            .unwrap();
            std::fs::write(path, out).unwrap();
        };
        let shape_nbt = |shape: &VoxelShape, canonical: i8, occupied: Vec<u8>| {
            let (dmin, dmax) = shape.discrete_bounds();
            let axes = shape.cube_coordinate_axes();
            let cube_axes = i8::from(axes[0]) | (i8::from(axes[1]) << 1) | (i8::from(axes[2]) << 2);
            let coords = |axis| {
                Tag::LongArray(
                    shape
                        .coordinates(axis)
                        .iter()
                        .map(|v| v.to_bits() as i64)
                        .collect(),
                )
            };
            Tag::compound([
                ("canonical", Tag::Byte(canonical)),
                ("x", coords(Axis::X)),
                ("y", coords(Axis::Y)),
                ("z", coords(Axis::Z)),
                ("occupied", Tag::ByteArray(occupied)),
                ("cube_axes", Tag::Byte(cube_axes)),
                ("discrete_min", Tag::IntArray(dmin.to_vec())),
                ("discrete_max", Tag::IntArray(dmax.to_vec())),
                ("cube", Tag::Byte(i8::from(shape.is_cube()))),
            ])
        };
        let shapes = vec![
            shape_nbt(&VoxelShape::empty(), 1, Vec::new()),
            shape_nbt(&VoxelShape::block(), 2, vec![1]),
        ];
        let collision_tag = |kind: Option<&str>| {
            let mut entries: Vec<(&str, Tag)> = vec![
                ("DataVersion", Tag::Int(crate::DATA_VERSION)),
                ("states", Tag::List(states_nbt.clone())),
                ("shapes", Tag::List(shapes.clone())),
                ("cached_shapes", Tag::IntArray(cached_shapes.clone())),
            ];
            if let Some(kind) = kind {
                entries.push(("Kind", Tag::String(kind.into())));
            }
            Tag::compound(entries)
        };
        write_nbt(
            &blocks_dir.join("cached-collision.nbt"),
            collision_tag(None),
        );
        write_nbt(
            &blocks_dir.join("cached-support.nbt"),
            collision_tag(Some("block_support")),
        );
        write_nbt(
            &blocks_dir.join("block-properties.nbt"),
            Tag::compound([
                ("DataVersion", Tag::Int(crate::DATA_VERSION)),
                ("states", Tag::List(states_nbt.clone())),
                (
                    "blocks",
                    Tag::compound(
                        block_props
                            .iter()
                            .map(|&(name, bits)| (name, Tag::Byte(bits))),
                    ),
                ),
                ("occlusion", collision_tag(None)),
            ]),
        );
        std::fs::write(
            blocks_dir.join("survival-rules.json"),
            r#"{"minecraft:snow":"SnowLayer","minecraft:torch":"CenterBelow"}"#,
        )
        .unwrap();
        std::fs::write(
            blocks_dir.join("survival-extra-definitions.json"),
            r#"{"ignition_odds":{},"fence_gates":[]}"#,
        )
        .unwrap();
        std::fs::write(
            blocks_dir.join("placement-definitions.json"),
            r#"{"double_plants":[],"mossy_carpets":[]}"#,
        )
        .unwrap();

        let write_json = |name: &str, value: Value| {
            std::fs::write(dir.join(name), serde_json::to_string(&value).unwrap()).unwrap();
        };
        let write_bundle = |name: &str, entries: &[(&str, Value)]| {
            let mut map = serde_json::Map::new();
            for (k, v) in entries {
                map.insert(
                    (*k).to_owned(),
                    Value::String(serde_json::to_string(v).unwrap()),
                );
            }
            std::fs::write(
                dir.join(name),
                serde_json::to_string(&Value::Object(map)).unwrap(),
            )
            .unwrap();
        };

        write_json("block_flags.json", serde_json::to_value(flags).unwrap());

        let noise_def = |base_octave: i32| {
            serde_json::json!({
                "base_octave": base_octave,
                "octave_count": 2,
                "base_amplitude": 1.0
            })
        };
        write_bundle(
            "noises.json",
            &[
                ("minecraft:clay_bands_offset", noise_def(-4)),
                ("minecraft:surface", noise_def(-4)),
                ("minecraft:surface_secondary", noise_def(-3)),
                ("minecraft:badlands_surface", noise_def(-4)),
                ("minecraft:badlands_pillar", noise_def(-3)),
                ("minecraft:badlands_pillar_roof", noise_def(-4)),
                ("minecraft:iceberg_surface", noise_def(-4)),
                ("minecraft:iceberg_pillar", noise_def(-3)),
                ("minecraft:iceberg_pillar_roof", noise_def(-4)),
                ("minecraft:aquifer_barrier", noise_def(-3)),
                ("minecraft:aquifer_fluid_level_floodedness", noise_def(-4)),
                ("minecraft:aquifer_fluid_level_spread", noise_def(-4)),
                ("minecraft:aquifer_lava", noise_def(-2)),
                ("minecraft:terrain", noise_def(-5)),
                ("minecraft:vein", noise_def(-3)),
            ],
        );
        write_bundle("densities.json", &[]);
        write_bundle("conditions.json", &[]);

        let surface_rule = serde_json::json!({
            "type": "minecraft:sequence",
            "sequence": [
                {
                    "type": "minecraft:condition",
                    "if_true": {
                        "type": "minecraft:vertical_gradient",
                        "random_name": "minecraft:bedrock_floor",
                        "true_at_and_below": {"above_bottom": 0},
                        "false_at_and_above": {"above_bottom": 4}
                    },
                    "then_run": {"type": "minecraft:block", "result_state": "minecraft:bedrock"}
                },
                {
                    "type": "minecraft:condition",
                    "if_true": {"type": "minecraft:above_preliminary_surface"},
                    "then_run": {
                        "type": "minecraft:sequence",
                        "sequence": [
                            {
                                "type": "minecraft:condition",
                                "if_true": {
                                    "type": "minecraft:stone_depth",
                                    "offset": 0,
                                    "add_surface_depth": false,
                                    "secondary_depth_range": 0,
                                    "surface_type": "floor"
                                },
                                "then_run": {
                                    "type": "minecraft:sequence",
                                    "sequence": [
                                        {
                                            "type": "minecraft:condition",
                                            "if_true": {
                                                "type": "minecraft:biome",
                                                "biome_is": ["minecraft:eroded_badlands"]
                                            },
                                            "then_run": {"type": "minecraft:bandlands"}
                                        },
                                        {
                                            "type": "minecraft:condition",
                                            "if_true": {
                                                "type": "minecraft:biome",
                                                "biome_is": ["minecraft:frozen_ocean"]
                                            },
                                            "then_run": {"type": "minecraft:block", "result_state": "minecraft:gravel"}
                                        },
                                        {
                                            "type": "minecraft:condition",
                                            "if_true": {
                                                "type": "minecraft:noise_threshold",
                                                "noise": "minecraft:surface",
                                                "min_threshold": 0.4,
                                                "max_threshold": 1.0
                                            },
                                            "then_run": {"type": "minecraft:block", "result_state": "minecraft:sand"}
                                        },
                                        {"type": "minecraft:block", "result_state": "minecraft:grass_block"}
                                    ]
                                }
                            },
                            {
                                "type": "minecraft:condition",
                                "if_true": {
                                    "type": "minecraft:stone_depth",
                                    "offset": 2,
                                    "add_surface_depth": true,
                                    "secondary_depth_range": 0,
                                    "surface_type": "floor"
                                },
                                "then_run": {"type": "minecraft:block", "result_state": "minecraft:dirt"}
                            }
                        ]
                    }
                },
                {
                    "type": "minecraft:ore_vein",
                    "ore_block": "minecraft:iron_ore",
                    "raw_ore_block": "minecraft:raw_iron_block",
                    "filler_block": "minecraft:tuff",
                    "raw_ore_chance": 0.2,
                    "density": {
                        "type": "minecraft:mul",
                        "left": {
                            "type": "minecraft:gradient",
                            "axis": "y",
                            "from_coordinate": -32,
                            "to_coordinate": 8,
                            "from_value": 0.8,
                            "to_value": -0.2
                        },
                        "right": {
                            "type": "minecraft:noise",
                            "noise": "minecraft:vein",
                            "xz_scale": 1.0,
                            "y_scale": 1.0
                        }
                    },
                    "richness": {
                        "type": "minecraft:noise",
                        "noise": "minecraft:vein",
                        "xz_scale": 2.0,
                        "y_scale": 2.0
                    },
                    "filler_gap": {
                        "type": "minecraft:noise",
                        "noise": "minecraft:surface_secondary",
                        "xz_scale": 1.0,
                        "y_scale": 1.0
                    }
                },
                {
                    "type": "minecraft:condition",
                    "if_true": {
                        "type": "minecraft:vertical_gradient",
                        "random_name": "minecraft:deepslate",
                        "true_at_and_below": {"absolute": -4},
                        "false_at_and_above": {"absolute": 4}
                    },
                    "then_run": {"type": "minecraft:block", "result_state": "minecraft:deepslate"}
                },
                // Vanilla's overworld rule ends in stone; 26.4's fused fill
                // writes nothing where the rule returns null, so the
                // synthetic rule must be total or its underground is air.
                {"type": "minecraft:block", "result_state": "minecraft:stone"}
            ]
        });
        write_bundle(
            "rules.json",
            &[("minecraft:synthetic_surface", surface_rule)],
        );

        write_bundle(
            "carvers.json",
            &[
                (
                    "minecraft:cave",
                    serde_json::json!({
                        "type": "minecraft:cave",
                        "probability": 0.35,
                        "y": {
                            "type": "minecraft:uniform",
                            "min_inclusive": {"absolute": -24},
                            "max_inclusive": {"absolute": 48}
                        },
                        "count": 2,
                        "thickness": 1.0,
                        "room_vertical_radius_multiplier": 1.0,
                        "horizontal_radius_multiplier": 1.0,
                        "vertical_radius_multiplier": 1.0,
                        "floor_level": -0.7
                    }),
                ),
                (
                    "minecraft:canyon",
                    serde_json::json!({
                        "type": "minecraft:canyon",
                        "probability": 0.25,
                        "y": {
                            "type": "minecraft:uniform",
                            "min_inclusive": {"absolute": -20},
                            "max_inclusive": {"absolute": 44}
                        },
                        "vertical_rotation": 0.0,
                        "shape": {
                            "distance_factor": 1.0,
                            "thickness": 1.0,
                            "width_smoothness": 3,
                            "horizontal_radius_factor": 1.0,
                            "vertical_radius_default_factor": 1.0,
                            "vertical_radius_center_factor": 0.0,
                            "y_scale": 3.0
                        }
                    }),
                ),
            ],
        );

        let biome_features = serde_json::json!([
            [],
            [],
            [],
            [],
            [],
            [],
            ["minecraft:ore_coal"],
            [],
            [],
            ["minecraft:bonus_chest"],
            ["minecraft:freeze_top_layer"]
        ]);
        let biome_carvers = serde_json::json!(["minecraft:cave", "minecraft:canyon"]);
        write_bundle(
            "biomes.json",
            &[
                (
                    "minecraft:plains",
                    serde_json::json!({
                        "temperature": 0.8,
                        "downfall": 0.4,
                        "has_precipitation": true,
                        "carvers": biome_carvers,
                        "features": biome_features
                    }),
                ),
                (
                    "minecraft:snowy_taiga",
                    serde_json::json!({
                        "temperature": -0.5,
                        "downfall": 0.4,
                        "has_precipitation": true,
                        "carvers": biome_carvers,
                        "features": biome_features
                    }),
                ),
                (
                    "minecraft:eroded_badlands",
                    serde_json::json!({
                        "temperature": 2.0,
                        "downfall": 0.0,
                        "has_precipitation": false,
                        "carvers": biome_carvers,
                        "features": biome_features
                    }),
                ),
                (
                    "minecraft:frozen_ocean",
                    serde_json::json!({
                        "temperature": 0.0,
                        "downfall": 0.5,
                        "has_precipitation": true,
                        "temperature_modifier": "frozen",
                        "carvers": biome_carvers,
                        "features": biome_features
                    }),
                ),
            ],
        );
        write_bundle("biome_tags.json", &[]);

        let motion_blocks = serde_json::json!({
            "values": [
                "minecraft:stone",
                "minecraft:deepslate",
                "minecraft:bedrock",
                "minecraft:dirt",
                "minecraft:grass_block",
                "minecraft:mycelium",
                "minecraft:podzol",
                "minecraft:sand",
                "minecraft:gravel",
                "minecraft:coal_ore",
                "minecraft:iron_ore",
                "minecraft:raw_iron_block",
                "minecraft:tuff",
                "minecraft:cobblestone",
                "minecraft:end_stone",
                "minecraft:obsidian",
                "minecraft:ice",
                "minecraft:packed_ice",
                "minecraft:snow_block",
                "minecraft:chest",
                "minecraft:terracotta",
                "minecraft:orange_terracotta",
                "minecraft:yellow_terracotta",
                "minecraft:brown_terracotta",
                "minecraft:red_terracotta",
                "minecraft:white_terracotta",
                "minecraft:light_gray_terracotta"
            ]
        });
        write_bundle(
            "block_tags.json",
            &[
                (
                    "minecraft:blocks_motion_in_heightmap",
                    motion_blocks.clone(),
                ),
                (
                    "minecraft:blocks_motion_in_heightmap_no_leaves",
                    motion_blocks,
                ),
                (
                    "minecraft:uncarvable",
                    serde_json::json!({"values": ["minecraft:bedrock"]}),
                ),
                (
                    "minecraft:cannot_support_snow_layer",
                    serde_json::json!({"values": ["minecraft:ice", "minecraft:packed_ice"]}),
                ),
            ],
        );
        write_bundle(
            "fluid_tags.json",
            &[
                (
                    "minecraft:water",
                    serde_json::json!({"values": ["minecraft:water"]}),
                ),
                (
                    "minecraft:lava",
                    serde_json::json!({"values": ["minecraft:lava"]}),
                ),
            ],
        );

        write_bundle(
            "features.json",
            &[
                (
                    "minecraft:ore_coal",
                    serde_json::json!({
                        "type": "minecraft:ore",
                        "size": 8,
                        "discard_chance_on_air_exposure": 0.0,
                        "targets": [{
                            "target": {
                                "predicate_type": "minecraft:block_match",
                                "block": "minecraft:stone"
                            },
                            "state": "minecraft:coal_ore"
                        }]
                    }),
                ),
                (
                    "minecraft:bonus_chest",
                    serde_json::json!({
                        "type": "minecraft:bonus_chest",
                        "config": {}
                    }),
                ),
                (
                    "minecraft:freeze_top_layer",
                    serde_json::json!({
                        "type": "minecraft:freeze_top_layer",
                        "config": {}
                    }),
                ),
            ],
        );
        write_bundle(
            "placed_features.json",
            &[
                (
                    "minecraft:ore_coal",
                    serde_json::json!({
                        "feature": "minecraft:ore_coal",
                        "placement": [
                            {"type": "minecraft:count", "count": 6},
                            {"type": "minecraft:in_square"},
                            {
                                "type": "minecraft:height_range",
                                "height": {
                                    "type": "minecraft:uniform",
                                    "min_inclusive": {"absolute": -32},
                                    "max_inclusive": {"absolute": 48}
                                }
                            },
                            {"type": "minecraft:biome"}
                        ]
                    }),
                ),
                (
                    "minecraft:bonus_chest",
                    serde_json::json!({
                        "feature": "minecraft:bonus_chest",
                        "placement": [
                            {"type": "minecraft:in_square"},
                            {"type": "minecraft:heightmap", "heightmap": "MOTION_BLOCKING_NO_LEAVES"},
                            {"type": "minecraft:biome"}
                        ]
                    }),
                ),
                (
                    "minecraft:freeze_top_layer",
                    serde_json::json!({
                        "feature": "minecraft:freeze_top_layer",
                        "placement": [{"type": "minecraft:biome"}]
                    }),
                ),
            ],
        );

        // Terrain oscillates across sea_level (32) and sea_level + 17 (49), so
        // warm/cold lakes, hills, caves, canyons, aquifers, and snow/ice all fire.
        let terrain_density = serde_json::json!({
            "type": "minecraft:add",
            "left": {
                "type": "minecraft:gradient",
                "axis": "y",
                "from_coordinate": 16,
                "to_coordinate": 60,
                "from_value": 1.0,
                "to_value": -1.0
            },
            "right": {
                "type": "minecraft:mul",
                "left": 0.75,
                "right": {
                    "type": "minecraft:noise",
                    "noise": "minecraft:terrain",
                    "xz_scale": 1.0,
                    "y_scale": 0.5
                }
            }
        });
        let surface_level = serde_json::json!({
            "type": "minecraft:add",
            "left": 38.0,
            "right": {
                "type": "minecraft:mul",
                "left": 14.0,
                "right": {
                    "type": "minecraft:noise",
                    "noise": "minecraft:terrain",
                    "xz_scale": 1.0,
                    "y_scale": 0.0
                }
            }
        });
        write_bundle(
            "settings.json",
            &[(
                "minecraft:synthetic_overworld",
                serde_json::json!({
                    "sea_level": 32,
                    "default_block": "minecraft:stone",
                    "default_fluid": "minecraft:water",
                    "legacy_random_source": false,
                    "noise": {"min_y": -32, "height": 96},
                    "noise_router": {
                        "temperature": 0.0,
                        "vegetation": 0.0,
                        "continents": 0.0,
                        "erosion": 0.0,
                        "depth": 0.0,
                        "ridges": 0.0,
                        "chunk_surface_level": surface_level,
                        "final_density": terrain_density
                    },
                    "aquifers": {
                        "barrier": {
                            "type": "minecraft:noise",
                            "noise": "minecraft:aquifer_barrier",
                            "xz_scale": 1.0,
                            "y_scale": 0.5
                        },
                        "fluid_level_floodedness": {
                            "type": "minecraft:noise",
                            "noise": "minecraft:aquifer_fluid_level_floodedness",
                            "xz_scale": 1.0,
                            "y_scale": 0.67
                        },
                        "fluid_level_spread": {
                            "type": "minecraft:noise",
                            "noise": "minecraft:aquifer_fluid_level_spread",
                            "xz_scale": 1.0,
                            "y_scale": 0.714
                        },
                        "lava": {
                            "type": "minecraft:noise",
                            "noise": "minecraft:aquifer_lava",
                            "xz_scale": 1.0,
                            "y_scale": 1.0
                        },
                        "exclusion": 0.0,
                        "surface_level": surface_level
                    },
                    "material_rule": "minecraft:synthetic_surface"
                }),
            )],
        );
        write_bundle(
            "dimension_types.json",
            &[(
                "minecraft:overworld",
                serde_json::json!({"min_y": -32, "height": 96}),
            )],
        );
        // Scale = 2 gives 4-chunk-wide checkerboard tiles: interior centers are
        // uniform single-biome 3×3s while boundary centers span mixed biome bitsets.
        write_bundle(
            "world_presets.json",
            &[(
                "minecraft:normal",
                serde_json::json!({
                    "dimensions": {
                        "minecraft:overworld": {
                            "type": "minecraft:overworld",
                            "generator": {
                                "type": "minecraft:noise",
                                "settings": "minecraft:synthetic_overworld",
                                "biome_source": {
                                    "type": "minecraft:checkerboard",
                                    "scale": 2,
                                    "biomes": [
                                        "minecraft:plains",
                                        "minecraft:snowy_taiga",
                                        "minecraft:eroded_badlands",
                                        "minecraft:frozen_ocean"
                                    ]
                                }
                            }
                        }
                    }
                }),
            )],
        );

        let data = GeneratorData::load(dir, registry).unwrap();
        assert!(data.warnings().is_empty(), "{:?}", data.warnings());
        SyntheticReuseFixture {
            data,
            registry,
            _dir: guard,
        }
    }

    fn neighborhood_positions(center: ChunkPos) -> [ChunkPos; 9] {
        std::array::from_fn(|i| {
            ChunkPos::new(
                center.x.wrapping_add(i as i32 % 3 - 1),
                center.z.wrapping_add(i as i32 / 3 - 1),
            )
        })
    }

    fn verify_worker_reuse_on_centers(
        generator: &OverworldGenerator,
        centers: &[ChunkPos],
        passes: &[&[usize]],
    ) -> (Vec<[ProtoChunk; 9]>, Vec<DecorateStats>) {
        // Baseline: a brand-new GeneratorWorker for every proto chunk and every
        // decorated 3×3 neighborhood. Snapshot each proto chunk before decoration
        // so we verify both proto and decorated equality without generating the
        // baseline twice.
        let mut fresh_proto: BTreeMap<(i32, i32), ProtoSnapshot> = BTreeMap::new();
        let mut fresh_decorated: Vec<[ProtoChunk; 9]> = Vec::with_capacity(centers.len());
        let mut fresh_stats: Vec<DecorateStats> = Vec::with_capacity(centers.len());
        for &center in centers {
            let positions = neighborhood_positions(center);
            let mut region =
                std::array::from_fn(|i| generator.worker().generate_proto(positions[i]).unwrap());
            for (pos, chunk) in positions.iter().zip(region.iter()) {
                fresh_proto.insert((pos.x, pos.z), ProtoSnapshot::of(chunk));
            }
            let stats = generator.worker().decorate(&mut region).unwrap();
            fresh_decorated.push(region);
            fresh_stats.push(stats);
        }

        // Candidate: ONE reused GeneratorWorker across multiple shuffled passes
        // of both proto generation and decoration.
        let mut reused = generator.worker();
        let all_positions: Vec<ChunkPos> = centers
            .iter()
            .flat_map(|&c| neighborhood_positions(c))
            .collect();

        for (pass_idx, &center_order) in passes.iter().enumerate() {
            assert_eq!(center_order.len(), centers.len());
            let mut proto_order: Vec<usize> = (0..all_positions.len()).collect();
            let proto_len = proto_order.len();
            let stride = if pass_idx.is_multiple_of(2) { 7 } else { 11 };
            let offset = (pass_idx * 5 + 3) % proto_len;
            proto_order.sort_by_key(|&i| (i * stride + offset) % proto_len);

            let mut reused_proto: BTreeMap<(i32, i32), ProtoChunk> = BTreeMap::new();
            for idx in proto_order {
                let pos = all_positions[idx];
                let chunk = reused.generate_proto(pos).unwrap();
                assert_proto_snapshot_equal(
                    &fresh_proto[&(pos.x, pos.z)],
                    &ProtoSnapshot::of(&chunk),
                    &format!("pass {pass_idx} proto ({}, {})", pos.x, pos.z),
                );
                reused_proto.insert((pos.x, pos.z), chunk);
            }

            for &center_idx in center_order {
                let center = centers[center_idx];
                let positions = neighborhood_positions(center);
                let mut region = std::array::from_fn(|i| {
                    reused_proto
                        .remove(&(positions[i].x, positions[i].z))
                        .unwrap()
                });
                let stats = reused.decorate(&mut region).unwrap();
                assert_eq!(
                    stats, fresh_stats[center_idx],
                    "pass {pass_idx} decorate stats center ({}, {})",
                    center.x, center.z
                );
                for (slot, (want, got)) in fresh_decorated[center_idx]
                    .iter()
                    .zip(region.iter())
                    .enumerate()
                {
                    assert_proto_chunk_byte_equal(
                        want,
                        got,
                        &format!(
                            "pass {pass_idx} decorated center ({}, {}) slot {slot}",
                            center.x, center.z
                        ),
                    );
                }
            }
            assert_eq!(reused.state.decor_standins.len(), 9);
        }
        // Verify release() drops cached surface-rule, uniform-biome, and
        // decoration scratch state cleanly and subsequent generation still
        // matches fresh workers byte-for-byte.
        assert!(reused.state.surface_rule.is_some());
        reused.release();
        assert!(reused.state.surface_rule.is_none());
        assert!(reused.state.uniform_biomes.cells.is_empty());
        assert!(reused.state.decor_standins.is_empty());
        if let Some(&center) = centers.last() {
            let chunk = reused.generate_proto(center).unwrap();
            assert_proto_snapshot_equal(
                &fresh_proto[&(center.x, center.z)],
                &ProtoSnapshot::of(&chunk),
                &format!("post-release proto ({}, {})", center.x, center.z),
            );
        }
        (fresh_decorated, fresh_stats)
    }

    #[test]
    fn temp_dir_guard_retries_existing_paths_and_cleans_up_on_drop() {
        let outer = TempDirGuard::create("horizon-temp-guard-test");
        let outer_path = outer.path().to_path_buf();
        assert!(outer_path.is_dir());
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            let mode = fs::symlink_metadata(&outer_path)
                .unwrap()
                .permissions()
                .mode();
            assert_eq!(mode & 0o777, 0o700);
        }

        let existing = outer.create_subdir("colliding");
        let sentinel = existing.join("keep.txt");
        fs::write(&sentinel, "sentinel").unwrap();

        let inner = TempDirGuard::create_with(outer.path(), |attempt| {
            if attempt == 0 {
                "colliding".to_owned()
            } else {
                format!("fresh-{attempt}")
            }
        });
        let inner_path = inner.path().to_path_buf();
        assert_eq!(inner_path, outer.path().join("fresh-1"));
        assert!(inner_path.is_dir());

        drop(inner);
        assert!(!inner_path.exists());
        assert_eq!(fs::read_to_string(&sentinel).unwrap(), "sentinel");

        drop(outer);
        assert!(!outer_path.exists());
    }

    #[test]
    fn worker_reuse_matches_fresh_workers_for_proto_and_decorated_chunks() {
        let fixture = build_synthetic_reuse_data();
        let generator = fixture.overworld().unwrap();

        // 3 disjoint 3×3 neighborhoods (27 proto chunks, 3 decorated regions)
        // covering all 4 biomes: uniform plains (1, 1), uniform snowy_taiga
        // (5, 1), and a mixed eroded_badlands + frozen_ocean boundary (7, 5).
        let centers = [
            ChunkPos::new(1, 1),
            ChunkPos::new(5, 1),
            ChunkPos::new(7, 5),
        ];
        let order_a = [2, 0, 1];
        let order_b = [1, 2, 0];
        let (decorated, decorate_stats) =
            verify_worker_reuse_on_centers(&generator, &centers, &[&order_a, &order_b]);
        for stats in &decorate_stats {
            assert_eq!(
                stats.failed, 0,
                "unexpected failed features: {:?}",
                stats.skipped
            );
            assert_eq!(
                stats.unsupported, 0,
                "unexpected unsupported features: {:?}",
                stats.skipped
            );
        }

        // Verify the synthetic world actually exercised surface rules, ores,
        // freezing/snow, and block entities so the equality test is non-vacuous.
        let coal_ore = fixture
            .registry
            .default_state("minecraft:coal_ore")
            .unwrap();
        let grass = fixture
            .registry
            .default_state("minecraft:grass_block")
            .unwrap();
        let deepslate = fixture
            .registry
            .default_state("minecraft:deepslate")
            .unwrap();
        let bedrock = fixture.registry.default_state("minecraft:bedrock").unwrap();
        let ice = fixture.registry.default_state("minecraft:ice").unwrap();
        let snow = fixture.registry.default_state("minecraft:snow").unwrap();
        let terracotta = fixture
            .registry
            .default_state("minecraft:terracotta")
            .unwrap();

        let mut saw_block_entities = false;
        let mut saw_coal_ore = false;
        let mut saw_grass = false;
        let mut saw_deepslate = false;
        let mut saw_bedrock = false;
        let mut saw_freeze_or_snow = false;
        let mut saw_terracotta = false;
        for region in &decorated {
            for chunk in region {
                if !chunk.block_entities.is_empty() {
                    saw_block_entities = true;
                }
                let ox = chunk.position().x * 16;
                let oz = chunk.position().z * 16;
                for y in -32..64 {
                    for lx in 0..16 {
                        for lz in 0..16 {
                            let b = chunk.terrain.block(ox + lx, y, oz + lz);
                            if b == coal_ore {
                                saw_coal_ore = true;
                            } else if b == grass {
                                saw_grass = true;
                            } else if b == deepslate {
                                saw_deepslate = true;
                            } else if b == bedrock {
                                saw_bedrock = true;
                            } else if b == ice || b == snow {
                                saw_freeze_or_snow = true;
                            } else if b == terracotta {
                                saw_terracotta = true;
                            }
                        }
                    }
                }
            }
        }
        assert!(saw_block_entities, "expected bonus_chest block entities");
        assert!(saw_coal_ore, "expected ore_coal feature blocks");
        assert!(saw_grass, "expected grass_block from surface rule");
        assert!(saw_deepslate, "expected deepslate from surface rule");
        assert!(saw_bedrock, "expected bedrock from surface rule");
        assert!(
            saw_freeze_or_snow,
            "expected ice or snow from freeze_top_layer"
        );
        assert!(
            saw_terracotta,
            "expected terracotta from eroded_badlands bandlands"
        );
    }

    /// Far columns of a cold biome have snow only if its features lay it in the real chunks.
    #[test]
    fn far_samples_snow_only_in_biomes_that_freeze_their_top_layer() {
        // How many of the snowy taiga's dry far columns have snow, and how many there are.
        let snow = |steps: serde_json::Value| {
            let mut fixture = build_synthetic_reuse_data();
            let (taiga, resources) = fixture.set_features("minecraft:snowy_taiga", steps);
            resources.placed.insert(
                "pack:frost".into(),
                r#"{"feature": {"type": "freeze_top_layer"}, "placement": []}"#.into(),
            );
            resources
                .feature_tags
                .insert("pack:cold".into(), r#"{"values": ["pack:frost"]}"#.into());
            let generator = fixture.overworld().unwrap();
            let mut worker = generator.worker();
            let mut samples: Vec<_> = worker
                .lod_grid(0, 0, 16, 32, true)
                .unwrap()
                .into_iter()
                .filter_map(|(sample, _)| sample)
                .collect();
            samples.extend((0..32).filter_map(|i| worker.surface_sample(i * 16, i * 16)));
            samples.retain(|sample| sample.biome == taiga && sample.water.is_none());
            assert!(!samples.is_empty(), "no dry snowy taiga in the sample");
            let snowy = samples.iter().filter(|sample| sample.snows).count();
            (snowy, samples.len())
        };
        let (snowy, dry) = snow(serde_json::json!([["minecraft:freeze_top_layer"]]));
        assert_eq!(snowy, dry);
        assert_eq!(snow(serde_json::json!(["#pack:cold"])), (dry, dry));
        assert_eq!(snow(serde_json::json!([["minecraft:ore_coal"]])), (0, dry));
    }

    /// A pack's `tags/worldgen/feature` file tags configured features. A placed feature of the same
    /// id is not in the tag, and a biome step can't name it.
    #[test]
    fn a_packs_feature_tag_is_not_a_placed_feature_tag() {
        let mut fixture = build_synthetic_reuse_data();
        let (plains, resources) =
            fixture.set_features("minecraft:plains", serde_json::json!(["#pack:frosts"]));
        resources.features.insert(
            "pack:frost".into(),
            r#"{"type":"minecraft:freeze_top_layer"}"#.into(),
        );
        resources.placed.insert(
            "pack:frost".into(),
            r#"{"feature":"pack:frost","placement":[]}"#.into(),
        );
        for tag in ["pack:frosts", "minecraft:can_spawn_from_bone_meal"] {
            resources.feature_tag_layers.push((
                tag.into(),
                "file/pack".into(),
                r#"{"values":["pack:frost"]}"#.into(),
            ));
        }

        let live = fixture.live_features();
        let (feature, placed) = (
            "minecraft:worldgen/feature",
            "minecraft:worldgen/placed_feature",
        );
        for (registry, tagged) in [(feature, true), (placed, false)] {
            assert_eq!(live.registry_contains(registry, "pack:frost"), Some(true));
            for tag in ["pack:frosts", "minecraft:can_spawn_from_bone_meal"] {
                assert_eq!(
                    live.registry_tag_contains(registry, "pack:frost", tag),
                    Some(tagged),
                    "{registry} {tag}"
                );
            }
        }
        assert_eq!(
            live.registry_tag_members(feature, "pack:frosts"),
            Some(&["pack:frost".to_owned()][..])
        );
        assert_eq!(live.registry_tag_members(placed, "pack:frosts"), None);
        assert!(live.bone_meal_features(plains).is_empty());
        drop(live);

        assert!(!fixture.data.freezes_top(plains));
        let error = fixture
            .overworld()
            .err()
            .expect("the biome step names no placed feature tag");
        assert!(
            error
                .to_string()
                .contains("unknown feature tag #pack:frosts"),
            "{error}"
        );
    }

    #[test]
    fn pack_feature_tags_merge_into_bone_meal_and_configured_tags() {
        let mut fixture = build_synthetic_reuse_data();
        let (plains, resources) = fixture.set_features(
            "minecraft:plains",
            serde_json::json!([["pack:base_flower", "pack:extra_flower"]]),
        );
        let flower = r#"{"type":"minecraft:no_op"}"#;
        resources
            .features
            .insert("pack:base_flower".into(), flower.into());
        resources
            .features
            .insert("pack:extra_flower".into(), flower.into());
        resources.placed.insert(
            "pack:base_flower".into(),
            r#"{"feature":"pack:base_flower","placement":[]}"#.into(),
        );
        resources.placed.insert(
            "pack:extra_flower".into(),
            r#"{"feature":"pack:extra_flower","placement":[]}"#.into(),
        );
        resources.feature_tags.insert(
            "minecraft:can_spawn_from_bone_meal".into(),
            r#"{"values":["pack:base_flower"]}"#.into(),
        );
        resources.feature_tag_layers.push((
            "minecraft:can_spawn_from_bone_meal".into(),
            "file/meadow".into(),
            r#"{"replace":false,"values":["pack:extra_flower"]}"#.into(),
        ));

        let live = fixture.live_features();
        assert_eq!(
            live.bone_meal_features(plains),
            &["pack:base_flower", "pack:extra_flower"]
        );
        assert_eq!(
            live.registry_tag_contains(
                "minecraft:worldgen/feature",
                "pack:extra_flower",
                "minecraft:can_spawn_from_bone_meal",
            ),
            Some(true)
        );
        drop(live);

        // A higher pack with replace:true drops earlier entries.
        let data = Arc::get_mut(&mut fixture.data).unwrap();
        data.feature_resources
            .as_mut()
            .unwrap()
            .feature_tag_layers
            .push((
                "minecraft:can_spawn_from_bone_meal".into(),
                "file/override".into(),
                r#"{"replace":true,"values":["pack:extra_flower"]}"#.into(),
            ));
        let replaced = fixture.live_features();
        assert_eq!(replaced.bone_meal_features(plains), &["pack:extra_flower"]);
        drop(replaced);

        // A higher pack that filters the tag file hides the game's flowers, so only the flower of
        // its own file, which does not replace, remains.
        let tag = "minecraft:can_spawn_from_bone_meal";
        let filter = crate::pack_filter::PackFilter::from_meta(
            "file/filter",
            &serde_json::json!({"filter": {"block": [{
                "namespace": "^minecraft$",
                "path": "^tags/worldgen/feature/can_spawn_from_bone_meal\\.json$"
            }]}}),
        )
        .unwrap();
        let data = Arc::get_mut(&mut fixture.data).unwrap();
        let resources = data.feature_resources.as_mut().unwrap();
        let (prepared, layers) = (
            resources.feature_tags.clone(),
            resources.feature_tag_layers.clone(),
        );
        let mut packs = super::super::overrides::WorldgenOverrides::default();
        packs.hide_mod_terrain(&filter, "feature_tags", prepared.keys());
        packs.add_tag(
            "feature_tags",
            tag,
            "file/filter",
            r#"{"values":["pack:extra_flower"]}"#.into(),
        );
        resources.feature_tags = packs.apply("feature_tags", prepared.clone());
        resources.feature_tag_layers = packs
            .tags("feature_tags")
            .map(|(id, pack, json)| (id.to_owned(), pack.to_owned(), json.to_owned()))
            .collect();
        let filtered = fixture.live_features();
        assert_eq!(filtered.bone_meal_features(plains), &["pack:extra_flower"]);
        drop(filtered);
        let data = Arc::get_mut(&mut fixture.data).unwrap();
        let resources = data.feature_resources.as_mut().unwrap();
        (resources.feature_tags, resources.feature_tag_layers) = (prepared, layers);

        // A file the codec rejects changes no entries, but its tag exists, empty, for the tags
        // that name it.
        let layers = &mut resources.feature_tag_layers;
        for (tag, json) in [
            ("demo:bad", r#"{"values":[false]}"#),
            (
                "minecraft:can_spawn_from_bone_meal",
                r##"{"values":["#demo:bad"]}"##,
            ),
            (
                "minecraft:can_spawn_from_bone_meal",
                r#"{"replace":true,"values":[false]}"#,
            ),
        ] {
            layers.push((tag.into(), "file/rejected".into(), json.into()));
        }
        let rejected = fixture.live_features();
        assert_eq!(rejected.bone_meal_features(plains), &["pack:extra_flower"]);
    }

    #[test]
    fn decoration_error_preserves_caller_chunks_and_standin_pool() {
        let fixture = build_synthetic_reuse_data();
        let generator = fixture.overworld().unwrap();

        // Populate the worker's recycled stand-in pool with 9 stand-ins from (1, 1).
        let mut worker = generator.worker();
        let positions_a = neighborhood_positions(ChunkPos::new(1, 1));
        let mut region_a = std::array::from_fn(|i| worker.generate_proto(positions_a[i]).unwrap());
        let _ = worker.decorate(&mut region_a).unwrap();
        assert_eq!(worker.state.decor_standins.len(), 9);

        // Build a second 3×3 neighborhood at (5, 1) and replace slot 0's terrain
        // with a terrain-stage chunk at the same position but mismatched height
        // (16 instead of 96). This passes the 3×3 position and stage checks and
        // trips the TerrainRegion::new InvalidChunks precondition check.
        let positions_b = neighborhood_positions(ChunkPos::new(5, 1));
        let mut bad_region =
            std::array::from_fn(|i| worker.generate_proto(positions_b[i]).unwrap());
        let min_y = bad_region[0].terrain.min_y();
        let mut mismatched = TerrainChunk::new(
            bad_region[0].position(),
            min_y,
            16,
            fixture.registry,
            fixture.data.block_states().clone(),
        )
        .unwrap();
        mismatched.set_generation_stage(PreLightChunkStage::Terrain);
        bad_region[0].terrain = mismatched;

        let before: Vec<ProtoSnapshot> = bad_region.iter().map(ProtoSnapshot::of).collect();
        let err = worker
            .decorate(&mut bad_region)
            .expect_err("mismatched chunk height must fail decoration");
        assert!(
            err.to_string().contains("InvalidChunks"),
            "unexpected error: {err}"
        );

        // Every caller chunk must remain byte-identical to its pre-call snapshot
        // (no recycled stand-ins from (1, 1) left in caller chunks).
        for (slot, (want, got)) in before.iter().zip(bad_region.iter()).enumerate() {
            assert_proto_snapshot_equal(
                want,
                &ProtoSnapshot::of(got),
                &format!("failed decorate slot {slot}"),
            );
        }
        assert_eq!(worker.state.decor_standins.len(), 9);

        // Subsequent decoration of a valid neighborhood on the same worker must
        // still match a fresh worker byte-for-byte.
        let mut fresh_region =
            std::array::from_fn(|i| generator.worker().generate_proto(positions_b[i]).unwrap());
        let fresh_stats = generator.worker().decorate(&mut fresh_region).unwrap();

        let mut reused_region =
            std::array::from_fn(|i| worker.generate_proto(positions_b[i]).unwrap());
        let reused_stats = worker.decorate(&mut reused_region).unwrap();
        assert_eq!(reused_stats, fresh_stats);
        for (slot, (want, got)) in fresh_region.iter().zip(reused_region.iter()).enumerate() {
            assert_proto_chunk_byte_equal(want, got, &format!("post-error slot {slot}"));
        }

        worker.release();
        assert!(worker.state.decor_standins.is_empty());
    }

    #[test]
    #[ignore = "daily"]
    fn worker_reuse_matches_fresh_workers_on_overworld_bundle() {
        let root = crate::test_prepared::mandatory_prepared_root("worldgen/world_presets.json");
        let registry = Box::leak(Box::new(crate::level::data::load_registry(&root).unwrap()));
        let data = GeneratorData::load(&root.join("worldgen"), registry).unwrap();
        let generator = OverworldGenerator::new(data, 12345).unwrap();
        let centers = [ChunkPos::new(0, 0), ChunkPos::new(3, 0)];
        let order_a = [1, 0];
        let order_b = [0, 1];
        let _ = verify_worker_reuse_on_centers(&generator, &centers, &[&order_a, &order_b]);
    }

    // Array order fixes the state IDs for both synthetic surface bundles.
    const SURFACE_BLOCKS: [(&str, bool, bool); 20] = [
        ("minecraft:air", true, false),
        ("minecraft:void_air", true, false),
        ("minecraft:cave_air", true, false),
        ("minecraft:stone", false, false),
        ("minecraft:water", false, true),
        ("minecraft:lava", false, true),
        ("minecraft:grass_block", false, false),
        ("minecraft:mycelium", false, false),
        ("minecraft:dirt", false, false),
        ("minecraft:sand", false, false),
        ("minecraft:bedrock", false, false),
        ("minecraft:packed_ice", false, false),
        ("minecraft:snow_block", false, false),
        ("minecraft:terracotta", false, false),
        ("minecraft:orange_terracotta", false, false),
        ("minecraft:yellow_terracotta", false, false),
        ("minecraft:brown_terracotta", false, false),
        ("minecraft:red_terracotta", false, false),
        ("minecraft:white_terracotta", false, false),
        ("minecraft:light_gray_terracotta", false, false),
    ];

    fn write_surface_blocks(dir: &TempDirGuard) -> &'static BlockRegistry {
        dir.create_subdir("blocks");

        let states_json: Vec<Value> = SURFACE_BLOCKS
            .iter()
            .map(|&(name, air, fluid)| {
                let state = if fluid {
                    serde_json::json!({"id": name, "properties": {"level": "0"}})
                } else {
                    serde_json::json!(name)
                };
                serde_json::json!([name, air, fluid, "x", state])
            })
            .collect();
        let defaults_json: serde_json::Map<String, Value> = SURFACE_BLOCKS
            .iter()
            .enumerate()
            .map(|(i, &(name, _, _))| (name.to_owned(), Value::from(i)))
            .collect();
        let facts_bytes = serde_json::to_vec(&serde_json::json!({
            "states": states_json,
            "defaults": defaults_json,
        }))
        .expect("serialize synthetic block facts");
        let (registry, _) =
            BlockRegistry::from_facts_json_bytes(&facts_bytes).expect("build block registry");
        let registry: &'static BlockRegistry = Box::leak(Box::new(registry));

        let flags: Vec<(bool, bool)> = SURFACE_BLOCKS
            .iter()
            .map(|&(_, air, fluid)| (air, fluid))
            .collect();
        dir.write_json("block_flags.json", &serde_json::json!(flags));

        let motion_blocks = serde_json::json!({
            "values": [
                "minecraft:stone",
                "minecraft:grass_block",
                "minecraft:dirt",
                "minecraft:sand",
                "minecraft:bedrock",
                "minecraft:water",
                "minecraft:lava"
            ]
        });
        dir.write_bundle(
            "block_tags.json",
            &[
                (
                    "minecraft:blocks_motion_in_heightmap",
                    motion_blocks.clone(),
                ),
                (
                    "minecraft:blocks_motion_in_heightmap_no_leaves",
                    motion_blocks,
                ),
                (
                    "minecraft:uncarvable",
                    serde_json::json!({"values": ["minecraft:bedrock"]}),
                ),
            ],
        );
        dir.write_bundle("biome_tags.json", &[]);
        dir.write_bundle("conditions.json", &[]);
        registry
    }

    #[test]
    fn distant_surface_sample_does_not_alias_sliced_y_coordinates() {
        let dir = TempDirGuard::create("horizon-wg-surface-slice-y");
        let registry = write_surface_blocks(&dir);
        dir.write_bundle("carvers.json", &[]);

        // One shared cached Y-gradient read through Y=0 (temperature) and Y=4096 (depth).
        // Under a 12-bit packed Y cache key, both slices collide and resolve desert + sand
        // instead of plains + grass_block inside Pipeline::surface_sample.
        dir.write_bundle(
            "densities.json",
            &[(
                "test:shared_y_grad",
                serde_json::json!({
                    "type": "minecraft:cache",
                    "input": {
                        "type": "minecraft:gradient",
                        "axis": "y",
                        "from_coordinate": 0,
                        "to_coordinate": 4096,
                        "from_value": 0.0,
                        "to_value": 1.0
                    }
                }),
            )],
        );

        let noise_names = [
            "minecraft:clay_bands_offset",
            "minecraft:surface",
            "minecraft:surface_secondary",
            "minecraft:badlands_surface",
            "minecraft:badlands_pillar",
            "minecraft:badlands_pillar_roof",
            "minecraft:iceberg_surface",
            "minecraft:iceberg_pillar",
            "minecraft:iceberg_pillar_roof",
        ];
        let noise_entries: Vec<(&str, Value)> = noise_names
            .iter()
            .map(|&name| (name, serde_json::json!({"base_octave": -4})))
            .collect();
        dir.write_bundle("noises.json", &noise_entries);

        dir.write_bundle(
            "biomes.json",
            &[
                (
                    "minecraft:plains",
                    serde_json::json!({
                        "temperature": 0.8,
                        "downfall": 0.4,
                        "has_precipitation": true,
                        "carvers": []
                    }),
                ),
                (
                    "minecraft:desert",
                    serde_json::json!({
                        "temperature": 2.0,
                        "downfall": 0.0,
                        "has_precipitation": false,
                        "carvers": []
                    }),
                ),
            ],
        );

        dir.write_bundle(
            "rules.json",
            &[(
                "test:surface",
                serde_json::json!({
                    "type": "minecraft:sequence",
                    "sequence": [
                        {
                            "type": "minecraft:condition",
                            "if_true": {
                                "type": "minecraft:stone_depth",
                                "offset": 0,
                                "add_surface_depth": false,
                                "secondary_depth_range": 0,
                                "surface_type": "floor"
                            },
                            "then_run": {
                                "type": "minecraft:sequence",
                                "sequence": [
                                    {
                                        "type": "minecraft:condition",
                                        "if_true": {
                                            "type": "minecraft:biome",
                                            "biome_is": ["minecraft:desert"]
                                        },
                                        "then_run": {
                                            "type": "minecraft:block",
                                            "result_state": "minecraft:sand"
                                        }
                                    },
                                    {
                                        "type": "minecraft:block",
                                        "result_state": "minecraft:grass_block"
                                    }
                                ]
                            }
                        }
                    ]
                }),
            )],
        );

        dir.write_bundle(
            "settings.json",
            &[(
                "minecraft:overworld",
                serde_json::json!({
                    "noise": {"min_y": 0, "height": 80},
                    "sea_level": 24,
                    "default_block": "minecraft:stone",
                    "default_fluid": "minecraft:water",
                    "legacy_random_source": false,
                    "disable_mob_generation": true,
                    "material_rule": "test:surface",
                    "noise_router": {
                        "temperature": {
                            "type": "minecraft:slice",
                            "axis": "y",
                            "coordinate": 0,
                            "input": "test:shared_y_grad"
                        },
                        "vegetation": 0.25,
                        "continents": 0.25,
                        "erosion": 0.0,
                        "depth": {
                            "type": "minecraft:slice",
                            "axis": "y",
                            "coordinate": 4096,
                            "input": "test:shared_y_grad"
                        },
                        "ridges": 0.0,
                        "chunk_surface_level": 48.0,
                        "final_density": {
                            "type": "minecraft:gradient",
                            "axis": "y",
                            "from_coordinate": 0,
                            "to_coordinate": 80,
                            "from_value": 2.0,
                            "to_value": -1.2
                        }
                    }
                }),
            )],
        );

        let point = |depth: f64| {
            serde_json::json!({
                "temperature": [0.0, 0.0],
                "humidity": [0.25, 0.25],
                "continentalness": [0.25, 0.25],
                "erosion": [0.0, 0.0],
                "depth": [depth, depth],
                "weirdness": [0.0, 0.0],
                "offset": 0.0
            })
        };
        dir.write_bundle(
            "world_presets.json",
            &[(
                "minecraft:normal",
                serde_json::json!({
                    "dimensions": {
                        "minecraft:overworld": {
                            "type": "minecraft:overworld",
                            "generator": {
                                "type": "minecraft:noise",
                                "settings": "minecraft:overworld",
                                "biome_source": {
                                    "type": "minecraft:multi_noise",
                                    "biomes": [
                                        {"biome": "minecraft:plains", "parameters": point(1.0)},
                                        {"biome": "minecraft:desert", "parameters": point(0.0)}
                                    ]
                                }
                            }
                        }
                    }
                }),
            )],
        );

        let data =
            GeneratorData::load(dir.path(), registry).expect("load synthetic generator data");
        let plains_id = data.biome_id("minecraft:plains").expect("plains biome id");
        let grass_id = registry
            .default_state("minecraft:grass_block")
            .expect("grass_block state");
        let generator = OverworldGenerator::for_world(
            data,
            0x005E_ED19_537B_i64,
            "minecraft:normal",
            "minecraft:overworld",
            false,
        )
        .expect("build synthetic overworld generator");
        let mut worker = generator.worker();

        for (x, z) in [
            (12, -20),
            (-12, 20),
            (0, 0),
            ((1 << 26) + 12, -(1 << 26) - 20),
        ] {
            let sample = worker
                .surface_sample(x, z)
                .expect("distant surface sample at sliced-Y column");
            assert_eq!(
                sample.biome, plains_id,
                "surface_sample biome at ({x}, {z}) must distinguish Y=0 and Y=4096 slices"
            );
            assert_eq!(
                sample.state, grass_id,
                "surface_sample material rule at ({x}, {z}) must resolve plains grass_block"
            );
        }

        let sample = worker
            .surface_sample(12, -20)
            .expect("surface sample at (12, -20)");
        let chunk = worker
            .generate_proto(ChunkPos::new(0, -2))
            .expect("proto chunk at (0, -2)");
        assert_eq!(sample.biome, chunk.biome_id_at(12, sample.height - 1, -20));
        assert_eq!(sample.state, chunk.block(12, sample.height - 1, -20));

        // Point biome queries (`carver_context`) also remain uncached and distinguish Y=0 / Y=4096.
        let point_quarts = [
            [3, 0, -5],
            [3, 1024, -5],
            [1 << 24, -1024, -(1 << 24)],
            [0, 0, 0],
        ];
        let point_biomes = worker.noise_biomes(&point_quarts);
        assert_eq!(point_biomes.len(), point_quarts.len());
        for (quart, got) in point_quarts.into_iter().zip(point_biomes) {
            assert_eq!(got.as_deref(), Some("minecraft:plains"), "quart {quart:?}");
        }
    }

    #[test]
    fn sharded_worldgen_caches_preserve_lookup_promotion_eviction_and_clear() {
        let same_shard_keys =
            |target_shard: usize, count: usize, y_offset: i32| -> Vec<(i32, i32)> {
                let mut keys = Vec::with_capacity(count);
                for x in 1.. {
                    let key = (x, y_offset);
                    if shard_of(key, CACHE_SHARDS) == target_shard {
                        keys.push(key);
                        if keys.len() == count {
                            break;
                        }
                    }
                }
                keys
            };
        let other_shard_key = |avoid_shard: usize| -> (i32, i32) {
            (1..)
                .map(|x| (x, -9999))
                .find(|&key| shard_of(key, CACHE_SHARDS) != avoid_shard)
                .unwrap()
        };

        // BiomeCache: hit in `now`, promote from `old` -> `now`, evict after two generations,
        // keep other shards intact, and drop everything on `clear`.
        let biome_cache = BiomeCache::new();
        let kept_key = (2, -3);
        let kept_shard = shard_of(kept_key, CACHE_SHARDS);
        let bystander_key = other_shard_key(kept_shard);
        let kept = Arc::new(BiomeChunk::new(ChunkPos::new(2, -3), -64, 64, BiomeId(7)).unwrap());
        let bystander = Arc::new(
            BiomeChunk::new(
                ChunkPos::new(bystander_key.0, bystander_key.1),
                -64,
                64,
                BiomeId(9),
            )
            .unwrap(),
        );
        biome_cache.insert(kept_key, kept.clone());
        biome_cache.insert(bystander_key, bystander.clone());
        assert!(Arc::ptr_eq(&biome_cache.get(&kept_key).unwrap(), &kept));

        let per_shard = (CACHE_LIMIT / CACHE_SHARDS).max(2);
        let half = per_shard / 2;
        let first_gen = same_shard_keys(kept_shard, half, 100);
        for &k in &first_gen {
            biome_cache.insert(k, kept.clone());
        }
        // `kept_key` rotated into `old` and must promote back to `now` on lookup.
        assert!(Arc::ptr_eq(&biome_cache.get(&kept_key).unwrap(), &kept));
        let (chunks, bytes) = biome_cache.census();
        assert!(chunks >= 2 && bytes > 0);
        // Two full generations of distinct keys in the same shard evict `kept_key`.
        let evict = same_shard_keys(kept_shard, per_shard, 200);
        for &k in &evict {
            biome_cache.insert(k, kept.clone());
        }
        assert!(biome_cache.get(&kept_key).is_none());
        assert!(Arc::ptr_eq(
            &biome_cache.get(&bystander_key).unwrap(),
            &bystander
        ));
        assert!(biome_cache.len() <= CACHE_LIMIT);
        biome_cache.clear();
        assert_eq!(biome_cache.len(), 0);
        assert_eq!(biome_cache.census().0, 0);

        // LatticeCache: hit, per-shard eviction without disturbing other shards, and `clear`.
        let lattice_cache = LatticeCache::new();
        let lat_key = (5, -9);
        let lat_shard = shard_of(lat_key, CACHE_SHARDS);
        let lat_bystander = other_shard_key(lat_shard);
        let sample = Arc::new(Vec::new());
        let sample_b = Arc::new(Vec::new());
        lattice_cache.insert(lat_key, sample.clone());
        lattice_cache.insert(lat_bystander, sample_b.clone());
        assert!(Arc::ptr_eq(&lattice_cache.get(&lat_key).unwrap(), &sample));
        let lat_cap = (LATTICE_CACHE_LIMIT / CACHE_SHARDS).max(1);
        for k in same_shard_keys(lat_shard, lat_cap, 300) {
            lattice_cache.insert(k, sample.clone());
        }
        assert!(lattice_cache.get(&lat_key).is_none());
        assert!(Arc::ptr_eq(
            &lattice_cache.get(&lat_bystander).unwrap(),
            &sample_b
        ));
        lattice_cache.clear();
        assert!(lattice_cache.get(&lat_bystander).is_none());

        // CarverCache: hit, per-shard eviction without disturbing other shards, and `clear`.
        let carver_cache = CarverCache::new();
        let carver_key = (1, 2);
        let carver_shard = shard_of(carver_key, CACHE_SHARDS);
        let carver_bystander = other_shard_key(carver_shard);
        let paths = Some(Arc::new(CarverPaths::default()));
        carver_cache.insert(carver_key, paths.clone());
        carver_cache.insert(carver_bystander, paths);
        assert!(matches!(carver_cache.get(&carver_key), Some(Some(_))));
        assert_eq!(carver_cache.len(), 2);
        let carver_cap = (CARVER_CACHE_LIMIT / CACHE_SHARDS).max(1);
        for k in same_shard_keys(carver_shard, carver_cap, 400) {
            carver_cache.insert(k, None);
        }
        assert!(carver_cache.get(&carver_key).is_none());
        assert!(matches!(carver_cache.get(&carver_bystander), Some(Some(_))));
        carver_cache.clear();
        assert_eq!(carver_cache.len(), 0);
    }

    #[test]
    fn chunk_generation_is_independent_of_chunk_order_and_thread_count() {
        use std::sync::Barrier;

        #[derive(Debug, PartialEq, Eq)]
        struct ChunkSnapshot {
            blocks: Vec<u32>,
            biomes: Vec<u32>,
            heightmaps: Vec<(HeightmapType, Vec<i32>)>,
            own_starts: Vec<(String, [i32; 2], Vec<u8>)>,
            direct_starts: Vec<(String, [i32; 2], Vec<u8>)>,
            referenced_starts: Vec<(String, [i32; 2], [i32; 3], [i32; 3])>,
        }

        fn serialize_starts(
            starts: Vec<Arc<super::super::structure::start::StructureStart>>,
        ) -> Vec<(String, [i32; 2], Vec<u8>)> {
            starts
                .into_iter()
                .map(|start| {
                    let tag = start.save().expect("synthetic structure start saves");
                    let bytes = horizon_core::nbt::write_network(
                        &tag,
                        horizon_core::nbt::Limits::default(),
                    )
                    .expect("serialize structure start NBT");
                    (start.name.clone(), [start.chunk.x, start.chunk.z], bytes)
                })
                .collect()
        }

        fn snapshot(worker: &mut GeneratorWorker, pos: ChunkPos) -> ChunkSnapshot {
            let mut chunk = worker
                .generate_proto(pos)
                .expect("synthetic proto chunk generates");
            // The `*_WG` maps are left unprimed after the terrain stage (vanilla
            // primes them on the first decoration read); prime them here, over
            // the terrain blocks, as that read would.
            for kind in HeightmapType::ALL {
                if chunk.terrain.heightmap(kind).is_none() {
                    chunk.terrain.prime_heightmaps(&[kind]).unwrap();
                }
            }
            let direct_starts = serialize_starts(worker.structure_starts(pos));
            let min_y = chunk.terrain.min_y();
            let height = chunk.terrain.height();
            let sections = (height / 16) as usize;
            let mut blocks = Vec::with_capacity(sections * 4096);
            let mut section_blocks = [0u32; 4096];
            for section in 0..sections {
                let section_y = min_y + (section as i32) * 16;
                assert!(
                    chunk.terrain.section_states(section_y, &mut section_blocks),
                    "in-bounds section y={section_y}"
                );
                blocks.extend_from_slice(&section_blocks);
            }
            let mut biomes = Vec::with_capacity(sections * 64);
            for section in 0..sections {
                biomes.extend(
                    chunk
                        .biomes()
                        .section(section)
                        .expect("in-bounds biome section")
                        .iter()
                        .map(|b| b.0),
                );
            }
            let heightmaps = HeightmapType::ALL
                .into_iter()
                .map(|kind| {
                    let map = chunk
                        .terrain
                        .heightmap(kind)
                        .expect("primed proto heightmap");
                    let mut values = Vec::with_capacity(256);
                    for z in 0..16 {
                        for x in 0..16 {
                            values.push(map.first_available(x, z).expect("in-bounds heightmap"));
                        }
                    }
                    (kind, values)
                })
                .collect();
            let own_starts = serialize_starts(chunk.own_starts());
            let referenced_starts = chunk
                .structures()
                .into_iter()
                .map(|(name, start_chunk, min, max)| {
                    (name.to_owned(), [start_chunk.x, start_chunk.z], min, max)
                })
                .collect();
            ChunkSnapshot {
                blocks,
                biomes,
                heightmaps,
                own_starts,
                direct_starts,
                referenced_starts,
            }
        }

        // Build a compact self-contained synthetic worldgen bundle exercising
        // multi-noise biomes, cached density functions, noise terrain, surface
        // rules, cave carving, and cross-chunk structure starts.
        let dir = TempDirGuard::create("horizon-wg-order-threads");
        let registry = write_surface_blocks(&dir);
        let state_count = registry.len();
        dir.write_bundle("densities.json", &[]);
        dir.write_bundle("template_pools.json", &[]);

        let rotate: Vec<[usize; 3]> = (0..state_count).map(|i| [i, i, i]).collect();
        let mirror: Vec<[usize; 2]> = (0..state_count).map(|i| [i, i]).collect();
        let full_block: Vec<bool> = SURFACE_BLOCKS
            .iter()
            .map(|&(_, air, fluid)| !air && !fluid)
            .collect();
        dir.write_json(
            "blocks/structure-blocks.json",
            &serde_json::json!({
                "rotate": rotate,
                "mirror": mirror,
                "full_block": full_block,
                "loot_containers": [],
                "block_entities": {},
            }),
        );

        let noise_names = [
            "minecraft:clay_bands_offset",
            "minecraft:surface",
            "minecraft:surface_secondary",
            "minecraft:badlands_surface",
            "minecraft:badlands_pillar",
            "minecraft:badlands_pillar_roof",
            "minecraft:iceberg_surface",
            "minecraft:iceberg_pillar",
            "minecraft:iceberg_pillar_roof",
            "minecraft:temperature",
            "minecraft:vegetation",
            "minecraft:continentalness",
            "minecraft:erosion",
            "minecraft:ridge",
            "minecraft:jagged",
        ];
        let noise_entries: Vec<(&str, Value)> = noise_names
            .iter()
            .map(|&name| (name, serde_json::json!({"base_octave": -4})))
            .collect();
        dir.write_bundle("noises.json", &noise_entries);

        dir.write_bundle(
            "carvers.json",
            &[(
                "minecraft:cave",
                serde_json::json!({
                    "type": "minecraft:cave",
                    "probability": 0.45,
                    "count": {"type": "minecraft:uniform", "min_inclusive": 1, "max_inclusive": 2},
                    "y": {
                        "type": "minecraft:uniform",
                        "min_inclusive": {"absolute": 8},
                        "max_inclusive": {"absolute": 44}
                    },
                    "thickness": {"type": "minecraft:uniform", "min_inclusive": 0.6, "max_exclusive": 1.4},
                    "room_vertical_radius_multiplier": {"type": "minecraft:uniform", "min_inclusive": 0.5, "max_exclusive": 1.0},
                    "horizontal_radius_multiplier": {"type": "minecraft:uniform", "min_inclusive": 0.6, "max_exclusive": 1.0},
                    "vertical_radius_multiplier": {"type": "minecraft:uniform", "min_inclusive": 0.6, "max_exclusive": 1.0},
                    "floor_level": {"type": "minecraft:uniform", "min_inclusive": -1.0, "max_exclusive": -0.5}
                }),
            )],
        );

        dir.write_bundle(
            "biomes.json",
            &[
                (
                    "minecraft:plains",
                    serde_json::json!({
                        "temperature": 0.8,
                        "downfall": 0.4,
                        "has_precipitation": true,
                        "carvers": ["minecraft:cave"]
                    }),
                ),
                (
                    "minecraft:desert",
                    serde_json::json!({
                        "temperature": 2.0,
                        "downfall": 0.0,
                        "has_precipitation": false,
                        "carvers": ["minecraft:cave"]
                    }),
                ),
                (
                    "minecraft:swamp",
                    serde_json::json!({
                        "temperature": 0.8,
                        "downfall": 0.9,
                        "has_precipitation": true,
                        "carvers": ["minecraft:cave"]
                    }),
                ),
                (
                    "minecraft:forest",
                    serde_json::json!({
                        "temperature": 0.7,
                        "downfall": 0.8,
                        "has_precipitation": true,
                        "carvers": ["minecraft:cave"]
                    }),
                ),
            ],
        );

        dir.write_bundle(
            "rules.json",
            &[(
                "test:surface",
                serde_json::json!({
                    "type": "minecraft:sequence",
                    "sequence": [
                        {
                            "type": "minecraft:condition",
                            "if_true": {
                                "type": "minecraft:stone_depth",
                                "offset": 0,
                                "add_surface_depth": false,
                                "secondary_depth_range": 0,
                                "surface_type": "floor"
                            },
                            "then_run": {
                                "type": "minecraft:sequence",
                                "sequence": [
                                    {
                                        "type": "minecraft:condition",
                                        "if_true": {
                                            "type": "minecraft:biome",
                                            "biome_is": ["minecraft:desert"]
                                        },
                                        "then_run": {
                                            "type": "minecraft:block",
                                            "result_state": "minecraft:sand"
                                        }
                                    },
                                    {
                                        "type": "minecraft:block",
                                        "result_state": "minecraft:grass_block"
                                    }
                                ]
                            }
                        },
                        {
                            "type": "minecraft:condition",
                            "if_true": {
                                "type": "minecraft:stone_depth",
                                "offset": 0,
                                "add_surface_depth": true,
                                "secondary_depth_range": 0,
                                "surface_type": "floor"
                            },
                            "then_run": {
                                "type": "minecraft:block",
                                "result_state": "minecraft:dirt"
                            }
                        }
                    ]
                }),
            )],
        );

        dir.write_bundle(
            "settings.json",
            &[(
                "minecraft:overworld",
                serde_json::json!({
                    "noise": {"min_y": 0, "height": 80},
                    "sea_level": 24,
                    "default_block": "minecraft:stone",
                    "default_fluid": "minecraft:water",
                    "legacy_random_source": false,
                    "disable_mob_generation": true,
                    "material_rule": "test:surface",
                    "noise_router": {
                        "temperature": {
                            "type": "minecraft:cache",
                            "input": {
                                "type": "minecraft:add",
                                "left": {
                                    "type": "minecraft:gradient",
                                    "axis": "x",
                                    "from_coordinate": -32,
                                    "to_coordinate": 32,
                                    "from_value": -1.0,
                                    "to_value": 1.0
                                },
                                "right": {
                                    "type": "minecraft:noise",
                                    "noise": "minecraft:temperature",
                                    "xz_scale": 1.0,
                                    "y_scale": 0.0
                                }
                            }
                        },
                        "vegetation": {
                            "type": "minecraft:cache",
                            "input": {
                                "type": "minecraft:add",
                                "left": {
                                    "type": "minecraft:gradient",
                                    "axis": "z",
                                    "from_coordinate": -32,
                                    "to_coordinate": 32,
                                    "from_value": -1.0,
                                    "to_value": 1.0
                                },
                                "right": {
                                    "type": "minecraft:noise",
                                    "noise": "minecraft:vegetation",
                                    "xz_scale": 1.0,
                                    "y_scale": 0.0
                                }
                            }
                        },
                        "continents": {
                            "type": "minecraft:cache",
                            "input": {
                                "type": "minecraft:noise",
                                "noise": "minecraft:continentalness",
                                "xz_scale": 1.0,
                                "y_scale": 0.0
                            }
                        },
                        "erosion": {
                            "type": "minecraft:cache",
                            "input": {
                                "type": "minecraft:noise",
                                "noise": "minecraft:erosion",
                                "xz_scale": 1.0,
                                "y_scale": 0.0
                            }
                        },
                        "depth": {
                            "type": "minecraft:gradient",
                            "axis": "y",
                            "from_coordinate": 0,
                            "to_coordinate": 80,
                            "from_value": 1.0,
                            "to_value": -1.0
                        },
                        "ridges": {
                            "type": "minecraft:slice",
                            "axis": "y",
                            "coordinate": 4096,
                            "input": {
                                "type": "minecraft:cache",
                                "input": {
                                    "type": "minecraft:noise",
                                    "noise": "minecraft:ridge",
                                    "xz_scale": 1.0,
                                    "y_scale": 0.0
                                }
                            }
                        },
                        "chunk_surface_level": 48.0,
                        "final_density": {
                            "type": "minecraft:add",
                            "left": {
                                "type": "minecraft:interpolated",
                                "cell_size_xz": 4,
                                "cell_size_y": 8,
                                "input": {
                                    "type": "minecraft:add",
                                    "left": {
                                        "type": "minecraft:gradient",
                                        "axis": "y",
                                        "from_coordinate": 0,
                                        "to_coordinate": 80,
                                        "from_value": 2.0,
                                        "to_value": -1.2
                                    },
                                    "right": {
                                        "type": "minecraft:noise",
                                        "noise": "minecraft:jagged",
                                        "xz_scale": 0.5,
                                        "y_scale": 0.25
                                    }
                                }
                            },
                            "right": {"type": "minecraft:beardifier"}
                        }
                    }
                }),
            )],
        );

        let all_biomes = serde_json::json!([
            "minecraft:plains",
            "minecraft:desert",
            "minecraft:swamp",
            "minecraft:forest"
        ]);
        dir.write_bundle(
            "structures.json",
            &[
                (
                    "minecraft:desert_pyramid",
                    serde_json::json!({
                        "type": "minecraft:desert_pyramid",
                        "biomes": &all_biomes,
                        "step": "surface_structures",
                        "terrain_adaptation": "beard_thin"
                    }),
                ),
                (
                    "minecraft:swamp_hut",
                    serde_json::json!({
                        "type": "minecraft:swamp_hut",
                        "biomes": &all_biomes,
                        "step": "surface_structures",
                        "terrain_adaptation": "none"
                    }),
                ),
            ],
        );
        dir.write_bundle(
            "structure_sets.json",
            &[
                (
                    "minecraft:desert_pyramids",
                    serde_json::json!({
                        "structures": [{"structure": "minecraft:desert_pyramid", "weight": 1}],
                        "placement": {
                            "type": "minecraft:random_spread",
                            "salt": 14357617,
                            "spacing": 2,
                            "separation": 1
                        }
                    }),
                ),
                (
                    "minecraft:swamp_huts",
                    serde_json::json!({
                        "structures": [{"structure": "minecraft:swamp_hut", "weight": 1}],
                        "placement": {
                            "type": "minecraft:random_spread",
                            "salt": 14357620,
                            "spacing": 2,
                            "separation": 1
                        }
                    }),
                ),
            ],
        );

        let param = |t: [f64; 2], h: [f64; 2]| {
            serde_json::json!({
                "temperature": t,
                "humidity": h,
                "continentalness": [-1.0, 1.0],
                "erosion": [-1.0, 1.0],
                "depth": [-1.0, 1.0],
                "weirdness": [-1.0, 1.0],
                "offset": 0.0
            })
        };
        dir.write_bundle(
            "world_presets.json",
            &[(
                "minecraft:normal",
                serde_json::json!({
                    "dimensions": {
                        "minecraft:overworld": {
                            "type": "minecraft:overworld",
                            "generator": {
                                "type": "minecraft:noise",
                                "settings": "minecraft:overworld",
                                "biome_source": {
                                    "type": "minecraft:multi_noise",
                                    "biomes": [
                                        {"biome": "minecraft:plains", "parameters": param([-1.0, 0.0], [-1.0, 0.0])},
                                        {"biome": "minecraft:desert", "parameters": param([0.0, 1.0], [-1.0, 0.0])},
                                        {"biome": "minecraft:swamp", "parameters": param([-1.0, 0.0], [0.0, 1.0])},
                                        {"biome": "minecraft:forest", "parameters": param([0.0, 1.0], [0.0, 1.0])}
                                    ]
                                }
                            }
                        }
                    }
                }),
            )],
        );

        let data =
            GeneratorData::load(dir.path(), registry).expect("load synthetic generator data");
        let seed = 0x005E_ED19_537A_i64;
        let new_generator = || {
            OverworldGenerator::for_world(
                data.clone(),
                seed,
                "minecraft:normal",
                "minecraft:overworld",
                true,
            )
            .expect("build synthetic overworld generator")
        };

        let mut order_a = Vec::with_capacity(16);
        for z in -2..2 {
            for x in -2..2 {
                order_a.push(ChunkPos::new(x, z));
            }
        }
        let mut order_b: Vec<ChunkPos> = order_a
            .iter()
            .copied()
            .rev()
            .filter(|pos| (pos.x + pos.z) & 1 != 0)
            .collect();
        order_b.extend(
            order_a
                .iter()
                .copied()
                .rev()
                .filter(|pos| (pos.x + pos.z) & 1 == 0),
        );
        assert_eq!(order_b.len(), order_a.len());
        assert_ne!(order_a, order_b);

        // Run 1: single worker in row-major order.
        let generator_a = new_generator();
        let mut worker_a = generator_a.worker();
        let mut results_a = BTreeMap::new();
        for &pos in &order_a {
            results_a.insert((pos.x, pos.z), snapshot(&mut worker_a, pos));
        }

        // Guard against vacuous passes: confirm biomes, surface blocks, and
        // structure starts/references are genuinely exercised across the grid.
        let mut seen_biomes = BTreeSet::new();
        let mut seen_blocks = BTreeSet::new();
        let mut total_own_starts = 0usize;
        let mut total_referenced_starts = 0usize;
        for snap in results_a.values() {
            assert_eq!(snap.own_starts, snap.direct_starts);
            seen_biomes.extend(snap.biomes.iter().copied());
            seen_blocks.extend(snap.blocks.iter().copied());
            total_own_starts += snap.own_starts.len();
            total_referenced_starts += snap.referenced_starts.len();
        }
        assert!(
            seen_biomes.len() >= 2,
            "expected multiple biomes across grid, got {seen_biomes:?}"
        );
        let grass_id = registry.default_state("minecraft:grass_block").unwrap().0;
        let sand_id = registry.default_state("minecraft:sand").unwrap().0;
        assert!(
            seen_blocks.contains(&grass_id) && seen_blocks.contains(&sand_id),
            "expected both grass_block and sand surface rules to trigger"
        );
        assert!(
            total_own_starts >= 4 && total_referenced_starts >= 4,
            "expected structure starts and references across grid, got own={total_own_starts} refs={total_referenced_starts}"
        );

        // Run 2: single worker in reversed checkerboard order on a fresh generator.
        let generator_b = new_generator();
        let mut worker_b = generator_b.worker();
        let mut results_b = BTreeMap::new();
        for &pos in &order_b {
            results_b.insert((pos.x, pos.z), snapshot(&mut worker_b, pos));
        }
        assert_eq!(
            results_b, results_a,
            "chunk output must be independent of chunk generation order"
        );

        // Run 3: 8 concurrent workers contending on a single fresh generator.
        let generator_c = new_generator();
        let barrier = Barrier::new(8);
        let results_c = Mutex::new(BTreeMap::new());
        std::thread::scope(|scope| {
            for tid in 0..8 {
                let generator = &generator_c;
                let barrier = &barrier;
                let results_c = &results_c;
                let order = &order_a;
                scope.spawn(move || {
                    let mut worker = generator.worker();
                    barrier.wait();
                    let mut local = Vec::new();
                    for pos in order.iter().copied().skip(tid).step_by(8) {
                        local.push(((pos.x, pos.z), snapshot(&mut worker, pos)));
                    }
                    let mut out = results_c.lock().unwrap();
                    for (key, snap) in local {
                        out.insert(key, snap);
                    }
                });
            }
        });
        assert_eq!(
            results_c.into_inner().unwrap(),
            results_a,
            "chunk output must be identical across 1 vs 8 concurrent workers"
        );
    }
}

#[cfg(test)]
mod missing_resource_tests {
    use super::*;

    #[test]
    fn a_level_needs_its_dimension_types_build_range() {
        let types = BTreeMap::from([
            (
                "litho:tall".to_owned(),
                r#"{"min_y":-64,"height":512}"#.to_owned(),
            ),
            ("litho:partial".to_owned(), r#"{"height":128}"#.to_owned()),
            ("litho:bad".to_owned(), r#"{"height":500}"#.to_owned()),
            ("minecraft:overworld".to_owned(), "{}".to_owned()),
        ]);
        let check = |ty: Value| checked_height(&types, &ty);
        for (ty, range) in [
            (Value::from("litho:tall"), (-64, 512)),
            // A pack broke this one.
            ("minecraft:overworld".into(), (-64, 384)),
            ("minecraft:the_end".into(), (0, 256)),
            ("overworld".into(), (-64, 384)),
            (":overworld".into(), (-64, 384)),
            (serde_json::json!({"min_y": 0, "height": 256}), (0, 256)),
        ] {
            let height = check(ty.clone()).unwrap();
            assert_eq!((height.min_y, height.height), range, "{ty}");
        }
        for ty in ["litho:gone", "minecraft:gone"] {
            assert!(matches!(
                check(ty.into()),
                Err(GeneratorError::Missing("dimension type", _))
            ));
        }
        for ty in [
            Value::from("litho:bad"),
            "litho:partial".into(),
            serde_json::json!({"min_y": 0, "height": 250}),
            Value::Null,
            7.into(),
            serde_json::json!([]),
        ] {
            assert!(matches!(check(ty), Err(GeneratorError::BuildRange(_))));
        }
    }

    /// Preparing the game's data again can't bring back a mod's file, so its
    /// absence names the mod, not the bundle.
    #[test]
    fn a_missing_mod_resource_names_its_namespace() {
        let added = GeneratorError::Missing("noise settings", "litho:gameplay".into());
        assert!(added.is_added_resource());
        assert!(GeneratorError::BuildRange("litho:tall".into()).is_added_resource());
        assert_eq!(
            added.to_string(),
            "invalid generator resources: missing noise settings litho:gameplay: the mod or data \
             pack that adds \"litho\" is not installed, or its file was left out (see \
             horizon-mod-content-warnings.txt)"
        );
        let vanilla = GeneratorError::Missing("noise settings", "minecraft:overworld".into());
        assert!(!vanilla.is_added_resource());
        assert_eq!(
            vanilla.to_string(),
            "invalid generator resources: missing noise settings minecraft:overworld"
        );
        // An empty namespace is vanilla's.
        assert!(!GeneratorError::Missing("noise settings", ":gone".into()).is_added_resource());
    }
}
