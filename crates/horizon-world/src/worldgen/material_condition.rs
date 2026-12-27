//! Numeric material conditions and their column/block evaluation caches.
//!
//! This worker owns its condition caches so they cannot be reused accidentally
//! against a different column context.
mod codec;
mod density;
mod library;
mod noise;
mod rule;
use super::{
    DecodeError,
    anchor::{VerticalAnchor, WorldGenerationContext},
    material_surface::MaterialSurface,
};
use crate::registry::BlockStateId;
pub use codec::{MaterialBiomeTag, MaterialConditionReference, MaterialConditionRegistry};
pub use density::MaterialDensitySources;
pub(crate) fn release_density_scratch() {
    density::release_scratch();
}
use horizon_core::noise::Noise;
use horizon_core::{
    position::BlockPos,
    random::{PositionalRandom, RandomSource},
};
pub use library::MaterialRuleLibrary;
pub use noise::MaterialNoiseSources;
use rule::CompiledRule;
pub use rule::{BandRule, CompiledSurfaceRule, SurfaceFill, SurfaceVariants};
pub use rule::{MaterialRule, MaterialRuleError};
use std::{
    collections::{BTreeMap, BTreeSet},
    sync::Arc,
};

/// Surface inputs come from the material system. Implementations should keep
/// world configuration fixed for the lifetime of a condition worker.
pub trait MaterialSurfaceQueries {
    /// Bind a compiled density root, optionally sampling the expected chunk now.
    fn bind_density(
        &mut self,
        _sampler: Arc<dyn horizon_core::density::DensitySampler>,
        _eager: bool,
    ) -> Result<usize, DecodeError> {
        Err(DecodeError::Field("missing material density provider"))
    }
    /// `bind_density` for a density vanilla's `PrefillableDensityGetter`
    /// treats by its domain axes: a 2D root (no Y) prefills over the 2D
    /// plane, a 3D root over the whole expected volume.
    fn bind_density_rows(
        &mut self,
        sampler: Arc<dyn horizon_core::density::DensitySampler>,
        eager: bool,
        _two_d: bool,
        _revision: i64,
    ) -> Result<usize, DecodeError> {
        self.bind_density(sampler, eager)
    }
    /// `bind_density_rows` for a density an ore vein only reads in `rows`, its
    /// lowest and highest y. `eager` is false for one few chunks read at all: a
    /// provider may then sample it when it is first read.
    fn bind_vein_density(
        &mut self,
        sampler: Arc<dyn horizon_core::density::DensitySampler>,
        _eager: bool,
        two_d: bool,
        revision: i64,
        _rows: [i32; 2],
    ) -> Result<usize, DecodeError> {
        self.bind_density_rows(sampler, true, two_d, revision)
    }
    /// `revision` is the caller's column (2D roots) or block (3D roots)
    /// update counter, keying the scalar cache like vanilla's
    /// `PrefillableDensityGetter.lastUpdate`.
    fn density(
        &mut self,
        _index: usize,
        _position: BlockPos,
        _revision: i64,
    ) -> Result<f32, MaterialRuleError> {
        Err(MaterialRuleError::MissingDensityProvider)
    }
    fn preliminary_surface(&mut self, _position: BlockPos) -> Result<f32, MaterialRuleError> {
        Err(MaterialRuleError::MissingDensityProvider)
    }
    fn possible_biomes(&self) -> Option<BTreeSet<String>> {
        None
    }
    /// Possible biome indices as a bitset (bit `id % 64` in word `id / 64`),
    /// avoiding `BTreeSet<String>` allocation and name-to-id round-trips when
    /// the caller already tracks possible biomes by [`Self::biome_index`].
    fn possible_biome_ids(&self) -> Option<&[u64]> {
        None
    }
    fn biome(&mut self, _position: BlockPos) -> Result<Option<Arc<str>>, MaterialRuleError> {
        Err(MaterialRuleError::MissingBiomeProvider)
    }
    /// `biome` as the index `biome_index` gives its name, for queries that
    /// number their biomes: biome conditions then compare numbers.
    fn biome_id(&mut self, _position: BlockPos) -> Result<Option<u32>, MaterialRuleError> {
        Err(MaterialRuleError::MissingBiomeProvider)
    }
    /// `Some` when `biome_id` answers: the index of the biome `name` (`None`
    /// inside when no biome has that name).
    fn biome_index(&self, _name: &str) -> Option<Option<u32>> {
        None
    }
    fn melts_frozen_ocean(
        &mut self,
        _biome: &str,
        _position: BlockPos,
        _sea_level: i32,
    ) -> Result<bool, MaterialRuleError> {
        Err(MaterialRuleError::MissingBiomeProvider)
    }
    fn cold_enough_to_snow(
        &mut self,
        _biome: &str,
        _position: BlockPos,
        _sea_level: i32,
    ) -> Result<bool, MaterialRuleError> {
        Err(MaterialRuleError::MissingBiomeProvider)
    }
    fn bind_noise(&mut self, _name: &str) -> Result<Arc<dyn Noise>, DecodeError> {
        Err(DecodeError::Field("missing material noise provider"))
    }
    fn surface_depth(&mut self, x: i32, z: i32) -> i32;
    fn surface_secondary(&mut self, x: i32, z: i32) -> f64;
    fn band(&mut self, _position: BlockPos) -> Result<BlockStateId, MaterialRuleError> {
        Err(MaterialRuleError::MissingBandProvider)
    }
}
impl<T: MaterialSurfaceQueries + ?Sized> MaterialSurfaceQueries for &mut T {
    fn bind_density(
        &mut self,
        sampler: Arc<dyn horizon_core::density::DensitySampler>,
        eager: bool,
    ) -> Result<usize, DecodeError> {
        (**self).bind_density(sampler, eager)
    }
    fn bind_density_rows(
        &mut self,
        sampler: Arc<dyn horizon_core::density::DensitySampler>,
        eager: bool,
        two_d: bool,
        revision: i64,
    ) -> Result<usize, DecodeError> {
        (**self).bind_density_rows(sampler, eager, two_d, revision)
    }
    fn bind_vein_density(
        &mut self,
        sampler: Arc<dyn horizon_core::density::DensitySampler>,
        eager: bool,
        two_d: bool,
        revision: i64,
        rows: [i32; 2],
    ) -> Result<usize, DecodeError> {
        (**self).bind_vein_density(sampler, eager, two_d, revision, rows)
    }
    fn density(
        &mut self,
        index: usize,
        position: BlockPos,
        revision: i64,
    ) -> Result<f32, MaterialRuleError> {
        (**self).density(index, position, revision)
    }
    fn preliminary_surface(&mut self, position: BlockPos) -> Result<f32, MaterialRuleError> {
        (**self).preliminary_surface(position)
    }
    fn possible_biomes(&self) -> Option<BTreeSet<String>> {
        (**self).possible_biomes()
    }
    fn possible_biome_ids(&self) -> Option<&[u64]> {
        (**self).possible_biome_ids()
    }
    fn biome(&mut self, position: BlockPos) -> Result<Option<Arc<str>>, MaterialRuleError> {
        (**self).biome(position)
    }
    fn biome_id(&mut self, position: BlockPos) -> Result<Option<u32>, MaterialRuleError> {
        (**self).biome_id(position)
    }
    fn biome_index(&self, name: &str) -> Option<Option<u32>> {
        (**self).biome_index(name)
    }
    fn cold_enough_to_snow(
        &mut self,
        biome: &str,
        position: BlockPos,
        sea: i32,
    ) -> Result<bool, MaterialRuleError> {
        (**self).cold_enough_to_snow(biome, position, sea)
    }
    fn melts_frozen_ocean(
        &mut self,
        biome: &str,
        position: BlockPos,
        sea: i32,
    ) -> Result<bool, MaterialRuleError> {
        (**self).melts_frozen_ocean(biome, position, sea)
    }
    fn bind_noise(&mut self, name: &str) -> Result<Arc<dyn Noise>, DecodeError> {
        (**self).bind_noise(name)
    }
    fn surface_depth(&mut self, x: i32, z: i32) -> i32 {
        (**self).surface_depth(x, z)
    }
    fn surface_secondary(&mut self, x: i32, z: i32) -> f64 {
        (**self).surface_secondary(x, z)
    }
    fn band(&mut self, position: BlockPos) -> Result<BlockStateId, MaterialRuleError> {
        (**self).band(position)
    }
}
impl<P: PositionalRandom> MaterialSurfaceQueries for MaterialSurface<P> {
    fn band(&mut self, position: BlockPos) -> Result<BlockStateId, MaterialRuleError> {
        MaterialSurface::band(self, [position.x, position.y, position.z])
            .ok_or(MaterialRuleError::InvalidBandIndex)
    }
    fn surface_depth(&mut self, x: i32, z: i32) -> i32 {
        MaterialSurface::surface_depth(self, x, z)
    }
    fn surface_secondary(&mut self, x: i32, z: i32) -> f64 {
        MaterialSurface::surface_secondary(self, x, z)
    }
}

#[derive(Clone, Debug)]
pub enum MaterialCondition {
    Hole,
    Steep,
    Biome(Vec<String>),
    BiomeTag(MaterialBiomeTag),
    Temperature,
    AbovePreliminarySurface,
    NoiseThreshold {
        noise: String,
        min: f64,
        max: f64,
        is_3d: bool,
    },
    YAbove {
        anchor: VerticalAnchor,
        surface_depth_multiplier: i32,
        add_stone_depth: bool,
    },
    Water {
        offset: i32,
        surface_depth_multiplier: i32,
        add_stone_depth: bool,
    },
    StoneDepth {
        offset: i32,
        add_surface_depth: bool,
        secondary_depth_range: i32,
        ceiling: bool,
    },
    VerticalGradient {
        random_name: String,
        true_at_and_below: VerticalAnchor,
        false_at_and_above: VerticalAnchor,
    },
    Not(Box<MaterialCondition>),
    Reference(MaterialConditionReference),
}

struct Context<S> {
    surface: S,
    generation: WorldGenerationContext,
    column_revision: i64,
    block_revision: i64,
    position: BlockPos,
    gradient: [i32; 2],
    depth: i32,
    water_height: i32,
    stone_above: i32,
    stone_below: i32,
    secondary_revision: i64,
    secondary: f64,
    minimum_revision: i64,
    minimum: i32,
    noises: Vec<CachedNoise>,
    noise_indices: BTreeMap<(String, bool), usize>,
    noises_indexed: bool,
    possible_biomes: Option<BTreeSet<String>>,
    /// Whether `Compiled::compile` folds `Biome` conditions against possible biomes.
    /// Cleared when compiling an unfolded shared rule or when `with_possible_biomes`
    /// explicitly disables possible-biome shortcuts.
    fold_possible: bool,
    biome: Option<Arc<str>>,
    biome_id: Option<u32>,
}
struct CachedNoise {
    name: Arc<str>,
    sampler: Arc<dyn Noise>,
    is_3d: bool,
    revision: i64,
    value: f64,
}
impl<S: MaterialSurfaceQueries> Context<S> {
    fn minimum_surface_level(&mut self) -> Result<i32, MaterialRuleError> {
        if self.minimum_revision != self.column_revision {
            // Vanilla stamps before sampling, including when sampling fails.
            self.minimum_revision = self.column_revision;
            let value = self.surface.preliminary_surface(BlockPos::new(
                self.position.x,
                0,
                self.position.z,
            ))?;
            // 26.3 floors before the saturating Java numeric conversion.
            let floor = value.floor() as i32;
            self.minimum = floor.wrapping_add(self.depth).wrapping_sub(8);
        }
        Ok(self.minimum)
    }
    fn biome(&mut self) -> Result<Option<Arc<str>>, MaterialRuleError> {
        if self.biome.is_none() {
            self.biome = self.surface.biome(self.position)?;
        }
        Ok(self.biome.clone())
    }
    fn biome_id(&mut self) -> Result<Option<u32>, MaterialRuleError> {
        if self.biome_id.is_none() {
            self.biome_id = self.surface.biome_id(self.position)?;
        }
        Ok(self.biome_id)
    }
    fn bind_noise(&mut self, name: &str, is_3d: bool) -> Result<usize, DecodeError> {
        if !self.noises_indexed {
            self.noise_indices.clear();
            for (index, cached) in self.noises.iter().enumerate() {
                self.noise_indices
                    .insert((cached.name.to_string(), cached.is_3d), index);
            }
            self.noises_indexed = true;
        }
        let key = (name.to_owned(), is_3d);
        if let Some(index) = self.noise_indices.get(&key) {
            return Ok(*index);
        }
        let sampler = self.surface.bind_noise(name)?;
        let index = self.noises.len();
        self.noises.push(CachedNoise {
            name: Arc::from(name),
            sampler,
            is_3d,
            revision: if is_3d {
                self.block_revision
            } else {
                self.column_revision
            }
            .wrapping_sub(1),
            value: 0.0,
        });
        self.noise_indices.insert(key, index);
        Ok(index)
    }
    fn noise(&mut self, index: usize) -> f64 {
        let noise = &mut self.noises[index];
        let revision = if noise.is_3d {
            self.block_revision
        } else {
            self.column_revision
        };
        if noise.revision != revision {
            noise.value = f64::from(noise.sampler.get3(
                f64::from(self.position.x),
                if noise.is_3d {
                    f64::from(self.position.y)
                } else {
                    0.0
                },
                f64::from(self.position.z),
            ));
            noise.revision = revision;
        }
        noise.value
    }
    fn secondary(&mut self) -> f64 {
        if self.secondary_revision != self.column_revision {
            self.secondary_revision = self.column_revision;
            self.secondary = self
                .surface
                .surface_secondary(self.position.x, self.position.z);
        }
        self.secondary
    }
}
/// How deep into a solid run a `StoneDepth` condition holds: up to `limit`.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
struct DepthRange {
    offset: i32,
    add_surface_depth: bool,
    secondary_depth_range: i32,
}
impl DepthRange {
    /// The greatest depth in range in the context's column.
    fn limit<S: MaterialSurfaceQueries>(self, context: &mut Context<S>) -> i32 {
        let surface = if self.add_surface_depth {
            context.depth
        } else {
            0
        };
        let secondary = if self.secondary_depth_range == 0 {
            0
        } else {
            (0.0 + ((context.secondary() - -1.0) / (1.0 - -1.0))
                * (f64::from(self.secondary_depth_range) - 0.0)) as i32
        };
        1i32.wrapping_add(self.offset)
            .wrapping_add(surface)
            .wrapping_add(secondary)
    }
}
struct Compiled<R: RandomSource> {
    kind: Kind<R>,
    revision: i64,
    result: Option<bool>,
}
enum Kind<R: RandomSource> {
    Simple(MaterialCondition),
    Biome(BTreeSet<String>),
    /// `Biome` for queries that number their biomes: a bit per index.
    BiomeIds(Box<[u64]>),
    Constant(bool),
    Noise {
        sampler: usize,
        min: f64,
        max: f64,
    },
    Gradient {
        low: i32,
        high: i32,
        random: R::Positional,
    },
    Not(Box<Compiled<R>>),
}
/// What a specialised rule may assume about every position it is applied to
/// (`CompiledRule::specialize`): its y lies in `low..=high`, whether it is at or
/// above the column's preliminary surface level, when known, and whether it is
/// known to be deeper into its solid run than every floor `StoneDepth` reaches.
#[derive(Clone, Copy, Debug)]
pub struct Facts {
    pub low: i32,
    pub high: i32,
    pub above_surface: Option<bool>,
}
impl<R: RandomSource> Clone for Kind<R>
where
    R::Positional: Clone,
{
    fn clone(&self) -> Self {
        match self {
            Self::Simple(condition) => Self::Simple(condition.clone()),
            Self::Biome(names) => Self::Biome(names.clone()),
            Self::BiomeIds(bits) => Self::BiomeIds(bits.clone()),
            Self::Constant(value) => Self::Constant(*value),
            Self::Noise { sampler, min, max } => Self::Noise {
                sampler: *sampler,
                min: *min,
                max: *max,
            },
            Self::Gradient { low, high, random } => Self::Gradient {
                low: *low,
                high: *high,
                random: random.clone(),
            },
            Self::Not(child) => Self::Not(child.clone()),
        }
    }
}
impl<R: RandomSource> Clone for Compiled<R>
where
    R::Positional: Clone,
{
    fn clone(&self) -> Self {
        Self {
            kind: self.kind.clone(),
            revision: self.revision,
            result: self.result,
        }
    }
}
/// A chunk's possible biomes, by optional name set and, where the surface
/// numbers its biomes, as a bit per index (`Kind::BiomeIds`).
struct PossibleBiomes<'a> {
    names: Option<&'a BTreeSet<String>>,
    ids: &'a [u64],
}
impl<R: RandomSource> Compiled<R>
where
    R::Positional: Clone,
{
    /// This condition as `compile` makes it for a chunk with `possible`
    /// biomes: a biome condition none of them, or all of them, meet is
    /// constant.
    fn fold_biomes(&self, possible: &PossibleBiomes<'_>) -> Self {
        let decided = match &self.kind {
            Kind::Biome(names) if names.is_empty() => Some(false),
            Kind::Biome(names) => possible.names.and_then(|pnames| {
                if names.is_disjoint(pnames) {
                    Some(false)
                } else if pnames.is_subset(names) {
                    Some(true)
                } else {
                    None
                }
            }),
            Kind::BiomeIds(bits) => {
                let bit = |ids: &[u64], i: usize| ids.get(i).copied().unwrap_or(0);
                let mut words = 0..possible.ids.len().max(bits.len());
                if words
                    .clone()
                    .all(|i| bit(bits, i) & bit(possible.ids, i) == 0)
                {
                    Some(false)
                } else if words.all(|i| bit(possible.ids, i) & !bit(bits, i) == 0) {
                    Some(true)
                } else {
                    None
                }
            }
            Kind::Not(child) => {
                return Self {
                    kind: Kind::Not(Box::new(child.fold_biomes(possible))),
                    revision: self.revision,
                    result: self.result,
                };
            }
            _ => None,
        };
        match decided {
            Some(value) => Self {
                kind: Kind::Constant(value),
                revision: self.revision,
                result: self.result,
            },
            None => self.clone(),
        }
    }
}
impl<R: RandomSource> Compiled<R> {
    /// A provider can fail even when the guarded rule returns no block.
    fn queries_provider(&self) -> bool {
        match &self.kind {
            Kind::Biome(_)
            | Kind::BiomeIds(_)
            | Kind::Simple(
                MaterialCondition::Temperature | MaterialCondition::AbovePreliminarySurface,
            ) => true,
            Kind::Not(child) => child.queries_provider(),
            _ => false,
        }
    }
    /// The value `facts` decide for this condition at every position they
    /// cover. Conditions read the position and the world, never change them,
    /// so one decided in advance gives what testing it would.
    fn decided(&self, facts: Facts, below_floors: bool) -> Option<bool> {
        match &self.kind {
            Kind::Constant(value) => Some(*value),
            Kind::Simple(MaterialCondition::AbovePreliminarySurface) => facts.above_surface,
            Kind::Simple(MaterialCondition::StoneDepth { ceiling: false, .. }) if below_floors => {
                Some(false)
            }
            Kind::Gradient { low, high, .. } => {
                if facts.high <= *low {
                    Some(true)
                } else if facts.low >= *high {
                    Some(false)
                } else {
                    None
                }
            }
            Kind::Not(child) => child.decided(facts, below_floors).map(|value| !value),
            _ => None,
        }
    }
    /// The first y of each band its vertical gradients decide differently
    /// from the band below, whether the preliminary surface is asked for, and
    /// the ranges of its floor `StoneDepth` conditions.
    fn inputs(&self, starts: &mut Vec<i32>, surface: &mut bool, floors: &mut Vec<DepthRange>) {
        match &self.kind {
            // True at and below `low`, random between, false at and above
            // `high`: decided within each band these bound.
            Kind::Gradient { low, high, .. } => starts.extend([low.saturating_add(1), *high]),
            Kind::Simple(MaterialCondition::AbovePreliminarySurface) => *surface = true,
            Kind::Simple(MaterialCondition::StoneDepth {
                offset,
                add_surface_depth,
                secondary_depth_range,
                ceiling: false,
            }) => {
                let range = DepthRange {
                    offset: *offset,
                    add_surface_depth: *add_surface_depth,
                    secondary_depth_range: *secondary_depth_range,
                };
                floors.push(range);
            }
            Kind::Not(child) => child.inputs(starts, surface, floors),
            _ => {}
        }
    }
    /// Retained cache budget units for this condition: AST nodes plus owned
    /// biome-mask `u64` words (`BiomeIds`) and biome-name storage (`Biome`),
    /// so cloning dense masks across band variants is charged to the entry cap.
    pub(super) fn retained_cost(&self) -> usize {
        match &self.kind {
            Kind::Not(child) => 1usize.saturating_add(child.retained_cost()),
            Kind::BiomeIds(bits) => 1usize.saturating_add(bits.len()),
            Kind::Biome(names) => names.iter().fold(1usize, |acc, name| {
                acc.saturating_add(1)
                    .saturating_add(name.len().div_ceil(std::mem::size_of::<u64>()))
            }),
            _ => 1,
        }
    }
    fn constant_result(&self) -> Option<bool> {
        match &self.kind {
            Kind::Constant(value) => Some(*value),
            Kind::Not(child) => child.constant_result().map(|value| !value),
            _ => None,
        }
    }

    fn compile<S: MaterialSurfaceQueries>(
        condition: MaterialCondition,
        root: &R::Positional,
        context: &mut Context<S>,
        depth: usize,
    ) -> Result<Self, DecodeError> {
        if depth >= 256 {
            return Err(DecodeError::Field("material condition depth"));
        }
        let column = matches!(
            condition,
            MaterialCondition::Hole | MaterialCondition::Steep
        );
        let kind = match condition {
            MaterialCondition::BiomeTag(tag) => {
                return Self::compile(
                    MaterialCondition::Biome(tag.members().to_vec()),
                    root,
                    context,
                    depth + 1,
                );
            }
            MaterialCondition::Biome(names) => {
                let names = names
                    .iter()
                    .map(|name| codec::identifier(name))
                    .collect::<Result<BTreeSet<_>, _>>()?;
                let folded = if context.fold_possible
                    && let Some(possible) = &context.possible_biomes
                {
                    if names.is_disjoint(possible) {
                        Some(false)
                    } else if possible.is_subset(&names) {
                        Some(true)
                    } else {
                        None
                    }
                } else {
                    None
                };
                if let Some(value) = folded {
                    Kind::Constant(value)
                } else if names.is_empty() {
                    if context.fold_possible && context.surface.possible_biome_ids().is_some() {
                        Kind::Constant(false)
                    } else {
                        Kind::Biome(names)
                    }
                } else {
                    match names
                        .iter()
                        .map(|name| context.surface.biome_index(name))
                        .collect::<Option<Vec<_>>>()
                    {
                        // Names no biome has never match the block's biome.
                        Some(ids) => {
                            let mut bits = Vec::new();
                            for id in ids.into_iter().flatten() {
                                let word = id as usize / 64;
                                if bits.len() <= word {
                                    bits.resize(word + 1, 0);
                                }
                                bits[word] |= 1 << (id % 64);
                            }
                            if context.fold_possible
                                && context.possible_biomes.is_none()
                                && let Some(possible_ids) = context.surface.possible_biome_ids()
                            {
                                let bit = |s: &[u64], i: usize| s.get(i).copied().unwrap_or(0);
                                let mut words = 0..possible_ids.len().max(bits.len());
                                if words
                                    .clone()
                                    .all(|i| bit(&bits, i) & bit(possible_ids, i) == 0)
                                {
                                    Kind::Constant(false)
                                } else if words.all(|i| bit(possible_ids, i) & !bit(&bits, i) == 0)
                                {
                                    Kind::Constant(true)
                                } else {
                                    Kind::BiomeIds(bits.into_boxed_slice())
                                }
                            } else {
                                Kind::BiomeIds(bits.into_boxed_slice())
                            }
                        }
                        None => Kind::Biome(names),
                    }
                }
            }
            MaterialCondition::NoiseThreshold {
                noise,
                min,
                max,
                is_3d,
            } => Kind::Noise {
                sampler: context.bind_noise(&codec::identifier(&noise)?, is_3d)?,
                min,
                max,
            },
            MaterialCondition::Reference(reference) => {
                return Self::compile(reference.value().clone(), root, context, depth + 1);
            }
            MaterialCondition::Not(child) => {
                Kind::Not(Box::new(Self::compile(*child, root, context, depth + 1)?))
            }
            MaterialCondition::VerticalGradient {
                random_name,
                true_at_and_below,
                false_at_and_above,
            } => {
                let random_name = codec::identifier(&random_name)?;
                Kind::Gradient {
                    low: true_at_and_below.resolve(context.generation),
                    high: false_at_and_above.resolve(context.generation),
                    random: root.from_hash_of(&random_name).fork_positional(),
                }
            }
            other => Kind::Simple(other),
        };
        Ok(Self {
            kind,
            revision: if column {
                context.column_revision
            } else {
                context.block_revision
            }
            .wrapping_sub(1),
            result: None,
        })
    }
    fn test<S: MaterialSurfaceQueries>(
        &mut self,
        context: &mut Context<S>,
    ) -> Result<bool, MaterialRuleError> {
        if let Kind::Constant(value) = self.kind {
            return Ok(value);
        }
        if matches!(
            self.kind,
            Kind::Simple(MaterialCondition::AbovePreliminarySurface)
        ) {
            return Ok(context.position.y >= context.minimum_surface_level()?);
        }
        if matches!(self.kind, Kind::Simple(MaterialCondition::Temperature)) {
            let biome = context.biome()?.ok_or(MaterialRuleError::MissingBiome)?;
            return context.surface.cold_enough_to_snow(
                &biome,
                context.position,
                context.generation.sea_level,
            );
        }
        if let Kind::Noise { sampler, min, max } = &self.kind {
            let value = context.noise(*sampler);
            return Ok(value >= *min && value <= *max);
        }
        if let Kind::Not(child) = &mut self.kind {
            return child.test(context).map(|value| !value);
        }
        let column = matches!(
            self.kind,
            Kind::Simple(MaterialCondition::Hole | MaterialCondition::Steep)
        );
        let revision = if column {
            context.column_revision
        } else {
            context.block_revision
        };
        if self.revision == revision {
            return self
                .result
                .ok_or(MaterialRuleError::CachedConditionUnavailable);
        }
        self.revision = revision;
        let result = match &self.kind {
            Kind::Biome(names) => names.contains(
                context
                    .biome()?
                    .ok_or(MaterialRuleError::MissingBiome)?
                    .as_ref(),
            ),
            Kind::BiomeIds(bits) => {
                let id = context.biome_id()?.ok_or(MaterialRuleError::MissingBiome)?;
                bits.get(id as usize / 64)
                    .is_some_and(|word| word >> (id % 64) & 1 == 1)
            }
            Kind::Simple(MaterialCondition::Hole) => context.depth <= 0,
            Kind::Simple(MaterialCondition::Steep) => {
                context.gradient[0] <= -4 || context.gradient[1] >= 4
            }
            Kind::Simple(MaterialCondition::YAbove {
                anchor,
                surface_depth_multiplier,
                add_stone_depth,
            }) => {
                let y = context.position.y.wrapping_add(if *add_stone_depth {
                    context.stone_above
                } else {
                    0
                });
                y >= anchor
                    .resolve(context.generation)
                    .wrapping_add(context.depth.wrapping_mul(*surface_depth_multiplier))
            }
            Kind::Simple(MaterialCondition::Water {
                offset,
                surface_depth_multiplier,
                add_stone_depth,
            }) => {
                context.water_height == i32::MIN
                    || context.position.y.wrapping_add(if *add_stone_depth {
                        context.stone_above
                    } else {
                        0
                    }) >= context
                        .water_height
                        .wrapping_add(*offset)
                        .wrapping_add(context.depth.wrapping_mul(*surface_depth_multiplier))
            }
            Kind::Simple(MaterialCondition::StoneDepth {
                offset,
                add_surface_depth,
                secondary_depth_range,
                ceiling,
            }) => {
                let stone = if *ceiling {
                    context.stone_below
                } else {
                    context.stone_above
                };
                let range = DepthRange {
                    offset: *offset,
                    add_surface_depth: *add_surface_depth,
                    secondary_depth_range: *secondary_depth_range,
                };
                stone <= range.limit(context)
            }
            Kind::Gradient { low, high, random } => {
                gradient([*low, *high], random, context.position)
            }
            _ => unreachable!("all recursive and gradient definitions are compiled"),
        };
        self.result = Some(result);
        Ok(result)
    }
}

/// `VerticalGradientConditionSource`'s test at `position`.
#[inline]
fn gradient<P: PositionalRandom>([low, high]: [i32; 2], random: &P, position: BlockPos) -> bool {
    let y = position.y;
    if y <= low {
        true
    } else if y >= high {
        false
    } else {
        let probability = 1.0
            + ((f64::from(y) - f64::from(low)) / (f64::from(high) - f64::from(low))) * (0.0 - 1.0);
        f64::from(random.at(position).next_float()) < probability
    }
}

/// A thread-local material-condition worker. Surface state and evaluations are
/// owned together; updates invalidate exactly the corresponding vanilla caches.
pub struct MaterialConditions<R: RandomSource, S: MaterialSurfaceQueries> {
    root: R::Positional,
    context: Context<S>,
    conditions: Vec<Compiled<R>>,
    rules: Vec<CompiledRule<R>>,
}
impl<R: RandomSource, S: MaterialSurfaceQueries> MaterialConditions<R, S> {
    pub fn new(generation: WorldGenerationContext, root: R::Positional, surface: S) -> Self {
        let has_ids = surface.possible_biome_ids().is_some();
        let possible_biomes = if has_ids {
            None
        } else {
            surface.possible_biomes()
        };
        let mut this = Self::with_possible_biomes(generation, root, surface, possible_biomes);
        this.context.fold_possible = has_ids || this.context.possible_biomes.is_some();
        this
    }
    pub(crate) fn with_possible_biomes(
        generation: WorldGenerationContext,
        root: R::Positional,
        surface: S,
        possible_biomes: Option<BTreeSet<String>>,
    ) -> Self {
        let fold_possible = possible_biomes.is_some();
        Self {
            root,
            context: Context {
                surface,
                generation,
                column_revision: i64::MIN + 1,
                block_revision: i64::MIN + 1,
                position: BlockPos::new(0, 0, 0),
                gradient: [0, 0],
                depth: 0,
                water_height: 0,
                stone_above: 0,
                stone_below: 0,
                secondary_revision: i64::MIN,
                secondary: 0.0,
                minimum_revision: i64::MIN,
                minimum: 0,
                noises: Vec::new(),
                noise_indices: BTreeMap::new(),
                noises_indexed: true,
                possible_biomes,
                fold_possible,
                biome: None,
                biome_id: None,
            },
            conditions: Vec::new(),
            rules: Vec::new(),
        }
    }
    /// Compile a condition at the current context revision. Gradient bounds and
    /// named random factories are bound now, before the first evaluation.
    pub fn add(&mut self, condition: MaterialCondition) -> Result<usize, DecodeError> {
        if self.conditions.len() >= 8192 {
            return Err(DecodeError::Field("material condition count"));
        }
        let compiled = Compiled::compile(condition, &self.root, &mut self.context, 0)?;
        let index = self.conditions.len();
        self.conditions.push(compiled);
        Ok(index)
    }
    pub fn update_xz(&mut self, x: i32, z: i32, gradient_x: i32, gradient_z: i32) {
        self.context.column_revision = self.context.column_revision.wrapping_add(1);
        self.context.block_revision = self.context.block_revision.wrapping_add(1);
        self.context.position.x = x;
        self.context.position.z = z;
        self.context.gradient = [gradient_x, gradient_z];
        self.context.depth = self.context.surface.surface_depth(x, z);
    }
    pub fn update_y(&mut self, stone_above: i32, stone_below: i32, water_height: i32, y: i32) {
        self.context.block_revision = self.context.block_revision.wrapping_add(1);
        self.context.biome = None;
        self.context.biome_id = None;
        self.context.position.y = y;
        self.context.stone_above = stone_above;
        self.context.stone_below = stone_below;
        self.context.water_height = water_height;
    }
    pub fn test(&mut self, index: usize) -> Result<bool, MaterialRuleError> {
        self.conditions
            .get_mut(index)
            .ok_or(MaterialRuleError::UnknownCondition)?
            .test(&mut self.context)
    }
    /// Direct biome lookup for the outer column scan, independent of condition caching.
    pub fn biome_at(&mut self, position: BlockPos) -> Result<Option<Arc<str>>, MaterialRuleError> {
        self.context.surface.biome(position)
    }
    pub(crate) fn possible_biome_ids(&self) -> Option<&[u64]> {
        self.context.surface.possible_biome_ids()
    }
    pub(crate) fn biome_index(&self, name: &str) -> Option<Option<u32>> {
        self.context.surface.biome_index(name)
    }
    pub fn melts_frozen_ocean(
        &mut self,
        biome: &str,
        position: BlockPos,
        sea_level: i32,
    ) -> Result<bool, MaterialRuleError> {
        self.context
            .surface
            .melts_frozen_ocean(biome, position, sea_level)
    }
    pub fn minimum_surface_level(&mut self) -> Result<i32, MaterialRuleError> {
        self.context.minimum_surface_level()
    }
    pub fn into_surface(self) -> S {
        self.context.surface
    }
    pub fn surface_depth(&self) -> i32 {
        self.context.depth
    }
    pub fn surface_secondary(&mut self) -> f64 {
        self.context.secondary()
    }
}
