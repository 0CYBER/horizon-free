//! Structures, structure sets and their placements, structure starts,
//! references, terrain adaptation and per-chunk piece placement.
pub use crate::worldgen::generator_structures::read_saved_start;
use crate::{
    heightmap::HeightmapType,
    worldgen::{
        DecodeError,
        anchor::WorldGenerationContext,
        biome::BiomeId,
        block_feature::FeatureBlockBindings,
        feature::FeatureWorld,
        height_provider::HeightProvider,
        placement::{PlacementContext, PlacementQueryError},
        weighted::WeightedList,
    },
};
use horizon_core::{
    density::{Beardifier, JigsawJunction, RigidPiece, StructureBounds, TerrainAdjustment},
    position::{BlockPos, ChunkPos},
    random::{LegacyRandom, PositionalRandom, RandomSource, WorldgenRandom},
};
use serde_json::{Value, value::RawValue};
use std::{
    collections::{BTreeMap, BTreeSet},
    sync::{Arc, Mutex},
};
use {
    super::{
        StructureResources,
        jigsaw::{
            JigsawConfig, JigsawContext, PlaceFeature, PoolPiece, Pools, Projection,
            lay_out_children, place_start,
        },
        legacy::{LegacyPiece, PieceContext, PieceRegion},
        mod_candidates::{Candidate, LevelSelectors, StructureCell},
        mod_types::{ModStructureType, ModStructureTypes},
    },
    horizon_core::bounding_box::BoundingBox,
};

mod generate;
mod placement;
mod registry;

pub use generate::create_starts;
#[cfg(test)]
use generate::pick_structure;
pub(crate) use generate::{create_starts_with_saved, may_start, trim_starts, try_generate};
use placement::influence_box;
pub use placement::{beardifier, beardifier_across, place_in_chunk};

pub const STEPS: [&str; 11] = [
    "raw_generation",
    "lakes",
    "local_modifications",
    "underground_structures",
    "surface_structures",
    "strongholds",
    "underground_ores",
    "underground_decoration",
    "fluid_springs",
    "vegetal_decoration",
    "top_layer_modification",
];

#[derive(Debug)]
pub struct JigsawDef {
    start_pool: String,
    start_jigsaw: Option<String>,
    max_depth: i32,
    start_height: HeightProvider,
    use_expansion_hack: bool,
    project_to: Option<HeightmapType>,
    max_distance: [i32; 2],
    aliases: Vec<Value>,
    padding: [i32; 2],
    waterlogging: bool,
    /// A carried mod's start rules (`"horizon:start_checks"`).
    checks: super::start_checks::StartChecks,
    /// Vanilla's draws, or YUNG's API's for `yungsapi:yung_jigsaw`.
    draws: super::jigsaw::Draws,
    /// Laid out by Repurposed Structures' and Moog's piece-limited
    /// assembler (`"horizon:piece_limited"`).
    piece_limited: Option<super::piece_limited::Config>,
}
#[derive(Debug)]
pub enum StructureKind {
    Jigsaw(JigsawDef),
    BuriedTreasure,
    Igloo,
    SwampHut,
    DesertPyramid,
    JungleTemple,
    RuinedPortal(Vec<super::ruined_portal::Setup>),
    Mansion,
    /// The biomes allowed around a monument (#required_ocean_monument_surrounding).
    Monument(BTreeSet<BiomeId>),
    Shipwreck {
        beached: bool,
    },
    OceanRuin {
        warm: bool,
        large: f32,
        cluster: f32,
    },
    Mineshaft {
        mesa: bool,
        /// #minecraft:mineshaft_blocking
        blocking: Arc<BTreeSet<BiomeId>>,
    },
    Stronghold,
    Fortress,
    NetherFossil(HeightProvider),
    EndCity,
    /// `horizon:formations`: Formations' SimpleStructure.
    Formations(super::formations::Def),
    /// A structure type a mod registered (`"type": "modid:tower"`): vanilla's
    /// `StructureType` as code, with the structure's own JSON config.
    Mod(ModType),
    /// A structure type whose generator is not implemented yet.
    Unsupported(String),
}

/// A mod's structure type as a structure's kind carries it: the type's engine
/// side and the structure's own JSON config, which its
/// `find_generation_point` reads.
pub struct ModType {
    /// The registry key also identifies the type's own saved pieces.
    pub(crate) id: String,
    pub ty: Arc<dyn ModStructureType>,
    /// The mod's config, prepared once while decoding this definition.
    pub config: Arc<horizon_core::nbt::Tag>,
}
impl std::fmt::Debug for ModType {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("ModType")
            .field("type", &self.config.get("type"))
            .finish()
    }
}
#[derive(Debug)]
pub struct StructureDef {
    pub name: String,
    pub kind: StructureKind,
    pub biomes: BTreeSet<BiomeId>,
    pub step: usize,
    pub terrain: TerrainAdjustment,
    /// A structure library's terrain kernel
    /// (`"horizon:enhanced_terrain_adaptation"`).
    pub enhanced_terrain: Option<super::enhanced_terrain::StructureAdaptation>,
}
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Reduction {
    Default,
    Legacy1,
    Legacy2,
    Legacy3,
}
#[derive(Debug)]
enum Placement {
    RandomSpread {
        spacing: i32,
        separation: i32,
        triangular: bool,
    },
    ConcentricRings {
        distance: i32,
        spread: i32,
        count: i32,
        preferred: BTreeSet<BiomeId>,
    },
    /// `DimensionOriginStructurePlacement.isStructureChunk`: the set's start
    /// is the generator's origin chunk and no other
    /// (`ChunkGenerator.getOrigin`, `NoiseBasedChunkGenerator`'s override
    /// being the chunk of the NoiseSpawnFinder position). The type has no
    /// salt, frequency reduction or exclusion zone: the chunk alone decides.
    DimensionOrigin,
    /// A placement type a mod registered.
    Mod(super::mod_placements::Placed),
    Unsupported,
}
/// Concentric ring chunk positions by structure set name.
pub type Rings = BTreeMap<String, Vec<ChunkPos>>;
#[derive(Debug)]
pub struct StructureSet {
    pub name: String,
    pub structures: Vec<(usize, i32)>,
    placement: Placement,
    salt: i32,
    frequency: f32,
    reduction: Reduction,
    exclusion: Option<(String, i32)>,
    /// A carried mod's placement rules: no start nearer the world origin
    /// than this many blocks (`"horizon:min_distance_from_world_origin"`),
    /// and none within `chunk_count` chunks of any of several sets
    /// (`"horizon:exclusion_zone"`: `other_sets`, `chunk_count`).
    min_distance: Option<i64>,
    avoid: Option<Avoid>,
    /// `"horizon:ring_sections"`: starts only in odd rings around the origin.
    rings: Option<RingSections>,
    /// `"horizon:avoid_biomes"`: no start with one of these biomes near.
    avoid_biomes: Option<AvoidBiomes>,
    /// `placement.locate_offset` (buried treasure's [9, 0, 9]).
    locate_offset: [i32; 3],
}

/// `"horizon:exclusion_zone"`: no start within `chunk_count` chunks of a
/// start of any of `sets`. With `"their_zones": false` those sets' own
/// exclusion zones are not checked (Mo' Structures' ModStructurePlacement
/// tests the sets it avoids by their spread and frequency alone).
#[derive(Debug, Clone)]
struct Avoid {
    sets: Vec<String>,
    chunk_count: i32,
    their_zones: bool,
}

/// YUNG's Better Strongholds' placement (BetterStrongholdsPlacement
/// .isPlacementChunk): the world is cut into rings `thickness` chunks wide,
/// the first one starting `distance_to_first_ring` chunks out; a start is
/// placed only in the odd ones, and in none past `max_section`.
///
/// ```json
/// "horizon:ring_sections": {"distance_to_first_ring": 80, "thickness": 96, "max_section": 5}
/// ```
#[derive(Debug, Clone, PartialEq, Eq)]
struct RingSections {
    first: i32,
    thickness: i32,
    max: Option<i32>,
}
impl RingSections {
    fn decode(v: &Value) -> Self {
        let int = |k: &str| v[k].as_i64().map(|n| n as i32);
        Self {
            first: int("distance_to_first_ring").unwrap_or(0),
            thickness: int("thickness").unwrap_or(1).max(1),
            max: int("max_section"),
        }
    }
    fn allows(&self, x: i32, z: i32) -> bool {
        // Java int arithmetic: the squares wrap past 46,340 chunks, and the
        // square root of a negative int is NaN, which casts to 0.
        let squared = x.wrapping_mul(x).wrapping_add(z.wrapping_mul(z));
        let distance = f64::from(squared).sqrt() as i32;
        let section = distance.wrapping_add(self.thickness - self.first) / self.thickness;
        self.max.is_none_or(|max| section <= max) && section % 2 == 1
    }
}

/// YUNG's Better Desert and Jungle Temples' placement: no start when a
/// biome of the set is found around the chunk's middle block at height `y`
/// (BiomeSource.findBiomeHorizontal with `radius` blocks and `step` quarts
/// between samples, closest first).
///
/// ```json
/// "horizon:avoid_biomes": {"biomes": ["#minecraft:is_river", "#minecraft:is_ocean"],
///   "radius": 48, "step": 2, "y": 120}
/// ```
#[derive(Debug)]
struct AvoidBiomes {
    biomes: BTreeSet<BiomeId>,
    radius: i32,
    step: i32,
    y: i32,
}
impl AvoidBiomes {
    fn decode(
        v: &Value,
        biome_set: &dyn Fn(&Value) -> Result<BTreeSet<BiomeId>, DecodeError>,
    ) -> Result<Self, DecodeError> {
        let mut biomes = BTreeSet::new();
        match &v["biomes"] {
            Value::Array(list) => {
                for entry in list {
                    biomes.extend(biome_set(entry)?);
                }
            }
            other => biomes = biome_set(other)?,
        }
        let int = |k: &str, default: i32| v[k].as_i64().map_or(default, |n| n as i32);
        Ok(Self {
            biomes,
            radius: int("radius", 0),
            step: int("step", 1).max(1),
            y: int("y", 0),
        })
    }
    fn near(&self, chunk: ChunkPos, mut biome: impl FnMut([i32; 3]) -> BiomeId) -> bool {
        // ChunkPos.getMiddleBlockPosition, then QuartPos.fromBlock.
        let (cx, cz) = ((chunk.x * 16 + 8) >> 2, (chunk.z * 16 + 8) >> 2);
        let (radius, y) = (self.radius >> 2, self.y >> 2);
        let mut r = 0;
        while r <= radius {
            let mut dz = -r;
            while dz <= r {
                let z_edge = dz.abs() == r;
                let mut dx = -r;
                while dx <= r {
                    if (z_edge || dx.abs() == r)
                        && self.biomes.contains(&biome([cx + dx, y, cz + dz]))
                    {
                        return true;
                    }
                    dx += self.step;
                }
                dz += self.step;
            }
            r += self.step;
        }
        false
    }
}

fn heightmap(name: &str) -> Option<HeightmapType> {
    HeightmapType::ALL.into_iter().find(|k| k.name() == name)
}
fn terrain(name: Option<&str>) -> TerrainAdjustment {
    match name {
        Some("bury") => TerrainAdjustment::Bury,
        Some("beard_thin") => TerrainAdjustment::BeardThin,
        Some("beard_box") => TerrainAdjustment::BeardBox,
        Some("encapsulate") => TerrainAdjustment::Encapsulate,
        _ => TerrainAdjustment::None,
    }
}
/// A jigsaw field given as one number or as an object of two. In the object a
/// missing `a` is 0 and a missing `b` is `missing_b` (`JigsawStructure.MaxDistance`
/// and `DimensionPadding` default their second value, not copy the first).
fn pair(value: Option<&Value>, a: &str, b: &str, default: i64, missing_b: i64) -> [i64; 2] {
    match value {
        Some(Value::Number(n)) => [n.as_i64().unwrap_or(0); 2],
        Some(Value::Object(o)) => {
            let get = |k: &str| o.get(k).and_then(Value::as_i64);
            [get(a).unwrap_or(0), get(b).unwrap_or(missing_b)]
        }
        _ => [default; 2],
    }
}
/// `JigsawStructure`'s `size` (its depth) and `max_distance_from_center`.
/// `size` is `None` when it is absent or not an integer: the codec reads
/// it with `Codec.intRange(0, 20)` as a required field, so a definition
/// carrying no integer `size` is refused outright, not read as depth 0.
fn jigsaw_depth_and_reach(v: &Value) -> (Option<i64>, [i64; 2]) {
    (
        v.get("size").and_then(Value::as_i64),
        pair(
            v.get("max_distance_from_center"),
            "horizontal",
            "vertical",
            80,
            // DimensionType.Y_SIZE.
            4064,
        ),
    )
}
/// The bounds `JigsawStructure`'s codec and `verifyRange` put on those
/// two: `size` is `Codec.intRange(0, 20)`, `MaxDistance` is `horizontal`
/// `Codec.intRange(1, 128)` beside `vertical`
/// `ExtraCodecs.intRange(1, DimensionType.Y_SIZE)`, and the horizontal
/// reach plus the terrain adaptation's edge (12, or 0 for `none`) must
/// not exceed `MAX_TOTAL_STRUCTURE_RANGE` (128).
fn jigsaw_in_range(
    depth: Option<i64>,
    [horizontal, vertical]: [i64; 2],
    terrain_adjustment: TerrainAdjustment,
) -> bool {
    let edge_needed = match terrain_adjustment {
        TerrainAdjustment::None => 0,
        TerrainAdjustment::Bury
        | TerrainAdjustment::BeardThin
        | TerrainAdjustment::BeardBox
        | TerrainAdjustment::Encapsulate => 12,
    };
    matches!(depth, Some(0..=20))
        && (1..=128).contains(&horizontal)
        && (1..=4064).contains(&vertical)
        && horizontal <= 128 - edge_needed
}

/// Alternate seed for random-spread cells. A cell can straddle the boundary:
/// each candidate must be checked at its own position, including in exclusions.
pub trait SpreadSeed: Send + Sync + std::fmt::Debug {
    fn alternate(&self, world_seed: i64) -> i64;
    fn applies(&self, chunk: ChunkPos) -> bool;
}

/// All structures and structure sets of a resource bundle, in registry
/// (identifier) order.
#[derive(Debug)]
pub struct StructureRegistry {
    pub structures: Vec<StructureDef>,
    pub sets: Vec<StructureSet>,
    pub pools: Pools,
    /// `ChunkGenerator.getOrigin`: the chunk a `minecraft:dimension_origin`
    /// placement puts its start in. Vanilla's default origin (a generator
    /// with no noise spawn target) is chunk 0 0, until the generator gives
    /// its structure state the origin it has.
    origin: ChunkPos,
    pub(in crate::worldgen) spread_seed: std::sync::OnceLock<Arc<dyn SpreadSeed>>,
    candidate_selectors: Option<Box<LevelSelectors>>,
}

/// Boxed, so that a start's list of pieces stays small: a cached start keeps it for long, and a
/// list of hundreds of whole pieces would hold a large page of the allocator with it.
#[derive(Debug)]
pub enum Piece {
    Pool(Box<PoolPiece>),
    Legacy(Box<dyn LegacyPiece>),
}
impl From<PoolPiece> for Piece {
    fn from(piece: PoolPiece) -> Self {
        Self::Pool(Box::new(piece))
    }
}
impl Piece {
    pub fn bounding_box(&self) -> BoundingBox {
        match self {
            Self::Pool(p) => p.bounding_box,
            Self::Legacy(p) => p.bounding_box(),
        }
    }
    /// The box once placed ([`LegacyPiece::placed_bounding_box`]).
    pub fn placed_bounding_box(&self) -> BoundingBox {
        match self {
            Self::Pool(p) => p.bounding_box,
            Self::Legacy(p) => p.placed_bounding_box(),
        }
    }
    /// Whether placement can move this piece's placed box off its
    /// `bounding_box()` ([`LegacyPiece::settles`]): pool pieces never do.
    pub fn settles(&self) -> bool {
        match self {
            Self::Pool(_) => false,
            Self::Legacy(p) => p.settles(),
        }
    }
    pub fn type_name(&self) -> &'static str {
        match self {
            Self::Pool(_) => "minecraft:jigsaw",
            Self::Legacy(p) => p.type_name(),
        }
    }
    /// `StructurePiece.createTag`; None for a type Horizon cannot save yet.
    pub fn save(&self) -> Option<horizon_core::nbt::Compound> {
        match self {
            Self::Pool(p) => Some(p.save()),
            Self::Legacy(p) => p.save(),
        }
    }
}

#[derive(Debug)]
pub struct StructureStart {
    pub structure: usize,
    pub name: String,
    pub chunk: ChunkPos,
    pub references: i32,
    pub pieces: Vec<Piece>,
    /// Piece union, inflated by 12 for terrain-adapting structures.
    pub bounding_box: BoundingBox,
    /// Union of the pieces' `bounding_box()`es as made, before the
    /// inflation above: a position outside it is in no piece unless a
    /// piece settles ([`Self::has_settling_piece`]), whose placed box
    /// placement moves off its made box. `StructureStart::new` fixes
    /// both from the pieces it is given.
    pub pieces_bounding_box: BoundingBox,
    /// Whether any piece settles on placement ([`Piece::settles`]).
    pub has_settling_piece: bool,
    /// Whether any piece supplied cached terrain metadata.
    pub(crate) has_piece_beardifier: bool,
    /// A leading pool piece has no mod adapter to deliver the type's afterPlace.
    pub(crate) pool_owner: Option<Arc<dyn ModStructureType>>,
}
impl StructureStart {
    /// `StructureStart.createTag` in its own chunk; None while one of its
    /// pieces cannot be saved. `references` counts `addReference` calls,
    /// which only locating structures makes: 0 in a freshly made world.
    pub fn save(&self) -> Option<horizon_core::nbt::Tag> {
        use horizon_core::nbt::Tag;
        let children: Option<Vec<Tag>> = self
            .pieces
            .iter()
            .map(|p| p.save().map(Tag::Compound))
            .collect();
        Some(Tag::compound([
            ("ChunkX", Tag::Int(self.chunk.x)),
            ("ChunkZ", Tag::Int(self.chunk.z)),
            ("references", Tag::Int(self.references)),
            ("Children", Tag::List(children?)),
        ]))
    }
}

/// A block of a noise column (ChunkGenerator.getBaseColumn), by what
/// structures ask of it.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum NoiseBlock {
    Air,
    /// The water block (`is(Blocks.WATER)`), as the aquifers and the sea
    /// fill it.
    Water,
    Lava,
    /// BlockState.isSolid: the noise's own blocks (stone, deepslate, ore
    /// veins, netherrack...).
    Solid,
    Other,
}
impl NoiseBlock {
    pub fn is_solid(self) -> bool {
        self == Self::Solid
    }
}
/// ChunkGenerator.getBaseColumn's blocks from `min` up; past its ends a
/// NoiseColumn reads air.
#[derive(Clone, Debug, Default)]
pub struct NoiseColumn {
    pub min: i32,
    pub blocks: Vec<NoiseBlock>,
}
impl NoiseColumn {
    pub fn get(&self, y: i32) -> NoiseBlock {
        usize::try_from(y - self.min)
            .ok()
            .and_then(|i| self.blocks.get(i).copied())
            .unwrap_or(NoiseBlock::Air)
    }
}

/// A caller-owned final noise column, filled directly during one sampling pass.
pub trait NoiseColumnTarget {
    fn resize(&mut self, min: i32, height: usize);
    fn set(&mut self, index: usize, block: NoiseBlock);
}
impl NoiseColumnTarget for NoiseColumn {
    fn resize(&mut self, min: i32, height: usize) {
        self.min = min;
        self.blocks.clear();
        self.blocks.resize(height, NoiseBlock::Air);
    }
    fn set(&mut self, index: usize, block: NoiseBlock) {
        self.blocks[index] = block;
    }
}

/// Biome and height queries for one structure generation attempt.
pub trait StartContext: JigsawContext {
    /// A chunk an older version generated: its structure starts are the ones
    /// it saved, which are in its blocks, not the ones this generator would
    /// make there.
    fn is_old_chunk(&self, _chunk: ChunkPos) -> bool {
        false
    }
    /// See `OldWorld::prefetch_old_chunks`.
    fn prefetch_old_chunks(&self, _chunks: &mut [ChunkPos]) {}
    /// See `OldWorld::may_have_saved_start`.
    fn may_have_saved_start(&self, _chunk: ChunkPos, _names: &[String]) -> bool {
        true
    }
    /// The starts that old chunk saved: see `OldWorld::saved_starts`.
    fn saved_starts(&self, _chunk: ChunkPos) -> Vec<crate::worldgen::blending::SavedStart> {
        Vec::new()
    }
    fn seed(&self) -> i64;
    fn sea_level(&self) -> i32;
    /// Tectonic's offset from the vanilla ocean monument floor, if present.
    fn monument_offset(&self) -> Option<i32> {
        None
    }
    /// The level's chunk alias (none by default). With one, only stored chunks own starts: an
    /// alias of a stored chunk would build its starts again at another position (another seed),
    /// putting a second structure beside the first. A chunk beside an aliased edge gets the starts
    /// across it from its aliases instead (`GeneratorWorker::structure_references`).
    fn alias(&self) -> horizon_core::chunk_alias::LevelAlias {
        horizon_core::chunk_alias::LevelAlias::NONE
    }
    /// `ChunkGenerator.getMinY`: the noise settings' minimum Y, or a superflat generator's 0
    /// (`MineshaftStructure` and `StrongholdStructure` read it, not the level's).
    fn generator_min_y(&self) -> i32 {
        self.min_y()
    }
    /// ChunkGenerator.getBaseColumn as heightmap opacity, indexed from min_y.
    fn base_column(&mut self, x: i32, z: i32, kind: HeightmapType) -> Vec<bool>;
    /// Several heightmap predicates from one pass, for the engine's vanilla callers.
    fn base_columns(&mut self, x: i32, z: i32, kinds: &[HeightmapType]) -> Vec<Vec<bool>> {
        self.base_columns_by(x, z, kinds.len(), &|index| kinds[index])
    }
    /// Several heightmap predicates from one pass, projected without a temporary kind vector.
    fn base_columns_by(
        &mut self,
        x: i32,
        z: i32,
        count: usize,
        kind: &dyn Fn(usize) -> HeightmapType,
    ) -> Vec<Vec<bool>>;
    /// ChunkGenerator.getBaseColumn's blocks: the noise column's states, as
    /// mods' placements test them (Formations').
    fn noise_column(&mut self, x: i32, z: i32) -> NoiseColumn {
        let mut column = NoiseColumn::default();
        self.noise_column_into(x, z, &mut column);
        column
    }
    /// Fill the caller's final column directly, with no intermediate classified-block vector.
    fn noise_column_into(&mut self, x: i32, z: i32, column: &mut dyn NoiseColumnTarget);
    /// Biome.coldEnoughToSnow at a position.
    fn cold_enough_to_snow(&mut self, biome: BiomeId, pos: [i32; 3]) -> bool;
    fn generation(&self) -> WorldGenerationContext;
    /// Noise biome at a quart position (caching resolver, no zoom).
    fn noise_biome(&mut self, quart: [i32; 3]) -> BiomeId;
    /// Noise biomes of `quarts` in order through one resolver, as
    /// BiomeSource.findBiomeHorizontal samples: each climate lookup starts
    /// from the previous result, which a tie keeps.
    fn noise_biomes(&mut self, quarts: &[[i32; 3]]) -> Vec<BiomeId>;
    /// `GenerationContext.validBiome`'s set: `None` is the `biome -> true`
    /// predicate `/place structure` passes, so every biome counts as valid.
    fn set_valid_biomes(&mut self, biomes: Option<&BTreeSet<BiomeId>>);
}

/// Assembly results retained by the engine across a structure's callback.
#[derive(Default)]
pub struct JigsawOutput {
    checked: Option<[i32; 3]>,
    pieces: Vec<Piece>,
}

/// Per-start pool access and piece builder. This borrows a worker's bindings;
/// only the resulting pieces live beyond `find_generation_point`.
pub struct JigsawGeneration<'a> {
    pub resources: &'a StructureResources,
    bindings: &'a FeatureBlockBindings,
    pools: &'a Pools,
    biomes: Option<&'a BTreeSet<BiomeId>>,
    terrain: TerrainAdjustment,
    output: &'a mut JigsawOutput,
}

#[cfg(test)]
mod tests;
