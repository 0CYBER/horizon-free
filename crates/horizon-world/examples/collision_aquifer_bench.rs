//! Headless microbenchmark for `block_collision_scan` (borrow vs `Arc::clone` on
//! multi-cell shapes) and `NoiseBasedAquifer::compute_substance` (12-cell closest
//! search + column distance measurement).
//!
//! Prints deterministic FNV-1a hashes of all outputs so `origin/main` and
//! optimized branches (and every `HORIZON_SIMD` backend) can be verified bit-exact.
use horizon_core::{
    density::{DensitySampler, SampleError, SamplerContext},
    geometry::{Aabb, ShapeOp, Vec3, VoxelShape},
    nbt::Tag,
    noise::DensityVolume,
    position::{BlockPos, ChunkPos},
    random::LegacyPositionalRandom,
};
use horizon_world::{
    DATA_VERSION,
    block_collision_scan::{BlockCollisionScan, BlockCollisionWorld, CollisionBlock},
    collision_context::CollisionContext,
    entity_obstruction::EntityIdentity,
    ground_support::find_supporting_block,
    registry::{BlockRegistry, BlockStateId},
    world_movement::{
        EntityMovementWorld, MovementRequest, in_range_of_ground, resolve_world_movement,
    },
    worldgen::aquifer::{
        AquiferSamplers, GlobalFluidPicker, NoiseBasedAquifer, RegistryAquiferBlockStates,
    },
};
use std::{hint::black_box, sync::Arc, time::Instant};

fn fnv_u64(hash: &mut u64, value: u64) {
    for b in value.to_le_bytes() {
        *hash ^= u64::from(b);
        *hash = hash.wrapping_mul(0x0000_0100_0000_01b3);
    }
}

/// Multi-cell stair-like shape (`sizes = [2, 2, 2]`, L-shaped step) stored as
/// `ShapeRepr::Complex(Arc<ShapeIdentity>)`, representative of stairs, walls,
/// fences, and doors that hit `MOVED_NON_FULL`.
fn stair_shape() -> VoxelShape {
    let bottom = VoxelShape::from_box(Aabb::new(Vec3::ZERO, Vec3::new(1.0, 0.5, 1.0))).unwrap();
    let step = VoxelShape::from_box(Aabb::new(
        Vec3::new(0.0, 0.5, 0.5),
        Vec3::new(1.0, 1.0, 1.0),
    ))
    .unwrap();
    bottom.join(&step, ShapeOp::OR).unwrap()
}

/// Multi-cell fence-post + rail shape reaching above y = 1.0 (`large_collision_shape = true`).
fn fence_shape() -> VoxelShape {
    let post = VoxelShape::from_box(Aabb::new(
        Vec3::new(0.375, 0.0, 0.375),
        Vec3::new(0.625, 1.5, 0.625),
    ))
    .unwrap();
    let arm = VoxelShape::from_box(Aabb::new(
        Vec3::new(0.375, 0.0, 0.0),
        Vec3::new(0.625, 1.5, 0.375),
    ))
    .unwrap();
    post.join(&arm, ShapeOp::OR).unwrap()
}

struct BenchCollisionWorld {
    full: VoxelShape,
    stair: VoxelShape,
    fence: VoxelShape,
}

impl BenchCollisionWorld {
    fn new() -> Self {
        Self {
            full: VoxelShape::block(),
            stair: stair_shape(),
            fence: fence_shape(),
        }
    }

    #[inline]
    fn shape_for(&self, state: BlockStateId) -> &VoxelShape {
        match state.0 {
            1 => &self.full,
            2 => &self.stair,
            _ => &self.fence,
        }
    }
}

impl BlockCollisionWorld for BenchCollisionWorld {
    type Error = std::convert::Infallible;
    type Chunk = ();

    fn collision_chunk(&mut self, _: ChunkPos) -> Result<Option<()>, Self::Error> {
        Ok(Some(()))
    }

    fn collision_block(&mut self, _: (), p: BlockPos) -> Result<CollisionBlock, Self::Error> {
        if p.y < 63 {
            return Ok(CollisionBlock {
                state: BlockStateId(1),
                large_collision_shape: false,
                moving_piston: false,
                empty_shape: false,
            });
        }
        if p.y == 63 {
            let is_fence = (p.x.wrapping_add(p.z) & 3) == 0;
            return Ok(CollisionBlock {
                state: BlockStateId(if is_fence { 3 } else { 2 }),
                large_collision_shape: is_fence,
                moving_piston: false,
                empty_shape: false,
            });
        }
        if p.y == 64 && (p.x & 1) == 0 && (p.z & 3) == 1 {
            return Ok(CollisionBlock {
                state: BlockStateId(2),
                large_collision_shape: false,
                moving_piston: false,
                empty_shape: false,
            });
        }
        Ok(CollisionBlock {
            state: BlockStateId(0),
            large_collision_shape: false,
            moving_piston: false,
            empty_shape: true,
        })
    }

    fn is_suffocating(
        &mut self,
        _: (),
        block: CollisionBlock,
        _: BlockPos,
    ) -> Result<bool, Self::Error> {
        Ok(block.state.0 == 1)
    }

    fn context_shape(
        &mut self,
        block: CollisionBlock,
        _: BlockPos,
        _: &CollisionContext<'_>,
    ) -> Result<VoxelShape, Self::Error> {
        Ok(self.shape_for(block.state).clone())
    }

    fn with_context_shape<R>(
        &mut self,
        block: CollisionBlock,
        _: BlockPos,
        _: &CollisionContext<'_>,
        visit: impl FnOnce(&VoxelShape) -> R,
    ) -> Result<R, Self::Error> {
        Ok(visit(self.shape_for(block.state)))
    }

    fn may_reach_out(&mut self, _: (), section_y: i32) -> Result<bool, Self::Error> {
        Ok(section_y == 3)
    }

    fn section_is_empty(&mut self, _: (), section_y: i32) -> Result<bool, Self::Error> {
        Ok(section_y > 4)
    }

    fn missing_chunks_stay_missing(&self) -> bool {
        true
    }
}

impl EntityMovementWorld for BenchCollisionWorld {
    type Error = std::convert::Infallible;

    fn entity_collisions(
        &mut self,
        _: EntityIdentity,
        _: Aabb,
    ) -> Result<Vec<VoxelShape>, Self::Error> {
        Ok(Vec::new())
    }

    fn movement_border(
        &mut self,
        _: EntityIdentity,
        _: Aabb,
    ) -> Result<Option<VoxelShape>, Self::Error> {
        Ok(None)
    }
}

fn bench_collision() {
    let mut world = BenchCollisionWorld::new();
    let ctx = CollisionContext::empty(false);

    // 1. Boundary + Inside boolean presence checks over stairs/fences
    let iters_any = 120_000usize;
    let mut hash_any = 0xcbf2_9ce4_8422_2325u64;
    let t0 = Instant::now();
    for i in 0..iters_any {
        let x = ((i & 31) as f64) * 0.35 + 1.1;
        let z = (((i >> 5) & 31) as f64) * 0.35 + 1.1;
        // Alternate between touching stair boundary (y = 63.5) and hovering inside/above.
        let y = if (i & 1) == 0 { 63.5 } else { 63.48 };
        let bounds = Aabb::new(Vec3::new(x, y, z), Vec3::new(x + 0.6, y + 1.8, z + 0.6));
        let hit = BlockCollisionScan::any_collision(&mut world, ctx, bounds, false, 1024).unwrap();
        fnv_u64(&mut hash_any, u64::from(hit));
    }
    let ns_any = t0.elapsed().as_nanos() as f64 / iters_any as f64;

    // 2. Supporting block queries over stairs/fences (runs every tick per grounded mob)
    let iters_sup = 120_000usize;
    let mut hash_sup = 0xcbf2_9ce4_8422_2325u64;
    let t0 = Instant::now();
    for i in 0..iters_sup {
        let x = ((i & 31) as f64) * 0.4 + 2.0;
        let z = (((i >> 5) & 31) as f64) * 0.4 + 2.0;
        let pos = Vec3::new(x + 0.3, 64.0, z + 0.3);
        let foot = Aabb::new(
            Vec3::new(x, 63.999_999, z),
            Vec3::new(x + 0.6, 64.0, z + 0.6),
        );
        let sup = find_supporting_block(&mut world, ctx, pos, foot, 1024).unwrap();
        if let Some(p) = sup {
            fnv_u64(
                &mut hash_sup,
                ((p.x as u64) << 32) ^ ((p.y as u64) << 16) ^ (p.z as u64),
            );
        } else {
            fnv_u64(&mut hash_sup, 0xFFFF_FFFF);
        }
    }
    let ns_sup = t0.elapsed().as_nanos() as f64 / iters_sup as f64;

    // 3. `in_range_of_ground` over stairs/fences
    let iters_gnd = 80_000usize;
    let mut hash_gnd = 0xcbf2_9ce4_8422_2325u64;
    let t0 = Instant::now();
    for i in 0..iters_gnd {
        let x = ((i & 31) as f64) * 0.4 + 2.0;
        let z = (((i >> 5) & 31) as f64) * 0.4 + 2.0;
        let bounds = Aabb::new(Vec3::new(x, 64.25, z), Vec3::new(x + 0.6, 66.05, z + 0.6));
        let ok = in_range_of_ground(&mut world, bounds);
        fnv_u64(&mut hash_gnd, u64::from(ok));
    }
    let ns_gnd = t0.elapsed().as_nanos() as f64 / iters_gnd as f64;

    // 4. `resolve_world_movement` walking/stepping across stairs & fences
    let iters_mov = 60_000usize;
    let mut hash_mov = 0xcbf2_9ce4_8422_2325u64;
    let t0 = Instant::now();
    for i in 0..iters_mov {
        let x = ((i & 31) as f64) * 0.4 + 2.0;
        let z = (((i >> 5) & 31) as f64) * 0.4 + 2.0;
        let bounds = Aabb::new(Vec3::new(x, 63.5, z), Vec3::new(x + 0.6, 65.3, z + 0.6));
        let resolved = resolve_world_movement(
            &mut world,
            MovementRequest {
                entity: EntityIdentity(1),
                context: ctx,
                bounds,
                movement: Vec3::new(0.22, -0.08, 0.17),
                max_step: 0.6,
                on_ground: true,
                candidate_budget: 2048,
            },
        )
        .unwrap();
        fnv_u64(&mut hash_mov, resolved.x.to_bits());
        fnv_u64(&mut hash_mov, resolved.y.to_bits());
        fnv_u64(&mut hash_mov, resolved.z.to_bits());
    }
    let ns_mov = t0.elapsed().as_nanos() as f64 / iters_mov as f64;

    // 5. Public `BlockCollisionScan` iterator over stairs/fences
    let iters_iter = 80_000usize;
    let mut hash_iter = 0xcbf2_9ce4_8422_2325u64;
    let t0 = Instant::now();
    for i in 0..iters_iter {
        let x = ((i & 31) as f64) * 0.4 + 2.0;
        let z = (((i >> 5) & 31) as f64) * 0.4 + 2.0;
        let bounds = Aabb::new(Vec3::new(x, 63.2, z), Vec3::new(x + 0.8, 65.0, z + 0.8));
        for hit in BlockCollisionScan::new(&mut world, ctx, bounds, false, 1024).unwrap() {
            let hit = hit.unwrap();
            fnv_u64(&mut hash_iter, hit.position.pack() as u64);
            fnv_u64(&mut hash_iter, hit.shape.boxes().len() as u64);
        }
    }
    let ns_iter = t0.elapsed().as_nanos() as f64 / iters_iter as f64;

    println!(
        "collision.any_collision       : {:7.1} ns/op  hash={hash_any:#018x}",
        ns_any
    );
    println!(
        "collision.find_supporting     : {:7.1} ns/op  hash={hash_sup:#018x}",
        ns_sup
    );
    println!(
        "collision.in_range_of_ground  : {:7.1} ns/op  hash={hash_gnd:#018x}",
        ns_gnd
    );
    println!(
        "collision.resolve_movement    : {:7.1} ns/op  hash={hash_mov:#018x}",
        ns_mov
    );
    println!(
        "collision.iter_hits           : {:7.1} ns/op  hash={hash_iter:#018x}",
        ns_iter
    );
}

#[derive(Debug)]
struct Pattern {
    salt: u32,
    base: f32,
    span: f32,
}

impl DensitySampler for Pattern {
    fn sample_value(
        &self,
        _: &mut SamplerContext,
        [x, y, z]: [i32; 3],
    ) -> Result<f32, SampleError> {
        Ok(self.base + hash(self.salt, x, y, z) as f32 / 16_777_216.0 * self.span)
    }
}

fn hash(salt: u32, x: i32, y: i32, z: i32) -> u32 {
    let mut h = (x as u32).wrapping_mul(0x9e37_79b9)
        ^ (y as u32).wrapping_mul(0x85eb_ca6b)
        ^ (z as u32).wrapping_mul(0xc2b2_ae35)
        ^ salt.wrapping_mul(0x2718_2818);
    h ^= h >> 15;
    h = h.wrapping_mul(0x2545_f491);
    h ^= h >> 13;
    h >> 8
}

fn aquifer_registry() -> BlockRegistry {
    let states = [
        ("minecraft:stone", ""),
        ("minecraft:water", "0"),
        ("minecraft:lava", "0"),
        ("minecraft:air", ""),
    ];
    let defaults = states
        .iter()
        .enumerate()
        .map(|(i, (name, _))| (*name, Tag::Int(i as i32)))
        .collect::<Vec<_>>();
    let state_tags = states
        .iter()
        .map(|(name, level)| {
            let id = ("id", Tag::String((*name).into()));
            if level.is_empty() {
                Tag::compound([id])
            } else {
                Tag::compound([
                    id,
                    (
                        "properties",
                        Tag::compound([("level", Tag::String((*level).into()))]),
                    ),
                ])
            }
        })
        .collect();
    BlockRegistry::from_nbt(&Tag::compound([
        ("DataVersion", Tag::Int(DATA_VERSION)),
        ("states", Tag::List(state_tags)),
        ("defaults", Tag::compound(defaults)),
    ]))
    .unwrap()
}

fn aquifer_samplers() -> AquiferSamplers {
    let pattern =
        |salt, base, span| Arc::new(Pattern { salt, base, span }) as Arc<dyn DensitySampler>;
    AquiferSamplers::new([
        pattern(1, -1.5, 3.0),
        pattern(2, -1.2, 2.4),
        pattern(3, -1.0, 2.0),
        pattern(4, -0.6, 1.2),
        pattern(5, -1.0, 1.3),
        pattern(6, -20.0, 140.0),
    ])
}

fn bench_aquifer() {
    let registry = aquifer_registry();
    let air = registry.default_state("minecraft:air").unwrap();
    let water = registry.default_state("minecraft:water").unwrap();
    let lava = registry.default_state("minecraft:lava").unwrap();
    let picker = GlobalFluidPicker::new(63, water, lava, air);

    // 1. Dense column-sweep over 16x16x128 underground region (y in -54..74, exercising 12-cell search)
    let volume = DensityVolume::new([16, 384, 16], [0, -64, 0], [1, 1, 1]).unwrap();
    let mut context = SamplerContext::cached();
    let mut aquifer = NoiseBasedAquifer::new(
        aquifer_samplers(),
        picker,
        LegacyPositionalRandom::new(42),
        RegistryAquiferBlockStates::new(&registry).unwrap(),
        volume,
        &mut context,
    )
    .unwrap();

    // Warm cell caches once so we measure steady-state 12-cell closest + resolve.
    for z in 0..16 {
        for x in 0..16 {
            for y in (-54..74).rev() {
                let _ = aquifer
                    .compute_substance(&mut context, [x, y, z], -0.25)
                    .unwrap();
            }
        }
    }

    let sweeps = 24usize;
    let queries_per_sweep = 16 * 16 * 128;
    let mut hash_dense = 0xcbf2_9ce4_8422_2325u64;
    let t0 = Instant::now();
    for s in 0..sweeps {
        let density = -0.05 - (s & 3) as f64 * 0.1;
        for z in 0..16 {
            for x in 0..16 {
                for y in (-54..74).rev() {
                    let res = aquifer
                        .compute_substance(&mut context, [x, y, z], black_box(density))
                        .unwrap();
                    let sched = aquifer.should_schedule_fluid_update();
                    if s == 0 {
                        fnv_u64(
                            &mut hash_dense,
                            (res.map_or(u64::MAX, |id| u64::from(id.0)) << 1) | u64::from(sched),
                        );
                    }
                }
            }
        }
    }
    let ns_dense = t0.elapsed().as_nanos() as f64 / (sweeps * queries_per_sweep) as f64;

    // 2. Scrambled horizontal queries (exercises `measure_column` + `closest`)
    let scrambled_n = 200_000usize;
    let mut hash_scram = 0xcbf2_9ce4_8422_2325u64;
    let t0 = Instant::now();
    for i in 0..scrambled_n {
        let h = hash(99, i as i32, 0, 0);
        let x = (h & 15) as i32;
        let z = ((h >> 4) & 15) as i32;
        let y = -54 + ((h >> 8) % 128) as i32;
        let res = aquifer
            .compute_substance(&mut context, [x, y, z], black_box(-0.15))
            .unwrap();
        let sched = aquifer.should_schedule_fluid_update();
        if i < 16_384 {
            fnv_u64(
                &mut hash_scram,
                (res.map_or(u64::MAX, |id| u64::from(id.0)) << 1) | u64::from(sched),
            );
        }
    }
    let ns_scram = t0.elapsed().as_nanos() as f64 / scrambled_n as f64;

    // 3. Sparse single-column queries (1x1x128 volume, no band cache)
    let sparse_vol = DensityVolume::new([1, 384, 1], [3, -64, 5], [1, 1, 1]).unwrap();
    let mut sparse = NoiseBasedAquifer::new(
        aquifer_samplers(),
        picker,
        LegacyPositionalRandom::new(42),
        RegistryAquiferBlockStates::new(&registry).unwrap(),
        sparse_vol,
        &mut context,
    )
    .unwrap();
    let sparse_reps = 400usize;
    let mut hash_sparse = 0xcbf2_9ce4_8422_2325u64;
    let t0 = Instant::now();
    for r in 0..sparse_reps {
        for y in (-54..74).rev() {
            let res = sparse
                .compute_substance(&mut context, [3, y, 5], black_box(-0.2))
                .unwrap();
            let sched = sparse.should_schedule_fluid_update();
            if r == 0 {
                fnv_u64(
                    &mut hash_sparse,
                    (res.map_or(u64::MAX, |id| u64::from(id.0)) << 1) | u64::from(sched),
                );
            }
        }
    }
    let ns_sparse = t0.elapsed().as_nanos() as f64 / (sparse_reps * 128) as f64;

    println!(
        "aquifer.dense_column_sweep    : {:7.2} ns/query  hash={hash_dense:#018x}",
        ns_dense
    );
    println!(
        "aquifer.scrambled_columns     : {:7.2} ns/query  hash={hash_scram:#018x}",
        ns_scram
    );
    println!(
        "aquifer.sparse_single_column  : {:7.2} ns/query  hash={hash_sparse:#018x}",
        ns_sparse
    );
}

fn main() {
    bench_collision();
    bench_aquifer();
}
