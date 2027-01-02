//! A level's numbers as the shaders read them: the blocks, the `world` buffer and the climate boxes.
use crate::{Error, rules::context};
use horizon_core::{
    biome::obfuscate_seed,
    position::ChunkPos,
    random::{LegacyRandom, PositionalRandom, RandomSource, XoroshiroRandom},
};
use horizon_world::{
    registry::BlockStateId,
    worldgen::{
        carver::WorldCarver,
        generator::gpu::{Biomes, Level, Parts},
        height_provider::HeightProvider,
        value_provider::{FloatProvider, IntProvider},
    },
};
use std::sync::Arc;

/// The blocks the shaders know by their number (`names.glsl`).
const FIRST_BLOCKS: [&str; 6] = [
    "minecraft:air",
    "minecraft:water",
    "minecraft:lava",
    "minecraft:stone",
    "minecraft:packed_ice",
    "minecraft:snow_block",
];
/// How many blocks `pack.comp` can tell apart.
const MOST_BLOCKS: usize = 40;

/// The blocks of a level's terrain by the numbers the shaders give them.
pub struct Palette(Vec<BlockStateId>);
impl Palette {
    pub fn new(parts: &Parts<'_>) -> Result<Self, Error> {
        let registry = parts.data.registry();
        let states = FIRST_BLOCKS.map(|name| registry.default_state(name));
        let states: Option<Vec<_>> = states.into_iter().collect();
        Ok(Self(states.ok_or("a block is missing")?))
    }
    /// The block's number, a new one if it has none.
    pub fn number(&mut self, block: BlockStateId) -> u32 {
        let known = self.0.iter().position(|b| *b == block);
        known.unwrap_or_else(|| {
            self.0.push(block);
            self.0.len() - 1
        }) as u32
    }
    pub fn blocks(&self) -> Arc<[BlockStateId]> {
        self.0.as_slice().into()
    }
}

/// The `world` buffer, but for the tile's place in it (`common.glsl`).
pub struct World {
    words: Vec<u32>,
    min_y: i32,
    /// How many cave carvers and canyon carvers it has.
    pub carvers: [u32; 2],
}
/// Where the buffer has the tile's first chunk: after five random pairs and two seeds.
const PLACE: usize = 24;
/// The colours of the badlands by height, which the seed draws.
const BANDS: usize = 192;
impl World {
    pub fn new(parts: &Parts<'_>, palette: &mut Palette, size: [i32; 2]) -> Result<Self, Error> {
        let bands: Vec<u32> = parts.bands.iter().map(|b| palette.number(*b)).collect();
        if bands.len() != BANDS || palette.0.len() > MOST_BLOCKS {
            return Err("the surface has too many blocks".into());
        }
        // The root's, the aquifers', the ore veins' and those of the two vertical gradients of the rules.
        let names = [
            "minecraft:aquifer",
            "minecraft:ore",
            gradients(parts.level)[0],
            gradients(parts.level)[1],
        ];
        let randoms = if parts.level.legacy {
            let root = LegacyRandom::new(parts.seed).fork_positional();
            let named = |name| (root.from_hash_of(name).fork_positional().seed() as u64, 0);
            let [a, b, c, d] = names.map(named);
            [(root.seed() as u64, 0), a, b, c, d]
        } else {
            let root = XoroshiroRandom::new(parts.seed).fork_positional();
            let named = |name| root.from_hash_of(name).fork_positional().halves();
            let [a, b, c, d] = names.map(named);
            [root.halves(), a, b, c, d]
        };
        let longs = (randoms.into_iter().flat_map(|(low, high)| [low, high]))
            .chain([obfuscate_seed(parts.seed) as u64, parts.seed as u64]);
        let mut words: Vec<u32> = longs.flat_map(|v| [v as u32, (v >> 32) as u32]).collect();
        words.extend([0, 0, size[0] as u32, size[1] as u32]);
        words.extend(bands);
        let (numbers, counts) = carvers(parts)?;
        words.extend(numbers);
        for block in palette.0.iter() {
            let facts = parts.block(*block);
            let maps = facts.heightmaps;
            if (0..3).any(|k| maps[2 * k] != maps[2 * k + 1]) {
                return Err("a block's heightmaps differ in pairs".into());
            }
            let bits = (maps.into_iter()).chain([facts.uncarvable, facts.dirt, facts.fluid]);
            words.push(bits.enumerate().map(|(i, on)| u32::from(on) << i).sum());
        }
        words.resize(words.len() + 64 - palette.0.len(), 0);
        Ok(Self {
            words,
            min_y: parts.level.min_y,
            carvers: counts,
        })
    }
    /// The buffers `world` and `origins` of the tile whose first chunk is at `corner`.
    pub fn place(&self, corner: ChunkPos, size: [i32; 2]) -> [Vec<u32>; 2] {
        let place = [corner.x, corner.z, size[0], size[1]].map(|v| v as u32);
        let mut world = self.words.clone();
        world[PLACE..PLACE + 4].copy_from_slice(&place);
        let origin = [corner.x * 16, self.min_y, corner.z * 16, 0].map(|v| v as u32);
        [world, origin.to_vec()]
    }
    /// The carvers' numbers and what is known of the blocks: all that the seed has no part in.
    pub fn settings(&self) -> impl Iterator<Item = u8> {
        (self.words[PLACE + 4 + BANDS..].iter()).flat_map(|word| word.to_le_bytes())
    }
    /// How many bytes `world` has.
    pub fn size(&self) -> u64 {
        self.words.len() as u64 * 4
    }
}

/// The random names of the two vertical gradients the level's rules have.
pub fn gradients(level: Level) -> [&'static str; 2] {
    let second = if level.min_y < 0 {
        "minecraft:deepslate"
    } else {
        "minecraft:bedrock_roof"
    };
    ["minecraft:bedrock_floor", second]
}

/// `carver_numbers` (`carve.glsl`): room for two caves, 16 words each, and a canyon, each with its chance
/// first, and then four more words a cave. With how many caves and canyons there are.
fn carvers(parts: &Parts<'_>) -> Result<([u32; 56], [u32; 2]), Error> {
    let other = || Error::from("the level's caves are not vanilla's");
    let context = context(parts.level);
    // The ends of what a number is drawn from; one end twice if it is not drawn.
    let range = |provider: &FloatProvider| match *provider {
        FloatProvider::Uniform { min, max } => Ok([min, max]),
        FloatProvider::Constant(value) => Ok([value, value]),
        _ => Err(other()),
    };
    let spread = |provider: &FloatProvider| match *provider {
        FloatProvider::Trapezoid { min, max, plateau } => Ok([min, max, plateau]),
        _ => Err(other()),
    };
    let heights = |provider: &HeightProvider| match *provider {
        HeightProvider::Uniform { min, max } => {
            Ok([min, max].map(|anchor| anchor.resolve(context) as u32))
        }
        _ => Err(other()),
    };
    let mut out = [0; 56];
    let (caves, canyons) = match parts.carvers.split_last() {
        Some((last, others)) if matches!(&**last, WorldCarver::Canyon(_)) => (others, Some(last)),
        _ => (parts.carvers, None),
    };
    if caves.len() > 2 {
        return Err(other());
    }
    for (i, carver) in caves.iter().enumerate() {
        let WorldCarver::Cave(cave) = &**carver else {
            return Err(other());
        };
        let IntProvider::VeryBiasedToBottom { min, max } = cave.count else {
            return Err(other());
        };
        let FloatProvider::Constant(start_vertical) = cave.start_vertical_radius_multiplier else {
            return Err(other());
        };
        let mut words = vec![cave.probability.to_bits(), min as u32, max as u32];
        words.extend(heights(&cave.y)?);
        let providers = [
            &cave.horizontal_radius_multiplier,
            &cave.vertical_radius_multiplier,
            &cave.floor_level,
            &cave.room_vertical_radius_multiplier,
        ];
        let mut drawn = 0;
        for (k, provider) in providers.into_iter().enumerate() {
            words.extend(range(provider)?.map(f32::to_bits));
            drawn |= u32::from(matches!(provider, FloatProvider::Uniform { .. })) << k;
        }
        words.extend(spread(&cave.thickness)?.map(f32::to_bits));
        out[i * 16..][..16].copy_from_slice(&words);
        let more = [
            start_vertical.to_bits(),
            u32::from(cave.weird_thickness_bias),
            drawn,
        ];
        out[48 + i * 4..][..3].copy_from_slice(&more);
    }
    if let Some(carver) = canyons {
        let WorldCarver::Canyon(canyon) = &**carver else {
            return Err(other());
        };
        let shape = &canyon.shape;
        let FloatProvider::Constant(y_scale) = shape.y_scale else {
            return Err(other());
        };
        let drawn = [
            &canyon.vertical_rotation,
            &shape.distance_factor,
            &shape.horizontal_radius_factor,
        ];
        if (drawn.iter()).any(|p| !matches!(p, FloatProvider::Uniform { .. })) {
            return Err(other());
        }
        let mut words = vec![canyon.probability.to_bits()];
        words.extend(heights(&canyon.y)?);
        words.extend(range(&canyon.vertical_rotation)?.map(f32::to_bits));
        words.push(y_scale.to_bits());
        words.extend(spread(&shape.thickness)?.map(f32::to_bits));
        let distance = range(&shape.distance_factor)?;
        // One tunnel owns 112 path entries. Longer distances must run on the CPU.
        if !distance.iter().all(|v| (0.0..=1.0).contains(v)) {
            return Err(other());
        }
        words.extend(distance.map(f32::to_bits));
        words.push(shape.width_smoothness as u32);
        words.extend(range(&shape.horizontal_radius_factor)?.map(f32::to_bits));
        words.extend(
            [
                shape.vertical_radius_default_factor,
                shape.vertical_radius_center_factor,
            ]
            .map(f32::to_bits),
        );
        out[32..48].copy_from_slice(&words);
    }
    let counts = [caves.len() as u32, u32::from(canyons.is_some())];
    Ok((out, counts))
}

/// The climate boxes by depth interval, and in the order of the CPU's tree in each.
pub struct Climate {
    /// 28 bytes a box (`Leaf`).
    pub leaves: Vec<u8>,
    /// The depth intervals.
    pub depths: Vec<[i32; 2]>,
    /// The first box of each interval, and how many there are.
    pub starts: Vec<u32>,
}
impl Climate {
    pub fn new(parts: &Parts<'_>) -> Result<Self, Error> {
        // The End has no climate; the passes that read one are left out.
        let climate: &[_] = match &parts.biomes {
            Biomes::Climate(climate) => climate,
            Biomes::End(_) => &[],
        };
        let mut boxes = Vec::new();
        for (point, biome) in climate {
            // `Parameter::distance`: a value at the maximum is one away, as if the maximum were one less.
            let mut box_ = [[0; 2]; 6];
            for (to, from) in box_.iter_mut().zip(point.coordinates) {
                *to = [i16::try_from(from.min)?, i16::try_from(from.max - 1)?];
            }
            let offset = u16::try_from(point.offset.unsigned_abs())?;
            boxes.push((box_, offset, u8::try_from(biome.0)?));
        }
        let mut depths: Vec<[i16; 2]> = boxes.iter().map(|(b, ..)| b[4]).collect();
        depths.sort_unstable();
        depths.dedup();
        let (mut leaves, mut starts) = (Vec::new(), vec![0]);
        for depth in &depths {
            for (order, (b, offset, biome)) in boxes.iter().enumerate() {
                if b[4] == *depth {
                    let sides = [b[0], b[1], b[2], b[3], b[5]];
                    leaves.extend(sides.as_flattened().iter().flat_map(|v| v.to_le_bytes()));
                    leaves.extend(u16::try_from(order)?.to_le_bytes());
                    leaves.extend(u16::from(*biome).to_le_bytes());
                    leaves.extend(u32::from(*offset).to_le_bytes());
                }
            }
            starts.push(leaves.len() as u32 / 28);
        }
        let depths = depths.into_iter().map(|d| d.map(i32::from)).collect();
        Ok(Self {
            leaves,
            depths,
            starts,
        })
    }
}
