use super::*;
use crate::chunk::Chunk;
use horizon_core::geometry::Aabb;
use horizon_world::registry::BlockRegistry;
use std::{
    collections::HashSet,
    sync::{
        Arc,
        atomic::{AtomicUsize, Ordering},
    },
};

struct MiniRayWorld<'a> {
    world: &'a World,
    shapes: Vec<VoxelShape>,
}

impl RayWorld for MiniRayWorld<'_> {
    type Error = io::Error;
    type Block = BlockStateId;
    type Fluid = ();

    fn block_state(&mut self, p: BlockPos) -> io::Result<BlockStateId> {
        if !(self.world.bottom_y()..self.world.top_y()).contains(&p.y)
            || !self.world.chunks.contains_key(&(p.x >> 4, p.z >> 4))
        {
            return Err(io::Error::other("ray entered an unloaded block"));
        }
        Ok(self.world.block(p.x, p.y, p.z))
    }

    fn fluid_state(&mut self, _: BlockPos) -> io::Result<()> {
        Ok(())
    }

    fn block_shape(
        &mut self,
        state: BlockStateId,
        _: BlockPos,
        _: RayBlockMode,
    ) -> io::Result<VoxelShape> {
        Ok(self.shapes[state.0 as usize].clone())
    }

    fn interaction_shape(&mut self, _: BlockStateId, _: BlockPos) -> io::Result<VoxelShape> {
        Ok(VoxelShape::empty())
    }

    fn fluid_is_source(&mut self, _: ()) -> io::Result<bool> {
        Ok(false)
    }

    fn fluid_is_empty(&mut self, _: ()) -> io::Result<bool> {
        Ok(true)
    }

    fn fluid_is_water(&mut self, _: ()) -> io::Result<bool> {
        Ok(false)
    }

    fn fluid_shape(&mut self, _: (), _: BlockPos) -> io::Result<VoxelShape> {
        Ok(VoxelShape::empty())
    }
}

struct CountingFluids<'a> {
    inner: FluidClip<'a>,
    lookups: &'a AtomicUsize,
}

impl FluidRayProvider for CountingFluids<'_> {
    type Error = io::Error;

    fn fluid_state(&mut self, block: BlockStateId) -> io::Result<FluidState> {
        self.lookups.fetch_add(1, Ordering::Relaxed);
        self.inner.fluid_state(block)
    }

    fn fluid_is_water(&mut self, state: FluidState) -> io::Result<bool> {
        self.lookups.fetch_add(1, Ordering::Relaxed);
        self.inner.fluid_is_water(state)
    }

    fn fluid_shape(&mut self, state: FluidState, pos: BlockPos) -> io::Result<VoxelShape> {
        self.lookups.fetch_add(1, Ordering::Relaxed);
        self.inner.fluid_shape(state, pos)
    }
}

#[test]
fn fluid_clip_matrix_matches_vanilla_modes_shapes_and_ties() {
    let facts_json = br#"{
            "defaults": {
                "minecraft:air": 0,
                "minecraft:stone": 1,
                "minecraft:water": 2,
                "minecraft:lava": 5,
                "minecraft:oak_slab": 7
            },
            "states": [
                ["air", true, false, "", "minecraft:air"],
                ["stone", false, false, "", "minecraft:stone"],
                ["water0", false, false, "", {"id": "minecraft:water", "properties": {"level": "0"}}],
                ["water4", false, false, "", {"id": "minecraft:water", "properties": {"level": "4"}}],
                ["water8", false, false, "", {"id": "minecraft:water", "properties": {"level": "8"}}],
                ["lava0", false, false, "", {"id": "minecraft:lava", "properties": {"level": "0"}}],
                ["lava4", false, false, "", {"id": "minecraft:lava", "properties": {"level": "4"}}],
                ["slab_bot", false, false, "", {"id": "minecraft:oak_slab", "properties": {"type": "bottom", "waterlogged": "true"}}],
                ["slab_top", false, false, "", {"id": "minecraft:oak_slab", "properties": {"type": "top", "waterlogged": "true"}}]
            ]
        }"#;
    let registry = BlockRegistry::from_facts_json(facts_json.as_slice()).unwrap();
    let fluid_table = FluidStateTable::new(&registry).unwrap();
    let (air, stone, water_src, water_flow, water_fall, lava_src, lava_flow, slab_bot, slab_top) = (
        BlockStateId(0),
        BlockStateId(1),
        BlockStateId(2),
        BlockStateId(3),
        BlockStateId(4),
        BlockStateId(5),
        BlockStateId(6),
        BlockStateId(7),
        BlockStateId(8),
    );
    let shapes = vec![
        VoxelShape::empty(),
        VoxelShape::block(),
        VoxelShape::empty(),
        VoxelShape::empty(),
        VoxelShape::empty(),
        VoxelShape::empty(),
        VoxelShape::empty(),
        VoxelShape::from_box(Aabb::new(Vec3::ZERO, Vec3::new(1.0, 0.5, 1.0))).unwrap(),
        VoxelShape::from_box(Aabb::new(
            Vec3::new(0.0, 0.5, 0.0),
            Vec3::new(1.0, 1.0, 1.0),
        ))
        .unwrap(),
    ];

    let items: HashSet<String> = [
        "minecraft:water".to_owned(),
        "minecraft:flowing_water".to_owned(),
    ]
    .into_iter()
    .collect();
    let mut water_includes_lava = items.clone();
    water_includes_lava.insert("minecraft:lava".to_owned());

    let mut world = World::new(air, 0);
    world.chunks.insert((0, 0), Arc::new(Chunk::empty(0, 0)));

    let clip = |world: &World,
                tag: &HashSet<String>,
                from: Vec3,
                to: Vec3,
                mode: RayFluidMode|
     -> std::result::Result<RayResult, RayError<io::Error>> {
        let mut rays = MiniRayWorld {
            world,
            shapes: shapes.clone(),
        };
        let cache = Mutex::new(FluidShapeCache::default());
        clip_world_with_fluids(
            &mut rays,
            from,
            to,
            RayBlockMode::Outline,
            mode,
            usize::MAX,
            || FluidClip {
                world,
                fluids: &fluid_table,
                water_tag: Some(tag),
                shapes: &cache,
            },
        )
    };

    // 1. Matrix of fluid states x RayFluidMode (downward ray into y=64).
    let cases: &[(BlockStateId, [bool; 4], f64)] = &[
        // (state, [None, SourceOnly, Any, Water], expected hit y from above)
        (water_src, [false, true, true, true], 64.0 + 8.0 / 9.0),
        (water_flow, [false, false, true, true], 64.0 + 4.0 / 9.0),
        (water_fall, [false, false, true, true], 64.0 + 8.0 / 9.0),
        (lava_src, [false, true, true, false], 64.0 + 8.0 / 9.0),
        (lava_flow, [false, false, true, false], 64.0 + 4.0 / 9.0),
    ];
    let modes = [
        RayFluidMode::None,
        RayFluidMode::SourceOnly,
        RayFluidMode::Any,
        RayFluidMode::Water,
    ];
    let oracle = std::env::var("HORIZON_FLUID_HITS").ok();
    let mut expected = oracle.as_deref().map(|s| s.split(','));
    for &(block, hits, expected_y) in cases {
        world.set(1, 64, 1, block).unwrap();
        for (mode, &should_hit) in modes.iter().zip(hits.iter()) {
            let res = clip(
                &world,
                &items,
                Vec3::new(1.5, 65.5, 1.5),
                Vec3::new(1.5, 63.5, 1.5),
                *mode,
            )
            .unwrap();
            assert_eq!(!res.miss, should_hit, "block={block:?} mode={mode:?}");
            if let Some(hits) = &mut expected {
                let hit = hits.next().unwrap();
                assert_eq!(res.miss, hit == "miss");
                if !res.miss {
                    assert!((res.hit.location.y - hit.parse::<f64>().unwrap()).abs() < 1e-7);
                }
            }
            if should_hit {
                assert_eq!(res.hit.block, BlockPos::new(1, 64, 1));
                assert_eq!(res.hit.direction, Direction::Up);
                assert!(
                    (res.hit.location.y - expected_y).abs() < 1e-5,
                    "block={block:?} mode={mode:?} got {} want {expected_y}",
                    res.hit.location.y
                );
            }
        }
    }

    // 2. Custom `minecraft:water` fluid tag containing lava stops a `Water` ray.
    world.set(1, 64, 1, lava_src).unwrap();
    let tagged_lava = clip(
        &world,
        &water_includes_lava,
        Vec3::new(1.5, 65.5, 1.5),
        Vec3::new(1.5, 63.5, 1.5),
        RayFluidMode::Water,
    )
    .unwrap();
    assert!(!tagged_lava.miss);
    assert_eq!(tagged_lava.hit.block, BlockPos::new(1, 64, 1));

    // 3. Waterlogged slabs: bottom slab exposes water surface above (8/9) while top slab
    //    has its solid top at 1.0 (block wins over water below); horizontal tie at x=1.0
    //    is won by the solid block (`solid_distance <= liquid_distance`).
    world.set(1, 64, 1, slab_bot).unwrap();
    let hit_water_over_slab = clip(
        &world,
        &items,
        Vec3::new(1.5, 65.5, 1.5),
        Vec3::new(1.5, 64.0, 1.5),
        RayFluidMode::SourceOnly,
    )
    .unwrap();
    assert!(!hit_water_over_slab.miss);
    assert!((hit_water_over_slab.hit.location.y - (64.0 + 8.0 / 9.0)).abs() < 1e-5);

    let hit_slab_only = clip(
        &world,
        &items,
        Vec3::new(1.5, 65.5, 1.5),
        Vec3::new(1.5, 64.0, 1.5),
        RayFluidMode::None,
    )
    .unwrap();
    assert!(!hit_slab_only.miss);
    assert!((hit_slab_only.hit.location.y - 64.5).abs() < 1e-5);

    // Tie at x=1.0, y=64.25: both bottom slab and its water hit at x=1.0; solid wins.
    let tie_hit = clip(
        &world,
        &items,
        Vec3::new(0.5, 64.25, 1.5),
        Vec3::new(1.5, 64.25, 1.5),
        RayFluidMode::Any,
    )
    .unwrap();
    assert!(!tie_hit.miss);
    assert_eq!(tie_hit.hit.direction, Direction::West);
    assert!((tie_hit.hit.location.x - 1.0).abs() < 1e-6);

    // Waterlogged top slab: ray from below hits water at y=64.0 (before slab at 64.5);
    // ray from above hits solid top at y=65.0 (ahead of water at 64 + 8/9).
    world.set(1, 64, 1, slab_top).unwrap();
    let from_below = clip(
        &world,
        &items,
        Vec3::new(1.5, 63.5, 1.5),
        Vec3::new(1.5, 65.5, 1.5),
        RayFluidMode::Water,
    )
    .unwrap();
    assert!(!from_below.miss);
    assert_eq!(from_below.hit.direction, Direction::Down);
    assert!((from_below.hit.location.y - 64.0).abs() < 1e-6);

    let from_above = clip(
        &world,
        &items,
        Vec3::new(1.5, 65.5, 1.5),
        Vec3::new(1.5, 63.5, 1.5),
        RayFluidMode::Water,
    )
    .unwrap();
    assert!(!from_above.miss);
    assert_eq!(from_above.hit.direction, Direction::Up);
    assert!((from_above.hit.location.y - 65.0).abs() < 1e-6);

    // 4. Neighbour-dependent height: water under water has full height 1.0.
    world.set(1, 64, 1, water_src).unwrap();
    world.set(1, 65, 1, water_src).unwrap();
    let full_height = clip(
        &world,
        &items,
        Vec3::new(0.5, 64.95, 1.5),
        Vec3::new(1.5, 64.95, 1.5),
        RayFluidMode::Water,
    )
    .unwrap();
    assert!(!full_height.miss);
    assert_eq!(full_height.hit.block, BlockPos::new(1, 64, 1));
    assert_eq!(full_height.hit.direction, Direction::West);

    // Starting inside fluid sets `inside`.
    let inside = clip(
        &world,
        &items,
        Vec3::new(1.5, 64.5, 1.5),
        Vec3::new(1.5, 64.2, 1.5),
        RayFluidMode::Any,
    )
    .unwrap();
    assert!(!inside.miss);
    assert!(inside.hit.inside);

    // 5. Block in front of fluid vs block behind fluid.
    world.set(1, 65, 1, air).unwrap();
    world.set(2, 64, 1, water_src).unwrap();
    world.set(1, 64, 1, stone).unwrap();
    let front = clip(
        &world,
        &items,
        Vec3::new(0.5, 64.5, 1.5),
        Vec3::new(3.5, 64.5, 1.5),
        RayFluidMode::Any,
    )
    .unwrap();
    assert_eq!(front.hit.block, BlockPos::new(1, 64, 1));

    world.set(1, 64, 1, water_src).unwrap();
    world.set(2, 64, 1, stone).unwrap();
    let fluid_first = clip(
        &world,
        &items,
        Vec3::new(0.5, 64.5, 1.5),
        Vec3::new(3.5, 64.5, 1.5),
        RayFluidMode::Any,
    )
    .unwrap();
    assert_eq!(fluid_first.hit.block, BlockPos::new(1, 64, 1));
    let skip_fluid = clip(
        &world,
        &items,
        Vec3::new(0.5, 64.5, 1.5),
        Vec3::new(3.5, 64.5, 1.5),
        RayFluidMode::None,
    )
    .unwrap();
    assert_eq!(skip_fluid.hit.block, BlockPos::new(2, 64, 1));

    // 6. Zero fluid provider builds and zero fluid lookups on RayFluidMode::None.
    let builds = AtomicUsize::new(0);
    let lookups = AtomicUsize::new(0);
    let mut rays = MiniRayWorld {
        world: &world,
        shapes: shapes.clone(),
    };
    let cache = Mutex::new(FluidShapeCache::default());
    let none_res = clip_world_with_fluids(
        &mut rays,
        Vec3::new(0.5, 64.5, 1.5),
        Vec3::new(3.5, 64.5, 1.5),
        RayBlockMode::Outline,
        RayFluidMode::None,
        usize::MAX,
        || {
            builds.fetch_add(1, Ordering::Relaxed);
            CountingFluids {
                inner: FluidClip {
                    world: &world,
                    fluids: &fluid_table,
                    water_tag: Some(&items),
                    shapes: &cache,
                },
                lookups: &lookups,
            }
        },
    )
    .unwrap();
    assert_eq!(none_res.hit.block, BlockPos::new(2, 64, 1));
    assert_eq!(builds.load(Ordering::Relaxed), 0);
    assert_eq!(lookups.load(Ordering::Relaxed), 0);

    // Tag availability affects only WATER, not intrinsic source/empty predicates.
    for (mode, x) in [
        (RayFluidMode::Any, 1),
        (RayFluidMode::SourceOnly, 1),
        (RayFluidMode::Water, 2),
    ] {
        let no_tags = clip_world_with_fluids(
            &mut rays,
            Vec3::new(0.5, 64.5, 1.5),
            Vec3::new(3.5, 64.5, 1.5),
            RayBlockMode::Outline,
            mode,
            usize::MAX,
            || FluidClip {
                world: &world,
                fluids: &fluid_table,
                water_tag: None,
                shapes: &cache,
            },
        )
        .unwrap();
        assert_eq!(no_tags.hit.block, BlockPos::new(x, 64, 1));
    }

    // 7. Unloaded chunk and NaN refusal without loading chunks.
    let chunks_before = world.chunks.len();
    assert!(
        clip(
            &world,
            &items,
            Vec3::new(15.5, 64.5, 1.5),
            Vec3::new(17.5, 64.5, 1.5),
            RayFluidMode::Any,
        )
        .is_err()
    );
    assert!(
        clip(
            &world,
            &items,
            Vec3::new(f64::NAN, 64.5, 1.5),
            Vec3::new(1.5, 64.5, 1.5),
            RayFluidMode::Any,
        )
        .is_err()
    );
    assert_eq!(world.chunks.len(), chunks_before);

    // 8. >4096-cell traversal without a fixed visit limit.
    let mut long_world = World::new(air, 0);
    for cx in 0..=260 {
        long_world
            .chunks
            .insert((cx, 0), Arc::new(Chunk::empty(cx, 0)));
    }
    long_world.set(4120, 64, 1, water_src).unwrap();
    let long_hit = clip(
        &long_world,
        &items,
        Vec3::new(0.5, 64.5, 1.5),
        Vec3::new(4125.5, 64.5, 1.5),
        RayFluidMode::Water,
    )
    .unwrap();
    assert!(!long_hit.miss);
    assert_eq!(long_hit.hit.block, BlockPos::new(4120, 64, 1));
}

#[test]
fn fluid_rays_forwards_clip_height_above_top_y() {
    struct HeightClampedRayWorld<'a> {
        world: &'a World,
        shapes: Vec<VoxelShape>,
    }

    impl RayWorld for HeightClampedRayWorld<'_> {
        type Error = io::Error;
        type Block = BlockStateId;
        type Fluid = ();

        fn clip_height(&self) -> Option<std::ops::Range<i32>> {
            Some(self.world.bottom_y()..self.world.top_y())
        }

        fn block_state(&mut self, p: BlockPos) -> io::Result<BlockStateId> {
            if !self.world.chunks.contains_key(&(p.x >> 4, p.z >> 4)) {
                return Err(io::Error::other("ray entered an unloaded column"));
            }
            if !(self.world.bottom_y()..self.world.top_y()).contains(&p.y) {
                return Ok(self.world.air);
            }
            Ok(self.world.block(p.x, p.y, p.z))
        }

        fn fluid_state(&mut self, _: BlockPos) -> io::Result<()> {
            Ok(())
        }

        fn block_shape(
            &mut self,
            state: BlockStateId,
            _: BlockPos,
            _: RayBlockMode,
        ) -> io::Result<VoxelShape> {
            Ok(self.shapes[state.0 as usize].clone())
        }

        fn interaction_shape(&mut self, _: BlockStateId, _: BlockPos) -> io::Result<VoxelShape> {
            Ok(VoxelShape::empty())
        }

        fn fluid_is_source(&mut self, _: ()) -> io::Result<bool> {
            Ok(false)
        }

        fn fluid_is_empty(&mut self, _: ()) -> io::Result<bool> {
            Ok(true)
        }

        fn fluid_is_water(&mut self, _: ()) -> io::Result<bool> {
            Ok(false)
        }

        fn fluid_shape(&mut self, _: (), _: BlockPos) -> io::Result<VoxelShape> {
            Ok(VoxelShape::empty())
        }
    }

    let facts_json = br#"{
            "defaults": {
                "minecraft:air": 0,
                "minecraft:water": 1
            },
            "states": [
                ["air", true, false, "", "minecraft:air"],
                ["water0", false, false, "", {"id": "minecraft:water", "properties": {"level": "0"}}]
            ]
        }"#;
    let registry = BlockRegistry::from_facts_json(facts_json.as_slice()).unwrap();
    let fluid_table = FluidStateTable::new(&registry).unwrap();
    let (air, water_src) = (BlockStateId(0), BlockStateId(1));
    let shapes = vec![VoxelShape::empty(), VoxelShape::empty()];
    let cache = Mutex::new(FluidShapeCache::default());

    let mut world = World::new(air, 0);
    world.chunks.insert((0, 0), Arc::new(Chunk::empty(0, 0)));
    let top = world.top_y();
    world.set(1, top - 1, 1, water_src).unwrap();

    let mut rays = HeightClampedRayWorld {
        world: &world,
        shapes,
    };
    let make_fluids = || FluidClip {
        world: &world,
        fluids: &fluid_table,
        water_tag: None,
        shapes: &cache,
    };

    // Horizontal ray above top_y in a loaded column returns a miss, not an error.
    let high_y = f64::from(top) + 10.5;
    let miss = clip_world_with_fluids(
        &mut rays,
        Vec3::new(0.5, high_y, 1.5),
        Vec3::new(3.5, high_y, 1.5),
        RayBlockMode::Outline,
        RayFluidMode::Any,
        usize::MAX,
        make_fluids,
    )
    .unwrap();
    assert!(miss.miss);

    // Downward ray from above top_y skips out-of-height air and hits the top fluid cell.
    let hit = clip_world_with_fluids(
        &mut rays,
        Vec3::new(1.5, high_y, 1.5),
        Vec3::new(1.5, f64::from(top - 2) + 0.5, 1.5),
        RayBlockMode::Outline,
        RayFluidMode::Any,
        usize::MAX,
        make_fluids,
    )
    .unwrap();
    assert!(!hit.miss);
    assert_eq!(hit.hit.block, BlockPos::new(1, top - 1, 1));
    assert_eq!(hit.hit.direction, Direction::Up);
}
