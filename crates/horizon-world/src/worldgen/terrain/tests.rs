use super::*;
use crate::worldgen::aquifer::FluidPicker;
use horizon_core::density::ConstantSampler;
use horizon_core::nbt::Tag;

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
    fn heightmap_state(&self, id: BlockStateId) -> Self::State {
        State(id.0)
    }
}
#[derive(Debug)]
struct TestPicker;
impl FluidPicker for TestPicker {
    fn compute(&self, _: [i32; 3]) -> crate::worldgen::aquifer::FluidStatus {
        crate::worldgen::aquifer::FluidStatus {
            level: -64,
            state: BlockStateId(3),
        }
    }
}

fn test_registry() -> BlockRegistry {
    BlockRegistry::from_nbt(&Tag::compound([
        ("DataVersion", Tag::Int(crate::DATA_VERSION)),
        (
            "states",
            Tag::List(vec![
                Tag::compound([("id", Tag::String("minecraft:air".into()))]),
                Tag::compound([("id", Tag::String("minecraft:void_air".into()))]),
                Tag::compound([("id", Tag::String("minecraft:stone".into()))]),
                Tag::compound([("id", Tag::String("minecraft:water".into()))]),
            ]),
        ),
        (
            "defaults",
            Tag::compound([
                ("minecraft:air", Tag::Int(0)),
                ("minecraft:void_air", Tag::Int(1)),
                ("minecraft:stone", Tag::Int(2)),
                ("minecraft:water", Tag::Int(3)),
            ]),
        ),
    ]))
    .unwrap()
}

/// A chunk standing in for an alias of itself moves with its scheduled ticks, and back.
#[test]
fn a_chunk_shifted_to_an_alias_takes_its_ticks_along() {
    use horizon_core::position::BlockPos;
    use horizon_core::ticks::{ScheduledTick, TickPriority, TickTypeId};
    let registry = test_registry();
    let mut chunk =
        TerrainChunk::new(ChunkPos::new(2, -1), -64, 384, &registry, Properties).unwrap();
    let tick = |x, z| ScheduledTick {
        kind: TickTypeId(1),
        pos: BlockPos::new(x, 70, z),
        trigger_tick: 0,
        priority: TickPriority::Normal,
        sub_tick_order: 0,
    };
    chunk.block_ticks_mut().schedule(tick(37, -9));
    chunk.fluid_ticks_mut().schedule(tick(40, -3));
    chunk.shift_chunks([64, -1]);
    assert_eq!(chunk.position(), ChunkPos::new(66, -2));
    let at = |t: &ProtoChunkTicks| t.scheduled_ticks()[0].pos;
    assert_eq!(
        at(chunk.block_ticks()),
        BlockPos::new(37 + 1024, 70, -9 - 16)
    );
    assert_eq!(
        at(chunk.fluid_ticks()),
        BlockPos::new(40 + 1024, 70, -3 - 16)
    );
    assert!(
        chunk
            .block_ticks()
            .has_scheduled(BlockPos::new(37 + 1024, 70, -25), TickTypeId(1))
    );
    chunk.shift_chunks([-64, 1]);
    assert_eq!(chunk.position(), ChunkPos::new(2, -1));
    assert_eq!(at(chunk.block_ticks()), BlockPos::new(37, 70, -9));
}

/// `replace_run` leaves the palettes, words and non-air counts one
/// `set_block_raw` per block leaves, across section borders, in uniform
/// sections, and where a run takes a state's last blocks or fills a section.
#[test]
fn replace_run_matches_single_writes() {
    let registry = test_registry();
    let chunk = || TerrainChunk::new(ChunkPos::new(0, 0), -64, 48, &registry, Properties);
    let (mut runs, mut single) = (chunk().unwrap(), chunk().unwrap());
    let mut seed = 0x2545_f491_4f6c_dd1d_u64;
    let mut next = move |bound: u64| {
        seed ^= seed << 13;
        seed ^= seed >> 7;
        seed ^= seed << 17;
        ((seed >> 32) % bound) as i32
    };
    let (mut long, mut crossing) = (0, 0);
    for round in 0..6_000 {
        // Every third stretch fills the whole chunk with one state, column
        // by column, so sections become uniform again.
        let whole = round / 256 % 3 == 2;
        let (x, z) = match whole {
            true => (round & 15, round >> 4 & 15),
            false => (next(16), next(16)),
        };
        let id = if whole { round / 256 % 4 } else { next(4) };
        let state = BlockStateId(id as u32);
        let mut y = if whole { -64 } else { next(48) - 64 };
        let end = match whole {
            true => -16,
            false => y + 1 + next((-16 - y) as u64),
        };
        while y < end {
            let index = |y: i32| (((y + 64) >> 4) as usize, local_index(x, y, z));
            let held = |y: i32| {
                let (section, index) = index(y);
                single.section(section).unwrap().state(index)
            };
            let old = held(y);
            let len = (y..end).take_while(|&y| held(y) == old).count() as i32;
            runs.replace_run([x, y, z], len, old, state).unwrap();
            for y in y..y + len {
                single.set_block_raw(x, y, z, state).unwrap();
            }
            long += usize::from(len > 1);
            crossing += usize::from(y >> 4 != (y + len - 1) >> 4);
            y += len;
        }
        assert_eq!(runs.blocks.non_air, single.blocks.non_air, "round {round}");
        for section in [0, 1, 2] {
            let (a, b) = (
                runs.section(section).unwrap(),
                single.section(section).unwrap(),
            );
            if whole && round & 255 == 255 {
                assert_eq!(a.uniform_state(), Some(state), "round {round}");
            }
            assert_eq!(a.to_nbt().unwrap(), b.to_nbt().unwrap(), "round {round}");
        }
    }
    assert!(long > 1_000 && crossing > 200, "{long} {crossing}");
    let stone = BlockStateId(2);
    let past_the_top = runs.replace_run([0, -17, 0], 2, stone, stone);
    assert!(past_the_top.is_err());
}

/// `packed_section` holds the states `section_states` reads: in an untouched section, one
/// with only other kinds of air, a mixed one with a slot no longer used, and a full one.
#[test]
fn packed_section_holds_what_section_states_reads() {
    let registry = test_registry();
    let mut chunk =
        TerrainChunk::new(ChunkPos::new(0, 0), -64, 384, &registry, Properties).unwrap();
    chunk.set_block_raw(3, -48, 5, BlockStateId(1)).unwrap();
    for (x, y, z, state) in [(0, -32, 0, 3), (7, -25, 9, 2), (15, -17, 15, 1)] {
        chunk.set_block_raw(x, y, z, BlockStateId(state)).unwrap();
    }
    chunk.set_block_raw(0, -32, 0, BlockStateId(0)).unwrap();
    for i in 0..4096 {
        chunk
            .set_block_raw(i & 15, -16 + (i >> 8), i >> 4 & 15, BlockStateId(2))
            .unwrap();
    }
    let mut indexed = 0;
    for y in (-64..320).step_by(16) {
        let mut expected = [0; 4096];
        assert!(chunk.section_states(y, &mut expected));
        let states: Vec<u32> = match chunk.packed_section(y).unwrap() {
            PackedSection::Uniform(state) => vec![state.0; 4096],
            PackedSection::U4 { words, states } => {
                indexed += 1;
                (0..4096)
                    .map(|i| states[(words[i / 16] >> (i % 16 * 4) & 15) as usize].0)
                    .collect()
            }
        };
        assert_eq!(states, expected, "section at {y}");
    }
    assert!(indexed > 0);
    for y in [-65, -63, 320] {
        assert!(chunk.packed_section(y).is_none(), "{y}");
    }
}

#[test]
fn fill_noise_poisoned_scratch_does_not_leak() {
    let registry = test_registry();
    let volume = DensityVolume::new([16, 384, 16], [0, -64, 0], [1, 1, 1]).unwrap();
    let sampler = ConstantSampler(1.0);
    let mut context = SamplerContext::sparse();

    let mut chunk_clean =
        TerrainChunk::new(ChunkPos::new(0, 0), -64, 384, &registry, Properties).unwrap();
    let mut aquifer_clean = DisabledAquifer::new(TestPicker, BlockStateId(0));
    fill_noise(
        &mut chunk_clean,
        volume,
        &sampler,
        &mut context,
        &mut aquifer_clean,
        BlockStateId(2),
    )
    .unwrap();

    // Deliberately poison the thread-local scratch buffers
    SCRATCH_DENSITY.with_borrow_mut(|scratch| {
        scratch.density.fill(f32::NAN);
        scratch.gt_bits.fill(u64::MAX);
        scratch.le_bits.fill(u64::MAX);
    });

    let mut chunk_poisoned =
        TerrainChunk::new(ChunkPos::new(0, 0), -64, 384, &registry, Properties).unwrap();
    let mut aquifer_poisoned = DisabledAquifer::new(TestPicker, BlockStateId(0));
    fill_noise(
        &mut chunk_poisoned,
        volume,
        &sampler,
        &mut context,
        &mut aquifer_poisoned,
        BlockStateId(2),
    )
    .unwrap();

    for (sec1, sec2) in chunk_clean
        .blocks
        .sections
        .iter()
        .zip(&chunk_poisoned.blocks.sections)
    {
        for idx in 0..4096 {
            assert_eq!(sec1.get(idx).unwrap(), sec2.get(idx).unwrap());
        }
    }
    for (h1, h2) in chunk_clean
        .heightmaps
        .iter()
        .zip(&chunk_poisoned.heightmaps)
    {
        assert_eq!(
            h1.as_ref().map(|m| m.raw_data()),
            h2.as_ref().map(|m| m.raw_data())
        );
    }
}

#[test]
fn prime_heightmaps_copies_wg_twins_before_terrain() {
    let registry = test_registry();
    let stone = BlockStateId(2);
    let water = BlockStateId(3);
    let air = BlockStateId(0);
    let mut copied =
        TerrainChunk::new(ChunkPos::new(0, 0), -32, 64, &registry, Properties).unwrap();
    let mut scanned =
        TerrainChunk::new(ChunkPos::new(0, 0), -32, 64, &registry, Properties).unwrap();
    let mut stale = TerrainChunk::new(ChunkPos::new(0, 0), -32, 64, &registry, Properties).unwrap();
    for chunk in [&mut copied, &mut scanned, &mut stale] {
        chunk.set_generation_stage(PreLightChunkStage::Biomes);
        // Stone floor to y=-10 everywhere.
        for z in 0..16 {
            for x in 0..16 {
                for y in -32..=-10 {
                    chunk.set_block_worldgen(x, y, z, stone).unwrap();
                }
            }
        }
        // (0,0): stone to y=0. (1,0): water at -9..=-8 over the floor.
        // (2,0): stone to y=4 then the top removed. (3,0): floor removed.
        for y in -9..=0 {
            chunk.set_block_worldgen(0, y, 0, stone).unwrap();
        }
        for y in -9..=-8 {
            chunk.set_block_worldgen(1, y, 0, water).unwrap();
        }
        for y in -9..=4 {
            chunk.set_block_worldgen(2, y, 0, stone).unwrap();
        }
        chunk.set_block_worldgen(2, 4, 0, air).unwrap();
        for y in -32..=-10 {
            chunk.set_block_worldgen(3, y, 0, air).unwrap();
        }
    }
    const FINALS: [HeightmapType; 4] = [
        HeightmapType::WorldSurface,
        HeightmapType::OceanFloor,
        HeightmapType::MotionBlocking,
        HeightmapType::MotionBlockingNoLeaves,
    ];
    copied.prime_heightmaps(&FINALS).unwrap();
    // Advancing past Terrain makes the same prime scan instead of copying.
    scanned.set_generation_stage(PreLightChunkStage::Terrain);
    scanned.prime_heightmaps(&FINALS).unwrap();
    for kind in FINALS {
        assert_eq!(
            copied.heightmap(kind).unwrap().raw_data(),
            scanned.heightmap(kind).unwrap().raw_data(),
            "{kind:?}"
        );
    }
    assert_eq!(
        copied
            .heightmap(HeightmapType::WorldSurface)
            .unwrap()
            .raw_data(),
        copied
            .heightmap(HeightmapType::WorldSurfaceWg)
            .unwrap()
            .raw_data()
    );
    assert_eq!(
        copied
            .heightmap(HeightmapType::OceanFloor)
            .unwrap()
            .raw_data(),
        copied
            .heightmap(HeightmapType::OceanFloorWg)
            .unwrap()
            .raw_data()
    );
    let first = |chunk: &TerrainChunk<'_, Properties>, kind: HeightmapType, x: i32, z: i32| {
        chunk
            .heightmap(kind)
            .unwrap()
            .first_available(x, z)
            .unwrap()
    };
    // (0,0) stone to y=0; (1,0) water over a floor topping y=-10;
    // (2,0) stone to y=3 after removing y=4; (3,0) emptied.
    assert_eq!(first(&copied, HeightmapType::WorldSurface, 0, 0), 1);
    assert_eq!(first(&copied, HeightmapType::OceanFloor, 0, 0), 1);
    assert_eq!(first(&copied, HeightmapType::WorldSurface, 1, 0), -7);
    assert_eq!(first(&copied, HeightmapType::OceanFloor, 1, 0), -9);
    assert_eq!(first(&copied, HeightmapType::MotionBlocking, 1, 0), -7);
    assert_eq!(first(&copied, HeightmapType::WorldSurface, 2, 0), 4);
    assert_eq!(first(&copied, HeightmapType::OceanFloor, 2, 0), 4);
    assert_eq!(first(&copied, HeightmapType::WorldSurface, 3, 0), -32);
    assert_eq!(first(&copied, HeightmapType::OceanFloor, 3, 0), -32);
    assert_eq!(first(&copied, HeightmapType::WorldSurface, 4, 1), -9);

    // A final map already present is re-primed by scanning, not copying:
    // a raw write the WG twin never saw is reflected.
    copied.set_block_raw(0, 20, 0, stone).unwrap();
    copied
        .prime_heightmaps(&[HeightmapType::WorldSurface])
        .unwrap();
    assert_eq!(first(&copied, HeightmapType::WorldSurface, 0, 0), 21);
    assert_eq!(first(&copied, HeightmapType::WorldSurfaceWg, 0, 0), 1);

    // At Terrain the WG twins are stale and must not be copied.
    stale.set_generation_stage(PreLightChunkStage::Terrain);
    stale.set_block_raw(0, 20, 0, stone).unwrap();
    stale.set_block_raw(3, 10, 0, stone).unwrap();
    stale
        .prime_heightmaps(&[HeightmapType::WorldSurface, HeightmapType::OceanFloor])
        .unwrap();
    assert_eq!(first(&stale, HeightmapType::WorldSurface, 0, 0), 21);
    assert_eq!(first(&stale, HeightmapType::OceanFloor, 0, 0), 21);
    assert_eq!(first(&stale, HeightmapType::WorldSurface, 3, 0), 11);
    assert_eq!(first(&stale, HeightmapType::WorldSurfaceWg, 0, 0), 1);
}

#[test]
fn fill_noise_heightmap_matches_top_down_surface() {
    let registry = test_registry();
    let volume = DensityVolume::new([16, 384, 16], [0, -64, 0], [1, 1, 1]).unwrap();
    let sampler = ConstantSampler(1.0);
    let mut context = SamplerContext::sparse();

    let mut chunk =
        TerrainChunk::new(ChunkPos::new(0, 0), -64, 384, &registry, Properties).unwrap();
    let mut aquifer = DisabledAquifer::new(TestPicker, BlockStateId(0));
    fill_noise(
        &mut chunk,
        volume,
        &sampler,
        &mut context,
        &mut aquifer,
        BlockStateId(2),
    )
    .unwrap();

    let ocean_floor = chunk.heightmaps[HeightmapType::OceanFloorWg as usize]
        .as_ref()
        .unwrap();
    let world_surface = chunk.heightmaps[HeightmapType::WorldSurfaceWg as usize]
        .as_ref()
        .unwrap();
    for z in 0..16 {
        for x in 0..16 {
            assert_eq!(ocean_floor.first_available(x, z).unwrap(), 320);
            assert_eq!(world_surface.first_available(x, z).unwrap(), 320);
        }
    }
}

/// Vanilla primes the `*_WG` heightmaps lazily, on the first decoration
/// query, over the blocks present then (ChunkAccess.getHeightmap), so a
/// block written during decoration before that query raises the map.
/// Dropping the maps at the terrain stage boundary gives that snapshot:
/// a re-prime after a later write sees the write, a stale primed map
/// does not.
#[test]
fn dropped_wg_heightmap_reprimes_from_current_blocks() {
    let registry = test_registry();
    let mut chunk =
        TerrainChunk::new(ChunkPos::new(0, 0), -64, 384, &registry, Properties).unwrap();
    chunk.set_block_raw(3, 10, 3, BlockStateId(2)).unwrap();
    chunk
        .prime_heightmaps(&[HeightmapType::WorldSurfaceWg, HeightmapType::MotionBlocking])
        .unwrap();
    assert_eq!(
        chunk
            .heightmap(HeightmapType::WorldSurfaceWg)
            .unwrap()
            .first_available(3, 3)
            .unwrap(),
        11
    );
    chunk.set_block_raw(3, 20, 3, BlockStateId(2)).unwrap();
    // The primed map is a snapshot: the later write is invisible to it.
    assert_eq!(
        chunk
            .heightmap(HeightmapType::WorldSurfaceWg)
            .unwrap()
            .first_available(3, 3)
            .unwrap(),
        11
    );
    chunk.drop_heightmaps(&[HeightmapType::WorldSurfaceWg]);
    assert!(chunk.heightmap(HeightmapType::WorldSurfaceWg).is_none());
    assert!(chunk.heightmap(HeightmapType::MotionBlocking).is_some());
    chunk
        .prime_heightmaps(&[HeightmapType::WorldSurfaceWg])
        .unwrap();
    assert_eq!(
        chunk
            .heightmap(HeightmapType::WorldSurfaceWg)
            .unwrap()
            .first_available(3, 3)
            .unwrap(),
        21
    );
}

#[test]
#[ignore = "benchmark"]
fn benchmark_fill_noise() {
    use std::time::Instant;
    let registry = test_registry();

    let volume = DensityVolume::new([16, 384, 16], [0, -64, 0], [1, 1, 1]).unwrap();
    let sampler = ConstantSampler(1.0);
    let mut context = SamplerContext::sparse();

    let iters = 50;
    let start = Instant::now();
    for _ in 0..iters {
        let mut chunk =
            TerrainChunk::new(ChunkPos::new(0, 0), -64, 384, &registry, Properties).unwrap();
        let mut aquifer = DisabledAquifer::new(TestPicker, BlockStateId(0));
        fill_noise(
            &mut chunk,
            volume,
            &sampler,
            &mut context,
            &mut aquifer,
            BlockStateId(2),
        )
        .unwrap();
    }
    let elapsed = start.elapsed();
    println!(
        "benchmark_fill_noise ({} chunks, 384 height): {:?} total, {:.2} ms/chunk",
        iters,
        elapsed,
        elapsed.as_secs_f64() * 1000.0 / iters as f64
    );
}

#[test]
fn release_scratch_inside_fill_noise_callback_does_not_panic() {
    struct ReleasingAquifer {
        released: usize,
    }
    impl TerrainAquifer for ReleasingAquifer {
        fn compute_substance(
            &mut self,
            _: &mut SamplerContext,
            _: [i32; 3],
            _: f64,
        ) -> Result<Option<BlockStateId>, AquiferError> {
            release_scratch();
            self.released += 1;
            Ok(None)
        }
        fn should_schedule_fluid_update(&self) -> bool {
            false
        }
    }

    let registry = test_registry();
    let volume = DensityVolume::new([16, 16, 16], [0, 0, 0], [1, 1, 1]).unwrap();
    let sampler = ConstantSampler(-1.0);
    let mut context = SamplerContext::sparse();
    let mut chunk = TerrainChunk::new(ChunkPos::new(0, 0), 0, 16, &registry, Properties).unwrap();
    let mut aquifer = ReleasingAquifer { released: 0 };
    fill_noise(
        &mut chunk,
        volume,
        &sampler,
        &mut context,
        &mut aquifer,
        BlockStateId(2),
    )
    .unwrap();
    assert!(aquifer.released > 0);
    // Once fill_noise finishes, a subsequent release_scratch drops the retained buffers.
    release_scratch();
    let cap_after = SCRATCH_DENSITY.with_borrow(|scratch| {
        scratch.density.capacity() + scratch.gt_bits.capacity() + scratch.le_bits.capacity()
    });
    assert_eq!(cap_after, 0);
}

#[test]
fn terrain_blocks_dead_palette_slot_heightmap_prime_matches_scalar() {
    let registry = test_registry();
    let mut chunk = TerrainChunk::new(ChunkPos::new(0, 0), 0, 32, &registry, Properties).unwrap();
    // Populate lower section with stone at y=3 and upper section with a temporary opaque block
    // at (2, 20, 3) plus a non-air water block at (5, 18, 6), then erase the stone at (2, 20, 3)
    // back to air so the upper section keeps a dead (`count == 0`) opaque palette slot.
    chunk.set_block_raw(2, 3, 3, BlockStateId(2)).unwrap();
    chunk.set_block_raw(5, 3, 6, BlockStateId(2)).unwrap();
    chunk.set_block_raw(2, 20, 3, BlockStateId(2)).unwrap();
    chunk.set_block_raw(5, 18, 6, BlockStateId(3)).unwrap();
    chunk.set_block_raw(2, 20, 3, BlockStateId(0)).unwrap();

    // Confirm `section_palette_ids` maps the dead slot to air and every ISA matches block-by-block.
    let mut expected = HeightmapType::ALL.map(|k| Heightmap::new(k, 0, 32).unwrap());
    for map in &mut expected {
        for x in 0..16 {
            for z in 0..16 {
                for y in (0..32).rev() {
                    let s = chunk.blocks.block_state(x, y, z);
                    if !s.is_air_block() && map.kind().is_opaque(s) {
                        map.update(&chunk.blocks, x, y, z, s).unwrap();
                        break;
                    }
                }
            }
        }
    }

    for isa in horizon_simd::Isa::supported_list() {
        let mut got = HeightmapType::ALL.map(|k| Heightmap::new(k, 0, 32).unwrap());
        let mut refs: Vec<&mut Heightmap> = got.iter_mut().collect();
        Heightmap::prime_with_isa(&chunk.blocks, &mut refs, isa).unwrap();
        assert_eq!(
            got, expected,
            "TerrainBlocks prime_with_isa mismatch on {isa:?} with dead palette slot"
        );
    }
}

#[test]
fn fill_air_section_matches_single_writes() {
    let registry = test_registry();
    let chunk =
        || TerrainChunk::new(ChunkPos::new(2, -1), -64, 384, &registry, Properties).unwrap();
    let kinds = HeightmapType::ALL;
    // Air alone, the other air alone, one solid state, and mixes of them.
    for (what, pattern) in [
        ("air", vec![0u32]),
        ("void air", vec![1]),
        ("stone", vec![2]),
        ("airs", vec![0, 1, 1]),
        ("no air", vec![2, 3]),
        ("mixed", vec![2, 0, 3, 1, 2]),
    ] {
        let states: [u32; 4096] = std::array::from_fn(|i| pattern[(i / 3) % pattern.len()]);
        let (mut filled, mut written) = (chunk(), chunk());
        for y in [-64, 0, 304] {
            assert!(filled.fill_air_section(y, &states), "{what} at {y}");
            for (i, &state) in states.iter().enumerate() {
                let i = i as i32;
                written
                    .set_block_raw(
                        32 + (i & 15),
                        y + (i >> 8),
                        -16 + (i >> 4 & 15),
                        BlockStateId(state),
                    )
                    .unwrap();
            }
        }
        assert_eq!(filled.blocks.non_air, written.blocks.non_air, "{what}");
        for (a, b) in filled.blocks.sections.iter().zip(&written.blocks.sections) {
            assert_eq!(a.to_nbt().unwrap(), b.to_nbt().unwrap(), "{what}");
        }
        filled.prime_heightmaps(&kinds).unwrap();
        written.prime_heightmaps(&kinds).unwrap();
        for kind in kinds {
            assert_eq!(
                filled.heightmap(kind).unwrap().raw_data(),
                written.heightmap(kind).unwrap().raw_data(),
                "{what}: {kind:?}"
            );
        }
    }
    // Not over blocks, off a section's start, outside the chunk, or for an unknown state.
    let mut taken = chunk();
    taken.set_block_raw(32, 5, -16, BlockStateId(2)).unwrap();
    assert!(!taken.fill_air_section(0, &[2; 4096]));
    assert!(!chunk().fill_air_section(8, &[2; 4096]));
    assert!(!taken.fill_air_section(320, &[2; 4096]));
    assert!(!taken.fill_air_section(16, &[4; 4096]));
    assert_eq!(taken.block(32, 16, -16), BlockStateId(0));
}
