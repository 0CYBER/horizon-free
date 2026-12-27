//! Biome-selected neighboring carvers and their per-entry legacy seeds.
use super::{
    CanyonCarver, CarverError, CaveCarver,
    path::{CarverPath, Recorder},
};
use crate::worldgen::{
    DecodeError, Object, anchor::WorldGenerationContext, density::identifier, required,
};
use horizon_core::{
    carving::{CarverOutput, CarvingMask, CarvingMaskError},
    position::ChunkPos,
    random::{LegacyRandom, RandomSource},
};
use std::{
    collections::{BTreeMap, BTreeSet},
    sync::Arc,
};

/// The file beside a worldgen bundle's `carvers.json` that lists the carver
/// ids a content root left out (a mod's own carver type, or load conditions
/// that fail): a biome naming one drops it while no data pack supplies it.
pub const LEFT_OUT: &str = "carvers_left_out.json";

#[derive(Clone, Debug)]
pub enum WorldCarver {
    Cave(CaveCarver),
    Canyon(CanyonCarver),
}
impl WorldCarver {
    pub fn from_json(json: &str) -> Result<Self, DecodeError> {
        let object: Object = serde_json::from_str(json)?;
        match identifier(&serde_json::from_str::<String>(
            required(&object, "type")?.get(),
        )?)?
        .as_str()
        {
            "minecraft:cave" => Ok(Self::Cave(CaveCarver::from_json(json)?)),
            "minecraft:canyon" => Ok(Self::Canyon(CanyonCarver::from_json(json)?)),
            _ => Err(DecodeError::Field("world carver type")),
        }
    }
    pub fn is_start_chunk(&self, random: &mut impl RandomSource) -> bool {
        match self {
            Self::Cave(c) => c.is_start_chunk(random),
            Self::Canyon(c) => c.is_start_chunk(random),
        }
    }
    pub fn carve<O: CarverOutput>(
        &self,
        context: WorldGenerationContext,
        random: &mut impl RandomSource,
        target: ChunkPos,
        origin: ChunkPos,
        output: &mut O,
    ) -> Result<bool, CarverError<O::Error>> {
        match self {
            Self::Cave(c) => c.carve(context, random, target, origin, output),
            Self::Canyon(c) => c.carve(context, random, target, origin, output),
        }
    }
}
/// Immutable named carvers. Inline definitions and direct holder lists are
/// supported; tagged sets and live registry reloads remain separate work.
pub struct CarverCatalog {
    definitions: BTreeMap<String, Arc<WorldCarver>>,
}
impl CarverCatalog {
    pub fn from_json(definitions: &BTreeMap<String, String>) -> Result<Self, DecodeError> {
        if definitions.len() > 8192 {
            return Err(DecodeError::Field("carver registry size"));
        }
        let mut result = BTreeMap::new();
        for (name, json) in definitions {
            let name = identifier(name)?;
            if result
                .insert(name, Arc::new(WorldCarver::from_json(json)?))
                .is_some()
            {
                return Err(DecodeError::Field("duplicate carver name"));
            }
        }
        Ok(Self {
            definitions: result,
        })
    }
    /// Direct reads of the accepted immutable registry, shared with generic level lookups.
    pub(crate) fn contains(&self, id: &str) -> bool {
        self.definitions.contains_key(id)
    }
    pub(crate) fn names(&self) -> impl Iterator<Item = &str> {
        self.definitions.keys().map(String::as_str)
    }
    pub fn decode_set(&self, json: &str) -> Result<Vec<Arc<WorldCarver>>, DecodeError> {
        self.decode_set_leaving_out(json, &BTreeSet::new())
            .map(|(carvers, _)| carvers)
    }
    /// [`Self::decode_set`], where a named carver this catalog lacks and
    /// `left_out` lists is dropped instead of failing: the carvers, and the
    /// ids dropped.
    pub fn decode_set_leaving_out(
        &self,
        json: &str,
        left_out: &BTreeSet<String>,
    ) -> Result<(Vec<Arc<WorldCarver>>, Vec<String>), DecodeError> {
        use serde_json::value::RawValue;
        let raw: Box<RawValue> = serde_json::from_str(json)?;
        let entries: Vec<Box<RawValue>> = if raw.get().starts_with('[') {
            serde_json::from_str(raw.get())?
        } else {
            vec![raw]
        };
        if entries.len() > 1024 {
            return Err(DecodeError::Field("biome carver count"));
        }
        let (mut carvers, mut dropped) = (Vec::with_capacity(entries.len()), Vec::new());
        for raw in &entries {
            if let Ok(name) = serde_json::from_str::<String>(raw.get()) {
                let name = identifier(&name)?;
                match self.definitions.get(&name) {
                    Some(carver) => carvers.push(carver.clone()),
                    None if left_out.contains(&name) => dropped.push(name),
                    None => return Err(DecodeError::Registry(format!("unknown carver {name}"))),
                }
            } else {
                carvers.push(Arc::new(WorldCarver::from_json(raw.get())?));
            }
        }
        Ok((carvers, dropped))
    }
}
#[derive(Debug)]
pub enum MaskGenerationError<E> {
    Source(E),
    Mask(CarvingMaskError),
    Carver(CarverError<CarvingMaskError>),
    TooManyCarvers,
}
impl<E: std::fmt::Display> std::fmt::Display for MaskGenerationError<E> {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::Source(e) => e.fmt(f),
            Self::Mask(e) => e.fmt(f),
            Self::Carver(e) => e.fmt(f),
            Self::TooManyCarvers => f.write_str("biome carver count exceeds 1024"),
        }
    }
}
impl<E: std::error::Error + 'static> std::error::Error for MaskGenerationError<E> {}

/// The walks of the carvers that start in one chunk. They don't depend on the chunk they carve,
/// so the up to 289 chunks around the origin can share them.
#[derive(Default)]
pub struct CarverPaths(Box<[Walk]>);
enum Walk {
    Kept(CarverPath),
    /// Too long to keep: made anew for every chunk, from the carver's `random`.
    Anew {
        carver: Arc<WorldCarver>,
        random: LegacyRandom,
        context: WorldGenerationContext,
        origin: ChunkPos,
    },
}
impl CarverPaths {
    /// The bytes one origin's kept walks may take. Vanilla's take a few dozen KiB at most.
    const KEPT_BYTES: usize = 192 << 10;
    /// The walks from `origin`, its biome's ordered `carvers` seeded by the chunk `seeded`
    /// (`CoordinateMap::seed_chunk`). None when no carver starts there.
    pub fn from_origin<E>(
        world_seed: i64,
        context: WorldGenerationContext,
        origin: ChunkPos,
        seeded: ChunkPos,
        carvers: &[Arc<WorldCarver>],
    ) -> Result<Option<Self>, MaskGenerationError<E>> {
        if carvers.len() > 1024 {
            return Err(MaskGenerationError::TooManyCarvers);
        }
        let (mut paths, mut room) = (Vec::new(), Self::KEPT_BYTES);
        for (index, carver) in carvers.iter().enumerate() {
            let mut random = large_feature_random(world_seed.wrapping_add(index as i64), seeded);
            if !carver.is_start_chunk(&mut random) {
                continue;
            }
            let start = random.clone();
            let mut path = Recorder::new(room);
            let walked = match &**carver {
                WorldCarver::Cave(cave) => cave.walk(context, &mut random, origin, &mut path),
                WorldCarver::Canyon(canyon) => canyon.walk(
                    context,
                    &mut random,
                    origin,
                    carved_y(context, false),
                    &mut path,
                ),
            };
            match walked.map_err(CarverError::of_walk) {
                Ok(()) => {
                    let (path, left) = path.finish();
                    room = left;
                    paths.extend(path.map(Walk::Kept));
                }
                Err(Some(error)) => return Err(MaskGenerationError::Carver(error)),
                Err(None) => paths.push(Walk::Anew {
                    carver: carver.clone(),
                    random: start,
                    context,
                    origin,
                }),
            }
        }
        Ok((!paths.is_empty()).then(|| Self(paths.into())))
    }
}
/// The lowest and highest Y carvers take.
fn carved_y(context: WorldGenerationContext, upgrading: bool) -> [i32; 2] {
    [
        context.min_y.wrapping_add(1),
        context
            .min_y
            .wrapping_add(context.height)
            .wrapping_sub(1)
            .wrapping_sub(if upgrading { 0 } else { 7 }),
    ]
}

/// Build the union mask from a 17×17 origin neighborhood, X then Z. `paths` answers each
/// origin's [`CarverPaths`]. The caller applies a successfully returned mask.
pub fn carving_mask<E>(
    target: ChunkPos,
    context: WorldGenerationContext,
    upgrading: bool,
    mut paths: impl FnMut(ChunkPos) -> Result<Option<Arc<CarverPaths>>, MaskGenerationError<E>>,
) -> Result<CarvingMask, MaskGenerationError<E>> {
    let [min, max] = carved_y(context, upgrading);
    let mut mask = CarvingMask::new(min, max).map_err(MaskGenerationError::Mask)?;
    for dx in -8..=8 {
        for dz in -8..=8 {
            let origin = ChunkPos::new(target.x.wrapping_add(dx), target.z.wrapping_add(dz));
            let Some(paths) = paths(origin)? else {
                continue;
            };
            for walk in &paths.0 {
                match walk {
                    Walk::Kept(path) => path.carve(target, &mut mask),
                    Walk::Anew {
                        carver,
                        random,
                        context,
                        origin,
                    } => (carver.carve(*context, &mut random.clone(), target, *origin, &mut mask))
                        .map(|_| ()),
                }
                .map_err(MaskGenerationError::Carver)?;
            }
        }
    }
    Ok(mask)
}
/// [`carving_mask`] with every walk made anew. The provider selects each origin's ordered biome
/// carvers using its uncached biome resolver at the origin's minimum quart X/Z and quart Y=0.
/// Repeated entries keep their individual ordinal seeds.
pub fn generate_carving_mask<'a, E>(
    world_seed: i64,
    target: ChunkPos,
    context: WorldGenerationContext,
    upgrading: bool,
    mut carvers: impl FnMut(ChunkPos) -> Result<&'a [Arc<WorldCarver>], E>,
) -> Result<CarvingMask, MaskGenerationError<E>> {
    carving_mask(target, context, upgrading, |origin| {
        let carvers = carvers(origin).map_err(MaskGenerationError::Source)?;
        Ok(CarverPaths::from_origin(world_seed, context, origin, origin, carvers)?.map(Arc::new))
    })
}
/// The legacy `WorldgenRandom.setLargeFeatureSeed` stream used by carving.
pub fn large_feature_random(seed: i64, origin: ChunkPos) -> LegacyRandom {
    let mut random = LegacyRandom::new(seed);
    let x = random.next_long();
    let z = random.next_long();
    random
        .set_seed(i64::from(origin.x).wrapping_mul(x) ^ i64::from(origin.z).wrapping_mul(z) ^ seed);
    random
}

#[cfg(test)]
mod tests {
    use super::*;
    const CAVE: &str = r#"{"type":"minecraft:cave","probability":0.5,
        "count":{"type":"minecraft:uniform","min_inclusive":0,"max_inclusive":2},
        "y":{"type":"minecraft:uniform","min_inclusive":{"absolute":0},"max_inclusive":{"absolute":64}},
        "thickness":{"type":"minecraft:uniform","min_inclusive":0.5,"max_exclusive":1.5},
        "room_vertical_radius_multiplier":{"type":"minecraft:uniform","min_inclusive":0.5,"max_exclusive":1.0},
        "horizontal_radius_multiplier":{"type":"minecraft:uniform","min_inclusive":0.5,"max_exclusive":1.0},
        "vertical_radius_multiplier":{"type":"minecraft:uniform","min_inclusive":0.5,"max_exclusive":1.0},
        "floor_level":{"type":"minecraft:uniform","min_inclusive":-1.0,"max_exclusive":-0.5}}"#;

    fn catalog(ids: &[&str]) -> CarverCatalog {
        let definitions = ids
            .iter()
            .map(|id| ((*id).to_owned(), CAVE.to_owned()))
            .collect();
        CarverCatalog::from_json(&definitions).unwrap()
    }

    /// Carvers seeded by another chunk carve what that chunk's own carvers would, moved to where
    /// they start: a target 256 chunks west, seeding each origin 256 chunks east, gets the mask
    /// the eastern target gets. The plain mask differs.
    #[test]
    fn a_seed_chunk_makes_carvers_carve_as_the_chunk_whose_seed_they_draw() {
        let caves = catalog(&["minecraft:cave"])
            .decode_set(r#"["minecraft:cave"]"#)
            .unwrap();
        let context = WorldGenerationContext::new(-64, 384, 63);
        let columns = |mask: &CarvingMask| {
            mask.columns()
                .map(|c| (c.x, c.z, c.min_y, c.max_y))
                .collect::<Vec<_>>()
        };
        let mut found_caves = false;
        for z in 0..16 {
            let east = ChunkPos::new(260, z);
            let west = ChunkPos::new(4, z);
            let carvers = |_| Ok::<_, ()>(caves.as_slice());
            let plain_east = generate_carving_mask(7, east, context, false, carvers).unwrap();
            let seeded_west = carving_mask::<()>(west, context, false, |o| {
                let seeded = ChunkPos::new(o.x + 256, o.z);
                CarverPaths::from_origin(7, context, o, seeded, &caves)
                    .map(|paths| paths.map(Arc::new))
            })
            .unwrap();
            let plain_west = generate_carving_mask(7, west, context, false, carvers).unwrap();
            assert_eq!(columns(&seeded_west), columns(&plain_east), "row {z}");
            if !plain_east.is_empty() {
                found_caves = true;
                assert_ne!(columns(&plain_west), columns(&plain_east), "row {z}");
            }
        }
        assert!(found_caves, "the fixture carves something");
    }

    /// A biome's carver a content root left out drops while nothing supplies
    /// it, and is used once a data pack puts a carver under its id.
    #[test]
    fn a_left_out_carver_drops_only_while_no_pack_supplies_it() {
        let left_out = BTreeSet::from(["hollows:vent".to_owned()]);
        let biome = r#"["hollows:deep_cave", "hollows:vent"]"#;
        let (set, dropped) = catalog(&["hollows:deep_cave"])
            .decode_set_leaving_out(biome, &left_out)
            .unwrap();
        assert_eq!((set.len(), dropped), (1, vec!["hollows:vent".to_owned()]));
        let (set, dropped) = catalog(&["hollows:deep_cave", "hollows:vent"])
            .decode_set_leaving_out(biome, &left_out)
            .unwrap();
        assert_eq!((set.len(), dropped.len()), (2, 0));
        // An unknown carver nobody left out still fails, as vanilla's does.
        let other = r#"["hollows:other"]"#;
        assert!(
            catalog(&[])
                .decode_set_leaving_out(other, &left_out)
                .is_err()
        );
    }

    #[test]
    fn cached_carver_seeds_match_large_feature_random_and_cover_overflow_indices() {
        let world_seed = -7_123_456_789_012_345_i64;
        for index in 0..12_i64 {
            let seed = world_seed.wrapping_add(index);
            let mut rng = LegacyRandom::new(seed);
            let (mx, mz) = (rng.next_long(), rng.next_long());
            for (ox, oz) in [
                (0, 0),
                (-8, 8),
                (i32::MIN, i32::MAX),
                (i32::MAX, i32::MIN),
                (-17, -33),
            ] {
                let origin = ChunkPos::new(ox, oz);
                let cached = LegacyRandom::new(
                    i64::from(origin.x).wrapping_mul(mx)
                        ^ i64::from(origin.z).wrapping_mul(mz)
                        ^ seed,
                );
                let direct = large_feature_random(seed, origin);
                assert_eq!(
                    cached.state(),
                    direct.state(),
                    "index={index} origin={origin:?}"
                );
            }
        }

        // The mask from kept walks, and from one too long to keep between them, is the one each
        // carver carves by itself.
        let carver = Arc::new(WorldCarver::from_json(CAVE).unwrap());
        let mut list: Vec<_> = (0..10).map(|_| Arc::clone(&carver)).collect();
        let long = CAVE.replace(r#""max_inclusive":2}"#, r#""max_inclusive":400}"#);
        list[4] = Arc::new(WorldCarver::from_json(&long).unwrap());
        let generation = WorldGenerationContext::new(0, 64, 32);
        let target = ChunkPos::new(3, -5);
        let anew = (-8..=8).any(|x| {
            let origin = ChunkPos::new(target.x + x, target.z);
            CarverPaths::from_origin::<()>(world_seed, generation, origin, origin, &list)
                .unwrap()
                .is_some_and(|paths| paths.0.iter().any(|w| matches!(w, Walk::Anew { .. })))
        });
        assert!(anew, "expected a walk too long to keep");
        let mask = generate_carving_mask(world_seed, target, generation, false, |_| {
            Ok::<_, ()>(list.as_slice())
        })
        .unwrap();
        let mut expected = CarvingMask::new(1, 56).unwrap();
        for dx in -8..=8 {
            for dz in -8..=8 {
                let origin = ChunkPos::new(target.x.wrapping_add(dx), target.z.wrapping_add(dz));
                for (index, carver) in list.iter().enumerate() {
                    let mut random =
                        large_feature_random(world_seed.wrapping_add(index as i64), origin);
                    if carver.is_start_chunk(&mut random) {
                        carver
                            .carve(generation, &mut random, target, origin, &mut expected)
                            .unwrap();
                    }
                }
            }
        }
        let got_cols: Vec<_> = mask.columns().collect();
        let want_cols: Vec<_> = expected.columns().collect();
        assert!(!got_cols.is_empty(), "expected cave carvers to carve cells");
        assert_eq!(got_cols, want_cols);
    }
}
