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
/// Says that `what` `name` never generates, as neither the game nor a mod has its `ty`: the only
/// clue that a mod is missing or its code was left behind. Once each, however often a registry
/// is built.
fn warn_unprovided(what: &str, name: &str, kind: &str, ty: &str) {
    static WARNED: Mutex<BTreeSet<String>> = Mutex::new(BTreeSet::new());
    let line = format!("{what} {name} won't generate: nothing provides its {kind} {ty}");
    // Record the warning and release the lock before a logger can re-enter or panic.
    let first = WARNED
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .insert(line.clone());
    if first {
        log::warn!("Horizon: {line}");
    }
}
impl StructureRegistry {
    pub fn new(
        structures: &BTreeMap<String, String>,
        sets: &BTreeMap<String, String>,
        pools: BTreeMap<String, String>,
        biome_set: &dyn Fn(&Value) -> Result<BTreeSet<BiomeId>, DecodeError>,
        // The structure types the executable's mods registered, looked up
        // before `Unsupported` (`"type": "modid:tower"`).
        mod_types: &ModStructureTypes,
    ) -> Result<Self, DecodeError> {
        let mut defs = Vec::new();
        for (name, json) in structures {
            let v: Value = serde_json::from_str(json)?;
            let draws = match v["type"].as_str() {
                Some("yungsapi:yung_jigsaw") => super::jigsaw::Draws::Yung,
                _ => super::jigsaw::Draws::Vanilla,
            };
            let kind = match v["type"].as_str().unwrap_or_default() {
                "minecraft:jigsaw" | "yungsapi:yung_jigsaw" => {
                    let (depth, max_distance) = jigsaw_depth_and_reach(&v);
                    let def = JigsawDef {
                        draws,
                        start_pool: v["start_pool"].as_str().unwrap_or_default().to_owned(),
                        start_jigsaw: v["start_jigsaw_name"].as_str().map(str::to_owned),
                        max_depth: depth.and_then(|d| i32::try_from(d).ok()).unwrap_or(0),
                        start_height: HeightProvider::from_json(&v["start_height"].to_string())?,
                        use_expansion_hack: v["use_expansion_hack"].as_bool().unwrap_or(false),
                        project_to: v["project_start_to_heightmap"].as_str().and_then(heightmap),
                        max_distance: max_distance.map(|d| d as i32),
                        aliases: v["pool_aliases"].as_array().cloned().unwrap_or_default(),
                        padding: pair(v.get("dimension_padding"), "bottom", "top", 0, 0)
                            .map(|d| d as i32),
                        waterlogging: v["liquid_settings"].as_str() != Some("ignore_waterlogging"),
                        checks: super::start_checks::StartChecks::decode(
                            v.get("horizon:start_checks"),
                        ),
                        piece_limited: v
                            .get("horizon:piece_limited")
                            .map(super::piece_limited::Config::decode),
                    };
                    // JigsawStructure's codec requires `size` and bounds it
                    // and `max_distance_from_center`, and `verifyRange`
                    // bounds the horizontal reach plus the terrain
                    // adaptation's edge: vanilla registers no structure
                    // carrying others, so one that does places nothing here
                    // either rather than reaching past what the generator
                    // allows.
                    if jigsaw_in_range(
                        depth,
                        max_distance,
                        terrain(v["terrain_adaptation"].as_str()),
                    ) {
                        StructureKind::Jigsaw(def)
                    } else {
                        StructureKind::Unsupported("minecraft:jigsaw".into())
                    }
                }
                "minecraft:buried_treasure" => StructureKind::BuriedTreasure,
                "minecraft:igloo" => StructureKind::Igloo,
                "minecraft:swamp_hut" => StructureKind::SwampHut,
                "minecraft:desert_pyramid" => StructureKind::DesertPyramid,
                "minecraft:jungle_temple" => StructureKind::JungleTemple,
                "minecraft:woodland_mansion" => StructureKind::Mansion,
                "minecraft:ocean_monument" => StructureKind::Monument(biome_set(
                    &serde_json::json!("#minecraft:required_ocean_monument_surrounding"),
                )?),
                "minecraft:ruined_portal" => StructureKind::RuinedPortal(
                    v["setups"]
                        .as_array()
                        .into_iter()
                        .flatten()
                        .map(super::ruined_portal::Setup::decode)
                        .collect(),
                ),
                "minecraft:shipwreck" => StructureKind::Shipwreck {
                    beached: v["is_beached"].as_bool().unwrap_or(false),
                },
                "minecraft:ocean_ruin" => StructureKind::OceanRuin {
                    warm: v["biome_temp"].as_str() == Some("warm"),
                    large: v["large_probability"].as_f64().unwrap_or(0.) as f32,
                    cluster: v["cluster_probability"].as_f64().unwrap_or(0.) as f32,
                },
                "minecraft:mineshaft" => StructureKind::Mineshaft {
                    mesa: v["mineshaft_type"].as_str() == Some("mesa"),
                    blocking: Arc::new(biome_set(&Value::String(
                        "#minecraft:mineshaft_blocking".into(),
                    ))?),
                },
                "minecraft:stronghold" => StructureKind::Stronghold,
                "minecraft:fortress" => StructureKind::Fortress,
                "minecraft:end_city" => StructureKind::EndCity,
                "minecraft:nether_fossil" => StructureKind::NetherFossil(
                    HeightProvider::from_json(&v["height"].to_string())?,
                ),
                "horizon:formations" => match super::formations::Def::decode(&v) {
                    Ok(def) => StructureKind::Formations(def),
                    Err(_) => StructureKind::Unsupported("horizon:formations".into()),
                },
                other => match mod_types.get(other) {
                    Some(ty) => StructureKind::Mod(ModType {
                        id: other.to_owned(),
                        ty: ty.clone(),
                        config: ty.prepare_config(&v).map_err(|error| {
                            DecodeError::Registry(format!("structure {name}: {error}"))
                        })?,
                    }),
                    None => {
                        warn_unprovided("structure", name, "type", other);
                        StructureKind::Unsupported(other.to_owned())
                    }
                },
            };
            defs.push(StructureDef {
                name: name.clone(),
                kind,
                biomes: biome_set(&v["biomes"])?,
                step: STEPS
                    .iter()
                    .position(|s| Some(*s) == v["step"].as_str())
                    .unwrap_or(4),
                terrain: terrain(v["terrain_adaptation"].as_str()),
                enhanced_terrain: v
                    .get("horizon:enhanced_terrain_adaptation")
                    .map(super::enhanced_terrain::StructureAdaptation::decode)
                    .transpose()?,
            });
        }
        let index = |name: &str| defs.iter().position(|d| d.name == name);
        let mut out = Vec::new();
        for (name, json) in sets {
            let v: Value = serde_json::from_str(json)?;
            let p = &v["placement"];
            // AbstractSpreadingStructurePlacement's codec: `frequency` is a
            // floatRange(0.0F, 1.0F) and the salt any int.
            let frequency = p["frequency"].as_f64().unwrap_or(1.);
            if !(0. ..=1.).contains(&frequency) {
                return Err(DecodeError::Field("structure set frequency"));
            }
            let placement = match p["type"].as_str().unwrap_or_default() {
                "minecraft:random_spread" => {
                    // The codec's intRange(0, 4096) and
                    // RandomSpreadStructurePlacement.validate: a spread whose
                    // separation reaches its spacing is refused, not clamped
                    // to the grid corners.
                    let spacing = p["spacing"].as_i64().unwrap_or(1);
                    let separation = p["separation"].as_i64().unwrap_or(0);
                    if !(0..=4096).contains(&spacing) || !(0..=4096).contains(&separation) {
                        return Err(DecodeError::Field("random spread spacing range"));
                    }
                    if spacing <= separation {
                        return Err(DecodeError::Field(
                            "random spread spacing not larger than separation",
                        ));
                    }
                    Placement::RandomSpread {
                        spacing: spacing as i32,
                        separation: separation as i32,
                        triangular: p["spread_type"].as_str() == Some("triangular"),
                    }
                }
                "minecraft:dimension_origin" => Placement::DimensionOrigin,
                "minecraft:concentric_rings" => Placement::ConcentricRings {
                    distance: p["distance"].as_i64().unwrap_or(0) as i32,
                    spread: p["spread"].as_i64().unwrap_or(0) as i32,
                    count: p["count"].as_i64().unwrap_or(0) as i32,
                    preferred: biome_set(&p["preferred_biomes"])?,
                },
                id => match super::mod_placements::Placed::decode(id, p)? {
                    Some(placed) => Placement::Mod(placed),
                    None => {
                        warn_unprovided("structure set", name, "placement type", id);
                        Placement::Unsupported
                    }
                },
            };
            let mut structures = Vec::new();
            for entry in v["structures"].as_array().into_iter().flatten() {
                // StructureSelectionEntry.CODEC uses ExtraCodecs.POSITIVE_INT.
                let weight = entry["weight"]
                    .as_i64()
                    .filter(|w| (1..=i64::from(i32::MAX)).contains(w))
                    .ok_or(DecodeError::Field("structure set positive int weight"))?;
                if let Some(definition) = entry["structure"].as_str().and_then(index) {
                    structures.push((definition, weight as i32));
                }
            }
            out.push(StructureSet {
                name: name.clone(),
                structures,
                placement,
                salt: p["salt"].as_i64().unwrap_or(0) as i32,
                frequency: frequency as f32,
                locate_offset: {
                    let at = |i: usize| p["locate_offset"][i].as_i64().unwrap_or(0) as i32;
                    [at(0), at(1), at(2)]
                },
                reduction: match p["frequency_reduction_method"].as_str() {
                    Some("legacy_type_1") => Reduction::Legacy1,
                    Some("legacy_type_2") => Reduction::Legacy2,
                    Some("legacy_type_3") => Reduction::Legacy3,
                    _ => Reduction::Default,
                },
                exclusion: p.get("exclusion_zone").map(|z| {
                    (
                        z["other_set"].as_str().unwrap_or_default().to_owned(),
                        z["chunk_count"].as_i64().unwrap_or(0) as i32,
                    )
                }),
                min_distance: p
                    .get("horizon:min_distance_from_world_origin")
                    .and_then(Value::as_i64),
                avoid: p.get("horizon:exclusion_zone").map(|z| Avoid {
                    sets: z["other_sets"]
                        .as_array()
                        .into_iter()
                        .flatten()
                        .filter_map(|s| Some(s.as_str()?.to_owned()))
                        .collect(),
                    chunk_count: z["chunk_count"].as_i64().unwrap_or(0) as i32,
                    their_zones: z["their_zones"].as_bool().unwrap_or(true),
                }),
                rings: p.get("horizon:ring_sections").map(RingSections::decode),
                avoid_biomes: p
                    .get("horizon:avoid_biomes")
                    .map(|a| AvoidBiomes::decode(a, biome_set))
                    .transpose()?,
            });
        }
        Ok(Self {
            structures: defs,
            sets: out,
            pools: Pools::new(pools),
            origin: ChunkPos::new(0, 0),
            spread_seed: Default::default(),
            candidate_selectors: None,
        })
    }
    pub(in crate::worldgen) fn bind_candidate_selectors(
        &mut self,
        level: &str,
        generator: &Value,
    ) -> Result<(), DecodeError> {
        self.candidate_selectors = LevelSelectors::bind(level, generator, &self.sets)?;
        Ok(())
    }
    /// `ChunkGenerator.getOrigin`: the dimension origin chunk.
    pub fn dimension_origin(&self) -> ChunkPos {
        self.origin
    }
    /// The origin the generator reports for this dimension.
    pub fn set_dimension_origin(&mut self, origin: ChunkPos) {
        self.origin = origin;
    }
    /// Whether a set is placed by the dimension's origin chunk alone, so the
    /// generator has to work out where its origin is.
    pub fn needs_dimension_origin(&self) -> bool {
        self.sets
            .iter()
            .any(|set| matches!(set.placement, Placement::DimensionOrigin))
    }
    /// ChunkGeneratorStructureState.generatePositions: the ring positions of
    /// each concentric-ring set among `possible_sets` before their biome
    /// searches (set index, searches in order).
    pub fn ring_searches(
        &self,
        possible_sets: &[usize],
        seed: i64,
    ) -> Vec<(usize, Vec<super::stronghold::RingSearch>)> {
        possible_sets
            .iter()
            .filter_map(|&i| match &self.sets[i].placement {
                Placement::ConcentricRings {
                    distance,
                    spread,
                    count,
                    ..
                } => Some((
                    i,
                    super::stronghold::ring_searches(seed, *distance, *spread, *count),
                )),
                _ => None,
            })
            .collect()
    }
    /// Keep the original full search trigger when a rule targets a ring.
    /// Vanilla's outpost-to-village exclusion cannot reach a stronghold.
    pub(crate) fn ring_zone_reach(&self) -> Option<i32> {
        let is_ring = |name: &str| {
            self.sets.iter().any(|set| {
                set.name == name && matches!(set.placement, Placement::ConcentricRings { .. })
            })
        };
        self.sets
            .iter()
            .any(|set| {
                set.exclusion
                    .as_ref()
                    .is_some_and(|(name, _)| is_ring(name))
                    || set
                        .avoid
                        .as_ref()
                        .is_some_and(|a| a.sets.iter().any(|name| is_ring(name)))
            })
            .then(|| self.zone_reach())
    }

    /// Ask the mod placements among `possible_sets` for their chunks, once, before any chunk is
    /// decided. A registry without one asks nothing.
    pub(in crate::worldgen) fn list_mod_placements(
        &self,
        possible_sets: &[usize],
        seed: i64,
        biomes: &mut super::mod_placements::BiomeAt<'_>,
    ) {
        for &i in possible_sets {
            let set = &self.sets[i];
            if let Placement::Mod(placed) = &set.placement {
                placed.list(set.placed(seed), biomes);
            }
        }
    }
    /// The start chunks a set lists rather than works out per chunk: the rings', a mod's.
    pub(in crate::worldgen) fn listed_chunks<'a>(
        set: &'a StructureSet,
        rings: &'a Rings,
    ) -> Option<&'a [ChunkPos]> {
        match &set.placement {
            Placement::Mod(placed) => placed.listed(),
            _ => rings.get(&set.name).map(Vec::as_slice),
        }
    }

    /// How far from a chunk, in chunks, deciding its starts can look at
    /// other sets' start chunks through exclusion zones: every set's zones
    /// summed, a bound on chains that never revisit a set.
    pub fn zone_reach(&self) -> i32 {
        self.sets
            .iter()
            .map(|s| {
                s.exclusion.as_ref().map_or(0, |e| e.1.max(0))
                    + s.avoid.as_ref().map_or(0, |a| a.chunk_count.max(0))
            })
            .sum()
    }
    /// The preferred biomes of a concentric-ring set (empty for others).
    pub fn ring_biomes(&self, set: usize) -> &BTreeSet<BiomeId> {
        static NONE: BTreeSet<BiomeId> = BTreeSet::new();
        match &self.sets[set].placement {
            Placement::ConcentricRings { preferred, .. } => preferred,
            _ => &NONE,
        }
    }
    /// `RandomSpreadStructurePlacement.getPotentialStructureChunk`: the candidate for the
    /// cell containing (`x`, `z`), before any frequency, exclusion or other start checks.
    pub fn potential_chunk(
        &self,
        set: &StructureSet,
        seed: i64,
        x: i32,
        z: i32,
    ) -> Option<ChunkPos> {
        let Placement::RandomSpread {
            spacing,
            separation,
            triangular,
        } = set.placement
        else {
            return None;
        };
        let (gx, gz) = (x.div_euclid(spacing), z.div_euclid(spacing));
        let limit = spacing - separation;
        if let Some(level) = &self.candidate_selectors
            && let Some(select) = level.sets.get(&set.name)
        {
            match select(&StructureCell {
                level: &level.level,
                generator: &level.generator,
                structure_set: &set.name,
                seed,
                cell: [gx, gz],
                spacing,
                separation,
                triangular,
                salt: set.salt,
            }) {
                Candidate::Chunk(chunk)
                    if chunk.x.div_euclid(spacing) == gx
                        && chunk.z.div_euclid(spacing) == gz
                        && chunk.x.rem_euclid(spacing) < limit
                        && chunk.z.rem_euclid(spacing) < limit =>
                {
                    return Some(chunk);
                }
                Candidate::Skip => return None,
                Candidate::Vanilla | Candidate::Chunk(_) => {}
            }
        }
        let mut random = WorldgenRandom::new(LegacyRandom::new(0));
        random.set_large_feature_with_salt(seed, gx, gz, set.salt);
        let spread = |r: &mut WorldgenRandom<LegacyRandom>| {
            if triangular {
                (r.next_int_bound(limit).unwrap_or(0) + r.next_int_bound(limit).unwrap_or(0)) / 2
            } else {
                r.next_int_bound(limit).unwrap_or(0)
            }
        };
        let sx = spread(&mut random);
        let sz = spread(&mut random);
        Some(ChunkPos::new(
            gx.wrapping_mul(spacing).wrapping_add(sx),
            gz.wrapping_mul(spacing).wrapping_add(sz),
        ))
    }
    pub(in crate::worldgen) fn placement_seed(
        &self,
        set: &StructureSet,
        world_seed: i64,
        chunk: ChunkPos,
    ) -> i64 {
        if set.spacing().is_some()
            && let Some(selector) = self.spread_seed.get()
            && selector.applies(chunk)
        {
            return selector.alternate(world_seed);
        }
        world_seed
    }

    /// With custom placement callbacks, the next cell cannot be asked
    /// for until the previous one has been checked.
    pub(in crate::worldgen) fn can_batch_spread(&self, set: &StructureSet) -> bool {
        self.candidate_selectors.is_none() && set.avoid.is_none() && set.exclusion.is_none()
    }

    pub(in crate::worldgen) fn spread_candidates(
        &self,
        set: &StructureSet,
        seed: i64,
        x: i32,
        z: i32,
    ) -> impl Iterator<Item = (ChunkPos, i64)> {
        let alternate = self
            .spread_seed
            .get()
            .map(|s| s.alternate(seed))
            .filter(|&other| other != seed);
        std::iter::once(seed)
            .chain(alternate)
            .filter_map(move |candidate_seed| {
                let chunk = self.potential_chunk(set, candidate_seed, x, z)?;
                (self.placement_seed(set, seed, chunk) == candidate_seed)
                    .then_some((chunk, candidate_seed))
            })
    }

    pub fn is_structure_chunk(
        &self,
        set: &StructureSet,
        seed: i64,
        x: i32,
        z: i32,
        rings: &Rings,
    ) -> bool {
        self.structure_chunk(set, seed, x, z, rings, true)
    }
    /// [`Self::is_structure_chunk`]; without the set's exclusion zones when
    /// `zones` is false.
    fn structure_chunk(
        &self,
        set: &StructureSet,
        seed: i64,
        x: i32,
        z: i32,
        rings: &Rings,
        zones: bool,
    ) -> bool {
        // DimensionOriginStructurePlacement names the generator's origin
        // chunk alone: it is no AbstractSpreadingStructurePlacement, so no
        // frequency reduction and no exclusion zone can take that chunk away.
        if matches!(set.placement, Placement::DimensionOrigin) {
            return x == self.origin.x && z == self.origin.z;
        }
        let placed = match &set.placement {
            Placement::DimensionOrigin => unreachable!("handled above"),
            // `RandomSpreadStructurePlacement.isPlacementChunk` uses the
            // same cell candidate as locate, including for recursive exclusions.
            Placement::RandomSpread { .. } => {
                let chunk = ChunkPos::new(x, z);
                let effective = self.placement_seed(set, seed, chunk);
                self.potential_chunk(set, effective, x, z) == Some(chunk)
            }
            Placement::ConcentricRings { .. } => rings
                .get(&set.name)
                .is_some_and(|r| r.contains(&ChunkPos::new(x, z))),
            Placement::Mod(placed) => placed.holds(set.placed(seed), ChunkPos::new(x, z)),
            Placement::Unsupported => false,
        };
        placed && self.candidate_allows_start(set, seed, x, z, rings, zones)
    }
    /// The checks after a candidate is known. Locate has already resolved the cell
    /// and need not resolve it a second time just to test these restrictions.
    pub(in crate::worldgen) fn candidate_allows_start(
        &self,
        set: &StructureSet,
        seed: i64,
        x: i32,
        z: i32,
        rings: &Rings,
        zones: bool,
    ) -> bool {
        if set.rings.as_ref().is_some_and(|r| !r.allows(x, z)) {
            return false;
        }
        // AdvancedRandomSpread.isPlacementChunk, in blocks from the chunk's corner.
        if let Some(d) = set.min_distance {
            let (bx, bz) = (i64::from(x) * 16, i64::from(z) * 16);
            if bx * bx + bz * bz < d * d {
                return false;
            }
        }
        if let Some(avoid) = set.avoid.as_ref().filter(|_| zones)
            && avoid.sets.iter().any(|other| {
                let range = avoid.chunk_count;
                self.has_start_in_range(other, seed, x, z, range, rings, avoid.their_zones)
            })
        {
            return false;
        }
        if set.frequency < 1.
            && !reduce(
                set.reduction,
                self.placement_seed(set, seed, ChunkPos::new(x, z)),
                set.salt,
                x,
                z,
                set.frequency,
            )
        {
            return false;
        }
        match set.exclusion.as_ref().filter(|_| zones) {
            Some((other, range)) => {
                !self.has_start_in_range(other, seed, x, z, *range, rings, true)
            }
            None => true,
        }
    }
    /// ChunkGeneratorStructureState.hasStructureChunkInRange: whether set
    /// `other` places a structure within `range` chunks of (`x`, `z`),
    /// checking its own exclusion zones when `zones` is true.
    fn has_start_in_range(
        &self,
        other: &str,
        seed: i64,
        x: i32,
        z: i32,
        range: i32,
        rings: &Rings,
        zones: bool,
    ) -> bool {
        let Some(other) = self.sets.iter().find(|s| s.name == other) else {
            return false;
        };
        let (Some(min_x), Some(max_x), Some(min_z), Some(max_z)) = (
            x.checked_sub(range),
            x.checked_add(range),
            z.checked_sub(range),
            z.checked_add(range),
        ) else {
            return (x - range..=x + range).any(|tx| {
                (z - range..=z + range)
                    .any(|tz| self.structure_chunk(other, seed, tx, tz, rings, zones))
            });
        };
        if min_x > max_x || min_z > max_z {
            return false;
        }
        // When `other` evaluates its own exclusion rules, candidate order is
        // observable (a recursive branch can appear after a match that ends
        // the scan in `(x, z)` order). Preserve strict ascending `(x, z)`
        // evaluation order whenever `candidate_allows_start` can recurse.
        let can_recurse = zones && (other.exclusion.is_some() || other.avoid.is_some());
        let listed = Self::listed_chunks(other, rings);
        match other.placement {
            Placement::DimensionOrigin => {
                (min_x..=max_x).contains(&self.origin.x) && (min_z..=max_z).contains(&self.origin.z)
            }
            Placement::RandomSpread {
                spacing,
                separation,
                ..
            } if spacing > 0 && (0..spacing).contains(&separation) => {
                // Each `spacing x spacing` sector produces at most one candidate per seed.
                let limit = spacing - separation;
                let min_gx = min_x.div_euclid(spacing);
                let max_gx = max_x.div_euclid(spacing);
                let min_gz = min_z.div_euclid(spacing);
                let max_gz = max_z.div_euclid(spacing);
                // Across distinct `gx` sectors, `gx * spacing + sx` is strictly
                // increasing (`0 <= sx < spacing`). Within one `gx` sector, `sx`
                // varies with `gz` when `limit > 1`, so sort that column's
                // in-range candidates by `(x, z)` before recursing.
                let sort_column = can_recurse
                    && limit > 1
                    && (min_gz < max_gz || self.spread_seed.get().is_some());
                let mut column = Vec::new();
                for gx in min_gx..=max_gx {
                    if sort_column {
                        column.clear();
                    }
                    for gz in min_gz..=max_gz {
                        // A chunk inside this cell, so a mod's candidate selector
                        // answers here as it does for locate and placement.
                        let cx = if gx == min_gx {
                            min_x
                        } else {
                            gx.wrapping_mul(spacing)
                        };
                        let cz = if gz == min_gz {
                            min_z
                        } else {
                            gz.wrapping_mul(spacing)
                        };
                        for (ChunkPos { x: px, z: pz }, _) in
                            self.spread_candidates(other, seed, cx, cz)
                        {
                            if (min_x..=max_x).contains(&px) && (min_z..=max_z).contains(&pz) {
                                if sort_column {
                                    column.push((px, pz));
                                } else if self
                                    .candidate_allows_start(other, seed, px, pz, rings, zones)
                                {
                                    return true;
                                }
                            }
                        }
                    }
                    if sort_column {
                        column.sort_unstable();
                        if column.iter().any(|&(px, pz)| {
                            self.candidate_allows_start(other, seed, px, pz, rings, zones)
                        }) {
                            return true;
                        }
                    }
                }
                false
            }
            _ if listed.is_some() => listed.is_some_and(|list| {
                if can_recurse {
                    let mut candidates: Vec<(i32, i32)> = list
                        .iter()
                        .filter(|c| {
                            (min_x..=max_x).contains(&c.x) && (min_z..=max_z).contains(&c.z)
                        })
                        .map(|c| (c.x, c.z))
                        .collect();
                    candidates.sort_unstable();
                    candidates.dedup();
                    candidates.into_iter().any(|(px, pz)| {
                        self.candidate_allows_start(other, seed, px, pz, rings, zones)
                    })
                } else {
                    list.iter().any(|c| {
                        (min_x..=max_x).contains(&c.x)
                            && (min_z..=max_z).contains(&c.z)
                            && self.candidate_allows_start(other, seed, c.x, c.z, rings, zones)
                    })
                }
            }),
            Placement::ConcentricRings { .. } | Placement::Unsupported => false,
            _ => (min_x..=max_x).any(|tx| {
                (min_z..=max_z).any(|tz| self.structure_chunk(other, seed, tx, tz, rings, zones))
            }),
        }
    }
}
impl StructureSet {
    /// The random spread's spacing in chunks (`None` for rings).
    pub fn spacing(&self) -> Option<i32> {
        match self.placement {
            Placement::RandomSpread { spacing, .. } => Some(spacing),
            _ => None,
        }
    }
    /// The set as a mod's placement type sees it.
    fn placed(&self, seed: i64) -> super::mod_placements::PlacedSet<'_> {
        super::mod_placements::PlacedSet {
            name: &self.name,
            seed,
            salt: self.salt,
        }
    }
    /// Whether a mod's placement type decides the set's chunks.
    pub(in crate::worldgen) fn is_mod_placed(&self) -> bool {
        matches!(self.placement, Placement::Mod(_))
    }
    /// StructurePlacement.getLocatePos: the chunk's corner at y 0, moved by
    /// the set's `locate_offset`.
    pub fn locate_pos(&self, chunk: ChunkPos) -> [i32; 3] {
        let o = self.locate_offset;
        [chunk.x * 16 + o[0], o[1], chunk.z * 16 + o[2]]
    }
}
fn reduce(method: Reduction, seed: i64, salt: i32, x: i32, z: i32, probability: f32) -> bool {
    let mut random = WorldgenRandom::new(LegacyRandom::new(0));
    match method {
        Reduction::Default => {
            random.set_large_feature_with_salt(seed, salt, x, z);
            random.next_float() < probability
        }
        Reduction::Legacy1 => {
            let (cx, cz) = (x >> 4, z >> 4);
            random.set_seed(i64::from(cx ^ (cz << 4)) ^ seed);
            random.next_int();
            random
                .next_int_bound((1. / probability) as i32)
                .unwrap_or(1)
                == 0
        }
        Reduction::Legacy2 => {
            random.set_large_feature_with_salt(seed, x, z, 10_387_320);
            random.next_float() < probability
        }
        Reduction::Legacy3 => {
            random.set_large_feature_seed(seed, x, z);
            random.next_double() < f64::from(probability)
        }
    }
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
fn legacy(pieces: Vec<impl LegacyPiece + 'static>) -> Vec<Piece> {
    pieces
        .into_iter()
        .map(|p| Piece::Legacy(Box::new(p)))
        .collect()
}
/// Structure.onTopOfChunkCenter: the start position, or None when no valid
/// biome can exist in the chunk-center column.
fn top_of_chunk_center(
    context: &mut impl StartContext,
    chunk: ChunkPos,
    kind: HeightmapType,
) -> Option<[i32; 3]> {
    let (x, z) = (chunk.x * 16 + 8, chunk.z * 16 + 8);
    let (min, max) = (context.min_y(), context.max_y());
    if !context.column_has_valid_biome(x, z, min - 1, max) {
        return None;
    }
    Some([x, context.base_height(x, z, kind) - 1, z])
}
fn first_occupied(context: &mut impl StartContext, x: i32, z: i32) -> i32 {
    context.base_height(x, z, HeightmapType::WorldSurfaceWg) - 1
}
fn corner_heights(context: &mut impl StartContext, x: i32, sx: i32, z: i32, sz: i32) -> [i32; 4] {
    [
        first_occupied(context, x, z),
        first_occupied(context, x, z + sz),
        first_occupied(context, x + sx, z),
        first_occupied(context, x + sx, z + sz),
    ]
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

/// ChunkGenerator.createStructures for one chunk: the starts it owns.
pub fn create_starts(
    registry: &StructureRegistry,
    resources: &StructureResources,
    bindings: &FeatureBlockBindings,
    context: &mut impl StartContext,
    possible_sets: &[usize],
    rings: &Rings,
    chunk: ChunkPos,
) -> Vec<StructureStart> {
    create_starts_with_saved(
        registry,
        resources,
        bindings,
        context,
        possible_sets,
        rings,
        chunk,
        Vec::new(),
        Some,
    )
}
/// Saved starts replace generation of their placement set; all other sets retain their
/// usual placement checks, weighted choices and generation fallback. Each newly generated start
/// passes through `new_start` (a chunk shaper's trim) before it joins the list; saved starts
/// never do, wherever they fall in the set order.
pub(crate) fn create_starts_with_saved(
    registry: &StructureRegistry,
    resources: &StructureResources,
    bindings: &FeatureBlockBindings,
    context: &mut impl StartContext,
    possible_sets: &[usize],
    rings: &Rings,
    chunk: ChunkPos,
    mut saved: Vec<StructureStart>,
    new_start: impl Fn(StructureStart) -> Option<StructureStart>,
) -> Vec<StructureStart> {
    let world_seed = context.seed();
    let mut starts = Vec::new();
    for &set_index in possible_sets {
        let set = &registry.sets[set_index];
        let before = starts.len();
        while let Some(i) = saved
            .iter()
            .position(|start| set.structures.iter().any(|(s, _)| *s == start.structure))
        {
            starts.push(saved.remove(i));
        }
        if starts.len() != before {
            continue;
        }
        if !registry.is_structure_chunk(set, world_seed, chunk.x, chunk.z, rings) {
            continue;
        }
        // Part of the set's placement in YUNG's mods; checked here, where the
        // biome source is at hand, so another set's exclusion zone naming
        // this one does not see it.
        if set
            .avoid_biomes
            .as_ref()
            .is_some_and(|a| a.near(chunk, |q| context.noise_biome(q)))
        {
            continue;
        }
        let seed = registry.placement_seed(set, world_seed, chunk);
        if set.structures.len() == 1 {
            if let Some(start) = try_generate(
                registry,
                resources,
                bindings,
                context,
                set.structures[0].0,
                chunk,
                Some(seed),
            ) {
                starts.extend(new_start(start));
            }
            continue;
        }
        let mut options = set.structures.clone();
        let mut random = WorldgenRandom::new(LegacyRandom::new(0));
        random.set_large_feature_seed(seed, chunk.x, chunk.z);
        while !options.is_empty() {
            let Some(index) = pick_structure(&options, &mut random) else {
                break;
            };
            let selected = options[index];
            if let Some(start) = try_generate(
                registry,
                resources,
                bindings,
                context,
                selected.0,
                chunk,
                Some(seed),
            ) {
                starts.extend(new_start(start));
                break;
            }
            options.remove(index);
        }
    }
    starts.extend(saved);
    starts
}
/// `starts` with the pieces `keeps` refuses left out (`ChunkShaper::keeps_piece`), and without
/// the starts whose first piece it refuses; a trimmed start's box is its kept pieces'. A legacy
/// piece settles its height when it is placed (a shipwreck on the sea floor, a swamp hut on the
/// ground), so it is asked about at every height a level can have (`DimensionType`'s -2032 to
/// 2031): one it keeps is kept wherever it lands.
pub(crate) fn trim_starts(
    registry: &StructureRegistry,
    starts: Vec<StructureStart>,
    keeps: &dyn Fn(&BoundingBox) -> bool,
) -> Vec<StructureStart> {
    starts
        .into_iter()
        .filter_map(|start| {
            let kept = |piece: &Piece| {
                let mut b = piece.bounding_box();
                if let Piece::Legacy(_) = piece {
                    (b.min[1], b.max[1]) = (-2032, 2031);
                }
                keeps(&b)
            };
            if start.pieces.iter().all(kept) {
                return Some(start);
            }
            if !start.pieces.first().is_some_and(kept) {
                return None;
            }
            let StructureStart {
                structure,
                chunk,
                references,
                pieces,
                ..
            } = start;
            let pieces: Vec<Piece> = pieces.into_iter().filter(kept).collect();
            let mut trimmed =
                StructureStart::new(structure, &registry.structures[structure], chunk, pieces);
            trimmed.references = references;
            Some(trimmed)
        })
        .collect()
}
// StructureSet uses a list of positive-int entries, not WeightedList: vanilla
// does not reject oversized totals in its codec. Keep vanilla's int draw below
// the limit; above it use one unsigned nextLong modulo the i64 total, just as
// the other wide structure selectors do.
fn pick_structure(options: &[(usize, i32)], random: &mut impl RandomSource) -> Option<usize> {
    let total: i64 = options.iter().map(|o| i64::from(o.1)).sum();
    let mut choice = crate::worldgen::weighted::draw(total, random)?;
    options.iter().position(|option| {
        choice -= i64::from(option.1);
        choice < 0
    })
}

/// `Structure.generate` of one structure for one chunk: what the chunk's
/// structure set would build there, or, for `/place structure`, the start this
/// structure builds in any chunk (the set's placement is not consulted, and
/// a missing placement seed means vanilla's `biome -> true` predicate there).
pub(crate) fn try_generate(
    registry: &StructureRegistry,
    resources: &StructureResources,
    bindings: &FeatureBlockBindings,
    context: &mut impl StartContext,
    structure: usize,
    chunk: ChunkPos,
    placement_seed: Option<i64>,
) -> Option<StructureStart> {
    match generate(
        registry,
        resources,
        bindings,
        context,
        structure,
        chunk,
        placement_seed,
        false,
    )? {
        Generated::Start(start) => Some(start),
        Generated::Stub => None,
    }
}
/// `StructureCheck.canCreateStructure`: whether `structure` may start in `chunk`, by
/// `Structure.findValidGenerationPoint` alone. A jigsaw's start piece is placed and its biome
/// checked; its children are not laid out. Other structures answer true: their starts are
/// cheap to build. False only where [`try_generate`] can't start it, so a search may skip
/// the chunk's full starts then (#8669).
pub(crate) fn may_start(
    registry: &StructureRegistry,
    resources: &StructureResources,
    bindings: &FeatureBlockBindings,
    context: &mut impl StartContext,
    structure: usize,
    chunk: ChunkPos,
    seed: i64,
) -> bool {
    generate(
        registry,
        resources,
        bindings,
        context,
        structure,
        chunk,
        Some(seed),
        true,
    )
    .is_some()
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

impl<'a> JigsawGeneration<'a> {
    pub fn new(
        resources: &'a StructureResources,
        bindings: &'a FeatureBlockBindings,
        pools: &'a Pools,
        biomes: Option<&'a BTreeSet<BiomeId>>,
        terrain: TerrainAdjustment,
        output: &'a mut JigsawOutput,
    ) -> Self {
        Self {
            resources,
            bindings,
            pools,
            biomes,
            terrain,
            output,
        }
    }

    pub fn pool(&self, name: &str) -> Option<Arc<super::jigsaw::Pool>> {
        self.pools.get(name, self.resources, self.bindings)
    }

    pub fn add_element(
        &mut self,
        data: horizon_core::nbt::Compound,
        position: [i32; 3],
        rotation: super::Rotation,
        waterlogging: bool,
    ) -> Option<BoundingBox> {
        if !valid_pool_origin(position) {
            return None;
        }
        let piece = PoolPiece::from_element(
            data,
            position,
            rotation,
            waterlogging,
            self.resources,
            self.bindings,
        )
        .ok()?;
        let bounds = piece.bounding_box;
        self.output.pieces.push(piece.into());
        Some(bounds)
    }

    /// The standard `JigsawPlacement.addPieces` path for registered structures.
    pub fn assemble(
        &mut self,
        config: &JigsawConfig<'_>,
        context: &mut dyn StartContext,
        random: &mut WorldgenRandom<LegacyRandom>,
        position: [i32; 3],
    ) -> Option<[i32; 3]> {
        if !valid_pool_origin(position)
            || !jigsaw_in_range(
                Some(i64::from(config.max_depth)),
                config.max_distance.map(i64::from),
                self.terrain,
            )
            || config.padding.iter().any(|&v| !(0..=4064).contains(&v))
        {
            return None;
        }
        self.layout(
            super::jigsaw::Draws::Vanilla,
            config,
            context,
            random,
            position,
            false,
        )
    }

    /// `Structure.findValidGenerationPoint` checks the stub's biome after
    /// start selection and before `GenerationStub` consumes any child draws.
    fn layout(
        &mut self,
        draws: super::jigsaw::Draws,
        config: &JigsawConfig<'_>,
        context: &mut dyn StartContext,
        random: &mut WorldgenRandom<LegacyRandom>,
        position: [i32; 3],
        stub_only: bool,
    ) -> Option<[i32; 3]> {
        let placed = place_start(
            draws,
            config,
            context,
            self.pools,
            self.resources,
            self.bindings,
            random,
            position,
        )?;
        let position = placed.position;
        if let Some(biomes) = self.biomes
            && !biomes.contains(&context.noise_biome(position.map(|v| v >> 2)))
        {
            return None;
        }
        self.output.checked = Some(position);
        if stub_only {
            return Some(position);
        }
        // GenerationStub adds even the center only inside the maxDepth > 0 branch.
        if config.max_depth <= 0 {
            return None;
        }
        let (_, pieces) = lay_out_children(
            draws,
            placed,
            config,
            context,
            self.pools,
            self.resources,
            self.bindings,
            random,
        );
        self.output
            .pieces
            .extend(pieces.into_iter().map(Piece::from));
        Some(position)
    }
}

fn valid_pool_origin([x, y, z]: [i32; 3]) -> bool {
    x.unsigned_abs() <= 30_000_000 && z.unsigned_abs() <= 30_000_000 && (-2032..=2031).contains(&y)
}

/// What [`generate`] made: the start, or with `stub_only` only that it may start.
enum Generated {
    Start(StructureStart),
    Stub,
}
fn generate(
    registry: &StructureRegistry,
    resources: &StructureResources,
    bindings: &FeatureBlockBindings,
    context: &mut impl StartContext,
    structure: usize,
    chunk: ChunkPos,
    placement_seed: Option<i64>,
    stub_only: bool,
) -> Option<Generated> {
    let def = &registry.structures[structure];
    let vanilla_jigsaw =
        matches!(&def.kind, StructureKind::Jigsaw(jigsaw) if jigsaw.piece_limited.is_none());
    if stub_only && !vanilla_jigsaw {
        return Some(Generated::Stub);
    }
    let any_biome = placement_seed.is_none();
    context.set_valid_biomes((!any_biome).then_some(&def.biomes));
    let seed = placement_seed.unwrap_or_else(|| context.seed());
    let mut random = WorldgenRandom::new(LegacyRandom::new(0));
    random.set_large_feature_seed(seed, chunk.x, chunk.z);
    let mut output = JigsawOutput::default();
    let mut generation = JigsawGeneration::new(
        resources,
        bindings,
        &registry.pools,
        (!any_biome).then_some(&def.biomes),
        def.terrain,
        &mut output,
    );
    let (position, pieces) = match &def.kind {
        StructureKind::Jigsaw(jigsaw) => {
            let height = jigsaw
                .start_height
                .sample(&mut random, context.generation())
                .ok()?;
            // A carried mod's own start rules keep the structure's biome set:
            // they read it directly, not through the context's predicate.
            if !jigsaw
                .checks
                .pass(context, &def.biomes, chunk, height, jigsaw.project_to)
            {
                return None;
            }
            let start = [chunk.x * 16, height, chunk.z * 16];
            let aliases = resolve_aliases(&jigsaw.aliases, start, seed);
            let config = JigsawConfig {
                start_pool: &jigsaw.start_pool,
                start_jigsaw: jigsaw.start_jigsaw.as_deref(),
                max_depth: jigsaw.max_depth,
                use_expansion_hack: jigsaw.use_expansion_hack,
                project_to: jigsaw.project_to,
                max_distance: jigsaw.max_distance,
                aliases: &aliases,
                padding: jigsaw.padding,
                waterlogging: jigsaw.waterlogging,
            };
            if let Some(limits) = &jigsaw.piece_limited {
                let (position, pieces) = super::piece_limited::assemble(
                    &config,
                    limits,
                    context,
                    &registry.pools,
                    resources,
                    bindings,
                    chunk,
                    start,
                )?;
                (position, pieces.into_iter().map(Piece::from).collect())
            } else {
                let position = generation.layout(
                    jigsaw.draws,
                    &config,
                    context,
                    &mut random,
                    start,
                    stub_only,
                )?;
                if stub_only {
                    return Some(Generated::Stub);
                }
                (position, output.pieces)
            }
        }
        StructureKind::BuriedTreasure => {
            let stub = top_of_chunk_center(context, chunk, HeightmapType::OceanFloorWg)?;
            let piece = super::simple::BuriedTreasurePiece {
                position: [chunk.x * 16 + 9, 90, chunk.z * 16 + 9],
                found: std::sync::Mutex::new(None),
            };
            (stub, legacy(vec![piece]))
        }
        StructureKind::Igloo => {
            let stub = top_of_chunk_center(context, chunk, HeightmapType::WorldSurfaceWg)?;
            let rotation = super::Rotation::random(&mut random);
            let pieces = super::simple::igloo_pieces(
                resources,
                [chunk.x * 16, 90, chunk.z * 16],
                rotation,
                &mut random,
            )?;
            (stub, legacy(pieces))
        }
        StructureKind::SwampHut => {
            let stub = top_of_chunk_center(context, chunk, HeightmapType::WorldSurfaceWg)?;
            let piece = super::simple::SwampHutPiece::new(&mut random, chunk.x * 16, chunk.z * 16);
            (stub, legacy(vec![piece]))
        }
        StructureKind::DesertPyramid | StructureKind::JungleTemple => {
            let desert = matches!(def.kind, StructureKind::DesertPyramid);
            let (width, depth) = if desert { (21, 21) } else { (12, 15) };
            let (x, z) = (chunk.x * 16, chunk.z * 16);
            if !context.column_has_valid_biome(x + 8, z + 8, context.min_y() - 1, context.max_y()) {
                return None;
            }
            let lowest = corner_heights(context, x, width, z, depth)
                .into_iter()
                .min()
                .unwrap_or(0);
            if lowest < context.sea_level() {
                return None;
            }
            let stub = [x + 8, first_occupied(context, x + 8, z + 8), z + 8];
            let piece: Box<dyn LegacyPiece> = if desert {
                Box::new(super::temple::DesertPyramidPiece::new(&mut random, x, z))
            } else {
                Box::new(super::temple::JungleTemplePiece::new(&mut random, x, z))
            };
            (stub, vec![Piece::Legacy(piece)])
        }
        StructureKind::Monument(surrounding) => {
            let (x, z) = (chunk.x * 16 + 9, chunk.z * 16 + 9);
            let (y, r) = (context.sea_level(), 29);
            for qz in (z - r) >> 2..=(z + r) >> 2 {
                for qx in (x - r) >> 2..=(x + r) >> 2 {
                    for qy in (y - r) >> 2..=(y + r) >> 2 {
                        if !surrounding.contains(&context.noise_biome([qx, qy, qz])) {
                            return None;
                        }
                    }
                }
            }
            let stub = top_of_chunk_center(context, chunk, HeightmapType::OceanFloorWg)?;
            let direction = super::legacy::random_horizontal(&mut random);
            let piece = super::monument::MonumentBuilding::new_with_floor_offset(
                &mut random,
                chunk.x * 16 - 29,
                chunk.z * 16 - 29,
                direction,
                context.monument_offset(),
            );
            (stub, legacy(vec![piece]))
        }
        StructureKind::Mansion | StructureKind::EndCity => {
            let (x, z) = (chunk.x * 16 + 7, chunk.z * 16 + 7);
            if !context.column_has_valid_biome(x, z, context.min_y() - 1, context.max_y()) {
                return None;
            }
            let rotation = super::Rotation::random(&mut random);
            let (sx, sz) = match rotation {
                super::Rotation::None => (5, 5),
                super::Rotation::Clockwise90 => (-5, 5),
                super::Rotation::Clockwise180 => (-5, -5),
                super::Rotation::Counterclockwise90 => (5, -5),
            };
            let y = corner_heights(context, x, sx, z, sz)
                .into_iter()
                .min()
                .unwrap_or(0);
            if y < 60 {
                return None;
            }
            let start = [x, y, z];
            let pieces = if matches!(&def.kind, StructureKind::EndCity) {
                if !any_biome
                    && !def
                        .biomes
                        .contains(&context.noise_biome(start.map(|v| v >> 2)))
                {
                    return None;
                }
                legacy(super::end_city::pieces(
                    resources,
                    start,
                    rotation,
                    &mut random,
                )?)
            } else {
                legacy(super::mansion::pieces(
                    resources,
                    start,
                    rotation,
                    &mut random,
                )?)
            };
            (start, pieces)
        }
        StructureKind::RuinedPortal(setups) => {
            let (position, piece) = super::ruined_portal::start(
                context,
                resources,
                bindings,
                &mut random,
                chunk,
                setups,
            )?;
            (position, legacy(vec![piece]))
        }
        StructureKind::Shipwreck { beached } => {
            let kind = if *beached {
                HeightmapType::WorldSurfaceWg
            } else {
                HeightmapType::OceanFloorWg
            };
            let stub = top_of_chunk_center(context, chunk, kind)?;
            let rotation = super::Rotation::random(&mut random);
            let piece = super::simple::shipwreck_piece(
                resources,
                [chunk.x * 16, 90, chunk.z * 16],
                rotation,
                &mut random,
                *beached,
            )?;
            if super::simple::shipwreck_too_big(&piece.template) {
                let b = piece.bounding_box;
                let [sx, _, sz] = b.span();
                let heights = corner_heights(context, b.min[0], sx, b.min[2], sz);
                let height = if *beached {
                    let min = heights.into_iter().min().unwrap_or(0);
                    min - piece.template.size[1] / 2 - random.next_int_bound(3).unwrap_or(0)
                } else {
                    heights.iter().sum::<i32>() / 4
                };
                *piece.state.lock().unwrap() = Some(height);
            }
            (stub, legacy(vec![piece]))
        }
        StructureKind::OceanRuin {
            warm,
            large,
            cluster,
        } => {
            let stub = top_of_chunk_center(context, chunk, HeightmapType::OceanFloorWg)?;
            let rotation = super::Rotation::random(&mut random);
            let config = super::ocean_ruin::OceanRuinConfig {
                warm: *warm,
                large_probability: *large,
                cluster_probability: *cluster,
            };
            let pieces = super::ocean_ruin::pieces(
                resources,
                bindings,
                [chunk.x * 16, 90, chunk.z * 16],
                rotation,
                &mut random,
                &config,
            )?;
            (stub, legacy(pieces))
        }
        StructureKind::Mineshaft { mesa, blocking } => {
            let (sea, min) = (context.sea_level(), context.generator_min_y());
            let (position, pieces) = super::mineshaft::generate(
                &mut random,
                [chunk.x, chunk.z],
                *mesa,
                blocking.clone(),
                sea,
                min,
                &mut |x, z| context.base_height(x, z, HeightmapType::WorldSurfaceWg),
            );
            (position, legacy(pieces))
        }
        StructureKind::Stronghold => {
            let (sea, min) = (context.sea_level(), context.generator_min_y());
            let pieces =
                super::stronghold::generate(&mut random, seed, [chunk.x, chunk.z], sea, min);
            ([chunk.x * 16, 0, chunk.z * 16], legacy(pieces))
        }
        StructureKind::Fortress => {
            let pieces = super::fortress::generate(&mut random, [chunk.x, chunk.z]);
            ([chunk.x * 16, 64, chunk.z * 16], legacy(pieces))
        }
        StructureKind::NetherFossil(height) => {
            let x = chunk.x * 16 + random.next_int_bound(16).unwrap_or(0);
            let z = chunk.z * 16 + random.next_int_bound(16).unwrap_or(0);
            let sea = context.sea_level();
            let y = height.sample(&mut random, context.generation()).ok()?;
            let columns = context.base_columns(
                x,
                z,
                &[HeightmapType::WorldSurfaceWg, HeightmapType::OceanFloorWg],
            );
            let y = super::nether_fossil::find_floor(
                &columns[0],
                &columns[1],
                context.min_y(),
                y,
                sea,
            )?;
            let position = [x, y, z];
            let quart = position.map(|v| v >> 2);
            if !any_biome && !def.biomes.contains(&context.noise_biome(quart)) {
                return None;
            }
            let piece = super::nether_fossil::piece(resources, &mut random, position)?;
            (position, legacy(vec![piece]))
        }
        StructureKind::Formations(formations) => {
            let (position, pieces) = super::formations::generate(
                formations,
                context,
                &registry.pools,
                resources,
                bindings,
                &mut random,
                chunk,
            )?;
            (position, pieces.into_iter().map(Piece::from).collect())
        }
        StructureKind::Mod(mod_type) => {
            // The type's own start and pieces; the biome check below and the
            // set's spacing stay the game's, as for every other kind.
            let context: &mut dyn StartContext = context;
            let (position, pieces) = mod_type.ty.find_generation_point(
                context,
                generation,
                chunk,
                &mod_type.config,
                &mut random,
            )?;
            output.pieces.extend(pieces.into_iter().map(Piece::Legacy));
            (position, output.pieces)
        }
        StructureKind::Unsupported(_) => return None,
    };
    let quart = position.map(|v| v >> 2);
    if (!any_biome
        && output.checked != Some(position)
        && !def.biomes.contains(&context.noise_biome(quart)))
        || pieces.is_empty()
    {
        return None;
    }
    Some(Generated::Start(StructureStart::new(
        structure, def, chunk, pieces,
    )))
}
impl StructureStart {
    /// A start of `def` (registry index `structure`) from its pieces, at
    /// least one: their box, grown where the structure adapts the terrain.
    pub fn new(structure: usize, def: &StructureDef, chunk: ChunkPos, pieces: Vec<Piece>) -> Self {
        let mut bounding_box = pieces[0].bounding_box();
        let mut override_bounds: Option<BoundingBox> = None;
        let mut has_piece_beardifier = false;
        for (index, piece) in pieces.iter().enumerate() {
            if index != 0 {
                bounding_box.encapsulate(&piece.bounding_box());
            }
            if let Piece::Legacy(legacy) = piece
                && let Some(rigid) = legacy.beardifier()
            {
                has_piece_beardifier = true;
                if rigid.adjustment != TerrainAdjustment::None {
                    let bounds = influence_box(rigid.bounds.minimum(), rigid.bounds.maximum());
                    match &mut override_bounds {
                        Some(union) => union.encapsulate(&bounds),
                        None => override_bounds = Some(bounds),
                    }
                }
            }
        }
        let pieces_bounding_box = bounding_box;
        let has_settling_piece = pieces.iter().any(Piece::settles);
        if def.terrain != TerrainAdjustment::None {
            bounding_box = bounding_box.inflated(12, 12);
        }
        if let Some(bounds) = override_bounds {
            bounding_box.encapsulate(&bounds);
        }
        if let Some(enhanced) = def.enhanced_terrain.as_ref().filter(|e| e.inflate) {
            let r = enhanced.radius();
            bounding_box = bounding_box.inflated(r, r);
        }
        // A start is cached for as long as players are near, and its lists grew
        // by pushes or took over a larger list's buffer: give the slack back.
        let mut pieces = pieces;
        pieces.shrink_to_fit();
        for piece in &mut pieces {
            if let Piece::Pool(piece) = piece {
                piece.junctions.shrink_to_fit();
            }
        }
        let pool_owner = match (&def.kind, pieces.first()) {
            (StructureKind::Mod(ty), Some(Piece::Pool(_))) => Some(ty.ty.clone()),
            _ => None,
        };
        Self {
            structure,
            name: def.name.clone(),
            chunk,
            references: 0,
            pieces,
            bounding_box,
            pieces_bounding_box,
            has_settling_piece,
            has_piece_beardifier,
            pool_owner,
        }
    }
    /// ([`Self::pieces_bounding_box`], [`Self::has_settling_piece`]) for
    /// `pieces`, for a start built field by field instead of through
    /// [`Self::new`] in tests. An empty list bounds the origin point: it
    /// holds no piece, so no position is in one either way the gate
    /// reads it.
    #[cfg(test)]
    pub(crate) fn pieces_summary(pieces: &[Piece]) -> (BoundingBox, bool) {
        let mut union = BoundingBox::new([0; 3], [0; 3]);
        let mut first = true;
        let mut settles = false;
        for piece in pieces {
            if first {
                union = piece.bounding_box();
                first = false;
            } else {
                union.encapsulate(&piece.bounding_box());
            }
            settles |= piece.settles();
        }
        (union, settles)
    }
}
/// PoolAliasLookup.create.
fn resolve_aliases(bindings: &[Value], position: [i32; 3], seed: i64) -> BTreeMap<String, String> {
    let mut map = BTreeMap::new();
    if bindings.is_empty() {
        return map;
    }
    let mut random = LegacyRandom::new(seed).fork_positional().at(BlockPos::new(
        position[0],
        position[1],
        position[2],
    ));
    fn visit(binding: &Value, random: &mut LegacyRandom, map: &mut BTreeMap<String, String>) {
        let weighted = |key: &str| -> Option<WeightedList<Value>> {
            let raw: Box<RawValue> = serde_json::from_str(&binding[key].to_string()).ok()?;
            WeightedList::decode(&raw, |v| Ok(serde_json::from_str::<Value>(v.get())?)).ok()
        };
        match binding["type"].as_str().unwrap_or_default() {
            "minecraft:direct" => {
                map.insert(
                    binding["alias"].as_str().unwrap_or_default().to_owned(),
                    binding["target"].as_str().unwrap_or_default().to_owned(),
                );
            }
            "minecraft:random" => {
                if let Some(target) =
                    weighted("targets").and_then(|w| w.sample(random).ok().cloned())
                {
                    map.insert(
                        binding["alias"].as_str().unwrap_or_default().to_owned(),
                        target.as_str().unwrap_or_default().to_owned(),
                    );
                }
            }
            "minecraft:random_group" => {
                if let Some(group) = weighted("groups").and_then(|w| w.sample(random).ok().cloned())
                {
                    for b in group.as_array().into_iter().flatten() {
                        visit(b, random, map);
                    }
                }
            }
            _ => {}
        }
    }
    for binding in bindings {
        visit(binding, &mut random, &mut map);
    }
    map
}

/// Beardifier.forStructuresInChunk over the starts referencing a chunk.
pub fn beardifier(
    registry: &StructureRegistry,
    starts: &[Arc<StructureStart>],
    chunk: ChunkPos,
) -> Option<Beardifier> {
    beardifier_across(registry, starts, &[], chunk)
}

/// [`beardifier`] with the starts reaching aliases of this chunk too, each with the alias's
/// offset in blocks: their pieces cross an aliased edge into it, so they are moved back by it and
/// the terrain fits the pieces placed across the edge. Their terrain kernels are collected at the
/// chunk's alias and moved back by the same offset.
pub fn beardifier_across(
    registry: &StructureRegistry,
    starts: &[Arc<StructureStart>],
    across: &[(Vec<Arc<StructureStart>>, [i32; 2])],
    chunk: ChunkPos,
) -> Option<Beardifier> {
    let (bx, bz) = (chunk.x * 16, chunk.z * 16);
    let moved = |mut b: BoundingBox, [dx, dz]: [i32; 2]| {
        b.min[0] -= dx;
        b.max[0] -= dx;
        b.min[2] -= dz;
        b.max[2] -= dz;
        b
    };
    let mut rigids = Vec::new();
    let mut junctions = Vec::new();
    let mut any: Option<BoundingBox> = None;
    let include = |b: BoundingBox, any: &mut Option<BoundingBox>| match any {
        Some(a) => a.encapsulate(&b),
        None => *any = Some(b),
    };
    let (mut kernel_pieces, mut kernel_junctions) = (Vec::new(), Vec::new());
    let mut kernels: Option<BoundingBox> = None;
    let all = starts.iter().map(|start| (start, [0, 0])).chain(
        across
            .iter()
            .flat_map(|(starts, shift)| starts.iter().map(move |start| (start, *shift))),
    );
    for (start, shift) in all {
        let def = &registry.structures[start.structure];
        if let Some(enhanced) = &def.enhanced_terrain {
            // A start across the edge reaches this chunk at its alias, `shift` blocks away.
            let at = ChunkPos::new(chunk.x + shift[0] / 16, chunk.z + shift[1] / 16);
            let (first_piece, first_junction) = (kernel_pieces.len(), kernel_junctions.len());
            if let Some(b) = enhanced.collect(start, at, &mut kernel_pieces, &mut kernel_junctions)
            {
                let back = |[x, y, z]: [i32; 3]| [x - shift[0], y, z - shift[1]];
                for piece in &mut kernel_pieces[first_piece..] {
                    piece.bounds = StructureBounds::new(
                        back(piece.bounds.minimum()),
                        back(piece.bounds.maximum()),
                    )?;
                }
                for junction in &mut kernel_junctions[first_junction..] {
                    junction.source = back(junction.source);
                }
                include(moved(b, shift), &mut kernels);
            }
        }
        let adjustment = def.terrain;
        if adjustment == TerrainAdjustment::None && !start.has_piece_beardifier {
            continue;
        }
        for piece in &start.pieces {
            if start.has_piece_beardifier
                && let Piece::Legacy(legacy) = piece
                && let Some(rigid) = legacy.beardifier()
            {
                let b = moved(
                    BoundingBox::new(rigid.bounds.minimum(), rigid.bounds.maximum()),
                    shift,
                );
                let rigid = RigidPiece {
                    bounds: StructureBounds::new(b.min, b.max)?,
                    ..rigid
                };
                if rigid.adjustment != TerrainAdjustment::None
                    && b.max[0] >= bx - 12
                    && b.min[0] <= bx + 15 + 12
                    && b.max[2] >= bz - 12
                    && b.min[2] <= bz + 15 + 12
                {
                    rigids.push(rigid);
                    include(b, &mut any);
                }
                continue;
            }
            if adjustment == TerrainAdjustment::None {
                continue;
            }
            let b = moved(piece.bounding_box(), shift);
            let near = b.max[0] >= bx - 12
                && b.min[0] <= bx + 15 + 12
                && b.max[2] >= bz - 12
                && b.min[2] <= bz + 15 + 12;
            if !near {
                continue;
            }
            let Piece::Pool(pool) = piece else {
                rigids.push(RigidPiece {
                    bounds: StructureBounds::new(b.min, b.max)?,
                    adjustment,
                    ground_level_delta: 0,
                });
                include(b, &mut any);
                continue;
            };
            if pool.element.projection() == Projection::Rigid {
                rigids.push(RigidPiece {
                    bounds: StructureBounds::new(b.min, b.max)?,
                    adjustment,
                    ground_level_delta: pool.ground_level_delta,
                });
                include(b, &mut any);
            }
            for j in &pool.junctions {
                let (source_x, source_z) = (j.source_x - shift[0], j.source_z - shift[1]);
                if source_x > bx - 12
                    && source_z > bz - 12
                    && source_x < bx + 15 + 12
                    && source_z < bz + 15 + 12
                {
                    junctions.push(JigsawJunction {
                        source_x,
                        source_ground_y: j.source_ground_y,
                        source_z,
                    });
                    let p = [source_x, j.source_ground_y, source_z];
                    include(BoundingBox::new(p, p), &mut any);
                }
            }
        }
    }
    // The libraries' kernels reach as far as their radius, beyond vanilla's.
    let mut affected = any.map(|a| a.inflated(24, 24));
    if let Some(k) = kernels {
        include(k, &mut affected);
    }
    let affected = affected?;
    Some(
        Beardifier::new(
            rigids,
            junctions,
            StructureBounds::new(affected.min, affected.max),
        )
        .with_kernels(kernel_pieces, kernel_junctions),
    )
}

/// StructureStart.placeInChunk for pieces intersecting the chunk's writable box.
pub fn place_in_chunk<W: FeatureWorld + PlacementContext, R: RandomSource + 'static>(
    start: &StructureStart,
    world: &mut W,
    resources: &StructureResources,
    blocks: &dyn crate::worldgen::structure::legacy::SolidRender,
    random: &mut R,
    chunk_box: BoundingBox,
    place_feature: &mut PlaceFeature<'_, W, R>,
) -> Result<(), PlacementQueryError> {
    let Some(first) = start.pieces.first() else {
        return Ok(());
    };
    let center_box = first.bounding_box();
    let center = center_box.center();
    let reference = [center[0], center_box.min[1], center[2]];
    for piece in &start.pieces {
        if piece.bounding_box().intersects(&chunk_box) {
            match piece {
                Piece::Pool(p) => {
                    p.place(
                        world,
                        resources,
                        random,
                        chunk_box,
                        reference,
                        false,
                        place_feature,
                    )?;
                }
                Piece::Legacy(p) => {
                    let mut context = PieceContext {
                        world: &mut PieceRegion {
                            world,
                            place_feature,
                        },
                        resources,
                        blocks,
                        random,
                        chunk_box,
                        chunk: ChunkPos::new(chunk_box.min[0] >> 4, chunk_box.min[2] >> 4),
                        reference,
                    };
                    p.post_process(&mut context)?;
                }
            }
        }
    }
    if start.pool_owner.is_some() || matches!(first, Piece::Legacy(_)) {
        let boxes: Vec<BoundingBox> = start.pieces.iter().map(Piece::bounding_box).collect();
        let mut context = PieceContext {
            world: &mut PieceRegion {
                world,
                place_feature,
            },
            resources,
            blocks,
            random,
            chunk_box,
            chunk: ChunkPos::new(chunk_box.min[0] >> 4, chunk_box.min[2] >> 4),
            reference,
        };
        if let Some(ty) = &start.pool_owner {
            ty.after_place(&mut context, &boxes)?;
        } else if let Piece::Legacy(p) = first {
            p.after_place(&mut context, &boxes)?;
        }
    }
    Ok(())
}

/// A piece's terrain box grown by the beardifier's reach (12 around), without overflowing:
/// a mod's bounds may sit at the `i32` limits.
fn influence_box(minimum: [i32; 3], maximum: [i32; 3]) -> BoundingBox {
    BoundingBox::new(
        minimum.map(|v| v.saturating_sub(12)),
        maximum.map(|v| v.saturating_add(12)),
    )
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::worldgen::structure::mod_placements::{
        BiomeAt, ModPlacement, ModPlacementType, Placed, PlacedSet,
    };
    use serde_json::json;

    /// A start across an aliased edge shapes the terrain as the same start at the stored side:
    /// moved back by the alias's offset, its rigid piece and junction count where they land.
    #[test]
    fn a_start_across_an_aliased_edge_bears_on_the_terrain_moved_back() {
        use crate::worldgen::structure::{
            Rotation,
            jigsaw::{Junction, PoolElement, PoolPiece, Projection},
        };
        let mut registry = registry(&[("t:a", json!({"type": "minecraft:ocean_monument"}))], &[]);
        registry.structures[0].terrain = TerrainAdjustment::BeardThin;
        let start_at = |registry: &StructureRegistry, x: i32, z: i32| {
            let piece = Piece::from(PoolPiece {
                element: Arc::new(PoolElement::Feature {
                    feature: "t:f".into(),
                    projection: Projection::Rigid,
                }),
                position: [x, 60, z],
                ground_level_delta: 1,
                rotation: Rotation::None,
                bounding_box: BoundingBox::new([x, 60, z], [x + 8, 70, z + 8]),
                junctions: vec![Junction {
                    source_x: x + 2,
                    source_ground_y: 61,
                    source_z: z + 2,
                    delta_y: -1,
                    dest_projection: Projection::Rigid,
                }],
                waterlogging: false,
            });
            let chunk = ChunkPos::new(x >> 4, z >> 4);
            Arc::new(StructureStart::new(
                0,
                &registry.structures[0],
                chunk,
                vec![piece],
            ))
        };
        let chunk = ChunkPos::new(0, 0);
        let here = beardifier(&registry, &[start_at(&registry, 4, 20)], chunk);
        assert!(here.is_some());
        // The same start a 64-chunk alias east and one 32 chunks south.
        for shift in [[1024, 0], [0, 512]] {
            let across = [(
                vec![start_at(&registry, 4 + shift[0], 20 + shift[1])],
                shift,
            )];
            let moved = beardifier_across(&registry, &[], &across, chunk);
            assert_eq!(format!("{moved:?}"), format!("{here:?}"));
        }
        assert!(beardifier_across(&registry, &[], &[], chunk).is_none());
        // With an enhanced terrain adaptation its kernel pieces and junctions come across too.
        registry.structures[0].enhanced_terrain = Some(
            super::super::enhanced_terrain::StructureAdaptation::decode(&json!({
                "kernel_size": 24, "kernel_distance": 24, "top": "carve",
                "bottom": "none", "rigid_junctions": true
            }))
            .unwrap(),
        );
        let here = beardifier(&registry, &[start_at(&registry, 4, 20)], chunk);
        assert!(format!("{here:?}").contains("KernelPiece"), "{here:?}");
        for shift in [[1024, 0], [0, 512]] {
            let across = [(
                vec![start_at(&registry, 4 + shift[0], 20 + shift[1])],
                shift,
            )];
            let moved = beardifier_across(&registry, &[], &across, chunk);
            assert_eq!(format!("{moved:?}"), format!("{here:?}"));
        }
    }

    #[test]
    fn a_terrain_box_at_the_i32_limits_grows_without_overflowing() {
        assert_eq!(
            influence_box([i32::MIN, i32::MIN + 5, 0], [i32::MAX, i32::MAX - 5, 3]),
            BoundingBox::new([i32::MIN, i32::MIN, -12], [i32::MAX, i32::MAX, 15])
        );
        assert_eq!(
            influence_box([0, 64, 0], [8, 73, 8]),
            BoundingBox::new([-12, 52, -12], [20, 85, 20])
        );
    }

    fn registry(structures: &[(&str, Value)], sets: &[(&str, Value)]) -> StructureRegistry {
        let text = |l: &[(&str, Value)]| {
            l.iter()
                .map(|(k, v)| ((*k).to_owned(), v.to_string()))
                .collect::<BTreeMap<_, _>>()
        };
        // Biome tags: `#t:one` is biome 1, `#t:two` biome 2.
        StructureRegistry::new(
            &text(structures),
            &text(sets),
            BTreeMap::new(),
            &|v| {
                Ok(match v.as_str() {
                    Some("#t:one") => BTreeSet::from([BiomeId(1)]),
                    Some("#t:two") => BTreeSet::from([BiomeId(2)]),
                    _ => BTreeSet::new(),
                })
            },
            &ModStructureTypes::new(),
        )
        .unwrap()
    }

    /// A structure or a set whose type nobody provides never generates; the log names it once,
    /// however often the registry is built.
    #[test]
    fn a_type_nobody_provides_is_warned_of_once() {
        let build = || {
            registry(
                &[
                    ("t:known", json!({"type": "minecraft:igloo", "biomes": []})),
                    ("t:lost", json!({"type": "t:gone", "biomes": []})),
                ],
                &[(
                    "t:lost_set",
                    json!({"structures": [{"structure": "t:known", "weight": 1}],
                        "placement": {"type": "t:nowhere"}}),
                )],
            )
        };
        crate::test_log::capture();
        build();
        build();
        let said: Vec<_> = crate::test_log::with_records(|records| {
            records.iter().map(|(_, line)| line.clone()).collect()
        });
        assert_eq!(
            said,
            [
                "Horizon: structure t:lost won't generate: nothing provides its type t:gone",
                "Horizon: structure set t:lost_set won't generate: \
                 nothing provides its placement type t:nowhere",
            ]
        );
    }

    #[test]
    fn registry_builds_resume_after_a_logger_panics() {
        let build = |name| registry(&[(name, json!({"type": "t:missing", "biomes": []}))], &[]);
        crate::test_log::capture();
        // Hold the capture buffer borrowed so the logger panics when it tries to append.
        let first =
            std::panic::catch_unwind(|| crate::test_log::with_records(|_| build("t:interrupted")));
        assert!(first.is_err());

        build("t:interrupted");
        build("t:later");
        crate::test_log::with_records(|records| {
            assert_eq!(records.len(), 1);
            assert!(records[0].1.contains("t:later"));
        });
    }

    fn try_registry(placement: Value) -> Result<StructureRegistry, DecodeError> {
        try_weight_registry(placement, json!(1))
    }

    fn try_weight_registry(
        placement: Value,
        weight: Value,
    ) -> Result<StructureRegistry, DecodeError> {
        let structures = BTreeMap::from([(
            "t:s".to_owned(),
            json!({"type": "minecraft:igloo", "biomes": []}).to_string(),
        )]);
        let sets = BTreeMap::from([(
            "t:set".to_owned(),
            json!({"structures": [{"structure": "t:s", "weight": weight}],
                "placement": placement})
            .to_string(),
        )]);
        StructureRegistry::new(
            &structures,
            &sets,
            BTreeMap::new(),
            &|_| Ok(BTreeSet::new()),
            &ModStructureTypes::new(),
        )
    }

    #[test]
    fn structure_weights_decode_positive_int() {
        let placement = json!({"type": "minecraft:dimension_origin"});
        for weight in [
            json!(-1),
            json!(0),
            json!(2147483648_i64),
            json!(u64::MAX),
            json!(1.5),
            json!("1"),
            Value::Null,
        ] {
            assert!(
                try_weight_registry(placement.clone(), weight.clone()).is_err(),
                "{weight}"
            );
        }
        for weight in [1, i32::MAX] {
            assert!(try_weight_registry(placement.clone(), json!(weight)).is_ok());
        }
    }

    #[test]
    fn structure_weights_wide_pick_matches_old_small_lists() {
        for weights in [[1, 1, 1], [1, 2, 5], [7, 3, 1]] {
            let options: Vec<_> = weights.into_iter().enumerate().collect();
            for seed in -20..20 {
                let mut old = LegacyRandom::new(seed);
                let mut new = old.clone();
                let mut choice = old.next_int_bound(weights.iter().sum()).unwrap();
                let expected = weights.iter().position(|w| {
                    choice -= w;
                    choice < 0
                });
                assert_eq!(pick_structure(&options, &mut new), expected);
                assert_eq!(new.next_long(), old.next_long());
            }
        }
        let mut options = vec![(0, i32::MAX), (1, i32::MAX), (2, i32::MAX)];
        let mut random = LegacyRandom::new(71);
        while !options.is_empty() {
            let index = pick_structure(&options, &mut random).unwrap();
            options.remove(index);
        }
    }

    #[test]
    fn a_random_spread_needs_more_spacing_than_separation() {
        // RandomSpreadStructurePlacement.validate: "Spacing has to be larger
        // than separation", and the codec's intRange(0, 4096) on both.
        let spread = |spacing: i64, separation: i64| {
            json!({"type": "minecraft:random_spread", "spacing": spacing,
                "separation": separation})
        };
        assert!(try_registry(spread(8, 8)).is_err(), "separation == spacing");
        assert!(try_registry(spread(4, 8)).is_err(), "separation > spacing");
        assert!(try_registry(spread(0, 0)).is_err(), "both zero");
        assert!(try_registry(spread(4097, 0)).is_err(), "spacing past 4096");
        assert!(try_registry(spread(8, -1)).is_err(), "negative separation");
        assert!(try_registry(spread(8, 7)).is_ok());
        assert!(try_registry(spread(4096, 0)).is_ok());
    }

    #[test]
    fn a_structure_set_frequency_is_a_fraction() {
        // Codec.floatRange(0.0F, 1.0F) on frequency.
        let set = |frequency: Value| {
            json!({"type": "minecraft:random_spread", "spacing": 8, "separation": 4,
                "frequency": frequency})
        };
        assert!(try_registry(set(json!(1.5))).is_err());
        assert!(try_registry(set(json!(-0.25))).is_err());
        assert!(try_registry(set(json!(1.0))).is_ok());
        assert!(try_registry(set(json!(0.0))).is_ok());
    }

    #[test]
    fn selecting_a_candidate_does_not_bypass_frequency_or_distance() {
        let chosen = ChunkPos::new(1, 2);
        for limits in [
            json!({"frequency": 0.0}),
            json!({"horizon:min_distance_from_world_origin": 80}),
        ] {
            let mut placement =
                json!({"type": "minecraft:random_spread", "spacing": 12, "separation": 2});
            placement
                .as_object_mut()
                .unwrap()
                .extend(limits.as_object().unwrap().clone());
            let mut registry = try_registry(placement).unwrap();
            registry.candidate_selectors = Some(Box::new(LevelSelectors {
                level: "t:level".into(),
                generator: "minecraft:noise".into(),
                sets: BTreeMap::from([(
                    "t:set".into(),
                    Arc::new(move |_: &StructureCell<'_>| Candidate::Chunk(chosen)) as _,
                )]),
            }));
            let set = &registry.sets[0];
            assert_eq!(registry.potential_chunk(set, 42, 0, 0), Some(chosen));
            assert!(!registry.is_structure_chunk(set, 42, chosen.x, chosen.z, &Rings::new()));
        }
    }

    #[test]
    fn dimension_origin_places_the_generators_origin_chunk_alone() {
        let mut r = registry(
            &[("t:s", json!({"type": "minecraft:igloo", "biomes": []}))],
            &[(
                "t:origin",
                json!({"structures": [{"structure": "t:s", "weight": 1}],
                    "placement": {"type": "minecraft:dimension_origin"}}),
            )],
        );
        let set = |r: &StructureRegistry, name: &str| {
            r.sets.iter().position(|set| set.name == name).unwrap()
        };
        let at = |r: &StructureRegistry, x: i32, z: i32| {
            r.is_structure_chunk(&r.sets[set(r, "t:origin")], 0, x, z, &Rings::new())
        };
        // ChunkGenerator.getOrigin is chunk 0 0 until a generator says otherwise.
        assert_eq!(r.dimension_origin(), ChunkPos::new(0, 0));
        assert!(at(&r, 0, 0), "the origin chunk holds the start");
        assert!(!at(&r, 1, 0));
        assert!(!at(&r, 0, -1));
        assert!(r.needs_dimension_origin());
        r.set_dimension_origin(ChunkPos::new(-37, 12));
        assert!(at(&r, -37, 12));
        assert!(!at(&r, 0, 0), "the origin moved with the generator's");
        assert!(!at(&r, -36, 12));
        assert!(!at(&r, -37, 13));
    }

    #[test]
    fn dimension_origin_ignores_a_frequency_and_an_exclusion_zone() {
        // DimensionOriginStructurePlacement is no
        // AbstractSpreadingStructurePlacement: the generator's origin chunk
        // decides alone, with no frequency reduction and no exclusion zone.
        let mut r = registry(
            &[("t:s", json!({"type": "minecraft:igloo", "biomes": []}))],
            &[
                (
                    "t:origin",
                    json!({"structures": [{"structure": "t:s", "weight": 1}],
                        "placement": {"type": "minecraft:dimension_origin",
                            "frequency": 0.0,
                            "exclusion_zone": {"other_set": "t:other", "chunk_count": 8}}}),
                ),
                (
                    "t:other",
                    json!({"structures": [{"structure": "t:s", "weight": 1}],
                        "placement": {"type": "minecraft:random_spread", "spacing": 1,
                            "separation": 0, "salt": 1}}),
                ),
            ],
        );
        let set = |r: &StructureRegistry, name: &str| {
            r.sets.iter().position(|set| set.name == name).unwrap()
        };
        r.set_dimension_origin(ChunkPos::new(2, 2));
        // The other set spreads over every chunk, so its zone covers the origin.
        assert!(r.is_structure_chunk(&r.sets[set(&r, "t:other")], 0, 2, 2, &Rings::new()));
        assert!(r.is_structure_chunk(&r.sets[set(&r, "t:origin")], 0, 2, 2, &Rings::new()));
        assert!(!r.is_structure_chunk(&r.sets[set(&r, "t:origin")], 0, 3, 2, &Rings::new()));
    }

    #[test]
    fn spread_exclusions_use_each_candidates_own_seed() {
        #[derive(Debug)]
        struct Boundary;
        impl SpreadSeed for Boundary {
            fn alternate(&self, _: i64) -> i64 {
                123456789
            }
            fn applies(&self, chunk: ChunkPos) -> bool {
                chunk.x.abs() > 10 || chunk.z.abs() > 10
            }
        }
        let r = registry(
            &[("t:s", json!({"type": "minecraft:igloo", "biomes": []}))],
            &[
                (
                    "t:source",
                    json!({"structures": [{"structure": "t:s", "weight": 1}],
                    "placement": {"type": "minecraft:random_spread", "spacing": 8,
                        "separation": 0, "salt": 4,
                        "exclusion_zone": {"other_set": "t:target", "chunk_count": 2}}}),
                ),
                (
                    "t:target",
                    json!({"structures": [{"structure": "t:s", "weight": 1}],
                    "placement": {"type": "minecraft:random_spread", "spacing": 8,
                        "separation": 0, "salt": 0}}),
                ),
            ],
        );
        r.spread_seed.set(Arc::new(Boundary)).unwrap();
        let rings = Rings::new();
        let source = &r.sets[0];
        let target = &r.sets[1];
        // The target cell has two valid candidates. Only the original one
        // at (9,7) falls within two chunks of the alternate source at (11,5).
        assert!(r.is_structure_chunk(target, 0, 9, 7, &rings));
        assert!(r.is_structure_chunk(target, 0, 11, 0, &rings));
        assert!(!r.is_structure_chunk(source, 0, 11, 5, &rings));
        let located: Vec<_> = r
            .spread_candidates(source, 0, 8, 0)
            .filter(|(p, _)| r.candidate_allows_start(source, 0, p.x, p.z, &rings, true))
            .map(|(p, _)| p)
            .collect();
        assert!(!located.contains(&ChunkPos::new(11, 5)));
    }

    #[test]
    fn only_exclusions_that_can_reach_rings_extend_the_search() {
        let spread = |extra: Value| {
            let mut placement = json!({"type": "minecraft:random_spread",
                "spacing": 2, "separation": 1, "salt": 0});
            placement
                .as_object_mut()
                .unwrap()
                .extend(extra.as_object().unwrap().clone());
            json!({"structures": [{"structure": "t:s", "weight": 1}], "placement": placement})
        };
        let reach = |rule: Value| {
            registry(
                &[("t:s", json!({"type": "minecraft:igloo", "biomes": []}))],
                &[
                    (
                        "t:rings",
                        json!({"structures": [{"structure": "t:s", "weight": 1}],
                        "placement": {"type": "minecraft:concentric_rings", "distance": 32,
                            "spread": 3, "count": 128, "preferred_biomes": "#t:one", "salt": 0}}),
                    ),
                    (
                        "t:a",
                        spread(json!({"exclusion_zone": {"other_set": "t:b", "chunk_count": 10}})),
                    ),
                    ("t:b", spread(rule)),
                ],
            )
            .ring_zone_reach()
        };
        assert_eq!(reach(json!({})), None);
        assert_eq!(
            reach(json!({"exclusion_zone": {"other_set": "t:rings", "chunk_count": 2}})),
            Some(12)
        );
        assert_eq!(
            reach(json!({"horizon:exclusion_zone": {"other_sets": ["t:rings"], "chunk_count": 3}})),
            Some(13)
        );
    }

    #[test]
    fn exclusion_zones_may_skip_the_other_sets_own() {
        let set = |avoid: Value| {
            json!({"structures": [{"structure": "t:s", "weight": 1}],
                "placement": {"type": "minecraft:random_spread", "spacing": 1, "separation": 0,
                    "salt": 1, "horizon:exclusion_zone": avoid}})
        };
        let r = registry(
            &[("t:s", json!({"type": "minecraft:igloo", "biomes": []}))],
            &[
                ("t:c", set(json!({"other_sets": [], "chunk_count": 0}))),
                // Every chunk is b's spread chunk, and c keeps b out of all.
                ("t:b", set(json!({"other_sets": ["t:c"], "chunk_count": 1}))),
                (
                    "t:full",
                    set(json!({"other_sets": ["t:b"], "chunk_count": 1})),
                ),
                (
                    "t:spread",
                    set(json!({"other_sets": ["t:b"], "chunk_count": 1, "their_zones": false})),
                ),
            ],
        );
        let chunk = |name: &str| {
            let s = r.sets.iter().find(|s| s.name == name).unwrap();
            r.is_structure_chunk(s, 0, 5, -3, &Rings::new())
        };
        assert!(!chunk("t:b"));
        assert!(
            chunk("t:full"),
            "b places nothing once its own zone is checked"
        );
        assert!(!chunk("t:spread"), "b's spread alone is in range");
    }

    #[test]
    fn ring_sections_keep_the_odd_rings() {
        let rings = RingSections::decode(
            &json!({"distance_to_first_ring": 80, "thickness": 96, "max_section": 3}),
        );
        // (d + 16) / 96: 0 inside 80 chunks, 1 to 175, 2 to 271, 3 to 367.
        assert!(!rings.allows(79, 0));
        assert!(rings.allows(80, 0));
        assert!(rings.allows(0, -175));
        assert!(!rings.allows(176, 0));
        assert!(rings.allows(272, 0));
        assert!(!rings.allows(464, 0), "section 5 is past max_section 3");
        // Java's int square wraps: 50,000² + 0 is negative, its root NaN, 0.
        assert!(!rings.allows(50_000, 0));
        let open = RingSections::decode(&json!({"distance_to_first_ring": 80, "thickness": 96}));
        assert!(open.allows(464, 0));
    }

    #[test]
    fn avoid_biomes_samples_around_the_middle_block() {
        let r = registry(
            &[],
            &[(
                "yung:temples",
                json!({"structures": [], "placement": {"type": "minecraft:random_spread",
                    "spacing": 24, "separation": 8, "salt": 1,
                    "horizon:avoid_biomes": {"biomes": ["#t:one", "#t:two"],
                        "radius": 48, "step": 2, "y": 120}}}),
            )],
        );
        let avoid = r.sets[0].avoid_biomes.as_ref().unwrap();
        assert_eq!(avoid.biomes, BTreeSet::from([BiomeId(1), BiomeId(2)]));
        // Chunk (1, -1): middle block (24, 120, -8), quart (6, 30, -2).
        let mut asked = Vec::new();
        assert!(!avoid.near(ChunkPos::new(1, -1), |q| {
            asked.push(q);
            BiomeId(0)
        }));
        assert_eq!(asked[0], [6, 30, -2]);
        // Every even offset within 12 quarts, once: 13 x 13.
        assert_eq!(asked.len(), 169);
        assert!(asked.contains(&[6 - 12, 30, -2 + 12]));
        assert!(!asked.contains(&[7, 30, -2]));
        // An ocean on the edge of the square is found.
        assert!(avoid.near(ChunkPos::new(1, -1), |q| {
            BiomeId(if q == [18, 30, 10] { 2 } else { 0 })
        }));
    }

    /// `{"every": n}`: the chunks whose x and z divide by n, or with `"listed"` those of them
    /// within 2n of the origin, listed. Lists nothing where the origin's biome is unknown.
    struct Grid;
    struct GridPlacement {
        every: i32,
        listed: bool,
    }
    impl ModPlacementType for Grid {
        fn decode(&self, json: &str) -> Result<Arc<dyn ModPlacement>, String> {
            let v: Value = serde_json::from_str(json).map_err(|e| e.to_string())?;
            for shared in v.as_object().unwrap().keys() {
                assert!(["every", "listed"].contains(&shared.as_str()), "{shared}");
            }
            Ok(Arc::new(GridPlacement {
                every: v["every"].as_i64().ok_or("no every")? as i32,
                listed: v["listed"].as_bool().unwrap_or(false),
            }))
        }
    }
    impl ModPlacement for GridPlacement {
        fn chunks(&self, set: PlacedSet<'_>, biomes: &mut BiomeAt<'_>) -> Option<Vec<ChunkPos>> {
            assert_eq!((set.seed, set.salt), (77, 5));
            if !self.listed {
                return None;
            }
            if biomes([0, 0, 0]).is_none() {
                return Some(Vec::new());
            }
            let line = [-2, -1, 0, 1, 2].map(|n| n * self.every);
            Some(
                line.iter()
                    .flat_map(|&x| line.map(|z| ChunkPos::new(x, z)))
                    .collect(),
            )
        }
        fn is_placement_chunk(&self, _: PlacedSet<'_>, chunk: ChunkPos) -> bool {
            !self.listed && chunk.x % self.every == 0 && chunk.z % self.every == 0
        }
    }
    fn grid(name: &str, placement: Value) -> StructureSet {
        let base = json!({"structures": [], "placement": {"type": "minecraft:dimension_origin",
            "salt": placement["salt"], "frequency": placement["frequency"],
            "exclusion_zone": placement["exclusion_zone"]}});
        let mut set = registry(&[], &[(name, base)]).sets.remove(0);
        if placement["exclusion_zone"].is_null() {
            set.exclusion = None;
        }
        set.placement = Placement::Mod(Placed::decode_as(&Grid, "test:grid", &placement).unwrap());
        set
    }

    /// A mod's placement names the chunks, by list or one by one; the set's frequency and
    /// exclusion zones still take chunks away, its own and those of sets that avoid it.
    #[test]
    fn a_mod_placement_names_chunks_and_keeps_the_sets_own_rules() {
        let mut r = registry(&[], &[]);
        r.sets = vec![
            grid("t:asked", json!({"every": 8, "salt": 5})),
            grid("t:listed", json!({"every": 8, "listed": true, "salt": 5})),
            grid("t:never", json!({"every": 8, "salt": 5, "frequency": 0.0})),
            grid(
                "t:avoids",
                json!({"every": 1, "salt": 5,
                    "exclusion_zone": {"other_set": "t:listed", "chunk_count": 2}}),
            ),
        ];
        let rings = Rings::new();
        let at = |r: &StructureRegistry, set: usize, x, z| {
            r.is_structure_chunk(&r.sets[set], 77, x, z, &rings)
        };
        // Before the lists, as a set the dimension can't generate stays.
        assert!(at(&r, 0, 8, 8) && !at(&r, 0, 8, 1) && !at(&r, 1, 8, 8));
        r.list_mod_placements(&[0, 1, 2, 3], 77, &mut |_| Some("minecraft:plains".into()));

        assert!(at(&r, 0, 8, -16) && at(&r, 0, 800, 0) && !at(&r, 0, 8, 1));
        assert!(at(&r, 1, 8, -16) && !at(&r, 1, 800, 0) && !at(&r, 1, 8, 1));
        assert!(!at(&r, 2, 8, 8));
        // Within 2 chunks of a listed start, and just past it.
        assert!(!at(&r, 3, 10, 10) && !at(&r, 3, 8, 8));
        assert!(at(&r, 3, 11, 8) && at(&r, 3, 19, 8));
        assert_eq!(
            StructureRegistry::listed_chunks(&r.sets[1], &rings).map(<[_]>::len),
            Some(25)
        );
        assert!(StructureRegistry::listed_chunks(&r.sets[0], &rings).is_none());

        // Asked once: a later answer about the biomes doesn't change the list.
        r.list_mod_placements(&[1], 77, &mut |_| None);
        assert!(at(&r, 1, 8, 8));
    }

    /// A set the dimension can't generate is not asked for its list, but another set's exclusion
    /// zone still finds the chunks it decides one by one, as it finds a random spread's.
    #[test]
    fn an_exclusion_zone_finds_a_mod_set_the_dimension_cannot_generate() {
        let mut r = registry(&[], &[]);
        r.sets = vec![
            grid("t:elsewhere", json!({"every": 8, "salt": 5})),
            grid(
                "t:avoids",
                json!({"every": 1, "salt": 5,
                    "exclusion_zone": {"other_set": "t:elsewhere", "chunk_count": 2}}),
            ),
        ];
        r.list_mod_placements(&[1], 77, &mut |_| Some("minecraft:plains".into()));
        let rings = Rings::new();
        let at = |x, z| r.is_structure_chunk(&r.sets[1], 77, x, z, &rings);
        assert!(!at(10, 10) && !at(8, 8));
        assert!(at(11, 8));

        // One that only lists its chunks has none there, as a set of rings has none.
        r.sets[0] = grid(
            "t:elsewhere",
            json!({"every": 8, "listed": true, "salt": 5}),
        );
        assert!(r.is_structure_chunk(&r.sets[1], 77, 8, 8, &rings));
        r.list_mod_placements(&[0], 77, &mut |_| Some("minecraft:plains".into()));
        assert!(!r.is_structure_chunk(&r.sets[1], 77, 8, 8, &rings));
    }

    /// Lists this many chunks.
    struct Many(i32);
    impl ModPlacement for Many {
        fn chunks(&self, _: PlacedSet<'_>, _: &mut BiomeAt<'_>) -> Option<Vec<ChunkPos>> {
            Some((0..self.0).map(|x| ChunkPos::new(x, 0)).collect())
        }
        fn is_placement_chunk(&self, _: PlacedSet<'_>, _: ChunkPos) -> bool {
            unreachable!("it listed its chunks")
        }
    }
    impl ModPlacementType for Many {
        fn decode(&self, _: &str) -> Result<Arc<dyn ModPlacement>, String> {
            Ok(Arc::new(Many(self.0)))
        }
    }
    fn list_many(count: i32) -> StructureRegistry {
        let mut r = registry(&[], &[]);
        let mut set = grid("t:many", json!({"every": 1, "salt": 5}));
        set.placement =
            Placement::Mod(Placed::decode_as(&Many(count), "test:many", &json!({})).unwrap());
        r.sets = vec![set];
        r.list_mod_placements(&[0], 77, &mut |_| None);
        r
    }

    #[test]
    fn a_mod_placement_lists_as_many_chunks_as_rings_may_have() {
        let r = list_many(4095);
        let rings = Rings::new();
        let listed = StructureRegistry::listed_chunks(&r.sets[0], &rings).unwrap();
        assert_eq!((listed.len(), listed[7]), (4095, ChunkPos::new(7, 0)));
        assert!(r.is_structure_chunk(&r.sets[0], 77, 4094, 0, &rings));
        assert!(!r.is_structure_chunk(&r.sets[0], 77, 4095, 0, &rings));
    }

    #[test]
    #[should_panic(expected = "test:many listed 4096 chunks for t:many, more than 4095")]
    fn a_mod_placement_that_lists_more_is_refused_by_name() {
        list_many(4096);
    }

    /// A config the type refuses refuses the set, naming the type; an unknown type places nothing.
    #[test]
    fn a_mod_placements_bad_config_refuses_the_set() {
        let refused = Placed::decode_as(&Grid, "test:grid", &json!({"salt": 5})).unwrap_err();
        assert!(
            refused
                .to_string()
                .contains("structure placement type test:grid: no every"),
            "{refused}"
        );
        assert!(Placed::decode("test:absent", &json!({})).unwrap().is_none());
        let r = try_registry(json!({"type": "test:absent", "salt": 1})).unwrap();
        assert!(!r.is_structure_chunk(&r.sets[0], 1, 0, 0, &Rings::new()));
    }

    #[test]
    fn has_start_in_range_matches_bruteforce_across_placements_and_bounds() {
        let mut r = registry(
            &[("t:s", json!({"type": "minecraft:igloo", "biomes": []}))],
            &[
                (
                    "t:linear",
                    json!({"structures": [{"structure": "t:s", "weight": 1}],
                        "placement": {"type": "minecraft:random_spread",
                            "spacing": 16, "separation": 4, "salt": 10387312}}),
                ),
                (
                    "t:non_pow2",
                    json!({"structures": [{"structure": "t:s", "weight": 1}],
                        "placement": {"type": "minecraft:random_spread",
                            "spacing": 30, "separation": 7, "salt": 34222645}}),
                ),
                (
                    "t:sep_zero",
                    json!({"structures": [{"structure": "t:s", "weight": 1}],
                        "placement": {"type": "minecraft:random_spread",
                            "spacing": 8, "separation": 0, "salt": 99112233}}),
                ),
                (
                    "t:triangular",
                    json!({"structures": [{"structure": "t:s", "weight": 1}],
                        "placement": {"type": "minecraft:random_spread",
                            "spacing": 12, "separation": 3, "spread_type": "triangular",
                            "salt": 14357617, "frequency": 0.45}}),
                ),
                (
                    "t:excluded",
                    json!({"structures": [{"structure": "t:s", "weight": 1}],
                        "placement": {"type": "minecraft:random_spread",
                            "spacing": 6, "separation": 1, "salt": 777,
                            "exclusion_zone": {"other_set": "t:sep_zero", "chunk_count": 3}}}),
                ),
                (
                    "t:min_dist",
                    json!({"structures": [{"structure": "t:s", "weight": 1}],
                        "placement": {"type": "minecraft:random_spread",
                            "spacing": 6, "separation": 1, "salt": 778,
                            "exclusion_zone": {"other_set": "t:sep_zero", "chunk_count": 3},
                            "horizon:min_distance_from_world_origin": 64}}),
                ),
                (
                    "t:origin",
                    json!({"structures": [{"structure": "t:s", "weight": 1}],
                        "placement": {"type": "minecraft:dimension_origin"}}),
                ),
                (
                    "t:rings",
                    json!({"structures": [{"structure": "t:s", "weight": 1}],
                        "placement": {"type": "minecraft:concentric_rings",
                            "distance": 32, "spread": 3, "count": 4, "preferred_biomes": [],
                            "salt": 55, "frequency": 0.5}}),
                ),
                (
                    "t:sep_eq",
                    json!({"structures": [{"structure": "t:s", "weight": 1}],
                        "placement": {"type": "minecraft:random_spread",
                            "spacing": 8, "separation": 0, "salt": 123}}),
                ),
                (
                    "t:sep_gt",
                    json!({"structures": [{"structure": "t:s", "weight": 1}],
                        "placement": {"type": "minecraft:random_spread",
                            "spacing": 6, "separation": 0, "salt": 456}}),
                ),
                (
                    "t:unsupported",
                    json!({"structures": [{"structure": "t:s", "weight": 1}],
                        "placement": {"type": "minecraft:dimension_origin"}}),
                ),
            ],
        );
        // Exercise defensive fallback paths for invalid separation >= spacing and Unsupported.
        for set in &mut r.sets {
            match set.name.as_str() {
                "t:sep_eq" => {
                    set.placement = Placement::RandomSpread {
                        spacing: 8,
                        separation: 8,
                        triangular: false,
                    };
                }
                "t:sep_gt" => {
                    set.placement = Placement::RandomSpread {
                        spacing: 6,
                        separation: 9,
                        triangular: false,
                    };
                }
                "t:unsupported" => {
                    set.placement = Placement::Unsupported;
                }
                _ => {}
            }
        }
        r.set_dimension_origin(ChunkPos::new(-17, 23));
        let mut rings = Rings::new();
        rings.insert(
            "t:rings".to_owned(),
            vec![
                ChunkPos::new(-12, 5),
                ChunkPos::new(0, 0),
                ChunkPos::new(41, -38),
                ChunkPos::new(i32::MAX - 3, i32::MIN + 4),
            ],
        );

        let brute_force = |name: &str, seed: i64, x: i32, z: i32, range: i32, zones: bool| {
            let Some(other) = r.sets.iter().find(|s| s.name == name) else {
                return false;
            };
            (x - range..=x + range).any(|tx| {
                (z - range..=z + range)
                    .any(|tz| r.structure_chunk(other, seed, tx, tz, &rings, zones))
            })
        };

        let names = [
            "t:linear",
            "t:non_pow2",
            "t:sep_zero",
            "t:triangular",
            "t:excluded",
            "t:min_dist",
            "t:origin",
            "t:rings",
            "t:sep_eq",
            "t:sep_gt",
            "t:unsupported",
            "t:missing",
        ];
        let coords = [
            (0, 0),
            (-17, 23),
            (-15, 20),
            (-35, -28),
            (19, -44),
            (i32::MAX - 10, i32::MAX - 10),
            (i32::MIN + 10, i32::MIN + 10),
            // `min_x == i32::MIN`: with spacing 30, `i32::MIN.div_euclid(30) * 30 < i32::MIN`,
            // so widening to i64 is required to match Java's 32-bit `gx * spacing + sx`.
            (i32::MIN + 2, i32::MIN + 2),
            (i32::MAX - 3, i32::MIN + 4),
        ];
        let mut saw_true = false;
        let mut saw_false = false;
        for seed in [0_i64, 12345, -987_654_321] {
            for name in names {
                for &(x, z) in &coords {
                    // `min_distance` squares `x * 16` in `i64`; stay within its representable range.
                    if name == "t:min_dist" && (x.unsigned_abs() > 100 || z.unsigned_abs() > 100) {
                        continue;
                    }
                    for range in [-1_i32, 0, 2, 10] {
                        let margin = if name == "t:excluded" {
                            range.saturating_add(10)
                        } else {
                            range
                        };
                        if x.checked_sub(margin).is_none()
                            || x.checked_add(margin).is_none()
                            || z.checked_sub(margin).is_none()
                            || z.checked_add(margin).is_none()
                        {
                            continue;
                        }
                        for zones in [false, true] {
                            let actual =
                                r.has_start_in_range(name, seed, x, z, range, &rings, zones);
                            let expected = brute_force(name, seed, x, z, range, zones);
                            assert_eq!(
                                actual, expected,
                                "mismatch for {name} seed={seed} ({x},{z}) range={range} zones={zones}"
                            );
                            saw_true |= actual;
                            saw_false |= !actual;
                        }
                    }
                }
            }
        }
        assert!(
            saw_true && saw_false,
            "test must cover both hits and misses"
        );
    }

    #[test]
    fn has_start_in_range_preserves_xz_order_for_recursive_exclusions() {
        let r = registry(
            &[("t:s", json!({"type": "minecraft:igloo", "biomes": []}))],
            &[
                // Linear RandomSpread mutual recursion: within `gx = 0`, `gz = 0`
                // produces `(8, 11)` (recursive trap with `t:spread_b` at `(10, 11)`),
                // while `gz = 1` produces `(5, 22)` (smaller `x`, matches first in
                // `(x, z)` order and ends the scan without recursing into `(8, 11)`).
                (
                    "t:spread_a",
                    json!({"structures": [{"structure": "t:s", "weight": 1}],
                        "placement": {"type": "minecraft:random_spread",
                            "spacing": 16, "separation": 4, "salt": 35,
                            "exclusion_zone": {"other_set": "t:spread_b", "chunk_count": 2}}}),
                ),
                (
                    "t:spread_b",
                    json!({"structures": [{"structure": "t:s", "weight": 1}],
                        "placement": {"type": "minecraft:random_spread",
                            "spacing": 16, "separation": 4, "salt": 34,
                            "exclusion_zone": {"other_set": "t:spread_a", "chunk_count": 2}}}),
                ),
                // Negative-coordinate RandomSpread with mutually recursive
                // `horizon:exclusion_zone` (`their_zones: true`): within `gx = -1`,
                // `gz = -1` produces `(-6, -6)` (recursive trap) while `gz = 0`
                // produces `(-11, 4)` (smaller `x`, matches first).
                (
                    "t:neg_a",
                    json!({"structures": [{"structure": "t:s", "weight": 1}],
                    "placement": {"type": "minecraft:random_spread",
                        "spacing": 16, "separation": 4, "salt": 26,
                        "horizon:exclusion_zone": {
                            "other_sets": ["t:neg_b"], "chunk_count": 2, "their_zones": true
                        }}}),
                ),
                (
                    "t:neg_b",
                    json!({"structures": [{"structure": "t:s", "weight": 1}],
                    "placement": {"type": "minecraft:concentric_rings",
                        "distance": 32, "spread": 3, "count": 1, "preferred_biomes": [],
                        "horizon:exclusion_zone": {
                            "other_sets": ["t:neg_a"], "chunk_count": 2, "their_zones": true
                        }}}),
                ),
                // Triangular RandomSpread with mutually recursive `exclusion_zone`:
                // within `gx = 0`, `gz = 0` produces `(8, 8)` (recursive trap) while
                // `gz = 1` produces `(5, 16)` (smaller `x`, matches first).
                (
                    "t:tri_a",
                    json!({"structures": [{"structure": "t:s", "weight": 1}],
                        "placement": {"type": "minecraft:random_spread",
                            "spacing": 16, "separation": 4, "spread_type": "triangular",
                            "salt": 40,
                            "exclusion_zone": {"other_set": "t:tri_b", "chunk_count": 2}}}),
                ),
                (
                    "t:tri_b",
                    json!({"structures": [{"structure": "t:s", "weight": 1}],
                        "placement": {"type": "minecraft:concentric_rings",
                            "distance": 32, "spread": 3, "count": 1, "preferred_biomes": [],
                            "exclusion_zone": {"other_set": "t:tri_a", "chunk_count": 2}}}),
                ),
                // ConcentricRings mutual recursion with unsorted ring order,
                // duplicate entries, an earlier candidate rejected by `min_distance`,
                // a middle candidate that matches, and a later recursive trap.
                (
                    "t:ring_x_a",
                    json!({"structures": [{"structure": "t:s", "weight": 1}],
                        "placement": {"type": "minecraft:concentric_rings",
                            "distance": 32, "spread": 3, "count": 4, "preferred_biomes": [],
                            "horizon:min_distance_from_world_origin": 32,
                            "exclusion_zone": {"other_set": "t:ring_x_b", "chunk_count": 2}}}),
                ),
                (
                    "t:ring_x_b",
                    json!({"structures": [{"structure": "t:s", "weight": 1}],
                        "placement": {"type": "minecraft:concentric_rings",
                            "distance": 32, "spread": 3, "count": 1, "preferred_biomes": [],
                            "exclusion_zone": {"other_set": "t:ring_x_a", "chunk_count": 2}}}),
                ),
                // ConcentricRings mutual recursion with equal `x` and unsorted `z`
                // through `horizon:exclusion_zone` (`their_zones: true`).
                (
                    "t:ring_z_a",
                    json!({"structures": [{"structure": "t:s", "weight": 1}],
                    "placement": {"type": "minecraft:concentric_rings",
                        "distance": 32, "spread": 3, "count": 2, "preferred_biomes": [],
                        "horizon:exclusion_zone": {
                            "other_sets": ["t:ring_z_b"], "chunk_count": 2, "their_zones": true
                        }}}),
                ),
                (
                    "t:ring_z_b",
                    json!({"structures": [{"structure": "t:s", "weight": 1}],
                    "placement": {"type": "minecraft:concentric_rings",
                        "distance": 32, "spread": 3, "count": 1, "preferred_biomes": [],
                        "horizon:exclusion_zone": {
                            "other_sets": ["t:ring_z_a"], "chunk_count": 2, "their_zones": true
                        }}}),
                ),
                // Public `is_structure_chunk` callers whose exclusion zones query
                // the recursive sets above.
                (
                    "t:outer_spread",
                    json!({"structures": [{"structure": "t:s", "weight": 1}],
                        "placement": {"type": "minecraft:concentric_rings",
                            "distance": 32, "spread": 3, "count": 1, "preferred_biomes": [],
                            "exclusion_zone": {"other_set": "t:spread_a", "chunk_count": 6}}}),
                ),
                (
                    "t:outer_ring",
                    json!({"structures": [{"structure": "t:s", "weight": 1}],
                        "placement": {"type": "minecraft:concentric_rings",
                            "distance": 32, "spread": 3, "count": 1, "preferred_biomes": [],
                            "exclusion_zone": {"other_set": "t:ring_x_a", "chunk_count": 5}}}),
                ),
            ],
        );

        let set = |name: &str| r.sets.iter().find(|s| s.name == name).unwrap();
        // Pin the grid-sector candidates that invert `(gx, gz)` vs `(x, z)` order.
        assert_eq!(
            r.potential_chunk(set("t:spread_a"), 0, 0, 0),
            Some(ChunkPos::new(8, 11))
        );
        assert_eq!(
            r.potential_chunk(set("t:spread_a"), 0, 0, 16),
            Some(ChunkPos::new(5, 22))
        );
        assert_eq!(
            r.potential_chunk(set("t:spread_b"), 0, 0, 0),
            Some(ChunkPos::new(10, 11))
        );
        assert_eq!(
            r.potential_chunk(set("t:neg_a"), 0, -16, -16),
            Some(ChunkPos::new(-6, -6))
        );
        assert_eq!(
            r.potential_chunk(set("t:neg_a"), 0, -16, 0),
            Some(ChunkPos::new(-11, 4))
        );
        assert_eq!(
            r.potential_chunk(set("t:tri_a"), 0, 0, 0),
            Some(ChunkPos::new(8, 8))
        );
        assert_eq!(
            r.potential_chunk(set("t:tri_a"), 0, 0, 16),
            Some(ChunkPos::new(5, 16))
        );

        let mut rings = Rings::new();
        rings.insert("t:neg_b".to_owned(), vec![ChunkPos::new(-6, -6)]);
        rings.insert("t:tri_b".to_owned(), vec![ChunkPos::new(8, 8)]);
        rings.insert(
            "t:ring_x_a".to_owned(),
            vec![
                ChunkPos::new(10, 0),
                ChunkPos::new(5, 0),
                ChunkPos::new(0, 0),
                ChunkPos::new(5, 0),
            ],
        );
        rings.insert("t:ring_x_b".to_owned(), vec![ChunkPos::new(10, 0)]);
        rings.insert(
            "t:ring_z_a".to_owned(),
            vec![ChunkPos::new(0, 10), ChunkPos::new(0, 0)],
        );
        rings.insert("t:ring_z_b".to_owned(), vec![ChunkPos::new(0, 10)]);
        rings.insert("t:outer_spread".to_owned(), vec![ChunkPos::new(6, 16)]);
        rings.insert("t:outer_ring".to_owned(), vec![ChunkPos::new(5, 0)]);

        let brute_force = |name: &str, x: i32, z: i32, range: i32| {
            let other = set(name);
            (x - range..=x + range).any(|tx| {
                (z - range..=z + range).any(|tz| r.structure_chunk(other, 0, tx, tz, &rings, true))
            })
        };

        for (name, x, z, range) in [
            ("t:spread_a", 6, 16, 6),
            ("t:neg_a", -9, -1, 5),
            ("t:tri_a", 6, 12, 4),
            ("t:ring_x_a", 5, 0, 5),
            ("t:ring_z_a", 0, 5, 5),
        ] {
            assert!(
                r.has_start_in_range(name, 0, x, z, range, &rings, true),
                "{name} must stop at the earlier (x, z) match before reaching the recursive trap"
            );
            assert!(
                brute_force(name, x, z, range),
                "{name} brute-force (x, z) scan must agree"
            );
        }

        // End-to-end through `is_structure_chunk`: both outer sets are excluded
        // by the earlier `(x, z)` candidate without entering the recursive trap.
        assert!(!r.is_structure_chunk(set("t:outer_spread"), 0, 6, 16, &rings));
        assert!(!r.is_structure_chunk(set("t:outer_ring"), 0, 5, 0, &rings));
    }
}
