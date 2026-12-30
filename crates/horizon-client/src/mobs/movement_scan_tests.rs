//! A mob's movement colliders and supporting block are found by shortcuts over
//! ordinary ground (reading only the box's inner cells, unit cubes built without
//! asking for their shape). Both must give what the cell-by-cell walk gives, on
//! random terrain across chunk and section borders, next to a missing chunk.
use super::*;
use crate::collisions::SceneCollisions;
use horizon_core::{position::BlockPos, random::LegacyRandom, random::RandomSource};
use horizon_world::{
    block_collision_scan::BlockCollisionScan, collision_context::CollisionContext,
};
use std::{ops::ControlFlow, sync::Arc};

/// Blocks whose shapes stay in their cells; the first half are air or unit cubes.
const IN_CELL: [&str; 10] = [
    "minecraft:air",
    "minecraft:air",
    "minecraft:stone",
    "minecraft:grass_block",
    "minecraft:short_grass",
    "minecraft:oak_slab",
    "minecraft:oak_stairs",
    "minecraft:soul_sand",
    "minecraft:snow",
    "minecraft:blue_ice",
];

/// Cells x, z in 8..24 (chunk (1, 1) stays missing) and y in 12..20.
fn terrain(
    extra: Option<&'static str>,
    seed: i64,
) -> impl FnOnce(&mut crate::world::World, &horizon_world::registry::BlockRegistry) {
    move |world, registry| {
        for at in [(0, 0), (1, 0), (0, 1)] {
            let chunk = crate::chunk::Chunk::empty(at.0, at.1);
            world.chunks.insert(at, Arc::new(chunk));
        }
        let states: Vec<_> = IN_CELL
            .into_iter()
            .chain(extra)
            .map(|name| registry.default_state(name).unwrap())
            .collect();
        let mut random = LegacyRandom::new(seed);
        for x in 8..24 {
            for z in 8..24 {
                for y in 12..20 {
                    if x < 16 || z < 16 {
                        let state =
                            states[random.next_int_bound(states.len() as i32).unwrap() as usize];
                        world.set(x, y, z, state).unwrap();
                    }
                }
            }
        }
    }
}

#[test]
fn movement_shortcuts_match_the_cell_by_cell_walk() {
    // A fence reaches out of its cell, so its sections take the general path.
    for (extra, seed) in [(None, 1), (None, 2), (Some("minecraft:oak_fence"), 3)] {
        crate::mobs::world::with_built_test_world(&[], terrain(extra, seed), |w, _| {
            let mut random = LegacyRandom::new(seed + 100);
            let mut coordinate = |from: f64, span: f64| {
                let value = from + random.next_double() * span;
                // Half of them on a sixteenth, where faces touch exactly.
                if random.next_int_bound(2).unwrap() == 0 {
                    (value * 16.0).floor() / 16.0
                } else {
                    value
                }
            };
            for _ in 0..3000 {
                let min = Vec3::new(
                    coordinate(9.0, 13.0),
                    coordinate(12.0, 7.0),
                    coordinate(9.0, 13.0),
                );
                let size = Vec3::new(
                    coordinate(0.25, 1.5),
                    coordinate(0.25, 2.0),
                    coordinate(0.25, 1.5),
                );
                let bounds = Aabb::new(min, min.add_vector(size));
                let mut scene = SceneCollisions {
                    world: w.world,
                    binding: w.collision,
                    subject: None,
                };
                let context = CollisionContext::position(min.y);
                let mut walked = Vec::new();
                BlockCollisionScan::new(&mut scene, context, bounds, false, 1_000_000)
                    .unwrap()
                    .for_each_hit(|_, shape| {
                        walked.push(shape.boxes().to_vec());
                        ControlFlow::Continue(())
                    })
                    .unwrap();
                let mut collected = Vec::new();
                BlockCollisionScan::new(&mut scene, context, bounds, false, 1_000_000)
                    .unwrap()
                    .collect_shared_shapes(&mut collected)
                    .unwrap();
                let collected: Vec<_> = collected.iter().map(|s| s.boxes().to_vec()).collect();
                assert_eq!(collected, walked, "{bounds:?}");

                // `Level.findSupportingBlock` over every cell around the area.
                let feet = Aabb::new(
                    Vec3::new(min.x, min.y - 1.0e-6, min.z),
                    Vec3::new(min.x + size.x, min.y, min.z + size.z),
                );
                let mut best: Option<(f64, [i32; 3])> = None;
                let lo = BlockPos::containing(feet.min_position()).offset(-2, -2, -2);
                let hi = BlockPos::containing(feet.max_position()).offset(2, 2, 2);
                for x in lo.x..=hi.x {
                    for y in lo.y..=hi.y {
                        for z in lo.z..=hi.z {
                            let boxes = w.block_collision_boxes(x, y, z);
                            if !boxes.iter().any(|b| b.intersects(feet)) {
                                continue;
                            }
                            let d = (f64::from(x) + 0.5 - min.x).powi(2)
                                + (f64::from(y) + 0.5 - min.y).powi(2)
                                + (f64::from(z) + 0.5 - min.z).powi(2);
                            let greater = |b: [i32; 3]| (y, z, x) > (b[1], b[2], b[0]);
                            if best.is_none_or(|(bd, b)| d < bd || d == bd && greater(b)) {
                                best = Some((d, [x, y, z]));
                            }
                        }
                    }
                }
                assert_eq!(
                    w.supporting_block(feet, min),
                    best.map(|(_, p)| p),
                    "{feet:?}"
                );
            }
        });
    }
}

#[test]
fn support_at_a_chunk_border_respects_ties_and_the_retry_footprint() {
    crate::mobs::world::with_built_test_world(
        &[],
        |world, registry| {
            let stone = registry.default_state("minecraft:stone").unwrap();
            for x in [-1, 0] {
                world
                    .chunks
                    .insert((x, 0), Arc::new(crate::chunk::Chunk::empty(x, 0)));
                world.set(x, 15, 0, stone).unwrap();
            }
        },
        |w, _| {
            let from = Vec3::new(0.5, 16.0, 0.5);
            let feet = Aabb::new(Vec3::new(0.2, 15.999999, 0.2), Vec3::new(0.8, 16.0, 0.8));
            assert_eq!(w.supporting_block(feet, from), Some([0, 15, 0]));
            let back = feet.move_by(Vec3::new(-1.0, 0.0, 0.0));
            assert_eq!(w.supporting_block(back, from), Some([-1, 15, 0]));

            // Just west of zero, both centre distances round to the same value.
            // The greater x wins even though the mob's centre is in the other cell.
            let both = feet.move_by(Vec3::new(-0.5, 0.0, 0.0));
            let edge = Vec3::new(-1.0e-18, 16.0, 0.5);
            assert_eq!(w.supporting_block(both, edge), Some([0, 15, 0]));
        },
    );
}

/// A floor at y 15 (a section boundary) with holes and slabs, and a few things on it.
fn floor(
    seed: i64,
) -> impl FnOnce(&mut crate::world::World, &horizon_world::registry::BlockRegistry) {
    move |world, registry| {
        for at in [(0, 0), (1, 0), (0, 1)] {
            let chunk = crate::chunk::Chunk::empty(at.0, at.1);
            world.chunks.insert(at, Arc::new(chunk));
        }
        let state = |name| {
            registry
                .default_state(&format!("minecraft:{name}"))
                .unwrap()
        };
        let ground = ["stone", "grass_block", "dirt", "stone", "air", "oak_slab"];
        let above = ["short_grass", "stone", "oak_slab", "snow", "oak_stairs"];
        let mut random = LegacyRandom::new(seed);
        let mut next = |bound| random.next_int_bound(bound).unwrap() as usize;
        for x in 8..24 {
            for z in 8..24 {
                if x >= 16 && z >= 16 {
                    continue;
                }
                world.set(x, 15, z, state(ground[next(6)])).unwrap();
                if next(8) == 0 {
                    world
                        .set(x, 16 + next(2) as i32, z, state(above[next(5)]))
                        .unwrap();
                }
            }
        }
    }
}

#[test]
// The two resolvers themselves are compared: there is no move for a mod to hook.
#[allow(clippy::disallowed_methods)]
fn a_move_over_level_ground_matches_the_collected_colliders() {
    crate::mobs::world::with_built_test_world(&[], floor(7), |w, _| {
        let mut random = LegacyRandom::new(11);
        let mut short = 0;
        for _ in 0..20000 {
            let mut pick = |values: &[f64], from: f64, span: f64| {
                let which = random.next_int_bound(values.len() as i32 * 2).unwrap() as usize;
                let value = from + random.next_double() * span;
                values.get(which).copied().unwrap_or(value)
            };
            let x = pick(&[12.0, 15.7, 16.0, 16.3], 9.0, 13.0);
            let z = pick(&[12.0, 15.7, 16.0, 16.3], 9.0, 13.0);
            let y = pick(&[16.0, 16.0, 16.0, 16.0], 15.5, 1.0);
            let width = pick(&[0.6, 0.9, 1.4], 0.2, 1.5);
            let movement = Vec3::new(
                pick(&[0.0, -0.0, 1.0e-9, 0.1], -0.6, 1.2),
                pick(&[-0.0784, -0.0784, -0.5, -1.0e-9], -1.2, 1.4),
                pick(&[0.0, -0.0, 1.0e-9, 0.1], -0.6, 1.2),
            );
            let bounds = Aabb::new(Vec3::new(x, y, z), Vec3::new(x + width, y + 1.4, z + width));
            let scene = || SceneCollisions {
                world: w.world,
                binding: w.collision,
                subject: None,
            };
            let on_ground = random.next_int_bound(2).unwrap() == 0;
            let walked = scene()
                .resolve_with_context(
                    bounds,
                    movement,
                    0.6,
                    on_ground,
                    CollisionContext::position(y),
                )
                .unwrap();
            let got = scene()
                .resolve_in_border_with(bounds, movement, 0.6, on_ground, None, &[])
                .unwrap();
            assert_eq!(
                got.components().map(f64::to_bits),
                walked.components().map(f64::to_bits),
                "{bounds:?} {movement:?}"
            );
            short += u32::from(scene().level_ground_move(bounds, movement).is_some());
        }
        assert!(short > 1000, "{short}");
    });
}
