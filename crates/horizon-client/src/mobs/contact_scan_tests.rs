//! The block contact scans a mob and a dropped item run every tick (fire, lava
//! cauldrons, cactus, powder snow, bubble columns, lava, the inside walk and the
//! flower sweep): they read no cell of a box whose sections hold none of the
//! blocks they look for, and still find one across a section or chunk edge.
//! The timing runs optimized:
//! HORIZON_CONTACT_SCAN_BENCH=1 cargo test --profile fast -p horizon-client-lib --lib hazard_scan_bench -- --ignored --nocapture
use super::*;
use crate::mobs::world::with_built_test_world;
use horizon_world::registry::{BlockRegistry, BlockStateId};
use std::sync::Arc;
use std::time::Instant;

/// Every block one of the timed scans reacts to, kept out of the filler.
const CONTACT_BLOCKS: &[&str] = &[
    "minecraft:fire",
    "minecraft:soul_fire",
    "minecraft:cactus",
    "minecraft:lava_cauldron",
    "minecraft:bubble_column",
    "minecraft:powder_snow",
    "minecraft:campfire",
    "minecraft:soul_campfire",
    "minecraft:cobweb",
    "minecraft:sweet_berry_bush",
    "minecraft:honey_block",
    "minecraft:wither_rose",
    "minecraft:open_eyeblossom",
    "minecraft:lava",
];

#[derive(Clone, Copy, Debug)]
enum Scenario {
    /// A stone floor; the mobs' section holds air alone.
    Air,
    /// A layer of 40 other states high in the mobs' section.
    Terrain,
    /// 300 other states there: the section's palette is the global one.
    Global,
    /// `Terrain` with every contact block in the section, out of reach.
    HazardOutOfReach,
}

fn build(scenario: Scenario) -> impl FnOnce(&mut crate::world::World, &BlockRegistry) {
    move |world, registry| {
        let stone = registry.default_state("minecraft:stone").unwrap();
        for cx in -2..2 {
            for cz in -2..2 {
                world
                    .chunks
                    .insert((cx, cz), Arc::new(crate::chunk::Chunk::empty(cx, cz)));
            }
        }
        for x in -32..32 {
            for z in -32..32 {
                world.set(x, 63, z, stone).unwrap();
            }
        }
        let filler: Vec<BlockStateId> = (1..registry.len() as u32)
            .map(BlockStateId)
            .filter(|&s| {
                let name = registry.state(s).unwrap().name.as_str();
                !CONTACT_BLOCKS.contains(&name)
                    && !matches!(
                        name,
                        "minecraft:air" | "minecraft:cave_air" | "minecraft:void_air"
                    )
            })
            .step_by(37)
            .collect();
        let count = match scenario {
            Scenario::Air => 0,
            Scenario::Terrain | Scenario::HazardOutOfReach => 40,
            Scenario::Global => 300,
        };
        for cx in -2..2 {
            for cz in -2..2 {
                for i in 0..count {
                    let (x, z) = (cx * 16 + (i % 16) as i32, cz * 16 + (i / 16 % 16) as i32);
                    let y = 77 + (i / 256) as i32;
                    world.set(x, y, z, filler[i]).unwrap();
                }
                if matches!(scenario, Scenario::HazardOutOfReach) {
                    for (i, name) in CONTACT_BLOCKS.iter().enumerate() {
                        let state = registry.default_state(name).unwrap();
                        world
                            .set(cx * 16 + i as i32, 79, cz * 16 + 15, state)
                            .unwrap();
                    }
                }
            }
        }
    }
}

fn near(w: &MobWorld, bounds: horizon_core::geometry::Aabb) -> u16 {
    crate::block_contact::contacts_around(w.world, w.facts, bounds)
}
fn fire(w: &MobWorld, bounds: horizon_core::geometry::Aabb) -> f32 {
    crate::motion::environment::fire_contact_gated(w.world, w.facts, bounds, near(w, bounds))
}
fn cauldron(w: &MobWorld, bounds: horizon_core::geometry::Aabb) -> usize {
    crate::entities::lava_cauldron_contacts(w.world, w.facts, bounds, near(w, bounds))
}
fn cactus(w: &MobWorld, bounds: horizon_core::geometry::Aabb) -> bool {
    crate::motion::environment::cactus_contact(w.world, w.facts, bounds, near(w, bounds))
}

type MobScan = fn(&mut Mob, &MobWorld, &mut DamageLevel<'_>, &mut Vec<MobEvent>) -> u64;

/// The contact scans of one mob tick, in `LivingEntity.tick`'s order (fire is
/// read twice: in `baseTick` and again after a move).
const MOB_SCANS: [(&str, MobScan); 7] = [
    ("fire x2", |m, w, _, _| {
        u64::from(fire(w, m.bounds()) > 0.0) + u64::from(fire(w, m.bounds()) > 0.0)
    }),
    ("bubble", |m, w, _, events| {
        m.apply_effects_from_blocks(w, events);
        0
    }),
    ("lava", |m, w, _, _| {
        u64::from(touches_lava(m, w, near(w, m.bounds())))
    }),
    ("cauldron", |m, w, _, _| cauldron(w, m.bounds()) as u64),
    ("walk", |m, w, level, events| {
        effects_from_blocks(m, w, level, events);
        0
    }),
    ("snow", |m, w, _, _| u64::from(in_powder_snow(m, w))),
    ("flower", |m, w, _, _| {
        flower_contact_effects(m, w);
        0
    }),
];

/// The contact scans of one item tick, over one look at the sections around it
/// (as the dropped item's environment tick has them).
fn item_scans(w: &MobWorld, bounds: horizon_core::geometry::Aabb) -> u64 {
    use crate::motion::environment::{cactus_contact, fire_contact_gated};
    let near = near(w, bounds);
    crate::entities::lava_cauldron_contacts(w.world, w.facts, bounds, near) as u64
        + u64::from(fire_contact_gated(w.world, w.facts, bounds, near) > 0.0)
        + u64::from(cactus_contact(w.world, w.facts, bounds, near))
}

#[test]
#[ignore = "performance measurement; requires HORIZON_CONTACT_SCAN_BENCH=1 on an idle machine"]
fn hazard_scan_bench() {
    if std::env::var("HORIZON_CONTACT_SCAN_BENCH").as_deref() != Ok("1") {
        eprintln!("Not measuring: explicitly set HORIZON_CONTACT_SCAN_BENCH=1 on an idle machine.");
        return;
    }
    assert!(
        !std::hint::black_box(cfg!(debug_assertions)),
        "build with --profile fast"
    );
    for scenario in [
        Scenario::Air,
        Scenario::Terrain,
        Scenario::Global,
        Scenario::HazardOutOfReach,
    ] {
        let ran = with_built_test_world(&[], build(scenario), |w, types| {
            let kind = Arc::new(types.types["minecraft:zombie"].clone());
            let mut mobs: Vec<Mob> = (0..256u32)
                .map(|i| {
                    let (x, z) = (
                        -31.5 + f64::from(i % 16) * 4.0 + 0.3,
                        -31.5 + f64::from(i / 16) * 4.0 + 0.6,
                    );
                    let mut m = Mob::new(i + 1, kind.clone(), Vec3::new(x, 64.0, z), 0.0);
                    m.on_ground = true;
                    // Half walk this tick, half stand.
                    m.previous = if i % 2 == 0 {
                        m.position.subtract(Vec3::new(0.12, 0.0, 0.07))
                    } else {
                        m.position
                    };
                    m
                })
                .collect();
            let items: Vec<horizon_core::geometry::Aabb> = mobs
                .iter()
                .map(|m| {
                    let p = m.position.add_vector(Vec3::new(1.3, 0.0, 1.1));
                    horizon_core::geometry::Aabb::new(
                        Vec3::new(p.x - 0.125, p.y, p.z - 0.125),
                        Vec3::new(p.x + 0.125, p.y + 0.25, p.z + 0.125),
                    )
                })
                .collect();
            let mut test_level = crate::health::TestLevel::new(42);
            let mut level = test_level.level();
            let mut events = Vec::new();
            let rounds = 400;
            let mut found = 0;
            let mut best = [f64::MAX; MOB_SCANS.len() + 1];
            for _ in 0..5 {
                for (i, (_, scan)) in MOB_SCANS.iter().enumerate() {
                    let start = Instant::now();
                    for _ in 0..rounds {
                        for m in &mut mobs {
                            found += scan(m, w, &mut level, &mut events);
                        }
                        events.clear();
                    }
                    let each = start.elapsed().as_nanos() as f64 / (rounds * mobs.len()) as f64;
                    best[i] = best[i].min(each);
                }
                let start = Instant::now();
                for _ in 0..rounds {
                    for &b in &items {
                        found += item_scans(w, std::hint::black_box(b));
                    }
                }
                let each = start.elapsed().as_nanos() as f64 / (rounds * items.len()) as f64;
                best[MOB_SCANS.len()] = best[MOB_SCANS.len()].min(each);
            }
            assert_eq!(found, 0, "{scenario:?}: a scan found a block out of reach");
            let mob: f64 = best[..MOB_SCANS.len()].iter().sum();
            let parts: Vec<String> = MOB_SCANS
                .iter()
                .zip(best)
                .map(|((name, _), ns)| format!("{name} {ns:.0}"))
                .collect();
            println!(
                "{scenario:?}: {mob:.0} ns a mob tick ({}), {:.0} ns an item tick",
                parts.join(", "),
                best[MOB_SCANS.len()]
            );
        });
        assert!(ran, "vanilla data is missing");
    }
}

/// A box whose lowest cells lie in another section, or another chunk, than the
/// block it touches still finds it: fire, cactus, powder snow and a bubble
/// column one cell over the chunk edge at x 16 and the section edge at y 80,
/// against every cell of the box read by name. A cow walking out of a cobweb
/// and past a wither rose in the next chunk is still held and withered.
#[test]
#[ignore = "daily"]
fn contact_scans_find_blocks_across_section_and_chunk_edges() {
    let placed = [
        ("minecraft:fire", 3),
        ("minecraft:cactus", 6),
        ("minecraft:powder_snow", 9),
        ("minecraft:bubble_column", 12),
    ];
    let build = move |world: &mut crate::world::World, registry: &BlockRegistry| {
        for cx in -1..2 {
            for cz in -1..2 {
                world
                    .chunks
                    .insert((cx, cz), Arc::new(crate::chunk::Chunk::empty(cx, cz)));
            }
        }
        for (name, z) in placed {
            let state = registry.default_state(name).unwrap();
            world.set(16, 80, z, state).unwrap();
        }
        let cobweb = registry.default_state("minecraft:cobweb").unwrap();
        world.set(16, 64, 20, cobweb).unwrap();
        let rose = registry.default_state("minecraft:wither_rose").unwrap();
        world.set(16, 64, 24, rose).unwrap();
    };
    let ran = with_built_test_world(&[], build, |w, types| {
        let kind = Arc::new(types.types["minecraft:cow"].clone());
        // The cells of the box (deflated by 1.0E-5) holding `name`.
        let named = |bounds: horizon_core::geometry::Aabb, name: &str| {
            let b = bounds.deflate(Vec3::new(1e-5, 1e-5, 1e-5));
            let (lo, hi) = (b.min_position(), b.max_position());
            let mut count = 0;
            for x in lo.x.floor() as i32..=hi.x.floor() as i32 {
                for y in lo.y.floor() as i32..=hi.y.floor() as i32 {
                    for z in lo.z.floor() as i32..=hi.z.floor() as i32 {
                        let state = w.world.block(x, y, z);
                        count += usize::from(w.registry.state(state).unwrap().name == name);
                    }
                }
            }
            count
        };
        let mut touched = [0; 4];
        for (i, (name, z)) in placed.into_iter().enumerate() {
            for dx in 0..=24 {
                for dy in 0..=24 {
                    let at = Vec3::new(
                        15.0 + f64::from(dx) * 0.1,
                        78.0 + f64::from(dy) * 0.1,
                        f64::from(z) + 0.5,
                    );
                    let m = Mob::new(1, kind.clone(), at, 0.0);
                    let b = m.bounds();
                    let expected = named(b, name);
                    touched[i] += expected;
                    let found = match name {
                        "minecraft:fire" => usize::from(fire(w, b) > 0.0),
                        "minecraft:cactus" => usize::from(cactus(w, b)),
                        "minecraft:powder_snow" => usize::from(in_powder_snow(&m, w)),
                        _ => crate::motion::bubble_column_surfaces(
                            w.world,
                            w.registry,
                            w.facts,
                            w.collision,
                            b,
                        )
                        .len(),
                    };
                    // Each bubble column touched is a surface (air above it); the
                    // other scans say whether any cell is the block.
                    let want = if i == 3 { expected } else { expected.min(1) };
                    assert_eq!(found, want, "{name} at {at:?}");
                }
            }
        }
        assert!(touched.iter().all(|&n| n > 0), "every block was in reach");
        // The cobweb and the rose are in the chunk the cow leaves (x 16): its
        // box ends this tick wholly in the chunk before, more than a cell away.
        for (z, check) in [(20, "cobweb"), (24, "rose")] {
            let mut m = Mob::new(
                1,
                kind.clone(),
                Vec3::new(13.5, 64.0, f64::from(z) + 0.5),
                0.0,
            );
            m.previous = Vec3::new(16.5, 64.0, f64::from(z) + 0.5);
            let mut test_level = crate::health::TestLevel::new(42);
            let mut level = test_level.level();
            let mut events = Vec::new();
            if check == "cobweb" {
                effects_from_blocks(&mut m, w, &mut level, &mut events);
                assert_eq!(
                    m.stuck_multiplier,
                    Vec3::new(0.25, f64::from(0.05_f32), 0.25),
                    "the cobweb holds the cow"
                );
            } else {
                flower_contact_effects(&mut m, w);
                assert!(m.has_effect("minecraft:wither"), "the rose withers the cow");
            }
        }
    });
    assert!(ran, "vanilla data is missing");
}
