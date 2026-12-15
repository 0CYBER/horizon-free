//! `Finder::find` timed over a fixed scatter of obstacles, with a digest of every path it returns, so a
//! change that keeps the digest and lowers the time found the same paths faster:
//! `HORIZON_TEST_RESOURCES=... cargo test --release -p horizon-client-lib --lib finder_bench -- --ignored --nocapture`.
use super::path::{Evaluator, Finder, PATH_TYPES, PathMob};
use crate::chunk::Chunk;
use horizon_core::geometry::Vec3;

fn test_path_mob(position: Vec3, width: f32, height: f32) -> PathMob {
    PathMob {
        position,
        width,
        height,
        on_ground: true,
        in_water: false,
        max_up_step: 0.6,
        max_fall_distance: 3,
        malus: [None; PATH_TYPES],
        can_float: true,
        can_open_doors: false,
        can_pass_doors: true,
        can_walk_over_fences: false,
        stands_on_lava: false,
        home: None,
    }
}

/// Microbenchmark of `Finder::find` on a fixed scatter of obstacles, with a
/// digest of every path it returns: `cargo test --release -p horizon-client
/// --lib finder_bench -- --ignored --nocapture`. A change that keeps the
/// digest and lowers the time found the same paths faster.
#[test]
#[ignore = "times 60 path searches per scene and prints a digest of the paths"]
fn finder_bench() {
    for hazards in [true, false] {
        finder_bench_scene(hazards);
    }
}

fn finder_bench_scene(hazards: bool) {
    use std::time::Instant;
    let ran = crate::mobs::world::with_built_test_world(
        &[],
        |world, registry| {
            world.enable_path_type_cache();
            for cx in -1..=1 {
                for cz in -1..=1 {
                    world
                        .chunks
                        .insert((cx, cz), std::sync::Arc::new(Chunk::empty(cx, cz)));
                }
            }
            let stone = registry.default_state("minecraft:stone").unwrap();
            let water = registry.default_state("minecraft:water").unwrap();
            let berry = registry
                .default_state("minecraft:sweet_berry_bush")
                .unwrap();
            for x in -12..=28 {
                for z in -12..=28 {
                    world.set(x, 64, z, stone).unwrap();
                }
            }
            let mut seed = 0x2545_f491_4f6c_dd1d_u64;
            let mut next = move || {
                seed ^= seed << 13;
                seed ^= seed >> 7;
                seed ^= seed << 17;
                seed
            };
            for x in -12..=28 {
                for z in -12..=28 {
                    let r = next() % 100;
                    if r < 10 {
                        world.set(x, 65, z, stone).unwrap();
                        world.set(x, 66, z, stone).unwrap();
                    } else if hazards && r < 13 {
                        world.set(x, 65, z, berry).unwrap();
                    } else if hazards && r < 18 {
                        world.set(x, 64, z, water).unwrap();
                    }
                }
            }
        },
        |w, _| {
            let chicken = test_path_mob(Vec3::new(0.5, 65.0, 0.5), 0.4, 0.7);
            let man = test_path_mob(Vec3::new(0.5, 65.0, 0.5), 0.6, 1.8);
            let big = test_path_mob(Vec3::new(0.5, 65.0, 0.5), 1.4, 2.7);
            let mut swimmer = test_path_mob(Vec3::new(0.5, 64.0, 0.5), 0.6, 0.6);
            swimmer.in_water = true;
            let flyer = test_path_mob(Vec3::new(0.5, 70.0, 0.5), 0.6, 0.6);
            let mut pairs = Vec::new();
            let mut seed = 0x9e37_79b9_7f4a_7c15_u64;
            let mut next = move || {
                seed ^= seed << 13;
                seed ^= seed >> 7;
                seed ^= seed << 17;
                seed
            };
            for _ in 0..12 {
                let a = [(next() % 41) as i32 - 12, (next() % 41) as i32 - 12];
                let b = [(next() % 41) as i32 - 12, (next() % 41) as i32 - 12];
                pairs.push((a, b));
            }
            let mut digest = 0xcbf2_9ce4_8422_2325_u64;
            let mut queries = 0u32;
            let run = |digest: &mut u64, queries: &mut u32| {
                for &(a, b) in &pairs {
                    for (mob, eval, rise, max_len, visited) in [
                        (&chicken, Evaluator::Walk, 65, 32.0, 400),
                        (&man, Evaluator::Walk, 65, 48.0, 800),
                        (&big, Evaluator::Walk, 65, 48.0, 800),
                        (&swimmer, Evaluator::Swim { breach: true }, 64, 24.0, 400),
                        (&flyer, Evaluator::Fly, 70, 32.0, 400),
                    ] {
                        let mut mob = mob.clone();
                        mob.position = Vec3::new(
                            f64::from(a[0]) + 0.5,
                            f64::from(rise),
                            f64::from(a[1]) + 0.5,
                        );
                        let path = Finder::new(w, &mob, eval).find(
                            &[[b[0], rise, b[1]]],
                            max_len,
                            0,
                            visited,
                        );
                        *queries += 1;
                        let mut mix = |v: u64| {
                            *digest = (*digest ^ v).wrapping_mul(0x0100_0000_01b3);
                        };
                        match path {
                            None => mix(0xdead),
                            Some(p) => {
                                mix(u64::from(p.reached));
                                for n in &p.nodes {
                                    mix(n.x as u32 as u64);
                                    mix(n.y as u32 as u64);
                                    mix(n.z as u32 as u64);
                                    mix(n.kind as u64);
                                }
                            }
                        }
                    }
                }
            };
            run(&mut digest, &mut queries); // warm up, and the digest
            let mut per_query = Vec::new();
            for _ in 0..15 {
                let (mut d, mut q) = (0u64, 0u32);
                let start = Instant::now();
                for _ in 0..10 {
                    run(&mut d, &mut q);
                }
                per_query.push(start.elapsed().as_nanos() as f64 / f64::from(q));
            }
            per_query.sort_by(f64::total_cmp);
            println!(
                "FINDER_BENCH hazards={hazards} digest={digest:016x} queries={queries} min_ns={:.0} median_ns={:.0} max_ns={:.0}",
                per_query[0],
                per_query[per_query.len() / 2],
                per_query[per_query.len() - 1]
            );
        },
    );
    assert!(ran, "prepared vanilla resources are needed for this bench");
}
