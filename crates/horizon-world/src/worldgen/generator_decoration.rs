//! FEATURES status over a 3×3 neighborhood of generated chunks.
//!
//! Placed features are resolved by name from the bundled feature registries.
//! Roots whose algorithm or bindings are not implemented are left out of
//! execution (but keep their place in vanilla's per-step feature ordering, so
//! decoration seeds of the remaining features are unchanged).
use super::{
    anchor::WorldGenerationContext,
    biome::BiomeId,
    biome_chunk::{BiomeRegion, BlockBiomeChunk},
    biome_predicate::BiomePredicateBindings,
    biome_source::ResolvedBiomeSource,
    biome_temperature::{BiomeTemperature, BiomeTemperatureSettings, TemperatureModifier},
    biome_weather::BiomeWeatherBindings,
    block_feature::FeatureBlockBindings,
    decoration::{DecorationWorld, FeatureDecorationPlan},
    feature::{FeatureBlocks, FeatureWorld},
    feature_catalog::FeatureCatalog,
    feature_graph::PlacedFeatureDefinition,
    feature_region::{RegionError, TerrainRegion},
    feature_sort::FeatureIdentity,
    generator::{
        DecorateStats, GenBlockStates, GeneratorData, GeneratorError, ProtoChunk, WorkerState,
    },
    mod_generators::VanillaStages,
    placement::{FeaturePlacer, LayerBlock, PlacementContext, PlacementQueryError},
    terrain::PreLightChunkStage,
    write_zone::{GenerationWriteZone, UpgradeWriteHeight},
};
use super::{
    generator_blocks::BlockBehavior,
    mod_features::{FaceSupport, journal},
    state_provider::{StateProviderBindings, StateProviderCatalog},
};
use crate::{
    block_collision::{DynamicCollisionWorld, ShulkerCollisionState},
    block_placement::BlockPlacementBindings,
    block_support::SupportType,
    block_survival::SurvivalWorld,
    dynamic_support::DynamicSupportWorld,
    fluid::{FluidKind, FluidState},
    heightmap::{HeightmapState, HeightmapType},
    level::ticks::{CapturedTick, CapturedTickKind},
    registry::{BlockStateId, StateSet},
};
use horizon_core::random::{WorldgenRandom, XoroshiroRandom};
use horizon_core::{
    biome::obfuscate_seed,
    geometry::{Axis, Direction, VoxelShape},
    position::{BlockPos, ChunkPos},
};
use serde_json::Value;
use std::collections::HashMap;
use std::{
    collections::{BTreeMap, BTreeSet},
    sync::Arc,
};
use {
    super::structure::start::{STEPS, place_in_chunk},
    horizon_core::bounding_box::BoundingBox,
};

pub(super) struct Decoration {
    plan: FeatureDecorationPlan,
    names: Vec<String>,
    /// Executable roots by identity, or why the root cannot be executed.
    features: Vec<Result<PlacedFeatureDefinition, String>>,
    /// Placed features of each biome's generation settings, by BiomeId: a
    /// bit per FeatureIdentity.
    biome_features: Vec<Vec<u64>>,
    bindings: FeatureBlockBindings,
    weather: Option<BiomeWeatherBindings>,
    blocks: FeatureBlocks,
    catalog: FeatureCatalog,
    /// Placed features referenced by name (feature pool elements), decoded lazily.
    named: std::sync::Mutex<HashMap<String, Option<Arc<PlacedFeatureDefinition>>>>,
    /// BlockBehaviour.Properties.postProcess: states whose worldgen writes mark
    /// their own position (mushrooms) or the one above (soul sand, magma).
    postprocess_self: Vec<BlockStateId>,
    postprocess_above: Vec<BlockStateId>,
    /// A superflat world's `FillLayerFeature`s (`TOP_LAYER_MODIFICATION`): the level Y and state
    /// of each layer that is not opaque to `MOTION_BLOCKING`, filled after the structures.
    pub(super) top_layers: Vec<(i32, BlockStateId)>,
}
fn resource(message: impl Into<String>) -> GeneratorError {
    GeneratorError::Resource(message.into())
}
/// Biomes in vanilla's possible-biome encounter order for this source.
fn possible_biomes(source: &ResolvedBiomeSource) -> Vec<String> {
    let mut seen = BTreeSet::new();
    let ordered: Vec<String> = match source {
        ResolvedBiomeSource::MultiNoise(source) => source
            .parameters()
            .entries()
            .iter()
            .map(|(_, name)| name.clone())
            .collect(),
        ResolvedBiomeSource::Regions(source) => source.biomes().map(str::to_owned).collect(),
        // Preserve the parent's feature order, including when the mapper is an identity.
        ResolvedBiomeSource::Mapped(base, mapper) => possible_biomes(base)
            .into_iter()
            .chain(mapper.additions().iter().cloned())
            .collect(),
        ResolvedBiomeSource::End(source) => [
            &source.center,
            &source.highlands,
            &source.midlands,
            &source.islands,
            &source.barrens,
        ]
        .into_iter()
        .cloned()
        .collect(),
        other => other
            .possible_biomes()
            .into_iter()
            .map(str::to_owned)
            .collect(),
    };
    ordered
        .into_iter()
        .filter(|name| seen.insert(name.clone()))
        .collect()
}
/// `FlatLevelGeneratorSettings.adjustGenerationSettings`: what a superflat world keeps of its
/// biome's generation settings.
#[derive(Clone, Copy, Debug)]
pub(super) struct FlatDecoration {
    /// `(!voidGen || biome is the_void) && decoration`: the biome's own placed features, but
    /// those of the two structure steps (and of the lakes step when `lakes` is on).
    pub(super) features: bool,
    /// `addLakes`: the lakes step is `createLakesList`.
    pub(super) lakes: bool,
}
/// `GenerationStep.Decoration` ordinals `adjustGenerationSettings` treats on their own.
const LAKES_STEP: usize = 1;
const UNDERGROUND_STRUCTURES_STEP: usize = 3;
const SURFACE_STRUCTURES_STEP: usize = 4;
/// `FlatLevelGeneratorSettings.createLakesList`.
const FLAT_LAKES: [&str; 2] = [
    "minecraft:lake_lava_underground",
    "minecraft:lake_lava_surface",
];
impl FlatDecoration {
    /// None of the biome's entries: the structure pieces alone, for a mod's chunk generator that
    /// asks for no features.
    pub(super) const NONE: Self = Self {
        features: false,
        lakes: false,
    };
    /// The settings' `features` and `lakes`, for layers that are all air (`void_gen`) or not and a
    /// biome that is the_void or not.
    pub(super) fn new(features: bool, lakes: bool, void_gen: bool, the_void: bool) -> Self {
        Self {
            features: (!void_gen || the_void) && features,
            lakes,
        }
    }
    /// Which of the biome's own entries step `step` keeps.
    fn keeps_biome_step(self, step: usize) -> bool {
        self.features
            && step != UNDERGROUND_STRUCTURES_STEP
            && step != SURFACE_STRUCTURES_STEP
            && !(self.lakes && step == LAKES_STEP)
    }
}
impl Decoration {
    pub(super) fn new(
        data: &Arc<GeneratorData>,
        source: &ResolvedBiomeSource,
    ) -> Result<Option<Self>, GeneratorError> {
        Self::new_with(data, source, None)
    }
    /// `new` for a superflat world (`flat`): its fixed biome's settings as
    /// `adjustGenerationSettings` leaves them. The steps stay (structures place in them);
    /// the `FillLayerFeature`s are `top_layers`.
    pub(super) fn new_with(
        data: &Arc<GeneratorData>,
        source: &ResolvedBiomeSource,
        flat: Option<FlatDecoration>,
    ) -> Result<Option<Self>, GeneratorError> {
        let Some(resources) = &data.feature_resources else {
            return Ok(None);
        };
        let registry = data.registry();
        let feature_tags = resources.placed_tag_definitions()?;
        let catalog =
            FeatureCatalog::from_resources(&resources.features, &resources.placed, &feature_tags)?;
        let biomes = Arc::new(BiomePredicateBindings::new(
            &data
                .biome_names()
                .iter()
                .enumerate()
                .map(|(i, name)| (name.to_string(), BiomeId(i as u32)))
                .collect(),
            &data.biome_tags,
        )?);
        let mut bindings = data
            .feature_block_bindings()?
            .with_fluid_tags(&resources.fluid_tags)?
            .with_biomes(biomes.clone());
        if let Some(structures) = &data.structures {
            bindings = bindings.with_structures(structures.clone());
        }
        if let Some(blocks) = &resources.blocks {
            bindings = bindings
                .with_block_properties(&blocks.properties)?
                .with_state_providers(
                    StateProviderBindings::new(
                        registry,
                        data.integers().clone(),
                        &data.block_tags,
                    )?
                    .with_block_properties(&blocks.properties)?
                    .with_fluid_tags(&resources.fluid_tags)?
                    .with_biomes(biomes),
                    StateProviderCatalog::from_resources(&resources.state_providers)?,
                    BlockPlacementBindings::new(
                        registry,
                        &blocks.properties,
                        &blocks.double_plants,
                        &blocks.mossy_carpets,
                    )?,
                )?;
        }
        let tags = feature_tags
            .build(|name, _| resources.placed.contains_key(name).then(|| name.to_owned()))
            .map_err(|e| resource(format!("feature tags: {e:?}")))?
            .tags;
        let mut ids = BTreeMap::<String, FeatureIdentity>::new();
        let mut names = Vec::new();
        let mut features = Vec::new();
        let mut identity = |name: &str| -> FeatureIdentity {
            *ids.entry(name.to_owned()).or_insert_with(|| {
                let id = FeatureIdentity(names.len() as u32);
                names.push(name.to_owned());
                features.push(
                    catalog
                        .placed_feature_with_blocks(&Value::from(name).to_string(), &bindings)
                        .map_err(|e| e.to_string()),
                );
                id
            })
        };
        let mut biome_features = vec![Vec::new(); data.biome_names().len()];
        let mut plan = Vec::new();
        for name in possible_biomes(source) {
            let id = data
                .biome_id(&name)
                .ok_or_else(|| resource(format!("unknown biome {name}")))?;
            let json: Value = serde_json::from_str(data.biome_json(id))?;
            let mut steps = Vec::new();
            for (index, step) in json["features"]
                .as_array()
                .into_iter()
                .flatten()
                .enumerate()
            {
                let mut list = Vec::new();
                // The builder takes the lakes first, then the biome's steps it keeps.
                if flat.is_some_and(|f| f.lakes) && index == LAKES_STEP {
                    for name in FLAT_LAKES {
                        let feature = identity(name);
                        list.push(feature);
                        set_feature_bit(&mut biome_features[id.0 as usize], feature);
                    }
                }
                if flat.is_some_and(|f| !f.keeps_biome_step(index)) {
                    steps.push(list);
                    continue;
                }
                let entries = match step {
                    Value::String(tag) if tag.starts_with('#') => tags
                        .get(&super::tags::identifier(&tag[1..])?)
                        .cloned()
                        .ok_or_else(|| resource(format!("unknown feature tag {tag}")))?,
                    Value::String(name) => vec![name.clone()],
                    Value::Array(values) => values
                        .iter()
                        .map(|v| {
                            v.as_str()
                                .map(str::to_owned)
                                .ok_or_else(|| resource("inline placed feature in biome"))
                        })
                        .collect::<Result<_, _>>()?,
                    _ => return Err(resource("biome feature step")),
                };
                for entry in entries {
                    let feature = identity(&super::tags::identifier(&entry)?);
                    list.push(feature);
                    set_feature_bit(&mut biome_features[id.0 as usize], feature);
                }
                steps.push(list);
            }
            // A biome with fewer steps still gets the lakes (`PlainBuilder` grows its list).
            if flat.is_some_and(|f| f.lakes) && steps.len() <= LAKES_STEP {
                steps.resize_with(LAKES_STEP, Vec::new);
                let lakes = FLAT_LAKES.map(&mut identity).to_vec();
                for &feature in &lakes {
                    set_feature_bit(&mut biome_features[id.0 as usize], feature);
                }
                steps.push(lakes);
            }
            plan.push((id, steps));
        }
        let plan = FeatureDecorationPlan::new(plan).map_err(|e| resource(e.to_string()))?;
        let weather = BiomeWeatherBindings::new(&bindings).ok();
        let states = |names: &[&str]| -> Vec<BlockStateId> {
            names
                .iter()
                .filter_map(|n| registry.default_state(n))
                .collect()
        };
        let postprocess_self = states(&["minecraft:brown_mushroom", "minecraft:red_mushroom"]);
        let postprocess_above = states(&["minecraft:soul_sand", "minecraft:magma_block"]);
        Ok(Some(Self {
            postprocess_self,
            postprocess_above,
            plan,
            names,
            features,
            biome_features,
            weather,
            blocks: FeatureBlocks::from_registry(registry)?,
            bindings,
            catalog,
            named: std::sync::Mutex::new(HashMap::new()),
            top_layers: Vec::new(),
        }))
    }
    fn named_feature(&self, name: &str) -> Option<Arc<PlacedFeatureDefinition>> {
        let mut named = self.named.lock().unwrap();
        named
            .entry(name.to_owned())
            .or_insert_with(|| {
                self.catalog
                    .placed_holder(name, &self.bindings)
                    .ok()
                    .map(Arc::new)
            })
            .clone()
    }
    /// Vanilla's feature identity and the step-local index/step mixed into
    /// `set_feature_seed`.
    pub(super) fn seed(&self, name: &str) -> Option<(u32, i32, i32)> {
        let identity = self.names.iter().position(|candidate| candidate == name)? as u32;
        let (index, step) = self.plan.seed(FeatureIdentity(identity))?;
        Some((identity, index as i32, step as i32))
    }
    /// Replays a feature's placement chain and the feature itself on a no-op
    /// world. This advances vanilla's random stream but writes no blocks, so a
    /// caller can reproduce the exact origins without generating terrain.
    pub(super) fn origins(
        &self,
        world_seed: i64,
        chunk: ChunkPos,
        mut biome_allows: impl FnMut([i32; 3]) -> bool,
    ) -> Vec<[i32; 3]> {
        let Some((identity, index, step)) = self.seed("minecraft:end_island_decorated") else {
            return Vec::new();
        };
        let Ok(feature) = &self.features[identity as usize] else {
            return Vec::new();
        };
        let blocks = self.blocks;
        let mut random = WorldgenRandom::new(XoroshiroRandom::new(0));
        let seed = random.set_decoration_seed(world_seed, chunk.x * 16, chunk.z * 16);
        random.set_feature_seed(seed, index, step);
        let mut world = OriginWorld {
            air: blocks.air,
            generation: WorldGenerationContext::new(0, 256, 0),
            biome_allows: &mut biome_allows,
        };
        let mut origins = Vec::new();
        let mut placer = FeaturePlacer::new();
        let _ = placer.place_with_biome_check(
            &feature.placement,
            &mut world,
            &mut random,
            [chunk.x * 16, 0, chunk.z * 16],
            FeatureIdentity(identity),
            |world, random, position| {
                origins.push(position);
                feature
                    .feature
                    .place(world, random, position, blocks)
                    .map(|_| true)
                    .map_err(|_| ())
            },
        );
        origins
    }
    /// Placed-feature roots that cannot run, with their decode errors.
    pub(super) fn unsupported(&self) -> Vec<(String, String)> {
        self.names
            .iter()
            .zip(&self.features)
            .filter_map(|(name, feature)| feature.as_ref().err().map(|e| (name.clone(), e.clone())))
            .collect()
    }
    pub(super) fn decorate(
        &self,
        data: &Arc<GeneratorData>,
        seed: i64,
        feature_seed_salt: i64,
        dimension: Option<&str>,
        generation: WorldGenerationContext,
        worker: &mut WorkerState,
        region: &mut [ProtoChunk; 9],
        clip: DecorationClip,
        level_random: &mut dyn super::structure::legacy::PieceRandom,
        structures: Option<&super::generator_structures::StructureState>,
    ) -> Result<DecorateStats, GeneratorError> {
        let center = region[4].position();
        for (i, chunk) in region.iter().enumerate() {
            let expected = ChunkPos::new(
                center.x.wrapping_add(i as i32 % 3 - 1),
                center.z.wrapping_add(i as i32 / 3 - 1),
            );
            if chunk.position() != expected {
                return Err(resource("decoration region is not a 3×3 neighborhood"));
            }
            if (chunk.terrain.generation_stage() as u8) < PreLightChunkStage::Terrain as u8 {
                return Err(resource("decoration requires terrain-stage chunks"));
            }
        }
        if region[4].is_decorated() {
            return Ok(DecorateStats::default());
        }
        // The full chunks of the region, before their terrain moves into it.
        let full: Vec<ChunkPos> = region
            .iter()
            .filter(|chunk| chunk.is_full())
            .map(|chunk| chunk.position())
            .collect();
        let (min_y, height, registry) = (
            region[4].terrain.min_y(),
            region[4].terrain.height(),
            region[4].terrain.registry(),
        );
        // Validate every fallible TerrainRegion, BiomeRegion, binding, and
        // stand-in precondition BEFORE moving caller terrain into stand-ins so
        // an error can never leave recycled stand-ins (with unrelated chunk
        // coordinates) inside caller chunks.
        if region.iter().any(|c| {
            c.terrain.min_y() != min_y
                || c.terrain.height() != height
                || !c.terrain.registry().same_installation(registry)
        }) {
            return Err(resource(RegionError::InvalidChunks.to_string()));
        }
        if !registry.same_installation(self.bindings.registry()) {
            return Err(resource(RegionError::InvalidBindings.to_string()));
        }
        let biomes = BiomeRegion::from_snapshots(
            region.each_ref().map(ProtoChunk::biome_snapshot),
            obfuscate_seed(seed),
        )
        .map_err(|e| resource(e.to_string()))?;
        // The blocks' facts: `BlockState.isSolidRender` and the rest, the
        // structure pieces ask them of the blocks around them.
        let tree_blocks = self
            .bindings
            .tree_blocks()
            .map_err(|e| resource(e.to_string()))?;
        while worker.decor_standins.len() < 9 {
            // A one-section stand-in while the region holds the terrain: it
            // is swapped back below and recycled across chunks on this worker.
            let empty = super::terrain::TerrainChunk::new(
                center,
                min_y,
                16,
                data.registry(),
                data.block_states().clone(),
            )
            .map_err(|e| resource(e.to_string()))?;
            worker.decor_standins.push(empty);
        }
        let mut standins = std::mem::take(&mut worker.decor_standins);
        let mut chunks = Vec::with_capacity(9);
        for chunk in region.iter_mut() {
            let empty = standins.pop().expect("pre-allocated 9 stand-ins");
            chunks.push(std::mem::replace(&mut chunk.terrain, empty));
        }
        // All `TerrainRegion::new` (including `ChunkIndex::new` uniqueness from
        // the 3×3 neighborhood check above) and `with_block_bindings`
        // preconditions were validated before swapping stand-ins into `region`.
        let terrain = TerrainRegion::new(chunks, generation)
            .and_then(|region| region.with_block_bindings(&self.bindings))
            .map(|region| {
                let region = region.with_world_seed(seed);
                match dimension {
                    Some(dimension) => region.with_dimension(dimension),
                    None => region,
                }
            })
            .map_err(|e| resource(e.to_string()))?;
        let structures_only = worker.structures_only;
        // `WorldGenRegion.ensureCanWrite` around an upgrading chunk.
        let upgrade_height = terrain
            .chunk(center.x, center.z)
            .map_err(|e| resource(e.to_string()))?;
        let upgrade_height = upgrade_height.is_upgrading().then(|| {
            let (min_y, height) = upgrade_height.height_for_generation();
            UpgradeWriteHeight::new(min_y, height)
        });
        let references = region[4].structure_starts.clone();
        let mut block_entities = Vec::new();
        for chunk in region.iter_mut() {
            block_entities.append(&mut chunk.block_entities);
        }
        let block_biomes = region.each_ref().map(ProtoChunk::current_block_biomes);
        let block_biomes = block_biomes
            .iter()
            .all(Option::is_some)
            .then(|| block_biomes.map(Option::unwrap));
        let mut world = World {
            block_entities,
            entities: Vec::new(),
            level_random,
            structure_mobs: worker.structure_mobs.clone(),
            starts: references.clone(),
            biome_names: data.biome_names(),
            blocks: data
                .feature_resources
                .as_ref()
                .and_then(|r| r.blocks.as_ref()),
            region: terrain,
            biomes,
            zone: GenerationWriteZone::new(center, 1),
            blocked: clip.features,
            center,
            block_biomes,
            decoration: self,
            temperatures: &mut worker.temperatures,
            behaviours: data.behaviours.as_deref(),
            // WorldGenRegion.isOutsideBuildHeight: the level's range, not the noise's.
            build: (min_y, min_y + height),
            shape_ticks: std::cell::RefCell::new(crate::level::Ticks::new(0)),
            seen_tags: Vec::new(),
            floor_bounds: [None; 9],
            shape_capture: std::cell::RefCell::new(Vec::new()),
            full,
            upgrade_height,
        };
        let mut stats = DecorateStats::default();
        let blocks = self.blocks;
        // ChunkGenerator.getWritableArea: the chunk's minimum Y + 1 to its maximum Y.
        let (low, tall) = upgrade_height.map_or((min_y, height), |_| (-64, 64));
        let chunk_box = BoundingBox::new(
            [center.x * 16, low + 1, center.z * 16],
            [center.x * 16 + 15, low + tall - 1, center.z * 16 + 15],
        );
        let mut structure_errors = 0;
        let result = self.plan.decorate_salted(
            &mut world,
            center,
            super::decoration::DecorationSeeds::salted(seed, feature_seed_salt),
            STEPS.len(),
            |world, random, decoration_seed, step| {
                let Some(structures) = structures else {
                    return Ok(());
                };
                let Some(in_step) = structures.by_step.get(step) else {
                    return Ok(());
                };
                // Features placed by a structure piece belong to the structure too.
                world.blocked = clip.structures;
                for (index, &structure) in in_step.iter().enumerate() {
                    random.set_feature_seed(decoration_seed, index as i32, step as i32);
                    for start in references.iter().filter(|s| s.structure == structure) {
                        let mut place_feature =
                            |world: &mut World<'_>,
                             random: &mut WorldgenRandom<XoroshiroRandom>,
                             name: &str,
                             pos: [i32; 3]| {
                                match self.named_feature(name) {
                                    Some(feature) => feature
                                        .place(world, random, pos, blocks)
                                        .map_err(|e| PlacementQueryError::Failed(e.to_string())),
                                    None => Ok(false),
                                }
                            };
                        if place_in_chunk(
                            start,
                            world,
                            &structures.resources,
                            &tree_blocks,
                            random,
                            chunk_box,
                            &mut place_feature,
                        )
                        .is_err()
                        {
                            structure_errors += 1;
                        }
                    }
                }
                world.blocked = clip.features;
                Ok(())
            },
            |world, placer, random, id, origin| {
                if structures_only {
                    return Ok(false);
                }
                let Ok(feature) = &self.features[id.0 as usize] else {
                    stats.unsupported += 1;
                    stats.skipped.insert(self.names[id.0 as usize].clone());
                    return Ok(false);
                };
                stats.placed += 1;
                let placed = placer.place_with_biome_check(
                    &feature.placement,
                    world,
                    random,
                    origin,
                    id,
                    |world, random, p| feature.feature.place(world, random, p, blocks),
                );
                if placed.is_err() {
                    stats.failed += 1;
                    stats.skipped.insert(self.names[id.0 as usize].clone());
                }
                Ok(placed.unwrap_or(false))
            },
        );
        // `FillLayerFeature.place` for the chunk: air at the layer's Y becomes the layer.
        // Fold into `result` so any error still restores caller terrain, stand-ins,
        // block entities, entities, and worker scratch before returning.
        let result = result
            .map_err(|e| GeneratorError::Stage("features", e.to_string()))
            .and_then(|()| {
                if !structures_only {
                    for &(y, state) in &self.top_layers {
                        for dz in 0..16 {
                            for dx in 0..16 {
                                let at = [center.x * 16 + dx, y, center.z * 16 + dz];
                                let current = world.block(at).map_err(|e| {
                                    GeneratorError::Stage("features", e.to_string())
                                })?;
                                if data.block_states().get(current).is_air() {
                                    world.set_block(at, state, 2).map_err(|e| {
                                        GeneratorError::Stage("features", e.to_string())
                                    })?;
                                }
                            }
                        }
                    }
                }
                Ok(())
            });
        let World {
            block_entities,
            entities,
            region: world_region,
            ..
        } = world;
        for terrain in world_region.into_chunks() {
            let p = terrain.position();
            let index = (p.z.wrapping_sub(center.z) + 1) * 3 + p.x.wrapping_sub(center.x) + 1;
            let standin = std::mem::replace(&mut region[index as usize].terrain, terrain);
            standins.push(standin);
        }
        worker.decor_standins = standins;
        for (pos, nbt) in block_entities {
            let index = ((pos[2] >> 4).wrapping_sub(center.z) + 1) * 3
                + (pos[0] >> 4).wrapping_sub(center.x)
                + 1;
            if let Some(chunk) = usize::try_from(index).ok().and_then(|i| region.get_mut(i)) {
                chunk.block_entities.push((pos, nbt));
            }
        }
        // WorldGenRegion.addFreshEntity: into the chunk holding the position.
        for nbt in entities {
            let Some(at) = block_of(&nbt) else {
                continue;
            };
            let index = ((at[2] >> 4).wrapping_sub(center.z) + 1) * 3
                + (at[0] >> 4).wrapping_sub(center.x)
                + 1;
            if let Some(chunk) = usize::try_from(index).ok().and_then(|i| region.get_mut(i)) {
                chunk.entities.push(nbt);
            }
        }
        result?;
        stats.failed += structure_errors;
        region[4]
            .terrain
            .update_retro_gen_status(PreLightChunkStage::Features.status());
        region[4]
            .terrain
            .set_generation_stage(PreLightChunkStage::Features);
        region[4].set_decorated();
        Ok(stats)
    }
}

/// The region chunk slot of chunk `cx`, `cz`, X-major in Z rows.
fn chunk_slot(center: ChunkPos, cx: i32, cz: i32) -> Option<usize> {
    let (dx, dz) = (
        i64::from(cx) - i64::from(center.x) + 1,
        i64::from(cz) - i64::from(center.z) + 1,
    );
    ((0..3).contains(&dx) && (0..3).contains(&dz)).then_some((dz * 3 + dx) as usize)
}

impl World<'_> {
    /// A block write at `[x, y, z]` may raise its chunk's heights up to y + 1.
    fn raise_floor_bound(&mut self, [x, y, z]: [i32; 3]) {
        if let Some(slot) = chunk_slot(self.center, x >> 4, z >> 4)
            && let Some(bound) = &mut self.floor_bounds[slot]
        {
            *bound = (*bound).max(y.saturating_add(1));
        }
    }
    /// `floor_bounds` for chunk `cx`, `cz`, computed from its heightmap on
    /// first use; `None` outside the region or without the heightmap.
    fn floor_bound(&mut self, cx: i32, cz: i32) -> Option<i32> {
        let slot = chunk_slot(self.center, cx, cz)?;
        if self.floor_bounds[slot].is_none() {
            let map = self
                .region
                .chunk(cx, cz)
                .ok()?
                .heightmap(HeightmapType::OceanFloorWg)?;
            let mut bound = i32::MIN;
            for x in 0..16 {
                for z in 0..16 {
                    bound = bound.max(map.first_available(x, z).ok()?);
                }
            }
            self.floor_bounds[slot] = Some(bound);
        }
        self.floor_bounds[slot]
    }
}
/// Advances a feature's random stream with no block storage; every write is
/// discarded. Placement modifiers still see the real biome and build bounds.
struct OriginWorld<'a> {
    air: BlockStateId,
    generation: WorldGenerationContext,
    biome_allows: &'a mut dyn FnMut([i32; 3]) -> bool,
}
impl FeatureWorld for OriginWorld<'_> {
    type Error = ();
    fn block(&mut self, _: [i32; 3]) -> Result<BlockStateId, ()> {
        Ok(self.air)
    }
    fn set_block(&mut self, _: [i32; 3], _: BlockStateId, _: i32) -> Result<bool, ()> {
        Ok(false)
    }
}
impl PlacementContext for OriginWorld<'_> {
    fn generation(&self) -> WorldGenerationContext {
        self.generation
    }
    fn min_y(&mut self) -> Result<i32, PlacementQueryError> {
        Ok(self.generation.min_y)
    }
    fn height(&mut self, _: HeightmapType, _: i32, _: i32) -> Result<i32, PlacementQueryError> {
        Ok(self.generation.min_y + self.generation.height)
    }
    fn max_y(&mut self) -> Result<i32, PlacementQueryError> {
        Ok(self.generation.min_y + self.generation.height - 1)
    }
    fn biome_allows_feature(
        &mut self,
        position: [i32; 3],
        _: FeatureIdentity,
    ) -> Result<bool, PlacementQueryError> {
        Ok((self.biome_allows)(position))
    }
}

/// One bit per destination chunk in the 3×3 region. A set bit blocks writes
/// from the corresponding placement pass. Vanilla levels leave both masks empty.
#[derive(Default)]
pub(super) struct DecorationClip {
    features: u16,
    structures: u16,
}

impl DecorationClip {
    pub(super) fn restrict(&mut self, slot: usize, stages: VanillaStages) {
        self.features |= u16::from(!stages.features) << slot;
        self.structures |= u16::from(!stages.structures) << slot;
    }
}

#[inline]
fn keeps_write(blocked: u16, center: ChunkPos, cx: i32, cz: i32) -> bool {
    blocked == 0 || chunk_slot(center, cx, cz).is_none_or(|slot| blocked & (1 << slot) == 0)
}

/// WorldGenRegion-style view: reads anywhere in the 3×3 region, writes within
/// the FEATURES step's write radius, biome lookups through the biome zoom.
struct World<'a> {
    full: Vec<ChunkPos>,
    block_entities: Vec<([i32; 3], horizon_core::nbt::Compound)>,
    entities: Vec<horizon_core::nbt::Compound>,
    level_random: &'a mut dyn super::structure::legacy::PieceRandom,
    structure_mobs: Option<Arc<dyn super::generator::StructureMobs>>,
    starts: Vec<Arc<super::structure::start::StructureStart>>,
    biome_names: &'a [Arc<str>],
    blocks: Option<&'a BlockBehavior>,
    region: TerrainRegion<GenBlockStates>,
    biomes: BiomeRegion<BiomeId>,
    zone: GenerationWriteZone,
    /// The current placement pass's mask from `DecorationClip`.
    blocked: u16,
    center: ChunkPos,
    /// The nine chunks' biome of every block, by `chunk_slot`; None when one of them has had
    /// its biomes replaced since they were worked out.
    block_biomes: Option<[Arc<BlockBiomeChunk<BiomeId>>; 9]>,
    decoration: &'a Decoration,
    temperatures: &'a mut [BiomeTemperature],
    behaviours: Option<&'a crate::level::Behaviours>,
    /// Inclusive minimum and exclusive maximum build height.
    build: (i32, i32),
    /// The tick capture `shape_update` passes to `updateShape`.
    shape_ticks: std::cell::RefCell<crate::level::Ticks>,
    /// The tags `block_matches_tag` was asked for, and their states: a chunk asks for a few.
    seen_tags: Vec<(Box<str>, Option<Arc<StateSet>>)>,
    /// Per region chunk (`chunk_slot`): a bound no
    /// OCEAN_FLOOR_WG first-available height in it exceeds, once asked.
    /// Heightmaps change only through this world's writes, which raise it.
    floor_bounds: [Option<i32>; 9],
    /// Reusable capture storage for shape updates in this decoration region.
    shape_capture: std::cell::RefCell<Vec<CapturedTick>>,
    /// The only heights written while the center chunk is upgrading.
    upgrade_height: Option<UpgradeWriteHeight>,
}
/// Read-only `LevelAccess` view of the decoration region for
/// `BlockState.updateShape` (writes go through `World::set_block`).
struct ShapeLevel<'w, 'a> {
    world: &'w World<'a>,
    random: horizon_core::random::LegacyRandom,
}
impl crate::level::BlockEntityNeighbors for ShapeLevel<'_, '_> {}
impl crate::level::LevelAccess for ShapeLevel<'_, '_> {
    fn block_state(&self, pos: BlockPos) -> BlockStateId {
        self.world
            .region
            .block([pos.x, pos.y, pos.z])
            .unwrap_or(BlockStateId(0))
    }
    fn set_raw(&mut self, _: BlockPos, _: BlockStateId) -> Option<BlockStateId> {
        None
    }
    fn is_loaded(&self, pos: BlockPos) -> bool {
        self.world.region.block([pos.x, pos.y, pos.z]).is_ok()
    }
    fn min_y(&self) -> i32 {
        self.world.build.0
    }
    fn max_y(&self) -> i32 {
        self.world.build.1
    }
    fn random(&mut self) -> &mut horizon_core::random::LegacyRandom {
        &mut self.random
    }
    fn game_time(&self) -> i64 {
        0
    }
    /// The parts' `canSurvive` answer for `state` at `pos`, asked before the block's own rule
    /// exactly as the live game's level asks it: a mod's answer replaces the rule, so a feature
    /// and a hand placement agree (#17943).
    fn before_can_survive(
        &self,
        _ticks: &crate::level::Ticks,
        pos: BlockPos,
        state: BlockStateId,
        survives: &mut Option<bool>,
    ) {
        *survives = crate::native_worldgen_hooks::can_survive(state, [pos.x, pos.y, pos.z]);
    }
    /// The parts of the soil `ground`'s answer for the plant `state` above it, asked before the
    /// plant's own `mayPlaceOn`, as the live game's level asks it.
    fn before_can_sustain_plant(
        &self,
        state: BlockStateId,
        ground: BlockStateId,
        ground_pos: BlockPos,
        sustains: &mut Option<bool>,
    ) {
        *sustains = crate::native_worldgen_hooks::can_sustain_plant(
            state,
            ground,
            [ground_pos.x, ground_pos.y, ground_pos.z],
        );
    }
    /// The parts' `mayPlaceOn` answer for the plant `state` on `ground` at `ground_pos`, asked
    /// where the plant's own rule would be.
    fn before_may_place_on(
        &self,
        state: BlockStateId,
        ground: BlockStateId,
        ground_pos: BlockPos,
        may: &mut Option<bool>,
    ) {
        *may = crate::native_worldgen_hooks::may_place_on(
            state,
            ground,
            [ground_pos.x, ground_pos.y, ground_pos.z],
        );
    }
    /// Lighting has not run during FEATURES: the light engine has no data for
    /// these chunks, so sky light reads zero too (MushroomBlock.canSurvive).
    fn sky_light(&self, _: BlockPos) -> i32 {
        0
    }
}
impl World<'_> {
    /// `BlockState.updateShape` of the state at `pos` against `neighbor`.
    fn shape_update(
        &self,
        behaviours: &crate::level::Behaviours,
        state: BlockStateId,
        pos: [i32; 3],
        direction: Direction,
        neighbor_pos: [i32; 3],
        neighbor: BlockStateId,
    ) -> (BlockStateId, Vec<CapturedTick>) {
        let mut level = ShapeLevel {
            world: self,
            random: horizon_core::random::LegacyRandom::new(0),
        };
        // The ticks updateShape schedules (LeavesBlock re-measuring its
        // distance, waterlogged blocks' fluid) go to the proto chunks. While
        // capturing, scheduling leaves the rest of `Ticks` untouched, so the
        // region keeps one instead of building one per update.
        let mut ticks = self.shape_ticks.borrow_mut();
        ticks.capture = Some(std::mem::take(&mut *self.shape_capture.borrow_mut()));
        let updated = behaviours.update_shape(
            &mut level,
            &mut ticks,
            state,
            BlockPos::new(pos[0], pos[1], pos[2]),
            direction,
            BlockPos::new(neighbor_pos[0], neighbor_pos[1], neighbor_pos[2]),
            neighbor,
        );
        (updated, ticks.capture.take().unwrap_or_default())
    }
    /// `state` at `pos` after a shape update against `neighbor`, with the ticks it asked for
    /// scheduled. Most blocks around a tree are ones that keep their shape, or its leaves.
    fn updated_shape(
        &mut self,
        behaviours: &crate::level::Behaviours,
        (state, pos): (BlockStateId, [i32; 3]),
        direction: Direction,
        (neighbor, neighbor_pos): (BlockStateId, [i32; 3]),
    ) -> Result<BlockStateId, PlacementQueryError> {
        if let Some(ticks) = behaviours.quiet_shape_update(state, neighbor) {
            if ticks {
                self.schedule_block_tick(pos, state, 1)?;
            }
            return Ok(state);
        }
        let (updated, ticks) =
            self.shape_update(behaviours, state, pos, direction, neighbor_pos, neighbor);
        self.schedule_captured(behaviours, ticks)?;
        Ok(updated)
    }
    /// Schedule ticks a shape update requested in the region's proto chunks.
    fn schedule_captured(
        &mut self,
        behaviours: &crate::level::Behaviours,
        mut ticks: Vec<CapturedTick>,
    ) -> Result<(), PlacementQueryError> {
        let result = (|| {
            for t in &ticks {
                let at = [t.pos.x, t.pos.y, t.pos.z];
                match t.kind {
                    CapturedTickKind::Block(block) => {
                        let state = behaviours.table.default_state(block);
                        self.schedule_block_tick(at, state, t.delay)?;
                    }
                    CapturedTickKind::Fluid(fluid) => {
                        // TerrainRegion uses tick_type_id, shared by source and flowing levels.
                        self.schedule_fluid_tick(at, fluid, t.delay)?;
                    }
                }
            }
            Ok(())
        })();
        ticks.clear();
        *self.shape_capture.borrow_mut() = ticks;
        result
    }
}
impl DecorationWorld for World<'_> {
    type Error = RegionError;
    fn min_section_y(&mut self) -> Result<i32, RegionError> {
        Ok(self
            .region
            .min_y()
            .map_err(|_| RegionError::InvalidChunks)?
            >> 4)
    }
    /// `BiomeRegion::present_in_chunk`: the distinct ids, ascending, from a
    /// bitset instead of sorting every quart of the column.
    fn chunk_biomes(&mut self, chunk: ChunkPos) -> Result<Vec<BiomeId>, RegionError> {
        let biomes = self.biomes.chunk(chunk).map_err(RegionError::Biome)?;
        // Ordinary registry ids fit in the stack array. Keep a spill for
        // unusually large modded registries without changing the ascending
        // iteration order of the bitset.
        let mut seen = [0u64; 128];
        let mut seen_spill = Vec::new();
        let mut last = None;
        for values in biomes.distinct_sections() {
            for &id in values {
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
        }
        let count = seen
            .iter()
            .chain(seen_spill.iter())
            .map(|bits| bits.count_ones() as usize)
            .sum();
        let mut out = Vec::with_capacity(count);
        for (word, &bits) in seen.iter().chain(seen_spill.iter()).enumerate() {
            let mut bits = bits;
            while bits != 0 {
                out.push(BiomeId(word as u32 * 64 + bits.trailing_zeros()));
                bits &= bits - 1;
            }
        }
        Ok(out)
    }
    fn set_currently_generating(&mut self, _: Option<FeatureIdentity>) -> Result<(), RegionError> {
        Ok(())
    }
}
impl World<'_> {
    /// Whether `position` is in one of the region's full chunks.
    fn is_full_chunk(&self, [x, _, z]: [i32; 3]) -> bool {
        self.full.iter().any(|p| p.x == x >> 4 && p.z == z >> 4)
    }
    /// Whether an upgrading center chunk lets height `y` be written.
    fn upgrade_allows(&self, y: i32) -> bool {
        self.upgrade_height.is_none_or(|height| height.contains(y))
    }
    #[inline]
    fn keeps(&self, [x, _, z]: [i32; 3]) -> bool {
        keeps_write(self.blocked, self.center, x >> 4, z >> 4)
    }
    fn can_write(&self, [x, y, z]: [i32; 3]) -> bool {
        self.zone.contains_block(BlockPos::new(x, y, z))
            && self.keeps([x, y, z])
            && self.upgrade_allows(y)
    }
}
impl journal::Sink for World<'_> {
    type Error = RegionError;

    fn target(&mut self, at: [i32; 3]) -> Result<journal::Target, RegionError> {
        // ensure_can_write already checked the zone. Validate residency *before* journalling;
        // every subsequent set_block uses this same resident chunk and a checked registry id.
        let chunk = self.region.chunk(at[0] >> 4, at[2] >> 4)?;
        Ok(
            if self.is_full_chunk(at)
                || !(chunk.min_y()..chunk.min_y() + chunk.height()).contains(&at[1])
            {
                journal::Target::Ignored
            } else {
                journal::Target::Proto
            },
        )
    }

    fn commit(&mut self, edits: Vec<journal::Edit>) -> Result<(), RegionError> {
        for edit in edits {
            match edit {
                journal::Edit::Block(at, state, flags) => {
                    self.set_block(at, state, flags)?;
                }
                journal::Edit::BlockEntity(at, nbt) => self
                    .set_block_entity(at, nbt)
                    .map_err(|_| RegionError::InvalidChunks)?,
            }
        }
        Ok(())
    }

    fn opaque(&self, kind: HeightmapType, state: BlockStateId) -> bool {
        // All nine chunks share the same state table.
        kind.is_opaque(self.region.chunks().next().unwrap().block_properties(state))
    }

    fn in_tag(&self, state: BlockStateId, tag: &str) -> Option<bool> {
        Some(
            self.decoration
                .bindings
                .tags
                .get(tag)
                .is_some_and(|s| s.contains(&state)),
        )
    }

    fn sturdy(
        &mut self,
        at: [i32; 3],
        state: BlockStateId,
        direction: Direction,
        support: FaceSupport,
    ) -> Result<bool, PlacementQueryError> {
        match support {
            FaceSupport::Full => self.state_face_sturdy(state, at, direction),
            FaceSupport::Center => self.state_center_sturdy(state, at, direction),
        }
    }

    fn attaches(
        &mut self,
        neighbour: [i32; 3],
        state: BlockStateId,
        direction: Direction,
    ) -> Result<bool, PlacementQueryError> {
        self.blocks()?
            .survival
            .can_attach(self, state, neighbour, direction)
            .map_err(query)
    }
}

impl FeatureWorld for World<'_> {
    type Error = RegionError;
    fn mod_feature_sink(&mut self) -> Option<&mut dyn journal::Sink<Error = RegionError>> {
        Some(self)
    }
    #[inline]
    fn block(&mut self, position: [i32; 3]) -> Result<BlockStateId, RegionError> {
        self.region.block(position)
    }
    fn scan_column(
        &mut self,
        position: [i32; 3],
        step: i32,
        limit: i32,
        keep: impl FnMut(BlockStateId) -> bool,
    ) -> Result<i32, RegionError> {
        self.region.scan_column(position, step, limit, keep)
    }
    fn set_block(
        &mut self,
        position: [i32; 3],
        state: BlockStateId,
        flags: i32,
    ) -> Result<bool, RegionError> {
        if !self.can_write(position) {
            return Ok(false);
        }
        // ImposterProtoChunk(chunk, false): setBlockState, setBlockEntity,
        // removeBlockEntity and markPosForPostProcessing change nothing, and
        // WorldGenRegion.setBlock still answers true.
        if self.is_full_chunk(position) {
            return Ok(true);
        }
        let old = self.region.set_block_worldgen(position, state)?;
        self.raise_floor_bound(position);
        // ProtoChunk keeps a block entity that already exists when the same kind
        // of block is set again (a chest turning waterlogged); other changes drop it.
        if !self.block_entities.is_empty() && old != state {
            let registry = self.decoration.bindings.registry();
            let same_block = registry.state(old).map(|s| s.name.as_str())
                == registry.state(state).map(|s| s.name.as_str());
            if !same_block {
                self.block_entities.retain(|(p, _)| *p != position);
            }
        }
        // WorldGenRegion.setBlock: BlockState.getPostProcessPos unless UPDATE_KNOWN_SHAPE.
        if flags & 16 == 0 {
            let [x, y, z] = position;
            let y = if self.decoration.postprocess_self.contains(&state) {
                y
            } else if self.decoration.postprocess_above.contains(&state) {
                y.wrapping_add(1)
            } else {
                return Ok(true);
            };
            self.region
                .chunk_mut(x >> 4, z >> 4)?
                .mark_postprocessing(x, y, z);
        }
        Ok(true)
    }
}
fn query(e: impl std::fmt::Display) -> PlacementQueryError {
    PlacementQueryError::Failed(e.to_string())
}
/// The blocks whose block entity is a `RandomizableContainer`: every
/// `RandomizableContainerBlockEntity` subclass (chest, trapped chest, barrel,
/// dispenser, dropper, hopper, shulker box, crafter) and the decorated pot, which
/// implements the interface on a plain `BlockEntity`. `RandomizableContainer`'s
/// `setBlockEntityLootTable` hands a loot table to those and to nothing else.
const RANDOMIZABLE_CONTAINERS: [&str; 25] = [
    "minecraft:chest",
    "minecraft:trapped_chest",
    "minecraft:barrel",
    "minecraft:dispenser",
    "minecraft:dropper",
    "minecraft:hopper",
    "minecraft:shulker_box",
    "minecraft:white_shulker_box",
    "minecraft:orange_shulker_box",
    "minecraft:magenta_shulker_box",
    "minecraft:light_blue_shulker_box",
    "minecraft:yellow_shulker_box",
    "minecraft:lime_shulker_box",
    "minecraft:pink_shulker_box",
    "minecraft:gray_shulker_box",
    "minecraft:light_gray_shulker_box",
    "minecraft:cyan_shulker_box",
    "minecraft:purple_shulker_box",
    "minecraft:blue_shulker_box",
    "minecraft:brown_shulker_box",
    "minecraft:green_shulker_box",
    "minecraft:red_shulker_box",
    "minecraft:black_shulker_box",
    "minecraft:crafter",
    "minecraft:decorated_pot",
];
/// Whether the block entity of a block of this name is a `RandomizableContainer`.
/// Every worldgen caller places a chest today, so the wider set is defensive.
fn randomizable_container(name: &str) -> bool {
    RANDOMIZABLE_CONTAINERS.contains(&name)
}

/// `RandomizableContainer.setBlockEntityLootTable` for a world that keeps block
/// entities as NBT: the compound a randomizable container's block entity takes, or
/// None when the block there is not one. The seed is drawn only where vanilla draws
/// it, inside the `instanceof RandomizableContainer` branch.
fn loot_table_nbt(
    registry: &crate::registry::BlockRegistry,
    state: BlockStateId,
    table: &str,
    random: &mut impl horizon_core::random::RandomSource,
) -> Option<horizon_core::nbt::Compound> {
    loot_table_nbt_for(&registry.state(state)?.name, table, random)
}
/// [`loot_table_nbt`] for the block named `name`, for worlds that read the
/// block's name themselves (the live level's `LevelFeatureWorld`).
pub(crate) fn loot_table_nbt_for(
    name: &str,
    table: &str,
    random: &mut impl horizon_core::random::RandomSource,
) -> Option<horizon_core::nbt::Compound> {
    use horizon_core::nbt::Tag;
    if !randomizable_container(name) {
        return None;
    }
    let mut nbt = horizon_core::nbt::Compound::new();
    nbt.insert("id".into(), Tag::String(name.into()));
    nbt.insert("LootTable".into(), Tag::String(table.into()));
    nbt.insert("LootTableSeed".into(), Tag::Long(random.next_long()));
    Some(nbt)
}
/// `SpikeFeature.placeSpike`'s crystal as entity NBT: `EndCrystal` with its
/// beam target and invulnerability, `snapTo(position, yaw, 0)`.
pub(crate) fn end_crystal_nbt(
    position: [f64; 3],
    yaw: f32,
    beam_target: Option<[i32; 3]>,
    invulnerable: bool,
) -> horizon_core::nbt::Compound {
    use horizon_core::nbt::Tag;
    let mut nbt = horizon_core::nbt::Compound::new();
    nbt.insert("id".into(), Tag::String("minecraft:end_crystal".into()));
    nbt.insert(
        "Pos".into(),
        Tag::List(position.iter().map(|v| Tag::Double(v.to_bits())).collect()),
    );
    nbt.insert(
        "Rotation".into(),
        Tag::List(vec![Tag::Float(yaw.to_bits()), Tag::Float(0)]),
    );
    nbt.insert("Invulnerable".into(), Tag::Byte(i8::from(invulnerable)));
    nbt.insert("ShowBottom".into(), Tag::Byte(1));
    if let Some(b) = beam_target {
        nbt.insert("beam_target".into(), Tag::IntArray(b.to_vec()));
    }
    nbt
}
/// A new End gateway's block entity after
/// `TheEndGatewayBlockEntity.setExitPosition(exit, exact)`.
pub(crate) fn end_gateway_exit_nbt(exit: [i32; 3], exact: bool) -> horizon_core::nbt::Compound {
    use horizon_core::nbt::Tag;
    let mut nbt = horizon_core::nbt::Compound::new();
    nbt.insert("id".into(), Tag::String("minecraft:end_gateway".into()));
    nbt.insert("Age".into(), Tag::Long(0));
    nbt.insert("exit_portal".into(), Tag::IntArray(exit.to_vec()));
    if exact {
        nbt.insert("ExactTeleport".into(), Tag::Byte(1));
    }
    nbt
}
impl World<'_> {
    fn state_center_sturdy(
        &mut self,
        state: BlockStateId,
        position: [i32; 3],
        direction: Direction,
    ) -> Result<bool, PlacementQueryError> {
        if let (None, Some(behaviours)) = (self.blocks, self.behaviours) {
            return Ok(behaviours.is_face_sturdy_center(state, direction));
        }
        let support = &self.blocks()?.support;
        support
            .is_face_sturdy(self, state, position, direction, SupportType::Center)
            .map_err(query)
    }
}
impl<'a> World<'a> {
    fn blocks(&self) -> Result<&'a BlockBehavior, PlacementQueryError> {
        self.blocks.ok_or(PlacementQueryError::Unavailable)
    }
}
/// Proto chunks hold no block entities, so dynamic shapes resolve to absent.
impl DynamicSupportWorld for World<'_> {
    type Error = PlacementQueryError;
    fn shulker_is_closed(&mut self, _: [i32; 3]) -> Result<Option<bool>, PlacementQueryError> {
        Ok(None)
    }
    fn moving_piston_shape(
        &mut self,
        _: [i32; 3],
    ) -> Result<Option<VoxelShape>, PlacementQueryError> {
        Ok(None)
    }
}
impl DynamicCollisionWorld for World<'_> {
    fn shulker_collision_state(
        &mut self,
        _: [i32; 3],
    ) -> Result<Option<ShulkerCollisionState>, PlacementQueryError> {
        Ok(None)
    }
}
impl SurvivalWorld for World<'_> {
    fn fluid_state(&mut self, position: [i32; 3]) -> Result<FluidState, PlacementQueryError> {
        self.region.fluid_state(position)
    }
    /// Unlit generation chunks report no sky or block light.
    fn raw_brightness(&mut self, _: [i32; 3], _: i32) -> Result<i32, PlacementQueryError> {
        Ok(0)
    }
    fn block_state(&mut self, position: [i32; 3]) -> Result<BlockStateId, PlacementQueryError> {
        self.region.block_state(position)
    }
}
impl PlacementContext for World<'_> {
    fn block_registry(&self) -> Option<&crate::registry::BlockRegistry> {
        Some(self.decoration.bindings.registry())
    }
    fn state_collision_empty(
        &mut self,
        state: BlockStateId,
        position: [i32; 3],
    ) -> Result<bool, PlacementQueryError> {
        let collision = &self.blocks()?.collision;
        collision
            .collision_shape(self, state, position)
            .map(|shape| shape.is_empty())
            .map_err(query)
    }
    /// RandomizableContainer.setBlockEntityLootTable: only a container block that
    /// is actually there takes the table, and then it draws the loot seed.
    fn set_block_entity_loot_table(
        &mut self,
        position: [i32; 3],
        table: &str,
        random: &mut impl horizon_core::random::RandomSource,
    ) -> Result<(), PlacementQueryError> {
        let chunk = self.region.chunk(position[0] >> 4, position[2] >> 4)?;
        let state = chunk.block(position[0], position[1], position[2]);
        let registry = self.decoration.bindings.registry();
        let Some(nbt) = loot_table_nbt(registry, state, table, random) else {
            return Ok(());
        };
        self.set_block_entity(position, nbt)
    }
    /// BeehiveDecorator: `getBlockEntity(pos, BEEHIVE)` then
    /// `storeBee(Occupant.create(ticks))` for each bee.
    fn store_beehive_occupants(
        &mut self,
        position: [i32; 3],
        ticks_in_hive: &[i32],
    ) -> Result<(), PlacementQueryError> {
        let chunk = self.region.chunk(position[0] >> 4, position[2] >> 4)?;
        let state = chunk.block(position[0], position[1], position[2]);
        let registry = self.decoration.bindings.registry();
        if !matches!(
            registry.state(state).map(|s| s.name.as_str()),
            Some("minecraft:bee_nest" | "minecraft:beehive")
        ) {
            return Ok(());
        }
        self.set_block_entity(position, super::tree::beehive_occupants(ticks_in_hive))
    }
    /// SpawnerBlockEntity.setEntityId: the next spawn data and no potentials.
    fn configure_spawner(
        &mut self,
        position: [i32; 3],
        entity: &str,
    ) -> Result<(), PlacementQueryError> {
        let chunk = self.region.chunk(position[0] >> 4, position[2] >> 4)?;
        let state = chunk.block(position[0], position[1], position[2]);
        let registry = self.decoration.bindings.registry();
        if registry.state(state).map(|s| s.name.as_str()) != Some("minecraft:spawner") {
            return Ok(());
        }
        self.set_block_entity(position, super::cave::dungeon_spawner_nbt(entity))
    }
    fn attachment_at(
        &mut self,
        position: [i32; 3],
        direction: Direction,
    ) -> Result<bool, PlacementQueryError> {
        let blocks = self.blocks()?;
        blocks
            .survival
            .can_attach_to(self, position, direction)
            .map_err(query)
    }
    fn next_world_boolean(&mut self) -> Result<bool, PlacementQueryError> {
        Ok(self.level_random.boolean())
    }
    fn next_world_float(&mut self) -> Result<f32, PlacementQueryError> {
        Ok(self.level_random.float())
    }
    fn next_world_int(&mut self, bound: i32) -> Result<i32, PlacementQueryError> {
        Ok(self.level_random.int(bound))
    }
    fn block_survives(
        &mut self,
        state: BlockStateId,
        position: [i32; 3],
    ) -> Result<bool, PlacementQueryError> {
        if let (None, Some(behaviours)) = (self.blocks, self.behaviours) {
            let mut level = ShapeLevel {
                world: self,
                random: horizon_core::random::LegacyRandom::new(0),
            };
            let mut ticks = crate::level::Ticks::new(0);
            let pos = BlockPos::new(position[0], position[1], position[2]);
            return Ok(behaviours.can_survive(&mut level, &mut ticks, pos, state));
        }
        let blocks = self.blocks()?;
        blocks
            .survival
            .can_survive(self, state, position)
            .map_err(query)
    }
    fn face_sturdy(
        &mut self,
        position: [i32; 3],
        direction: Direction,
    ) -> Result<bool, PlacementQueryError> {
        let state = self.region.block_state(position)?;
        self.state_face_sturdy(state, position, direction)
    }
    fn state_face_sturdy(
        &mut self,
        state: BlockStateId,
        position: [i32; 3],
        direction: Direction,
    ) -> Result<bool, PlacementQueryError> {
        // Without the exported support tables, fall back to the gameplay
        // behaviour's empty-level sturdiness cache.
        if let (None, Some(behaviours)) = (self.blocks, self.behaviours) {
            return Ok(behaviours.is_face_sturdy(state, direction));
        }
        let support = &self.blocks()?.support;
        support
            .is_face_sturdy(self, state, position, direction, SupportType::Full)
            .map_err(query)
    }
    fn center_sturdy(
        &mut self,
        position: [i32; 3],
        direction: Direction,
    ) -> Result<bool, PlacementQueryError> {
        let state = self.region.block_state(position)?;
        self.state_center_sturdy(state, position, direction)
    }
    fn can_occlude(&mut self, state: BlockStateId) -> Result<bool, PlacementQueryError> {
        if let Some(behaviours) = self.behaviours {
            return Ok(behaviours.has_flag(state, crate::level::data::state_flags::CAN_OCCLUDE));
        }
        let properties = &self.blocks()?.properties;
        let name = properties
            .registry()
            .state(state)
            .ok_or(PlacementQueryError::Unavailable)?
            .name
            .clone();
        Ok(properties.definition(&name).is_some_and(|d| d.can_occlude))
    }
    fn collision_full_block(
        &mut self,
        state: BlockStateId,
        position: [i32; 3],
    ) -> Result<bool, PlacementQueryError> {
        let collision = &self.blocks()?.collision;
        let shape = collision
            .collision_shape(self, state, position)
            .map_err(query)?;
        let [nx, ny, nz] = shape.sizes();
        Ok(!shape.is_empty()
            && [Axis::X, Axis::Y, Axis::Z]
                .into_iter()
                .all(|axis| shape.min(axis) == 0.0 && shape.max(axis) == 1.0)
            && (0..nx).all(|x| {
                (0..ny).all(|y| (0..nz).all(|z| shape.is_full(x as i32, y as i32, z as i32)))
            }))
    }
    fn add_entity(
        &mut self,
        mut nbt: horizon_core::nbt::Compound,
    ) -> Result<(), PlacementQueryError> {
        if self.blocked != 0 && block_of(&nbt).is_some_and(|at| !self.keeps(at)) {
            return Ok(());
        }
        if let Some(mobs) = self.structure_mobs.clone()
            && nbt.contains_key(&"horizon:finalize".into())
        {
            let at = block_of(&nbt).unwrap_or([0; 3]);
            let biome = self
                .biome_identity(at)
                .ok()
                .and_then(|b| self.biome_names.get(b.0 as usize))
                .map_or("", |n| &**n)
                .to_owned();
            let structures: Vec<String> = self
                .starts
                .iter()
                .filter(|s| s.pieces.iter().any(|p| p.bounding_box().is_inside(at)))
                .map(|s| s.name.clone())
                .collect();
            if mobs.finalize(&mut nbt, &biome, &structures, self.level_random) {
                nbt.remove(&"horizon:finalize".into());
            }
        }
        self.entities.push(nbt);
        Ok(())
    }
    /// SpikeFeature.placeSpike: the crystal is a fresh entity of the region,
    /// saved with the chunk.
    fn spawn_end_crystal(
        &mut self,
        position: [f64; 3],
        yaw: f32,
        beam_target: Option<[i32; 3]>,
        invulnerable: bool,
    ) -> Result<(), PlacementQueryError> {
        self.add_entity(end_crystal_nbt(position, yaw, beam_target, invulnerable))
    }
    fn set_block_entity(
        &mut self,
        position: [i32; 3],
        nbt: horizon_core::nbt::Compound,
    ) -> Result<(), PlacementQueryError> {
        // A refused block write keeps the old chunk's block entity too.
        if !self.keeps(position) || !self.upgrade_allows(position[1]) {
            return Ok(());
        }
        self.block_entities.retain(|(p, _)| *p != position);
        self.block_entities.push((position, nbt));
        Ok(())
    }
    /// WorldGenRegion.getBlockEntity creates the gateway's block entity when the
    /// block is an End gateway; TheEndGatewayBlockEntity.setExitPosition.
    fn configure_end_gateway(
        &mut self,
        position: [i32; 3],
        exit: [i32; 3],
        exact: bool,
    ) -> Result<(), PlacementQueryError> {
        let chunk = self.region.chunk(position[0] >> 4, position[2] >> 4)?;
        let state = chunk.block(position[0], position[1], position[2]);
        let registry = self.decoration.bindings.registry();
        if registry.state(state).map(|s| s.name.as_str()) != Some("minecraft:end_gateway") {
            return Ok(());
        }
        self.set_block_entity(position, end_gateway_exit_nbt(exit, exact))
    }
    fn world_seed(&mut self) -> Result<i64, PlacementQueryError> {
        self.region.world_seed()
    }
    fn dimension(&mut self) -> Result<&str, PlacementQueryError> {
        self.region.dimension()
    }
    fn update_shape_at_face(
        &mut self,
        position: [i32; 3],
        direction: Direction,
        flags: i32,
    ) -> Result<(), PlacementQueryError> {
        let Some(behaviours) = self.behaviours else {
            return Ok(());
        };
        let n = direction.normal();
        let neighbor_pos = [position[0] + n[0], position[1] + n[1], position[2] + n[2]];
        let state = self.region.block(position).map_err(query)?;
        let neighbor = self.region.block(neighbor_pos).map_err(query)?;
        let new_state = self.updated_shape(
            behaviours,
            (state, position),
            direction,
            (neighbor, neighbor_pos),
        )?;
        if new_state != state {
            self.set_block(position, new_state, flags & !1)
                .map_err(query)?;
        }
        let new_neighbor = self.updated_shape(
            behaviours,
            (neighbor, neighbor_pos),
            direction.opposite(),
            (new_state, position),
        )?;
        if new_neighbor != neighbor {
            self.set_block(neighbor_pos, new_neighbor, flags & !1)
                .map_err(query)?;
        }
        Ok(())
    }
    fn update_from_neighbour_shapes(
        &mut self,
        position: [i32; 3],
        flags: i32,
    ) -> Result<(), PlacementQueryError> {
        let Some(behaviours) = self.behaviours else {
            return Ok(());
        };
        let state = self.region.block(position).map_err(query)?;
        // Block.UPDATE_SHAPE_ORDER.
        let mut new_state = state;
        for direction in [
            Direction::West,
            Direction::East,
            Direction::North,
            Direction::South,
            Direction::Down,
            Direction::Up,
        ] {
            let n = direction.normal();
            let neighbor_pos = [position[0] + n[0], position[1] + n[1], position[2] + n[2]];
            let neighbor = self.region.block(neighbor_pos).map_err(query)?;
            let (updated, ticks) = self.shape_update(
                behaviours,
                new_state,
                position,
                direction,
                neighbor_pos,
                neighbor,
            );
            self.schedule_captured(behaviours, ticks)?;
            new_state = updated;
        }
        if new_state != state {
            self.set_block(position, new_state, flags).map_err(query)?;
        }
        Ok(())
    }
    fn ensure_can_write(&mut self, position: [i32; 3]) -> Result<bool, PlacementQueryError> {
        Ok(self.can_write(position))
    }
    /// ProtoChunk.setBlockState: the section and the stage's heightmaps
    /// (nothing on a full chunk: ImposterProtoChunk(chunk, false)).
    fn set_chunk_block(
        &mut self,
        position: [i32; 3],
        state: BlockStateId,
    ) -> Result<(), PlacementQueryError> {
        if self.is_full_chunk(position) || !self.keeps(position) {
            return Ok(());
        }
        self.region
            .set_block_worldgen(position, state)
            .map_err(|e| query(format!("{e:?}")))?;
        self.raise_floor_bound(position);
        Ok(())
    }
    fn section_column(
        &mut self,
        [x, y, z]: [i32; 3],
        states: &mut [BlockStateId],
    ) -> Result<bool, PlacementQueryError> {
        let chunk = self.region.chunk(x >> 4, z >> 4)?;
        Ok(chunk.read_column([x, y, z], states))
    }
    /// BulkSectionAccess write: section storage only, no heightmap updates.
    fn set_section_block(
        &mut self,
        [x, y, z]: [i32; 3],
        state: BlockStateId,
    ) -> Result<(), PlacementQueryError> {
        if !self.keeps([x, y, z]) {
            return Ok(());
        }
        self.region
            .chunk_mut(x >> 4, z >> 4)?
            .set_block_raw(x, y, z, state)
            .map_err(|e| query(format!("{e:?}")))?;
        Ok(())
    }
    fn set_section_run(
        &mut self,
        [x, y, z]: [i32; 3],
        len: i32,
        old: BlockStateId,
        state: BlockStateId,
    ) -> Result<(), PlacementQueryError> {
        if !self.keeps([x, y, z]) {
            return Ok(());
        }
        self.region
            .chunk_mut(x >> 4, z >> 4)?
            .replace_run([x, y, z], len, old, state)
            .map_err(|e| query(format!("{e:?}")))
    }
    fn replace_section_rows(
        &mut self,
        low: [i32; 3],
        rows: &[[u32; 32]],
        choose: &mut dyn FnMut(BlockStateId) -> Option<BlockStateId>,
    ) -> Result<Option<bool>, PlacementQueryError> {
        // These rows are not asked per block: none while heights are limited.
        if self.upgrade_height.is_some() {
            return Ok(None);
        }
        // One ore vein can cross several chunks. Check each destination separately.
        let (zone, center, blocked) = (self.zone, self.center, self.blocked);
        (self.region)
            .replace_rows(
                low,
                rows,
                |chunk| {
                    zone.contains_chunk(chunk) && keeps_write(blocked, center, chunk.x, chunk.z)
                },
                choose,
            )
            .map(Some)
            .map_err(|e| query(format!("{e:?}")))
    }
    /// Generation regions contain no entities.
    fn unobstructed_block(&mut self, _: [i32; 3]) -> Result<bool, PlacementQueryError> {
        Ok(true)
    }
    fn destroy_block_without_entity(
        &mut self,
        position: [i32; 3],
        _drop_resources: bool,
    ) -> Result<bool, PlacementQueryError> {
        let chunk = self.region.chunk(position[0] >> 4, position[2] >> 4)?;
        let state = chunk.block(position[0], position[1], position[2]);
        if chunk.block_properties(state).is_air() {
            return Ok(false);
        }
        let air = self
            .decoration
            .bindings
            .registry()
            .default_state("minecraft:air")
            .ok_or(PlacementQueryError::Unavailable)?;
        self.set_block(position, air, 3).map_err(query)
    }
    fn biome_should_freeze(
        &mut self,
        biome: BiomeId,
        position: [i32; 3],
        require_edge: bool,
    ) -> Result<bool, PlacementQueryError> {
        let weather = self
            .decoration
            .weather
            .as_ref()
            .ok_or(PlacementQueryError::Unavailable)?;
        let temperature = &self.temperatures[biome.0 as usize];
        let settings = temperature.settings();
        let snow_start_offset = temperature.snow_start_offset();
        if cannot_freeze_fast_with_snow_start_offset(
            settings,
            position[1],
            self.sea_level()?,
            snow_start_offset,
        ) {
            return Ok(false);
        }
        let mut temperature = std::mem::replace(
            &mut self.temperatures[biome.0 as usize],
            BiomeTemperature::with_snow_start_offset(settings, snow_start_offset),
        );
        let result = weather.should_freeze(self, &mut temperature, position, require_edge);
        self.temperatures[biome.0 as usize] = temperature;
        result
    }
    fn biome_should_snow(
        &mut self,
        biome: BiomeId,
        position: [i32; 3],
    ) -> Result<bool, PlacementQueryError> {
        let weather = self
            .decoration
            .weather
            .as_ref()
            .ok_or(PlacementQueryError::Unavailable)?;
        let temperature = &self.temperatures[biome.0 as usize];
        let settings = temperature.settings();
        let snow_start_offset = temperature.snow_start_offset();
        if cannot_snow_fast_with_snow_start_offset(
            settings,
            position[1],
            self.sea_level()?,
            snow_start_offset,
        ) {
            return Ok(false);
        }
        let mut temperature = std::mem::replace(
            &mut self.temperatures[biome.0 as usize],
            BiomeTemperature::with_snow_start_offset(settings, snow_start_offset),
        );
        let result = weather.should_snow(self, &mut temperature, position);
        self.temperatures[biome.0 as usize] = temperature;
        result
    }
    /// Lighting has not run during FEATURES; block light reads zero.
    fn block_brightness(&mut self, _: [i32; 3]) -> Result<i32, PlacementQueryError> {
        Ok(0)
    }
    fn fluid_state(&mut self, position: [i32; 3]) -> Result<FluidState, PlacementQueryError> {
        self.region.fluid_state(position)
    }
    fn sea_level(&mut self) -> Result<i32, PlacementQueryError> {
        self.region.sea_level()
    }
    // A feature can request deferred work even when its block write was rejected
    // (e.g. lakes mark the blocks above the cavity). Check the destination here too.
    fn schedule_fluid_tick(
        &mut self,
        position: [i32; 3],
        fluid: FluidKind,
        delay: i32,
    ) -> Result<(), PlacementQueryError> {
        if !self.keeps(position) {
            return Ok(());
        }
        self.region.schedule_fluid_tick(position, fluid, delay)
    }
    fn mark_postprocessing(&mut self, position: [i32; 3]) -> Result<(), PlacementQueryError> {
        if !self.keeps(position) {
            return Ok(());
        }
        self.region.mark_postprocessing(position)
    }
    fn water_at(&mut self, position: [i32; 3]) -> Result<bool, PlacementQueryError> {
        self.region.water_at(position)
    }
    fn schedule_block_tick(
        &mut self,
        position: [i32; 3],
        block: BlockStateId,
        delay: i32,
    ) -> Result<(), PlacementQueryError> {
        if !self.keeps(position) {
            return Ok(());
        }
        self.region.schedule_block_tick(position, block, delay)
    }
    fn noise_biome_is(&mut self, quart: [i32; 3], id: &str) -> Result<bool, PlacementQueryError> {
        // Read the stored quart directly. biome_identity applies the block-position zoom.
        let biome = self.region.noise_biome(&self.biomes, quart)?;
        let name = self
            .biome_names
            .get(biome.0 as usize)
            .ok_or_else(|| query("unknown biome in the generation palette"))?;
        Ok(name.as_ref() == id)
    }
    fn biome_identity(&mut self, position: [i32; 3]) -> Result<BiomeId, PlacementQueryError> {
        // Vanilla `ChunkAccess.getBiome` clamps Y to the level height before
        // the stored-biome lookup, so an above-limit position (emerald
        // attempts reach y 480) resolves as the top row's biome, with the
        // zoom corner pick made at the clamped Y.
        let position = [
            position[0],
            position[1].clamp(self.build.0, self.build.1 - 1),
            position[2],
        ];
        if let Some(chunks) = &self.block_biomes
            && let Some(slot) = chunk_slot(self.center, position[0] >> 4, position[2] >> 4)
        {
            return Ok(*chunks[slot].biome(position));
        }
        self.region
            .biome_at(
                &self.biomes,
                BlockPos::new(position[0], position[1], position[2]),
            )
            .copied()
            .map_err(Into::into)
    }
    fn biome_name(&self, biome: BiomeId) -> Option<&str> {
        self.biome_names.get(biome.0 as usize).map(AsRef::as_ref)
    }
    fn biome_allows_feature(
        &mut self,
        position: [i32; 3],
        feature: FeatureIdentity,
    ) -> Result<bool, PlacementQueryError> {
        let biome = self.biome_identity(position)?;
        let bits = &self.decoration.biome_features[biome.0 as usize];
        let word = feature.0 as usize / 64;
        Ok(bits
            .get(word)
            .is_some_and(|w| w >> (feature.0 % 64) & 1 != 0))
    }
    fn block_state(&mut self, position: [i32; 3]) -> Result<BlockStateId, PlacementQueryError> {
        // WorldGenRegion reaches past the nine chunks held here, to chunks with no
        // terrain yet: a wide piece's processors read every block of its template.
        if self
            .region
            .chunk(position[0] >> 4, position[2] >> 4)
            .is_err()
        {
            let built = (self.region.min_y()?..=self.region.max_y()?).contains(&position[1]);
            let air = if built {
                "minecraft:air"
            } else {
                "minecraft:void_air"
            };
            let registry = self.decoration.bindings.registry();
            return Ok(registry.default_state(air).unwrap());
        }
        self.region.block_state(position)
    }
    /// TerrainRegion::block_matches_tag (the region holds the same tag
    /// table), with the last tag's states kept: predicates ask one tag for
    /// many positions (environment scans), and the table is keyed by name.
    fn block_matches_tag(
        &mut self,
        position: [i32; 3],
        tag: &str,
    ) -> Result<bool, PlacementQueryError> {
        let state = self.region.block(position)?;
        let seen = self.seen_tags.iter().position(|(name, _)| **name == *tag);
        let slot = seen.unwrap_or_else(|| {
            let states = self.decoration.bindings.tags.get(tag).cloned();
            self.seen_tags.push((tag.into(), states));
            self.seen_tags.len() - 1
        });
        let states = &self.seen_tags[slot].1;
        Ok(states
            .as_ref()
            .is_some_and(|states| states.contains(&state)))
    }
    fn max_y(&mut self) -> Result<i32, PlacementQueryError> {
        self.region.max_y()
    }
    fn layer_block(&mut self, position: [i32; 3]) -> Result<LayerBlock, PlacementQueryError> {
        self.region.layer_block(position)
    }
    fn generation(&self) -> WorldGenerationContext {
        self.region.generation()
    }
    fn min_y(&mut self) -> Result<i32, PlacementQueryError> {
        self.region.min_y()
    }
    fn height(&mut self, kind: HeightmapType, x: i32, z: i32) -> Result<i32, PlacementQueryError> {
        // An empty chunk's heightmaps sit at the bottom: gravity processors
        // ask for columns as far out as the reads above.
        if self.region.chunk(x >> 4, z >> 4).is_err() {
            return self.region.min_y();
        }
        self.region.height(kind, x, z)
    }
    /// OreFeature's search for a column under its blob, without a trait call
    /// per column. Defers to `height` when a heightmap still has to be primed.
    fn any_height_at_least(
        &mut self,
        kind: HeightmapType,
        [x0, z0]: [i32; 2],
        size: i32,
        y: i32,
    ) -> Result<Option<bool>, PlacementQueryError> {
        let (x1, z1) = (
            x0.wrapping_add(size).wrapping_sub(1),
            z0.wrapping_add(size).wrapping_sub(1),
        );
        if size < 0 || x1 < x0 || z1 < z0 {
            return Ok(None);
        }
        // Most ore attempts in To The Max's tall range sit above every
        // column: answered from the chunks' bounds without reading columns.
        if kind == HeightmapType::OceanFloorWg {
            let mut below = true;
            for cx in x0 >> 4..=x1 >> 4 {
                for cz in z0 >> 4..=z1 >> 4 {
                    below &= self.floor_bound(cx, cz).is_some_and(|bound| bound < y);
                }
            }
            if below {
                return Ok(Some(false));
            }
        }
        for cx in x0 >> 4..=x1 >> 4 {
            for cz in z0 >> 4..=z1 >> 4 {
                if !self
                    .region
                    .chunk(cx, cz)
                    .is_ok_and(|c| c.heightmap(kind).is_some())
                {
                    return Ok(None);
                }
            }
        }
        // Any column will do, so each chunk's part of the square is read
        // from its heightmap in one go.
        for cx in x0 >> 4..=x1 >> 4 {
            let xs = [x0.max(cx << 4) & 15, x1.min((cx << 4) + 15) & 15];
            for cz in z0 >> 4..=z1 >> 4 {
                let zs = [z0.max(cz << 4) & 15, z1.min((cz << 4) + 15) & 15];
                let map = self.region.chunk(cx, cz)?.heightmap(kind).unwrap();
                if map.any_first_available_at_least(xs, zs, y) {
                    return Ok(Some(true));
                }
            }
        }
        Ok(Some(false))
    }
}

/// The block an entity's `Pos` is in.
fn block_of(nbt: &horizon_core::nbt::Compound) -> Option<[i32; 3]> {
    let Some(horizon_core::nbt::Tag::List(p)) = nbt.get(&"Pos".into()) else {
        return None;
    };
    Some(std::array::from_fn(|i| match p.get(i) {
        Some(horizon_core::nbt::Tag::Double(b)) => f64::from_bits(*b).floor() as i32,
        _ => 0,
    }))
}

/// Marks `feature` in a biome's feature bitset (one bit per feature identity).
fn set_feature_bit(bits: &mut Vec<u64>, feature: FeatureIdentity) {
    let word = feature.0 as usize / 64;
    if bits.len() <= word {
        bits.resize(word + 1, 0);
    }
    bits[word] |= 1 << (feature.0 % 64);
}
/// Vanilla 26.3 `Biome.shouldFreeze` / `warmEnoughToRain` /
/// `getHeightAdjustedTemperature` fast check: when `modifier == None` and `y`
/// is at or below `snow_line::height_cooling_start` (`sea_level + 17`), height
/// cooling is not applied, so temperature is identically `base_temperature`
/// (`>= 0.15_f32` is `false` for `< 0.15_f32` or `NaN`). Note `shouldFreeze`
/// intentionally ignores `has_precipitation`.
#[inline]
#[cfg(test)]
fn cannot_freeze_fast(settings: BiomeTemperatureSettings, y: i32, sea_level: i32) -> bool {
    cannot_freeze_fast_with_snow_start_offset(settings, y, sea_level, None)
}

#[inline]
pub(crate) fn cannot_freeze_fast_with_snow_start_offset(
    settings: BiomeTemperatureSettings,
    y: i32,
    sea_level: i32,
    snow_start_offset: Option<i32>,
) -> bool {
    settings.modifier == TemperatureModifier::None
        && settings.base_temperature >= 0.15_f32
        && y <= super::snow_line::height_cooling_start_with_offset(sea_level, snow_start_offset)
}

/// Vanilla 26.3 `Biome.shouldSnow` checks
/// `getPrecipitationAt(pos, seaLevel) != Precipitation.SNOW`, which is always
/// false when `!has_precipitation` at every height in addition to the
/// `warmEnoughToRain` fast check.
#[inline]
#[cfg(test)]
fn cannot_snow_fast(settings: BiomeTemperatureSettings, y: i32, sea_level: i32) -> bool {
    cannot_snow_fast_with_snow_start_offset(settings, y, sea_level, None)
}

#[inline]
pub(crate) fn cannot_snow_fast_with_snow_start_offset(
    settings: BiomeTemperatureSettings,
    y: i32,
    sea_level: i32,
    snow_start_offset: Option<i32>,
) -> bool {
    !settings.has_precipitation
        || cannot_freeze_fast_with_snow_start_offset(settings, y, sea_level, snow_start_offset)
}

#[cfg(test)]
mod tests {
    use super::{
        BiomeTemperature, BiomeTemperatureSettings, BlockPos, ChunkPos, DecorationClip,
        TemperatureModifier, VanillaStages, cannot_freeze_fast,
        cannot_freeze_fast_with_snow_start_offset, cannot_snow_fast,
        cannot_snow_fast_with_snow_start_offset, keeps_write, loot_table_nbt,
    };
    use crate::registry::BlockRegistry;
    use horizon_core::random::{LegacyRandom, RandomSource};

    /// Air, a chest, a dispenser and a furnace: one randomizable container the
    /// worldgen callers place, three they do not, and one plain container.
    fn registry() -> &'static BlockRegistry {
        let names = [
            "minecraft:air",
            "minecraft:chest",
            "minecraft:dispenser",
            "minecraft:hopper",
            "minecraft:shulker_box",
            "minecraft:light_gray_shulker_box",
            "minecraft:crafter",
            "minecraft:decorated_pot",
            "minecraft:furnace",
            "minecraft:ender_chest",
        ];
        let rows: Vec<serde_json::Value> = names
            .iter()
            .map(|name| {
                serde_json::json!([name, name.ends_with("air"), false, "",
                    {"id": name, "properties": {}}])
            })
            .collect();
        let defaults: serde_json::Map<String, serde_json::Value> = (names.iter().enumerate())
            .map(|(i, name)| ((*name).to_owned(), serde_json::json!(i)))
            .collect();
        let facts = serde_json::json!({"states": rows, "defaults": defaults});
        let registry = BlockRegistry::from_facts_json(facts.to_string().as_bytes()).unwrap();
        Box::leak(Box::new(registry))
    }

    fn state(name: &str) -> crate::registry::BlockStateId {
        registry().default_state(name).unwrap()
    }

    /// `RandomizableContainer.setBlockEntityLootTable` hands the table to the block
    /// entity of any `RandomizableContainer`, not only the chests the two worldgen
    /// callers place today.
    #[test]
    fn a_randomizable_container_takes_a_loot_table() {
        for name in [
            "minecraft:chest",
            "minecraft:dispenser",
            "minecraft:hopper",
            "minecraft:shulker_box",
            "minecraft:light_gray_shulker_box",
            "minecraft:crafter",
            "minecraft:decorated_pot",
        ] {
            let mut random = LegacyRandom::new(4);
            let nbt = loot_table_nbt(
                registry(),
                state(name),
                "minecraft:chests/simple_dungeon",
                &mut random,
            )
            .unwrap_or_else(|| panic!("no loot table for {name}"));
            assert_eq!(
                nbt.get(&"id".into()),
                Some(&horizon_core::nbt::Tag::String(name.into()))
            );
            assert_eq!(
                nbt.get(&"LootTable".into()),
                Some(&horizon_core::nbt::Tag::String(
                    "minecraft:chests/simple_dungeon".into()
                ))
            );
            // The seed is the first long of the random: same seed, same draw.
            assert_eq!(
                nbt.get(&"LootTableSeed".into()),
                Some(&horizon_core::nbt::Tag::Long(
                    LegacyRandom::new(4).next_long()
                ))
            );
        }
    }

    /// A block whose block entity is not a `RandomizableContainer` keeps no table,
    /// and the seed is not drawn for it.
    #[test]
    fn a_plain_container_takes_no_loot_table() {
        for name in [
            "minecraft:furnace",
            "minecraft:ender_chest",
            "minecraft:air",
        ] {
            let mut random = LegacyRandom::new(4);
            assert!(
                loot_table_nbt(
                    registry(),
                    state(name),
                    "minecraft:chests/simple_dungeon",
                    &mut random
                )
                .is_none(),
                "{name}"
            );
            assert_eq!(
                random.next_long(),
                LegacyRandom::new(4).next_long(),
                "{name}"
            );
        }
    }

    #[test]
    fn warm_biome_shortcuts_match_vanilla_temperature_and_precipitation_thresholds() {
        use super::super::biome_temperature::Precipitation;

        let sea_level = 63;
        let temperatures = [
            -1.0_f32,
            0.0_f32,
            0.15_f32.next_down(),
            0.15_f32,
            0.15_f32.next_up(),
            0.2_f32,
            0.8_f32,
            2.0_f32,
            f32::NAN,
            f32::INFINITY,
            f32::NEG_INFINITY,
        ];
        let heights = [
            sea_level - 10,
            sea_level + 16,
            sea_level + 17,
            sea_level + 18,
            256,
        ];
        for &base_temperature in &temperatures {
            for modifier in [TemperatureModifier::None, TemperatureModifier::Frozen] {
                for has_precipitation in [false, true] {
                    let settings = BiomeTemperatureSettings {
                        base_temperature,
                        modifier,
                        has_precipitation,
                        downfall: 0.5,
                    };
                    let mut temp = BiomeTemperature::new(settings);
                    for &y in &heights {
                        let skip_freeze = cannot_freeze_fast(settings, y, sea_level);
                        let skip_snow = cannot_snow_fast(settings, y, sea_level);
                        for (x, z) in [(0, 0), (17, -29), (-113, 64)] {
                            let pos = BlockPos::new(x, y, z);
                            let warm = temp.warm_enough_to_rain(pos, sea_level);
                            let snows =
                                temp.precipitation_at(pos, sea_level) == Precipitation::Snow;
                            if skip_freeze {
                                assert!(
                                    warm,
                                    "cannot_freeze_fast skipped cold pos ({x},{y},{z}) for {settings:?}"
                                );
                            }
                            if skip_snow {
                                assert!(
                                    !snows,
                                    "cannot_snow_fast skipped snowy pos ({x},{y},{z}) for {settings:?}"
                                );
                            }
                        }
                    }
                }
            }
        }
        // Above sea_level + 17, a biome with base_temperature = 0.2_f32 cools below
        // 0.15_f32 and must NOT take the warm shortcut.
        let mountain = BiomeTemperatureSettings {
            base_temperature: 0.2_f32,
            modifier: TemperatureModifier::None,
            has_precipitation: true,
            downfall: 0.5,
        };
        assert!(!cannot_freeze_fast(mountain, 256, sea_level));
        assert!(!cannot_snow_fast(mountain, 256, sea_level));
        assert!(
            !BiomeTemperature::new(mountain)
                .warm_enough_to_rain(BlockPos::new(0, 256, 0), sea_level)
        );

        // Dry cold biomes can still freeze water (shouldFreeze ignores has_precipitation),
        // whereas shouldSnow always returns false when !has_precipitation.
        let dry_cold = BiomeTemperatureSettings {
            base_temperature: -0.5_f32,
            modifier: TemperatureModifier::None,
            has_precipitation: false,
            downfall: 0.0,
        };
        assert!(!cannot_freeze_fast(dry_cold, sea_level, sea_level));
        assert!(cannot_snow_fast(dry_cold, sea_level, sea_level));
        assert!(cannot_snow_fast(dry_cold, 256, sea_level));
    }

    #[test]
    fn live_feature_weather_shortcuts_use_the_level_snow_start_offset() {
        use super::super::biome_temperature::Precipitation;

        let settings = BiomeTemperatureSettings {
            base_temperature: 0.2,
            modifier: TemperatureModifier::None,
            has_precipitation: true,
            downfall: 0.5,
        };
        let sea_level = 63;
        let y = 130;
        let snow_start_offset = Some(128);

        assert!(!cannot_freeze_fast(settings, y, sea_level));
        assert!(!cannot_snow_fast(settings, y, sea_level));
        assert!(cannot_freeze_fast_with_snow_start_offset(
            settings,
            y,
            sea_level,
            snow_start_offset,
        ));
        assert!(cannot_snow_fast_with_snow_start_offset(
            settings,
            y,
            sea_level,
            snow_start_offset,
        ));
        assert_eq!(
            BiomeTemperature::new(settings).precipitation_at(BlockPos::new(0, y, 0), sea_level),
            Precipitation::Snow
        );
        assert_eq!(
            BiomeTemperature::with_snow_start_offset(settings, snow_start_offset)
                .precipitation_at(BlockPos::new(0, y, 0), sea_level),
            Precipitation::Rain
        );
    }

    /// The west neighbour keeps pieces, the north neighbour keeps features, the
    /// east keeps neither and the south has no owner. Both axes cross zero.
    #[test]
    fn writes_follow_the_owners_stages() {
        let center = ChunkPos::new(0, 0);
        let mut clip = DecorationClip::default();
        clip.restrict(
            3,
            VanillaStages {
                structures: true,
                ..Default::default()
            },
        );
        clip.restrict(
            1,
            VanillaStages {
                features: true,
                ..Default::default()
            },
        );
        clip.restrict(5, VanillaStages::default());
        let allows = |x: i32, z: i32| {
            [clip.features, clip.structures].map(|mask| keeps_write(mask, center, x >> 4, z >> 4))
        };
        assert_eq!(allows(-1, 0), [false, true]);
        assert_eq!(allows(0, -1), [true, false]);
        assert_eq!(allows(16, 0), [false, false]);
        assert_eq!(allows(0, 16), [true, true]);
        // A position outside the region must not alias a different row's slot.
        assert_eq!(allows(32, -1), [true, true]);
    }
}
