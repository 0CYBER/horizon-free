use super::*;
use crate::{
    DATA_VERSION,
    chunk::PalettedContainer,
    heightmap::{HeightmapState, HeightmapType},
    registry::{BlockRegistry, BlockStateId},
    worldgen::terrain::{PreLightChunkStage, TerrainBlockStates},
};
use horizon_core::random::LegacyRandom;
use horizon_core::{nbt::Tag, position::ChunkPos};

mod fused;

const STONE: BlockStateId = BlockStateId(2);

#[derive(Clone, Copy)]
struct State(u32);
impl HeightmapState for State {
    fn is_air(self) -> bool {
        self.0 < 2
    }
    fn is_air_block(self) -> bool {
        self.0 == 0
    }
    fn has_fluid(self) -> bool {
        self.0 == 3
    }
    fn blocks_motion_in_heightmap(self) -> bool {
        self.0 == 2
    }
    fn blocks_motion_in_heightmap_no_leaves(self) -> bool {
        self.0 == 2
    }
}
struct Properties;
impl TerrainBlockStates for Properties {
    type State = State;
    fn heightmap_state(&self, id: BlockStateId) -> State {
        State(id.0)
    }
}
fn registry() -> BlockRegistry {
    let names = [
        "minecraft:air",
        "minecraft:void_air",
        "minecraft:stone",
        "minecraft:water",
        "minecraft:dirt",
        "minecraft:grass_block",
        "minecraft:mycelium",
        "minecraft:iron_ore",
    ];
    let states = names.map(|name| Tag::compound([("id", Tag::String(name.into()))]));
    let defaults = names
        .iter()
        .enumerate()
        .map(|(id, name)| ((*name).into(), Tag::Int(id as i32)))
        .collect();
    BlockRegistry::from_nbt(&Tag::compound([
        ("DataVersion", Tag::Int(DATA_VERSION)),
        ("states", Tag::List(states.to_vec())),
        ("defaults", Tag::Compound(defaults)),
    ]))
    .unwrap()
}
/// A chunk whose columns are stone up to `top` and air above it, written
/// without a stage, so neither heightmap exists yet.
fn chunk(registry: &BlockRegistry, top: i32) -> TerrainChunk<'_, Properties> {
    let mut chunk = TerrainChunk::new(ChunkPos::new(0, 0), -64, 128, registry, Properties).unwrap();
    chunk.set_generation_stage(PreLightChunkStage::Biomes);
    for y in -64..=top {
        for x in 0..16 {
            for z in 0..16 {
                chunk.set_block_raw(x, y, z, STONE).unwrap();
            }
        }
    }
    chunk
}
/// The path `fill_opaque` replaces: one `set_block` per y, top down.
fn write_per_block(
    chunk: &mut TerrainChunk<'_, Properties>,
    x: i32,
    z: i32,
    low: i32,
    high: i32,
    state: BlockStateId,
) {
    let mut bounds = chunk.worldgen_column_bounds(x, z);
    for y in (low..=high).rev() {
        if chunk.block(x, y, z) != state {
            chunk
                .set_block_worldgen_column(x, y, z, state, &mut bounds)
                .unwrap();
        }
    }
}
fn assert_same(a: &TerrainChunk<'_, Properties>, b: &TerrainChunk<'_, Properties>) {
    // Packed as saves are, which drops the order the blocks joined the palette in.
    let saved = |chunk: &TerrainChunk<'_, Properties>, section| {
        let tag = chunk.section(section).unwrap().to_nbt().unwrap();
        PalettedContainer::from_nbt(&tag, 4096, 4).unwrap().to_nbt()
    };
    for section in 0..a.height() as usize / 16 {
        assert_eq!(saved(a, section), saved(b, section), "section {section}");
    }
    for kind in HeightmapType::ALL {
        assert_eq!(
            a.heightmap(kind).map(|map| map.raw_data()),
            b.heightmap(kind).map(|map| map.raw_data()),
            "{kind:?}"
        );
    }
    assert_eq!(a.postprocessing(), b.postprocessing());
    for y in a.min_y()..a.min_y() + a.height() {
        for x in 0..16 {
            for z in 0..16 {
                assert_eq!(a.block(x, y, z), b.block(x, y, z), "{x} {y} {z}");
            }
        }
    }
}

/// A run fill leaves the chunk and its heightmaps exactly as one write per
/// block does, with the maps missing (so the first write primes them) and
/// present, over runs that start in air, in stone or on the chunk's floor.
#[test]
fn fill_opaque_writes_what_a_write_per_block_writes() {
    let registry = registry();
    for primed in [false, true] {
        for (top, low, high) in [
            (0, -40, 12),
            (0, -64, 63),
            (0, -16, -1),
            (0, 0, 0),
            (0, 5, 12),
            (40, -60, 40),
        ] {
            let (mut per_block, mut filled) = (chunk(&registry, top), chunk(&registry, top));
            if primed {
                for chunk in [&mut per_block, &mut filled] {
                    chunk.prime_heightmaps(&HeightmapType::ALL).unwrap();
                }
            }
            write_per_block(&mut per_block, 3, 5, low, high, STONE);
            let mut cache = ColumnCache::default();
            Column::new(&mut filled, 3, 5, -64, 63, 63, &mut cache)
                .fill_opaque(low, high, STONE)
                .unwrap();
            assert_same(&per_block, &filled);
        }
    }
    // A write that changes nothing either way, and one the write bounds
    // clip, leave the same chunk.
    let (mut per_block, mut filled) = (chunk(&registry, 0), chunk(&registry, 0));
    write_per_block(&mut per_block, 0, 0, -70, -64, STONE);
    let mut cache = ColumnCache::default();
    Column::new(&mut filled, 0, 0, -64, 0, 0, &mut cache)
        .fill_opaque(-70, -64, STONE)
        .unwrap();
    assert_same(&per_block, &filled);
    // Below the chunk: the run stops at the write bounds.
    assert_ne!(filled.block(0, -70, 0), STONE);
}

#[derive(Debug)]
struct ConstNoise(f32);
impl horizon_core::noise::Noise for ConstNoise {
    fn range(&self) -> Result<[f32; 2], horizon_core::noise::NanRange> {
        Ok([self.0, self.0])
    }
    fn get2(&self, _: f64, _: f64) -> f32 {
        self.0
    }
    fn get3(&self, _: f64, _: f64, _: f64) -> f32 {
        self.0
    }
}

#[derive(Debug)]
struct ZeroDensity;
impl DensitySampler for ZeroDensity {
    fn sample_value(
        &self,
        _: &mut SamplerContext,
        _: [i32; 3],
    ) -> Result<f32, horizon_core::density::SampleError> {
        Ok(0.0)
    }
}

struct ExtensionSurface {
    biome: &'static str,
    possible_ids: Option<Vec<u64>>,
    numbered: bool,
}
impl MaterialSurfaceQueries for ExtensionSurface {
    fn possible_biome_ids(&self) -> Option<&[u64]> {
        self.possible_ids.as_deref()
    }
    fn biome_index(&self, name: &str) -> Option<Option<u32>> {
        if !self.numbered {
            return None;
        }
        Some(match name {
            "minecraft:plains" => Some(0),
            "minecraft:eroded_badlands" => Some(1),
            "minecraft:frozen_ocean" => Some(2),
            _ => None,
        })
    }
    fn biome(&mut self, _: BlockPos) -> Result<Option<Arc<str>>, MaterialRuleError> {
        Ok(Some(Arc::from(self.biome)))
    }
    fn biome_id(&mut self, _: BlockPos) -> Result<Option<u32>, MaterialRuleError> {
        Ok(match self.biome {
            "minecraft:plains" => Some(0),
            "minecraft:eroded_badlands" => Some(1),
            "minecraft:frozen_ocean" => Some(2),
            _ => None,
        })
    }
    fn surface_depth(&mut self, _: i32, _: i32) -> i32 {
        0
    }
    fn surface_secondary(&mut self, _: i32, _: i32) -> f64 {
        0.0
    }
}

type SurfaceSeed = <horizon_core::random::LegacyRandom as RandomSource>::Positional;

fn test_extensions(root: SurfaceSeed) -> MaterialExtensions<SurfaceSeed> {
    use crate::worldgen::material_extensions::{ExtensionBlocks, ExtensionNoises};
    let noise: Arc<dyn horizon_core::noise::Noise> = Arc::new(ConstNoise(0.5));
    MaterialExtensions::new(
        root,
        ExtensionBlocks {
            default: STONE,
            water: BlockStateId(3),
            packed_ice: STONE,
            snow: STONE,
        },
        ExtensionNoises {
            badlands_surface: Arc::clone(&noise),
            badlands_pillar: Arc::clone(&noise),
            badlands_roof: Arc::clone(&noise),
            iceberg_surface: Arc::clone(&noise),
            iceberg_pillar: Arc::clone(&noise),
            iceberg_roof: Arc::clone(&noise),
        },
        0,
    )
}

fn compare_surface_hint<'a, S: MaterialSurfaceQueries>(
    registry: &'a BlockRegistry,
    root: SurfaceSeed,
    extensions: &MaterialExtensions<SurfaceSeed>,
    hinted: S,
    full: S,
) -> TerrainChunk<'a, Properties> {
    use horizon_core::random::LegacyRandom;

    let generation = WorldGenerationContext::new(-64, 128, 0);
    let volume = DensityVolume::new([16, 128, 16], [0, -64, 0], [1, 1, 1]).unwrap();
    let prelim: Arc<dyn DensitySampler> = Arc::new(ZeroDensity);
    let rule = MaterialRule::Block(STONE);
    let mut with_hint = chunk(registry, 10);
    let mut full_scan = chunk(registry, 10);
    let mut ctx_a = SamplerContext::default();
    let mut ctx_b = SamplerContext::default();
    let inputs = |surface, density_context| SurfaceInputs {
        generation,
        noise_volume: volume,
        root,
        surface,
        preliminary_surface: Arc::clone(&prelim),
        density_context,
        write_min_y: -64,
        write_max_y: 63,
    };
    let mut shared = None;
    build_surface_shared::<LegacyRandom, _, _>(
        &mut with_hint,
        &rule,
        &mut shared,
        inputs(hinted, &mut ctx_a),
        extensions,
    )
    .unwrap();
    build_surface::<LegacyRandom, _, _>(&mut full_scan, rule, inputs(full, &mut ctx_b), extensions)
        .unwrap();
    assert_same(&with_hint, &full_scan);
    with_hint
}

#[test]
fn check_extensions_matches_full_scan_and_handles_unnumbered_surface() {
    let registry = registry();
    let root = LegacyRandom::new(99).fork_positional();
    let extensions = test_extensions(root);

    for (biome, possible_ids, numbered, expect_pillar) in [
        ("minecraft:plains", Some(vec![1 << 0]), true, false),
        ("minecraft:eroded_badlands", Some(vec![1 << 1]), true, true),
        ("minecraft:eroded_badlands", Some(vec![]), false, true),
    ] {
        let surface = |possible_ids| ExtensionSurface {
            biome,
            possible_ids,
            numbered,
        };
        let with_hint = compare_surface_hint(
            &registry,
            root,
            &extensions,
            surface(possible_ids),
            surface(None),
        );
        let raised = (11..64).any(|y| with_hint.block(0, y, 0) == STONE);
        assert_eq!(raised, expect_pillar, "biome={biome}, numbered={numbered}");
    }
}

struct RegionSurface<'a> {
    region: &'a crate::worldgen::biome_chunk::BiomeRegion<u32>,
    possible_ids: Option<Vec<u64>>,
}
impl MaterialSurfaceQueries for RegionSurface<'_> {
    fn possible_biome_ids(&self) -> Option<&[u64]> {
        self.possible_ids.as_deref()
    }
    fn biome_index(&self, name: &str) -> Option<Option<u32>> {
        Some(match name {
            "minecraft:plains" => Some(0),
            "minecraft:eroded_badlands" => Some(1),
            "minecraft:desert" => Some(2),
            _ => None,
        })
    }
    fn biome(&mut self, pos: BlockPos) -> Result<Option<Arc<str>>, MaterialRuleError> {
        let id = *self
            .region
            .biome(pos)
            .map_err(|_| MaterialRuleError::MissingBiome)?;
        let name = match id {
            0 => "minecraft:plains",
            1 => "minecraft:eroded_badlands",
            2 => "minecraft:desert",
            _ => return Ok(None),
        };
        Ok(Some(Arc::from(name)))
    }
    fn biome_id(&mut self, pos: BlockPos) -> Result<Option<u32>, MaterialRuleError> {
        Ok(Some(
            *self
                .region
                .biome(pos)
                .map_err(|_| MaterialRuleError::MissingBiome)?,
        ))
    }
    fn surface_depth(&mut self, _: i32, _: i32) -> i32 {
        0
    }
    fn surface_secondary(&mut self, _: i32, _: i32) -> f64 {
        0.0
    }
}

#[test]
fn badlands_border_chunk_with_region_bitset_matches_unconditional_path() {
    use crate::worldgen::biome_chunk::{BiomeChunk, BiomeRegion};
    use horizon_core::biome::obfuscate_seed;

    let registry = registry();
    let root = LegacyRandom::new(99).fork_positional();
    let extensions = test_extensions(root);

    // Center chunk (0, 0) is entirely plains; surrounding neighbor chunks
    // hold either eroded_badlands (id 1) or desert (id 2). Voronoi biome
    // zoom bleeds neighbor biomes across the border of chunk (0, 0), so
    // the 3x3 possible-biome bitset must cover every biome a column can see.
    for (neighbor_id, expect_border_pillars) in [(1u32, true), (2u32, false)] {
        let mut chunks = Vec::with_capacity(9);
        let mut mask = 0u64;
        for dz in -1..=1 {
            for dx in -1..=1 {
                let biome_id = if dx == 0 && dz == 0 { 0 } else { neighbor_id };
                mask |= 1 << biome_id;
                chunks.push(BiomeChunk::new(ChunkPos::new(dx, dz), -64, 128, biome_id).unwrap());
            }
        }
        let region = BiomeRegion::new(chunks, obfuscate_seed(42)).unwrap();

        let surface = |possible_ids| RegionSurface {
            region: &region,
            possible_ids,
        };
        let with_hint = compare_surface_hint(
            &registry,
            root,
            &extensions,
            surface(Some(vec![mask])),
            surface(None),
        );

        let mut saw_pillar = false;
        let mut saw_plain = false;
        for lx in 0..16 {
            for lz in 0..16 {
                if (11..64).any(|y| with_hint.block(lx, y, lz) == STONE) {
                    saw_pillar = true;
                } else {
                    saw_plain = true;
                }
            }
        }
        assert_eq!(
            saw_pillar, expect_border_pillars,
            "neighbor_id={neighbor_id}"
        );
        assert!(
            saw_plain,
            "expected interior plains columns without pillars (neighbor_id={neighbor_id})"
        );
    }
}

/// A shelf with a cave, a fluid pocket, and two ore layers. A carved
/// block cuts a solid span but its filtered neighbour stays in place.
#[test]
fn fused_column_respects_surface_veins_gaps_and_carvings() {
    use crate::worldgen::{aquifer::AquiferError, material_condition::MaterialCondition};
    use horizon_core::density::SampleError;

    #[derive(Debug)]
    struct Field(fn(i32) -> f32);
    impl DensitySampler for Field {
        fn sample_value(&self, _: &mut SamplerContext, p: [i32; 3]) -> Result<f32, SampleError> {
            Ok((self.0)(p[1]))
        }
    }
    #[derive(Clone, Copy, PartialEq)]
    enum Fault {
        None,
        /// An error at the last column's pocket.
        Error,
        /// A block the registry doesn't have, where a carver was.
        Unknown,
    }
    struct Pockets(Fault);
    impl TerrainAquifer for Pockets {
        fn air_above_y(&self) -> Option<i32> {
            Some(0)
        }
        fn compute_substance(
            &mut self,
            _: &mut SamplerContext,
            p: [i32; 3],
            _: f64,
        ) -> Result<Option<BlockStateId>, AquiferError> {
            if self.0 == Fault::Error && p == [15, -42, 15] {
                return Err(SampleError::ZeroGradientPeriod.into());
            }
            if self.0 == Fault::Unknown && p == [2, -26, 3] {
                return Ok(Some(BlockStateId(9999)));
            }
            Ok(Some(if p[1] < -35 { WATER } else { AIR }))
        }
        fn should_schedule_fluid_update(&self) -> bool {
            true
        }
    }

    const AIR: BlockStateId = BlockStateId(0);
    const WATER: BlockStateId = BlockStateId(3);
    const DIRT: BlockStateId = BlockStateId(4);
    const ORE: BlockStateId = BlockStateId(7);
    let registry = registry();
    let blocks = CarvingBlocks::from_registry(&registry, &Default::default()).unwrap();
    let mut mask = CarvingMask::new(-64, 63).unwrap();
    for y in [-26, -25] {
        mask.carve(2, y, 3).unwrap();
    }
    let root = LegacyRandom::new(99).fork_positional();
    let rule = MaterialRule::Sequence(vec![
        MaterialRule::Condition {
            if_true: MaterialCondition::AbovePreliminarySurface,
            then_run: Box::new(MaterialRule::Block(DIRT)),
        },
        MaterialRule::OreVein {
            ore: ORE,
            raw_ore: ORE,
            filler: ORE,
            raw_ore_chance: 0.,
            density: Arc::new(Field(|y| match y {
                -11 => 1.,
                -32 => f32::NAN,
                _ => -1.,
            })),
            richness: Arc::new(ZeroDensity),
            filler_gap: Arc::new(ZeroDensity),
            positive_y: [-55, 0],
            two_d: [false; 3],
        },
        MaterialRule::Block(STONE),
    ]);
    let mut shared = None;
    for (level, fault) in [
        (0, Fault::None),
        (4, Fault::None),
        (4, Fault::Error),
        (4, Fault::Unknown),
    ] {
        let mut actual = chunk(&registry, -65);
        let mut expected = chunk(&registry, -65);
        let result = build_terrain_fused::<LegacyRandom, _, _>(
            &mut actual,
            &rule,
            &mut shared,
            FusedTerrainInputs {
                generation: WorldGenerationContext::new(-64, 128, 0),
                noise_volume: DensityVolume::new([16, 128, 16], [0, -64, 0], [1; 3]).unwrap(),
                root,
                surface: ExtensionSurface {
                    biome: "minecraft:plains",
                    possible_ids: Some(vec![1]),
                    numbered: true,
                },
                preliminary_surface: Arc::new(Field(if level == 0 { |_| 0. } else { |_| 4. })),
                density_context: &mut SamplerContext::default(),
                rows: 128,
            },
            &test_extensions(root),
            WATER,
            &Field(|y| {
                if y > 22 || matches!(y, -19 | -42) {
                    -1.
                } else {
                    1.
                }
            }),
            &mut Pockets(fault),
            &mask,
            &blocks,
            |p| p[1] != -25,
        );
        assert_eq!(result.is_err(), fault != Fault::None);
        if result.is_err() {
            // Neither blocks nor the updates of blocks that were never written.
            assert_same(&actual, &expected);
            continue;
        }
        for x in 0..16 {
            for z in 0..16 {
                for y in (-64..=22).rev() {
                    let block = match y {
                        -42 => WATER,
                        -19 => continue,
                        -26 if x == 2 && z == 3 => continue,
                        -32 | -11 => ORE,
                        _ if y >= level - 8 => DIRT,
                        _ => STONE,
                    };
                    expected.set_block_raw(x, y, z, block).unwrap();
                    if block == WATER {
                        expected.mark_postprocessing(x, y, z);
                    }
                }
            }
        }
        assert_same(&actual, &expected);
    }
}
