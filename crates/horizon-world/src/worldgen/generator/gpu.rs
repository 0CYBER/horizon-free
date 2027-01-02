//! Terrain that a GPU makes (`horizon-gpu-terrain`): what a level's terrain is made of
//! ([`Parts`]), what the CPU finds out about a chunk before ([`Prepared`]), and the proto chunk
//! [`GeneratorWorker::generate_proto`] would have made, from what the GPU gave back ([`Tile`]).
use super::super::{
    aquifer::AquiferField,
    biome_chunk::{BlockBiomeChunk, bake_block_biomes},
    biome_temperature::TemperatureModifier,
    blending::HEIGHT_BLENDING_RANGE_CHUNKS,
    climate::ParameterPoint,
    router::RouterSamplers,
};
use super::*;
use crate::{
    chunk::{BlockSection, replace::count_u4},
    heightmap::Heightmap,
};
use horizon_core::density::{Beardifier, StructureBounds, TerrainAdjustment};

/// The sections a chunk has in the shaders' buffers, however many the level has.
const SECTIONS: usize = 24;
/// The quarts a column has there.
const QUARTS: usize = SECTIONS * 4;

/// The shape of a level's terrain: one of vanilla's three.
#[derive(Clone, Copy, PartialEq)]
pub struct Level {
    pub min_y: i32,
    /// Blocks from `min_y` the noise fills, and that the level has.
    pub noise_height: i32,
    pub height: i32,
    pub sea_level: i32,
    /// The level's randoms are `java.util.Random`'s.
    pub legacy: bool,
}
impl Level {
    /// The level of each dimension, with its stone and its fluid.
    const VANILLA: [(&'static str, Level, &'static str, &'static str); 3] = [
        (
            "minecraft:overworld",
            Level {
                min_y: -64,
                noise_height: 384,
                height: 384,
                sea_level: 63,
                legacy: false,
            },
            "minecraft:stone",
            "minecraft:water",
        ),
        (
            "minecraft:the_nether",
            Level {
                min_y: 0,
                noise_height: 128,
                height: 256,
                sea_level: 32,
                legacy: true,
            },
            "minecraft:netherrack",
            "minecraft:lava",
        ),
        (
            "minecraft:the_end",
            Level {
                min_y: 0,
                noise_height: 128,
                height: 256,
                sea_level: 0,
                legacy: true,
            },
            "minecraft:end_stone",
            "minecraft:air",
        ),
    ];
}
/// How the level's biomes are found.
pub enum Biomes {
    /// The climate boxes in the order the CPU's search finds them, and their biomes.
    Climate(Vec<(ParameterPoint, BiomeId)>),
    /// The End's: the middle, highlands, midlands, small islands and barrens.
    End([BiomeId; 5]),
}

/// A level's terrain as its generator has it: everything that decides what block goes where.
pub struct Parts<'a> {
    pub seed: i64,
    pub level: Level,
    pub default_block: BlockStateId,
    pub default_fluid: BlockStateId,
    pub router: &'a RouterSamplers,
    aquifer: Option<&'a [Arc<dyn DensitySampler>; 6]>,
    pub rule: &'a MaterialRule,
    /// The surface rules' noises by name.
    pub noises: &'a BTreeMap<String, Arc<dyn Noise>>,
    /// The badlands' terracotta, from the bottom up.
    pub bands: &'a [BlockStateId],
    pub biomes: Biomes,
    /// Every biome of the level has these.
    pub carvers: &'a [Arc<WorldCarver>],
    pub data: &'a GeneratorData,
}
/// What the terrain steps ask about a block.
#[derive(Clone, Copy)]
pub struct BlockFacts {
    /// Whether it counts for each of [`HeightmapType::ALL`].
    pub heightmaps: [bool; 6],
    pub uncarvable: bool,
    pub dirt: bool,
    pub fluid: bool,
}
impl<'a> Parts<'a> {
    /// None where fluids only fill up to the sea level.
    pub fn aquifer(&self, field: AquiferField) -> Option<&'a Arc<dyn DensitySampler>> {
        self.aquifer.map(|aquifer| &aquifer[field as usize])
    }
    pub fn block(&self, id: BlockStateId) -> BlockFacts {
        let state = self.data.states.get(id);
        let blocks = &self.data.carving_blocks;
        BlockFacts {
            heightmaps: HeightmapType::ALL.map(|kind| kind.is_opaque(state)),
            uncarvable: blocks.is_uncarvable(id).unwrap_or(true),
            dirt: blocks.is_dirt(id).unwrap_or(true),
            fluid: state.fluid,
        }
    }
    /// Whether icebergs melt a little in this frozen ocean, which has to be one whose temperature varies.
    pub fn melts(&self, biome: BiomeId) -> Option<bool> {
        let settings = self.data.temperatures.get(biome.0 as usize)?;
        (settings.modifier == TemperatureModifier::Frozen)
            .then_some(settings.base_temperature > 0.1)
    }
}

/// What shapes a chunk's density around structures, as the shaders read it: its 12-word head (the
/// first word is for the place of its records), and 8 words a piece or junction.
/// None if a mod's own kernel is among them.
fn beard_words(beard: &Beardifier) -> Option<(Vec<u32>, Vec<u32>)> {
    let (pieces, junctions, affected) = beard.parts()?;
    let box_words = |b: StructureBounds| {
        b.minimum()
            .into_iter()
            .chain(b.maximum())
            .map(|v| v as u32)
            .collect::<Vec<_>>()
    };
    let mut records = Vec::new();
    for piece in pieces {
        records.extend(box_words(piece.bounds));
        records.push(match piece.adjustment {
            TerrainAdjustment::None => 0,
            TerrainAdjustment::Bury => 1,
            TerrainAdjustment::BeardThin => 2,
            TerrainAdjustment::BeardBox => 3,
            TerrainAdjustment::Encapsulate => 4,
        });
        records.push(piece.ground_level_delta as u32);
    }
    for j in junctions {
        records.extend([j.source_x, j.source_ground_y, j.source_z].map(|v| v as u32));
        records.extend([0; 5]);
    }
    let mut head = vec![0, pieces.len() as u32, junctions.len() as u32, 0];
    match affected {
        Some(b) => {
            head[3] = 1;
            head.extend(box_words(b));
        }
        None => head.extend([0; 6]),
    }
    head.extend([0; 2]);
    Some((head, records))
}
/// What the CPU found out about a chunk before the GPU ran.
pub struct Prepared {
    references: Vec<Arc<super::super::structure::start::StructureStart>>,
    own_starts: Starts,
    /// [`beard_words`], or an empty head's.
    pub beard: (Vec<u32>, Vec<u32>),
}

/// What the GPU made of one tile of chunks (`pack.comp` of `horizon-gpu-terrain`).
pub struct Tile {
    pub corner: ChunkPos,
    pub size: [i32; 2],
    pub level: Level,
    /// The blocks its palettes number.
    pub palette: Arc<[BlockStateId]>,
    /// Two words a chunk; the second is not 0 where the CPU has to make it.
    pub info: Vec<u32>,
    pub sections: Vec<u32>,
    pub heights: Vec<u32>,
    /// A byte a quart, bottom up, of each quart column of the tile and one around it.
    pub biomes: Vec<u32>,
    pub packed: Vec<u32>,
}
struct Section {
    blocks: BlockSection,
    non_air: u16,
    updates: Vec<u16>,
    /// Its block biomes and an index a block into them; none where the shaders had no room for them.
    biomes: Option<(Vec<BiomeId>, Box<[u8]>)>,
}
/// Whether every index of `bits` bits, `64 / bits` in each word, is under `len`: the fields of a
/// word at once, every second one so that each has room to carry into.
fn indices_below(words: &[u64], bits: u32, len: usize) -> bool {
    let (each, span) = (64 / bits, 1u64 << bits);
    if len as u64 >= span {
        return true;
    }
    let every_second =
        |lanes: u32, value: u64| (0..lanes).fold(0, |to, i| to | value << (i * 2 * bits));
    // The even fields, then the odd ones moved down to their places.
    let sides = [(0, each.div_ceil(2)), (bits, each / 2)].map(|(shift, lanes)| {
        let fields = every_second(lanes, span - 1);
        let add = every_second(lanes, span - len as u64);
        (shift, fields, add, every_second(lanes, span))
    });
    let over = words.iter().fold(0, |over, &word| {
        sides
            .iter()
            .fold(over, |over, &(shift, fields, add, carry)| {
                over | (((word >> shift & fields) + add) & carry)
            })
    });
    over == 0
}

/// A bad per-slot count would underflow on a subsequent block edit, even
/// when all indices are valid and the counts add up to a full section.
fn checked_counts(words: &[u64], bits: u32, reported: &[u32]) -> Option<Vec<u16>> {
    if bits == 4 && words.len() == 256 {
        // Every block has one index: the counts add up only if none lies past the palette.
        let counts: Vec<u16> = (0..reported.len().min(16) as u32)
            .map(|slot| count_u4(words, slot) as u16)
            .collect();
        let all = counts.iter().map(|&n| u32::from(n));
        return (all.clone().sum::<u32>() == 4096 && all.eq(reported.iter().copied()))
            .then_some(counts);
    }
    if !indices_below(words, bits, reported.len()) {
        return None;
    }
    let mut counts = vec![0u16; reported.len()];
    let mask = (1 << bits) - 1;
    let mut remaining = 4096;
    for &word in words {
        let fields = remaining.min(64 / bits);
        for i in 0..fields {
            counts[((word >> (bits * i)) & mask) as usize] += 1;
        }
        remaining -= fields;
    }
    counts
        .iter()
        .map(|&n| u32::from(n))
        .eq(reported.iter().copied())
        .then_some(counts)
}

/// A section's index a block into its `count` block biomes, as bytes; `take` gives the next words of
/// its data. None if `pack.comp` cannot have written it.
fn biome_indices<'a>(
    count: u32,
    take: impl FnOnce(usize) -> Option<&'a [u32]>,
) -> Option<Box<[u8]>> {
    let bits = match count {
        2 => 1,
        3 | 4 => 2,
        5..=16 => 4,
        _ => return None,
    };
    let words = take(128 * bits as usize)?;
    // With 2, 4 or 16 biomes every value is one of them.
    if count != 1 << bits {
        let wide = (words.as_chunks::<2>().0.iter())
            .map(|&[low, high]| u64::from(low) | u64::from(high) << 32)
            .collect::<Vec<_>>();
        if !indices_below(&wide, bits, count as usize) {
            return None;
        }
    }
    Some(words.iter().flat_map(|word| word.to_le_bytes()).collect())
}

impl Tile {
    /// The place of a chunk of this tile, unless the GPU left it to the CPU.
    pub fn index(&self, pos: ChunkPos) -> Option<usize> {
        let [x, z] = [pos.x - self.corner.x, pos.z - self.corner.z];
        let index = (x * self.size[1] + z) as usize;
        ((0..self.size[0]).contains(&x)
            && (0..self.size[1]).contains(&z)
            && self.info.get(index * 2 + 1) == Some(&0))
        .then_some(index)
    }
    /// Whether its lists have room for every chunk of its size; `packed` is checked as it is read.
    fn is_whole(&self) -> bool {
        let [x, z] = self.size.map(|chunks| chunks.max(0) as usize);
        let chunks = x * z;
        self.info.len() >= chunks * 2
            && self.sections.len() >= chunks * SECTIONS * 4
            && self.heights.len() >= chunks * 256
            && self.biomes.len() >= (x * 4 + 2) * (z * 4 + 2) * QUARTS / 4
    }
    fn section(
        &self,
        data: &GeneratorData,
        chunk: usize,
        section: usize,
    ) -> Result<Section, GeneratorError> {
        let at = (chunk * SECTIONS + section) * 4;
        let [low, high, start, baked] = [0, 1, 2, 3].map(|i| self.sections[at + i]);
        let broken = || stage("gpu")("not a section");
        let mut held = u64::from(low) | u64::from(high & 255) << 32;
        let registry = &data.registry;
        let mut palette = Vec::with_capacity(held.count_ones() as usize);
        while held != 0 {
            palette.push(*(self.palette.get(held.trailing_zeros() as usize)).ok_or_else(broken)?);
            held &= held - 1;
        }
        let mut at = start as usize;
        let mut take = |words: usize| {
            at += words;
            self.packed.get(at - words..at).ok_or_else(broken)
        };
        let (blocks, air_count) = if palette.len() < 2 {
            let block = *palette.first().ok_or_else(broken)?;
            let air_count = if data.states.get(block).air { 4096 } else { 0 };
            (BlockSection::uniform(block, registry), air_count)
        } else {
            // `pack.comp` wrote what `BlockSection` stores: its words, then its counts.
            let bits = (usize::BITS - (palette.len() - 1).leading_zeros()).max(4);
            let words = take(4096usize.div_ceil(64 / bits as usize) * 2)?;
            let words = (words.as_chunks::<2>().0.iter())
                .map(|&[low, high]| u64::from(low) | u64::from(high) << 32)
                .collect::<Vec<_>>();
            let counts = checked_counts(&words, bits, take(palette.len())?).ok_or_else(broken)?;
            let air_count = palette
                .iter()
                .zip(&counts)
                .filter(|(state, _)| data.states.get(**state).air)
                .map(|(_, &count)| count)
                .sum();
            let blocks = BlockSection::from_packed(palette, counts, bits as u8, words, registry);
            (blocks, air_count)
        };
        let blocks = blocks.map_err(stage("gpu"))?;
        let mut updates = Vec::new();
        if high >> 17 & 1 != 0 {
            for (column, bits) in (take(128)?.iter())
                .flat_map(|&word| [word as u16, (word >> 16) as u16])
                .enumerate()
            {
                let (column, mut bits) = (column as u16, bits);
                while bits != 0 {
                    let y = 15 - bits.leading_zeros() as u16;
                    updates.push(column >> 4 | y << 4 | (column & 15) << 8);
                    bits &= !(1 << y);
                }
            }
        }
        if high >> 16 & 1 != 0 {
            take(16)?; // the quart biomes, which `biomes` has
        }
        let biomes = match baked {
            one if one >> 31 != 0 => Some((vec![BiomeId(one & 255)], Box::default())),
            count if count >> 30 != 0 => None,
            count => {
                let held: Vec<u8> = take(4)?
                    .iter()
                    .flat_map(|word| word.to_le_bytes())
                    .collect();
                let held = held.get(..count as usize).ok_or_else(broken)?.iter();
                let held = held.map(|&id| BiomeId(u32::from(id))).collect();
                let indices = biome_indices(count, |words| take(words).ok());
                Some((held, indices.ok_or_else(broken)?))
            }
        };
        Ok(Section {
            blocks,
            non_air: 4096 - air_count,
            updates,
            biomes,
        })
    }
    /// The biome at an absolute quart of this tile or the ring of one quart around it.
    fn biome(&self, quart: [i32; 3]) -> BiomeId {
        let x = quart[0] - self.corner.x * 4 + 1;
        let z = quart[2] - self.corner.z * 4 + 1;
        let y = (quart[1] - (self.level.min_y >> 2)).clamp(0, self.level.height / 4 - 1) as usize;
        let column = (x * (4 * self.size[1] + 2) + z) as usize;
        BiomeId(self.biomes[column * QUARTS / 4 + y / 4] >> (y % 4 * 8) & 255)
    }
}

/// Whether `rule` can place a block that `which` holds for.
fn places(rule: &MaterialRule, which: &impl Fn(BlockStateId) -> bool) -> bool {
    match rule {
        MaterialRule::Block(state) => which(*state),
        MaterialRule::Reference(rule) => places(rule, which),
        MaterialRule::Sequence(rules) => rules.iter().any(|rule| places(rule, which)),
        MaterialRule::Condition { then_run, .. } => places(then_run, which),
        MaterialRule::OreVein {
            ore,
            raw_ore,
            filler,
            ..
        } => [ore, raw_ore, filler]
            .into_iter()
            .any(|state| which(*state)),
        MaterialRule::Bandlands => false, // terracotta
    }
}

impl<R: RandomSource + 'static> Pipeline<R>
where
    R::Positional: Clone + Send + Sync,
{
    /// The level's terrain, or why only the CPU can make it.
    pub(super) fn gpu_level(&self) -> Result<Parts<'_>, String> {
        let settings = &self.settings;
        let block = |name| self.data.registry.default_state(name);
        if self.flat.is_some() || self.mod_terrain.is_some() {
            return Err("its terrain is not noise".into());
        }
        if self.coordinate_map.is_some() {
            return Err("a mod maps its coordinates".into());
        }
        let dimension = self.dimension.as_deref().unwrap_or("minecraft:overworld");
        let level = Level::VANILLA
            .iter()
            .find(|(name, level, stone, fluid)| {
                *name == dimension
                    && settings.legacy == level.legacy
                    && [settings.noise_min_y, settings.level_min_y] == [level.min_y; 2]
                    && [settings.noise_height, settings.level_height]
                        == [level.noise_height, level.height]
                    && settings.sea_level == level.sea_level
                    && block(stone) == Some(settings.default_block)
                    && block(fluid) == Some(settings.default_fluid)
            })
            .map(|found| found.1)
            .ok_or("its shape is not a vanilla dimension's")?;
        // The shaders give the heights of both maps as one.
        let differ = |state: BlockStateId| {
            let state = self.data.states.get(state);
            HeightmapType::MotionBlocking.is_opaque(state)
                != HeightmapType::MotionBlockingNoLeaves.is_opaque(state)
        };
        if places(&self.rule, &differ) {
            return Err("its surface has leaves".into());
        }
        let id = |name: &str| match self.data.biome_id(name) {
            // The shaders write a biome as a byte.
            Some(id) if id.0 > 255 => Err("it has too many biomes"),
            id => id.ok_or("an unknown biome"),
        };
        let biomes = match &self.source {
            ResolvedBiomeSource::MultiNoise(source) => {
                let entries = source.parameters().entries();
                let climate = (source.parameters().leaf_order().into_iter())
                    .map(|leaf| Ok((entries[leaf].0, id(&entries[leaf].1)?)))
                    .collect::<Result<Vec<_>, &str>>()?;
                Biomes::Climate(climate)
            }
            ResolvedBiomeSource::End(end) => {
                // Else the CPU builds its surface in another order.
                let mut rule = &self.rule;
                while let MaterialRule::Reference(next) = rule {
                    rule = next;
                }
                if !matches!(rule, MaterialRule::Block(state) if *state == settings.default_block) {
                    return Err("its surface rules are not the End's".into());
                }
                Biomes::End([
                    id(&end.center)?,
                    id(&end.highlands)?,
                    id(&end.midlands)?,
                    id(&end.islands)?,
                    id(&end.barrens)?,
                ])
            }
            _ => return Err("its biomes are not vanilla's noise".into()),
        };
        let carvers = |id: BiomeId| &self.data.biome_carvers[id.0 as usize][..];
        let all: Vec<BiomeId> = match &biomes {
            Biomes::Climate(climate) => climate.iter().map(|(_, id)| *id).collect(),
            Biomes::End(ids) => ids.to_vec(),
        };
        let first = carvers(*all.first().ok_or("no biomes")?);
        let same = |other: &[Arc<WorldCarver>]| {
            other.len() == first.len() && other.iter().zip(first).all(|(a, b)| Arc::ptr_eq(a, b))
        };
        if !all.iter().all(|id| same(carvers(*id))) {
            return Err("its biomes have different caves".into());
        }
        Ok(Parts {
            seed: self.seed,
            level,
            default_block: settings.default_block,
            default_fluid: settings.default_fluid,
            router: &self.router,
            aquifer: self.aquifer.as_ref(),
            rule: &self.rule,
            noises: &self.noises,
            bands: self.surface.bands().states(),
            biomes,
            carvers: first,
            data: &self.data,
        })
    }
    pub(super) fn gpu_prepare_chunk(
        &self,
        worker: &mut WorkerState,
        pos: ChunkPos,
    ) -> Option<Prepared> {
        // An older version's chunks: those near them blend, and so do the biomes one chunk further.
        let old = self
            .old_world
            .get()
            .is_some_and(|world| world.is_old_chunk_around(pos, HEIGHT_BLENDING_RANGE_CHUNKS + 1));
        if worker.alias.is_some() || old {
            return None;
        }
        let (mut references, mut own_starts) = (Vec::new(), Starts::default());
        let mut beard = (vec![0; 12], Vec::new());
        if let Some(structures) = &self.structures {
            let mut queries = StructureQueries {
                pipeline: self,
                worker,
                valid: BTreeSet::new(),
            };
            references = structures.references(&mut queries, pos);
            own_starts = structures.starts_at(&mut queries, pos);
            if let Some(shape) = structures.beardifier(&references, &[], pos) {
                beard = beard_words(&shape)?;
            }
        }
        Some(Prepared {
            references,
            own_starts,
            beard,
        })
    }
    pub(super) fn gpu_proto_chunk(
        &self,
        tile: &Tile,
        pos: ChunkPos,
        prepared: Prepared,
    ) -> Result<ProtoChunk, GeneratorError> {
        let index = tile
            .index(pos)
            .ok_or_else(|| stage("gpu")("not in the tile"))?;
        if !tile.is_whole() {
            return Err(stage("gpu")("not a whole tile"));
        }
        let data = &self.data;
        let Level { min_y, height, .. } = tile.level;
        let count = height as usize / 16;
        let mut biomes =
            BiomeChunk::new(pos, min_y, height, BiomeId(0)).map_err(stage("biomes"))?;
        let quart = [pos.x * 4, min_y >> 2, pos.z * 4];
        for section in 0..count {
            let values = std::array::from_fn(|i| {
                let i = i as i32;
                tile.biome([
                    quart[0] + (i & 3),
                    quart[1] + section as i32 * 4 + (i >> 4),
                    quart[2] + (i >> 2 & 3),
                ])
            });
            biomes.set_section(section, values);
        }
        let biomes = Arc::new(biomes);
        // Keep the tile's biomes private to this candidate. CPU comparisons, neighbours
        // and retries must only see independently generated entries in biome_cache.
        let mut sections = Vec::with_capacity(count);
        let mut non_air = Vec::with_capacity(count);
        let mut updates = Vec::with_capacity(count);
        let mut baked = Vec::with_capacity(count);
        for section in 0..count {
            let made = tile.section(data, index, section)?;
            sections.push(made.blocks);
            non_air.push(made.non_air);
            updates.push(made.updates);
            baked.extend(made.biomes);
        }
        let baked_biomes = if baked.len() == count {
            BlockBiomeChunk::from_baked(pos, min_y, height, baked.into_iter())
        } else {
            let seed = obfuscate_seed(self.seed);
            bake_block_biomes(pos, min_y, height, seed, |q| tile.biome(q))
                .map_err(stage("biomes"))?
        };
        let columns = &tile.heights[index * 256..][..256];
        // The three maps differ in what they count: anything, what blocks motion, and that or fluid.
        let mut heightmaps: [Option<Heightmap>; 6] = Default::default();
        for kind in HeightmapType::ALL {
            let map = match kind {
                HeightmapType::WorldSurfaceWg | HeightmapType::WorldSurface => 0,
                HeightmapType::OceanFloorWg | HeightmapType::OceanFloor => 1,
                HeightmapType::MotionBlocking | HeightmapType::MotionBlockingNoLeaves => 2,
            };
            // The shaders go by X, then Z; a heightmap by Z, then X.
            let heights: [u32; 256] =
                std::array::from_fn(|i| columns[(i & 15) * 16 + (i >> 4)] >> (map * 10) & 1023);
            heightmaps[kind as usize] = Some(
                Heightmap::from_heights(kind, min_y, height, &heights)
                    .map_err(stage("heightmaps"))?,
            );
        }
        let mut terrain =
            TerrainChunk::new(pos, min_y, height, &data.registry, data.states.clone())
                .map_err(stage("noise"))?;
        terrain.fill_with(sections, non_air, heightmaps, updates);
        terrain.set_generation_stage(PreLightChunkStage::Terrain);
        Ok(ProtoChunk {
            terrain,
            biomes,
            baked_biomes: Arc::new(baked_biomes),
            biomes_replaced: false,
            data: data.clone(),
            decorated: false,
            block_entities: Vec::new(),
            structure_starts: prepared.references,
            own_starts: prepared.own_starts,
            across_references: Vec::new(),
            entities: Vec::new(),
            saved_root: Default::default(),
            full: false,
        })
    }
}
impl OverworldGenerator {
    /// What this level's terrain is made of, or why only the CPU can make it.
    #[doc(hidden)]
    pub fn gpu_parts(&self) -> Result<Parts<'_>, String> {
        self.pipeline.gpu_parts()
    }
}
impl GeneratorWorker {
    /// The structures that shape the chunk at `pos`, for a tile's inputs. None if only the CPU can
    /// make its terrain.
    #[doc(hidden)]
    pub fn gpu_prepare(&mut self, pos: ChunkPos) -> Option<Prepared> {
        self.pipeline.gpu_prepare(&mut self.state, pos)
    }
    /// [`Self::generate_proto`] from what the GPU made of it.
    #[doc(hidden)]
    pub fn gpu_proto(
        &mut self,
        tile: &Tile,
        pos: ChunkPos,
        prepared: Prepared,
    ) -> Result<ProtoChunk, GeneratorError> {
        self.state.timings.chunks += 1;
        self.pipeline.gpu_proto(tile, pos, prepared)
    }
}
impl ProtoChunk {
    /// What of this new chunk's terrain, biomes or structures is not the same in `other`.
    #[doc(hidden)]
    pub fn first_difference(&self, other: &Self) -> Option<String> {
        let pos = self.position();
        if other.position() != pos {
            return Some("position".into());
        }
        for (x, z) in (0..16).flat_map(|x| (0..16).map(move |z| (pos.x * 16 + x, pos.z * 16 + z))) {
            let (min_y, height) = (self.terrain.min_y(), self.terrain.height());
            for y in min_y..min_y + height {
                if self.block(x, y, z) != other.block(x, y, z) {
                    return Some(format!("block at {x} {y} {z}"));
                }
            }
        }
        let counts = |section: &BlockSection| {
            let mut counts: Vec<_> = section.state_counts().collect();
            counts.sort_unstable();
            counts
        };
        let count = self.terrain.height() as usize / 16;
        let sections = (0..count).map(|s| (self.terrain.section(s), other.terrain.section(s)));
        for (section, (a, b)) in sections.enumerate() {
            if a.map(counts) != b.map(counts) {
                return Some(format!("block counts of section {section}"));
            }
        }
        if self
            .terrain
            .filled_sections()
            .ne(other.terrain.filled_sections())
        {
            return Some("filled sections".into());
        }
        for kind in HeightmapType::ALL {
            if self.terrain.heightmap(kind) != other.terrain.heightmap(kind) {
                return Some(format!("{kind:?}"));
            }
        }
        if self.terrain.postprocessing() != other.terrain.postprocessing() {
            return Some("fluid updates".into());
        }
        if self.terrain.generation_stage() != other.terrain.generation_stage() {
            return Some("stage".into());
        }
        if self.biomes != other.biomes {
            return Some("biomes".into());
        }
        if self.baked_biomes != other.baked_biomes {
            return Some("block biomes".into());
        }
        let same = |a: &[Arc<_>], b: &[Arc<_>]| {
            a.len() == b.len() && a.iter().zip(b).all(|(a, b)| Arc::ptr_eq(a, b))
        };
        if !same(&self.structure_starts, &other.structure_starts)
            || !same(&self.own_starts, &other.own_starts)
        {
            return Some("structures".into());
        }
        None
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_tile_with_a_short_list_is_not_whole() {
        let tile = || Tile {
            corner: ChunkPos::new(0, 0),
            size: [1, 2],
            level: Level::VANILLA[0].1,
            palette: Arc::new([]),
            info: vec![0; 4],
            sections: vec![0; 192],
            heights: vec![0; 512],
            // 6 by 10 quart columns of 96 bytes.
            biomes: vec![0; 1440],
            packed: Vec::new(),
        };
        assert!(tile().is_whole());
        let lists: [fn(&mut Tile) -> &mut Vec<u32>; 4] = [
            |tile| &mut tile.info,
            |tile| &mut tile.sections,
            |tile| &mut tile.heights,
            |tile| &mut tile.biomes,
        ];
        for (i, list) in lists.into_iter().enumerate() {
            let mut short = tile();
            list(&mut short).pop();
            assert!(!short.is_whole(), "{i}");
        }
        let mut empty = tile();
        empty.info.clear();
        assert_eq!(empty.index(ChunkPos::new(0, 0)), None);
    }

    #[test]
    fn counts_must_match_the_referenced_slots() {
        let mut words = [0; 256];
        words[255] = 1 << 60;
        assert_eq!(checked_counts(&words, 4, &[4095, 1]), Some(vec![4095, 1]));
        assert_eq!(checked_counts(&words, 4, &[4096, 0]), None);
        // The last block's slot is not in the palette.
        assert_eq!(checked_counts(&words, 4, &[4095]), None);
        // Each slot a different number of times, in every lane.
        let slot = |i: usize| (i * i / 7 + i / 300) % 13;
        let mut counts = vec![0u16; 13];
        words = [0; 256];
        for i in 0..4096 {
            words[i / 16] |= (slot(i) as u64) << (i % 16 * 4);
            counts[slot(i)] += 1;
        }
        let reported: Vec<u32> = counts.iter().map(|&n| u32::from(n)).collect();
        assert_eq!(checked_counts(&words, 4, &reported), Some(counts));
        assert_eq!(checked_counts(&[0; 256], 4, &[4096]), Some(vec![4096]));
        let fifteen = [vec![0; 15], vec![4096]].concat();
        assert!(checked_counts(&[u64::MAX; 256], 4, &fifteen).is_some());
    }

    #[test]
    fn a_block_deep_in_the_surface_rules_is_found() {
        let block = |id| MaterialRule::Block(BlockStateId(id));
        let inner = MaterialRule::Sequence(vec![block(2), block(3)]);
        let rule = MaterialRule::Sequence(vec![
            MaterialRule::Bandlands,
            block(1),
            MaterialRule::Reference(Arc::new(inner)),
        ]);
        assert!(places(&rule, &|state| state == BlockStateId(3)));
        assert!(!places(&rule, &|state| state == BlockStateId(4)));
    }

    #[test]
    fn an_index_past_the_palette_is_seen_wherever_it_is() {
        for (bits, len) in [(4, 3), (4, 15), (5, 17), (6, 40), (7, 100), (8, 200)] {
            let each = 64 / bits;
            let mut words = [0u64; 3];
            for (i, word) in words.iter_mut().enumerate() {
                *word = (0..each).fold(0, |word, field| {
                    word | ((i as u64 + u64::from(field)) % len as u64) << (field * bits)
                });
            }
            // The highest index there may be, in the last field.
            words[2] &= !(((1 << bits) - 1) << ((each - 1) * bits));
            words[2] |= (len as u64 - 1) << ((each - 1) * bits);
            assert!(indices_below(&words, bits, len as usize));
            for field in 0..each {
                let mut wrong = words;
                wrong[1] &= !(((1 << bits) - 1) << (field * bits));
                wrong[1] |= (len as u64) << (field * bits);
                assert!(!indices_below(&wrong, bits, len as usize), "{bits} {field}");
            }
        }
    }

    #[test]
    fn a_block_biome_index_past_the_palette_is_refused() {
        // Two bits a block, all of them the second of three biomes.
        let mut words = [0x5555_5555; 256];
        let read = |count, words: &[u32; 256]| biome_indices(count, |n| words.get(..n));
        assert_eq!(read(3, &words).as_deref(), Some(&[0x55; 1024][..]));
        // One block of the fourth.
        words[201] |= 3 << 6;
        assert_eq!(read(3, &words), None);
        assert!(read(4, &words).is_some());
        // Counts the shader writes another way, or not at all.
        for count in [0, 1, 17] {
            assert_eq!(read(count, &[0; 256]), None, "{count}");
        }
    }
}
