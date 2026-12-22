//! Natural-spawn validation and fresh-chunk surface costs, no prepared
//! resources needed. Two phases in one run:
//!
//! - `validation`: `is_spawn_position_ok` then `check_spawn_rules` (the
//!   order `spawn_selection::valid_position_for_type` uses) over a rotating
//!   set of species/positions on a synthetic level, plus targeted probes
//!   that put each species on terrain entering its predicate arm (bat in a
//!   cave pocket below the surface, tropical fish in a water stack,
//!   strider at a lava pocket, hoglin over nether wart, monster on bright
//!   surface ground for `is_dark_enough`; the water kinds probe their
//!   predicates directly because the fallback placement data admits no
//!   species past the position gate in water). One RNG stream throughout.
//!   Prints the state-read count, per-kind predicate-entry counts
//!   (`predicate_entered`: `check_spawn_rules` ran), and a checksum
//!   that includes the next RNG draw, so a branch must answer and draw
//!   exactly as the base did.
//! - `surface`: every column of freshly built chunks through
//!   `Chunk::world_surface` and `Chunk::motion_blocking`, whose first read
//!   primes the chunk's heightmap (the explore/spread case: new chunks
//!   constantly primed). Prints a height checksum.
//!
//!     cargo run --release -p horizon-client-lib --example spawn_validation_bench -- [validation_iters] [chunks]
//!
//! Distinct from `spawning_bench` (the full natural-spawning loop bench):
//! this one isolates `SpawnPlacements` validation reads and prints
//! per-kind predicate-entry counts for the arms it exercises.
extern crate horizon_client_lib as horizon_client;

use horizon_client::{
    blocks::{BlockFacts, Fluid, RenderShape, Sounds, StateFacts},
    chunk::{Chunk, ColumnLayout, Section},
    mobs::{
        Species,
        data::MobData,
        spawn_rules::{self, Reason, SpawnLevel},
    },
};
use horizon_core::random::{LegacyRandom, RandomSource};
use horizon_world::{dimension_type::DimensionFacts, registry::BlockStateId};
use std::{cell::Cell, hint::black_box, sync::Arc, time::Instant};

const AIR: BlockStateId = BlockStateId(0);
const GRASS: BlockStateId = BlockStateId(1);
const STONE: BlockStateId = BlockStateId(2);
const WATER: BlockStateId = BlockStateId(3);
const LAVA: BlockStateId = BlockStateId(4);
const LEAVES: BlockStateId = BlockStateId(5);
const MAGMA: BlockStateId = BlockStateId(6);
const WART: BlockStateId = BlockStateId(7);

fn facts(name: &str, fluid: Fluid, full: bool) -> StateFacts {
    let sound: Arc<str> = Arc::from("");
    StateFacts {
        name: Arc::from(name),
        emission: 0,
        dynamic_light: false,
        dampening: 0,
        skylight_down: true,
        shape_occlusion: false,
        can_occlude: full,
        solid_render: full,
        hardness: 1.0,
        requires_tool: false,
        replaceable: !full,
        random_ticks: false,
        block_entity: false,
        render_shape: RenderShape::Model,
        destroy_overlay: true,
        full_collision: full,
        friction: 0.6,
        explosion_resistance: 1.0,
        item: Arc::from(name),
        pick_item: Arc::from(name),
        sounds: Sounds {
            volume: 1.0,
            pitch: 1.0,
            break_sound: sound.clone(),
            step: sound.clone(),
            place: sound.clone(),
            hit: sound.clone(),
            fall: sound,
        },
        fluid,
        fluid_level: 0,
        fluid_falling: false,
        waterlogged: false,
        random_offset: false,
        outline_offset: false,
        spawn_terrain_particles: true,
        legacy_solid: full,
        sturdy_full: 0,
        classes: Arc::from([]),
        outline: Arc::from([]),
        outline_edges: Arc::from([]),
        map_color: 0,
    }
}

/// A synthetic level: rolling grass/stone terrain at y~64, a water column,
/// a lava pocket, leaves over some grass, magma and nether wart patches.
struct Level {
    facts: BlockFacts,
    data: MobData,
    reads: Cell<u64>,
}
impl Level {
    fn surface(&self, x: i32, z: i32) -> i32 {
        64 + ((x.wrapping_mul(31).wrapping_add(z.wrapping_mul(17)) % 7) + 7) % 7 - 3
    }
    fn at(&self, x: i32, y: i32, z: i32) -> BlockStateId {
        let h = self.surface(x, z);
        let column = ((x as u32) ^ (z as u32).rotate_left(8)) % 64;
        if column == 3 && (h - 1..=h + 1).contains(&y) {
            return WATER;
        }
        if column == 9 && (h..h + 3).contains(&y) {
            return LAVA;
        }
        if column == 17 && y == h {
            return MAGMA;
        }
        if column == 23 && y == h {
            return WART;
        }
        // A cave pocket under a leaves roof: air at h-1/h-2 below the
        // surface, stone below that (the bat probe's home).
        if column == 31 && y == h {
            return LEAVES;
        }
        if column == 31 && (y == h - 1 || y == h - 2) {
            return AIR;
        }
        if y < h - 1 {
            STONE
        } else if y == h - 1 {
            GRASS
        } else if y == h && column.is_multiple_of(5) {
            LEAVES
        } else {
            AIR
        }
    }
}
impl SpawnLevel for Level {
    fn state(&self, x: i32, y: i32, z: i32) -> BlockStateId {
        self.reads.set(self.reads.get() + 1);
        self.at(x, y, z)
    }
    fn facts(&self) -> &BlockFacts {
        &self.facts
    }
    fn mob_data(&self) -> &MobData {
        &self.data
    }
    fn block_tag(&self, tag: &str, block: &str) -> bool {
        match tag {
            "minecraft:animals_spawnable_on" | "minecraft:bats_spawnable_on" => {
                block == "minecraft:grass_block" || block == "minecraft:stone"
            }
            "minecraft:sand" => block == "minecraft:stone",
            _ => false,
        }
    }
    fn biome_tag(&self, _tag: &str, _x: i32, _y: i32, _z: i32) -> bool {
        false
    }
    fn sky_light(&self, x: i32, y: i32, z: i32) -> i32 {
        if y >= self.surface(x, z) { 15 } else { 3 }
    }
    fn block_light(&self, _x: i32, _y: i32, _z: i32) -> i32 {
        0
    }
    fn sky_darken(&self) -> i32 {
        0
    }
    fn thundering(&self) -> bool {
        false
    }
    fn sea_level(&self) -> i32 {
        63
    }
    fn world_surface(&self, x: i32, z: i32) -> i32 {
        let mut y = 319;
        while y > -64 && self.at(x, y, z) == AIR {
            y -= 1;
        }
        y + 1
    }
    fn peaceful(&self) -> bool {
        false
    }
    fn dimension_type(&self) -> &DimensionFacts {
        DimensionFacts::vanilla("minecraft:overworld").unwrap()
    }
    fn surface_slime_chance(&self, _x: i32, _y: i32, _z: i32) -> f32 {
        0.0
    }
    fn world_seed(&self) -> i64 {
        987_234_911
    }
    fn player_near(&self, _x: f64, _y: f64, _z: f64, _d: f64) -> bool {
        false
    }
}

fn validation(iters: u32) -> (u64, u64, u64) {
    let facts = BlockFacts {
        states: vec![
            facts("minecraft:air", Fluid::None, false),
            facts("minecraft:grass_block", Fluid::None, true),
            facts("minecraft:stone", Fluid::None, true),
            facts("minecraft:water", Fluid::Water, false),
            facts("minecraft:lava", Fluid::Lava, false),
            facts("minecraft:oak_leaves", Fluid::None, false),
            facts("minecraft:magma_block", Fluid::None, true),
            facts("minecraft:nether_wart_block", Fluid::None, true),
        ]
        .into(),
        air: AIR,
        woods: Default::default(),
        sign_texts: Default::default(),
        experience: Default::default(),
        contacts: Default::default(),
    };
    let data = MobData::fallback(&facts);
    let level = Level {
        facts,
        data,
        reads: Cell::new(0),
    };
    let kinds: [(&str, Species); 12] = [
        ("minecraft:zombie", Species::Zombie),
        ("minecraft:pig", Species::Pig),
        ("minecraft:bat", Species::Bat),
        ("minecraft:tropical_fish", Species::TropicalFish),
        ("minecraft:strider", Species::Strider),
        ("minecraft:hoglin", Species::Hoglin),
        ("minecraft:zombified_piglin", Species::ZombifiedPiglin),
        ("minecraft:slime", Species::Slime),
        ("minecraft:cod", Species::Cod),
        ("minecraft:guardian", Species::Guardian),
        ("minecraft:drowned", Species::Drowned),
        ("minecraft:chicken", Species::Chicken),
    ];
    let mut random = LegacyRandom::new(0x5eed);
    let mut checksum: u64 = 0;
    let mut predicate_entered = [0u64; 12];
    let mut rules_passed = [0u64; 12];
    // `direct`: skip the position gate (the fallback data gives every
    // species an OnGround placement, so water kinds would never be admitted
    // to their predicates through it; their probes call the predicate
    // directly, as a spawner or trial spawner does in the game).
    let mut check = |k: usize, x: i32, y: i32, z: i32, direct: bool, checksum: &mut u64| {
        let (entity, species) = kinds[k];
        let pos_ok = direct || spawn_rules::is_spawn_position_ok(entity, species, &level, x, y, z);
        if pos_ok {
            predicate_entered[k] += 1;
        }
        let ok = pos_ok
            && spawn_rules::check_spawn_rules(
                entity,
                species,
                &level,
                Reason::Natural,
                &mut random,
                [x, y, z],
            );
        if ok {
            rules_passed[k] += 1;
        }
        *checksum = checksum.wrapping_add(u64::from(ok));
        *checksum = checksum.wrapping_mul(1_000_003).wrapping_add(u64::from(ok));
    };
    let start = Instant::now();
    for i in 0..iters {
        let k = (i as usize) % kinds.len();
        let x = (i.wrapping_mul(37) % 128) as i32 - 64;
        let z = (i.wrapping_mul(91) % 128) as i32 - 64;
        let y = 60 + (i % 13) as i32;
        check(k, x, y, z, false, &mut checksum);
    }
    let elapsed = start.elapsed();
    // Targeted probes (outside the timed loop): each kind on terrain that
    // enters its predicate arm, so coverage does not depend on the rotating
    // positions happening to reach it.
    let column = |x: i32, z: i32| ((x as u32) ^ (z as u32).rotate_left(8)) % 64;
    let find = |want: u32, shallow: bool| {
        for x in -64..64 {
            for z in -64..64 {
                if column(x, z) == want && (!shallow || level.surface(x, z) <= 63) {
                    return (x, z);
                }
            }
        }
        unreachable!("fixture column {want}");
    };
    let plain = find(1, false);
    let water = find(3, true);
    let lava = find(9, false);
    let wart = find(23, false);
    let cave = find(31, false);
    let probes: [(usize, i32, i32, i32); 12] = [
        (0, plain.0, level.surface(plain.0, plain.1), plain.1),
        (1, plain.0, level.surface(plain.0, plain.1), plain.1),
        (2, cave.0, level.surface(cave.0, cave.1) - 2, cave.1),
        (3, water.0, level.surface(water.0, water.1), water.1),
        (4, lava.0, level.surface(lava.0, lava.1), lava.1),
        (5, wart.0, level.surface(wart.0, wart.1) + 1, wart.1),
        (6, wart.0, level.surface(wart.0, wart.1) + 1, wart.1),
        (7, plain.0, level.surface(plain.0, plain.1), plain.1),
        (8, water.0, level.surface(water.0, water.1), water.1),
        (9, water.0, level.surface(water.0, water.1), water.1),
        (10, water.0, level.surface(water.0, water.1), water.1),
        (11, plain.0, level.surface(plain.0, plain.1), plain.1),
    ];
    for _ in 0..400 {
        for &(k, x, y, z) in &probes {
            // Water kinds (tropical fish, cod, guardian, drowned) probe
            // their predicates directly; see `check` above.
            let direct = matches!(k, 3 | 8 | 9 | 10);
            check(k, x, y, z, direct, &mut checksum);
        }
    }
    // The next draw is part of the checksum: the branch must draw exactly
    // as many times, in the same order, as the base.
    checksum = checksum.wrapping_add(random.next_int() as u64);
    println!(
        "validation iters={iters} seconds={:.3} ns_per_check={:.1} state_reads={} checksum={checksum}",
        elapsed.as_secs_f64(),
        elapsed.as_nanos() as f64 / f64::from(iters.max(1)),
        level.reads.get(),
    );
    for (k, (entity, _)) in kinds.iter().enumerate() {
        println!(
            "kind={entity} predicate_entered={} rules_passed={}",
            predicate_entered[k], rules_passed[k]
        );
    }
    (checksum, level.reads.get(), elapsed.as_nanos() as u64)
}

fn surface(chunks: u32) -> u64 {
    let layout = ColumnLayout::VANILLA;
    let mut built: Vec<Chunk> = Vec::with_capacity(chunks as usize);
    for c in 0..chunks {
        let seed = c as i32 * 7919 + 13;
        let mut sections: Vec<Section> = Vec::with_capacity(layout.sections());
        for s in 0..layout.sections() {
            let base = -64 + s as i32 * 16;
            let mut values = [0u32; 4096];
            for dy in 0..16 {
                let wy = base + dy;
                for lz in 0..16 {
                    for lx in 0..16 {
                        let h = 64 + (((lx * 7 + lz * 13 + seed) % 9) + 9) % 9 - 4;
                        let v = if wy < h - 1 {
                            1
                        } else if wy == h - 1 {
                            2
                        } else if wy == h && (lx + lz) % 5 == 0 {
                            3
                        } else {
                            0
                        };
                        values[(dy as usize) << 8 | (lz as usize) << 4 | lx as usize] = v;
                    }
                }
            }
            let section = Section {
                blocks: Section::from_blocks(&values),
                ..Default::default()
            };
            sections.push(section);
        }
        built.push(Chunk::from_sections(
            c as i32,
            (c as i32) * 3,
            layout,
            &mut sections,
        ));
    }
    let mut checksum: u64 = 0;
    let start = Instant::now();
    for chunk in &built {
        for lz in 0..16 {
            for lx in 0..16 {
                let world_x = chunk.x * 16 + lx;
                let world_z = chunk.z * 16 + lz;
                let top = chunk.world_surface(world_x, world_z, |id| id == 0);
                let motion = chunk.motion_blocking(world_x, world_z, |id| id != 0 && id != 3);
                checksum = checksum
                    .wrapping_mul(1_000_003)
                    .wrapping_add(top as u64)
                    .wrapping_add(motion as u64);
            }
        }
    }
    let elapsed = start.elapsed();
    println!(
        "surface chunks={chunks} seconds={:.3} ns_per_chunk={:.1} checksum={checksum}",
        elapsed.as_secs_f64(),
        elapsed.as_nanos() as f64 / f64::from(chunks.max(1)),
    );
    checksum
}

fn main() {
    let mut args = std::env::args().skip(1);
    let iters: u32 = args.next().and_then(|a| a.parse().ok()).unwrap_or(300_000);
    let chunks: u32 = args.next().and_then(|a| a.parse().ok()).unwrap_or(512);
    let (v, _, _) = validation(iters);
    let s = surface(chunks);
    black_box((v, s));
}
