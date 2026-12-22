//! Deterministic light-only bench: full `light_chunk` and incremental
//! `relight` on block changes, in a fixed-seed synthetic world (no resource
//! files, no generation). `gen_light_bench` times the whole streaming
//! pipeline to first-lit; this one isolates the light engine's two paths —
//! lighting a fresh 3x3 neighbourhood, and the decrease/increase relight a
//! server pays per block edit, singly, in batches and across chunk borders.
//!
//!     cargo run --release -p horizon-client-render --example lighting_bench --
//!         [--seed 1234] [--chunks 2] [--repeats 9] [--json]
//!     cargo run --release -p horizon-client-render --example lighting_bench -- --small
//!
//! `--chunks R` builds a (2R+1)x(2R+1) chunk world. `--small` (alias
//! `--callgrind`) shrinks it to 3x3 chunks and 3 timed cycles, for
//! `valgrind --tool=callgrind` instruction counts. Every phase is a balanced
//! toggle (place, then restore the blocks that were there at phase entry), so
//! the world — and the hash over all block states and light nibbles — must be
//! identical after every cycle and at the end; a mismatch exits non-zero.
//! Tables are `LightTables::new`: dampening and emission
//! only, no face-occlusion shapes (those need the resources' occlusion file).
use horizon_client_render::{
    blocks::{BlockFacts, Fluid, RenderShape, Sounds, StateFacts},
    chunk::{Chunk, Light, MIN_Y},
    light::{LightChanges, LightTables, apply_lighting, light_chunk, relight},
};
use horizon_world::registry::BlockStateId;
use std::{
    collections::{HashMap, HashSet},
    hash::{Hash, Hasher},
    hint::black_box,
    process::ExitCode,
    sync::Arc,
    time::Instant,
};

type World = HashMap<(i32, i32), Arc<Chunk>>;
type Pos = (i32, i32, i32);

const AIR: u32 = 0;
const STONE: u32 = 1;
const GLASS: u32 = 2;
const LEAVES: u32 = 3;
const WATER: u32 = 4;
const TORCH: u32 = 5;
const GLOWSTONE: u32 = 6;
const LAMP: u32 = 7;

fn state(name: &str, emission: u8, dampening: u8) -> StateFacts {
    let empty: Arc<str> = Arc::from("");
    StateFacts {
        name: Arc::from(name),
        emission,
        dynamic_light: false,
        dampening,
        skylight_down: false,
        shape_occlusion: false,
        can_occlude: dampening >= 15,
        solid_render: false,
        hardness: 0.0,
        requires_tool: false,
        replaceable: false,
        random_ticks: false,
        block_entity: false,
        render_shape: RenderShape::Model,
        destroy_overlay: false,
        full_collision: false,
        friction: 0.0,
        explosion_resistance: 0.0,
        item: empty.clone(),
        pick_item: empty.clone(),
        sounds: Sounds {
            volume: 0.0,
            pitch: 0.0,
            break_sound: empty.clone(),
            fall: empty.clone(),
            step: empty.clone(),
            hit: empty.clone(),
            place: empty,
        },
        fluid: Fluid::None,
        fluid_level: 0,
        fluid_falling: false,
        waterlogged: false,
        random_offset: false,
        outline_offset: false,
        spawn_terrain_particles: true,
        legacy_solid: false,
        sturdy_full: 0,
        classes: Arc::from([]),
        outline: Arc::from([]),
        outline_edges: Arc::from([]),
        map_color: 0,
    }
}

/// Dampening/emission mirroring the vanilla kinds the phases exercise:
/// opaque solid, glass, leaves, water, and emitters at 14/15/7.
fn tables() -> LightTables {
    let facts = BlockFacts {
        states: vec![
            state("minecraft:air", 0, 0),
            state("minecraft:stone", 0, 15),
            state("minecraft:glass", 0, 1),
            state("minecraft:oak_leaves", 0, 2),
            state("minecraft:water", 0, 2),
            state("minecraft:torch", 14, 0),
            state("minecraft:glowstone", 15, 0),
            state("minecraft:soul_lantern", 7, 0),
        ]
        .into(),
        contacts: Default::default(),
        air: BlockStateId(0),
        woods: HashMap::new(),
        sign_texts: HashMap::new(),
        experience: HashMap::new(),
    };
    LightTables::new(&facts)
}

struct Rng(u64);
impl Rng {
    fn next(&mut self) -> u64 {
        let mut x = self.0;
        x ^= x << 13;
        x ^= x >> 7;
        x ^= x << 17;
        self.0 = x;
        x.wrapping_mul(0x2545_F491_4F6C_DD1D)
    }
    fn below(&mut self, n: u64) -> u64 {
        self.next() % n
    }
}

fn hash2(seed: u64, x: i32, z: i32) -> u64 {
    let mut h = seed
        ^ (x as i64 as u64).wrapping_mul(0xBF58_476D_1CE4_E5B9)
        ^ (z as i64 as u64).wrapping_mul(0x94D0_49BB_1331_11EB);
    h ^= h >> 29;
    h = h.wrapping_mul(0xBF58_476D_1CE4_E5B9);
    h ^ (h >> 32)
}

/// Highest solid block of the seeded terrain column.
fn top(x: i32, z: i32, seed: u64) -> i32 {
    64 + (hash2(seed, x, z) % 13) as i32 - 6
}

fn raw_set(world: &mut World, x: i32, y: i32, z: i32, state: u32) {
    // Canopies of edge chunks spill past the world; those cells are dropped.
    if let Some(chunk) = world.get_mut(&(x >> 4, z >> 4)) {
        Arc::make_mut(chunk).set(x & 15, y, z & 15, state);
    }
}

/// The seeded world, fully lit: rolling stone terrain with air pockets,
/// leaves canopies, scattered glowstone on the surface, and a sealed room
/// underground for the block-light-only phase.
fn build_world(seed: u64, radius: i32) -> World {
    let mut world: World = HashMap::new();
    for cz in -radius..=radius {
        for cx in -radius..=radius {
            let mut chunk = Chunk::empty(cx, cz);
            for lz in 0..16 {
                for lx in 0..16 {
                    let (x, z) = (cx * 16 + lx, cz * 16 + lz);
                    let top = top(x, z, seed);
                    for y in MIN_Y..=top {
                        let mut h = hash2(seed ^ 0xC0FFEE, x, y.wrapping_mul(131) + z);
                        h ^= h >> 29;
                        if y > MIN_Y + 16 && y < top - 2 && h.is_multiple_of(197) {
                            continue; // cave pocket
                        }
                        chunk.set(lx, y, lz, STONE);
                    }
                    if hash2(seed ^ 0xB10C, x, z).is_multiple_of(251) {
                        chunk.set(lx, top + 1, lz, GLOWSTONE);
                    }
                    if hash2(seed ^ 0x7EEE, x, z).is_multiple_of(61) {
                        // Trunk, with the canopy added in a second pass.
                        for y in top + 1..=top + 3 {
                            chunk.set(lx, y, lz, STONE);
                        }
                    }
                }
            }
            world.insert((cx, cz), Arc::new(chunk));
        }
    }
    // Canopies (may cross chunk borders) and the sealed room.
    let keys: Vec<(i32, i32)> = world.keys().copied().collect();
    for &(cx, cz) in &keys {
        for lz in 0..16 {
            for lx in 0..16 {
                let (x, z) = (cx * 16 + lx, cz * 16 + lz);
                if !hash2(seed ^ 0x7EEE, x, z).is_multiple_of(61) {
                    continue;
                }
                let base = top(x, z, seed) + 3;
                for dy in 0..3i32 {
                    for dz in -1..=1i32 {
                        for dx in -1..=1i32 {
                            if dx == 0 && dz == 0 && dy < 2 {
                                continue;
                            }
                            if (dx.abs() + dz.abs() + dy) % 3 != 0 {
                                raw_set(&mut world, x + dx, base + dy, z + dz, LEAVES);
                            }
                        }
                    }
                }
            }
        }
    }
    for z in -4..=4 {
        for x in -4..=4 {
            for y in 40..=43 {
                raw_set(&mut world, x, y, z, AIR);
            }
        }
    }
    let tables = tables();
    let lit: Vec<((i32, i32), Arc<Chunk>)> = world
        .iter()
        .map(|(&(cx, cz), chunk)| {
            let region: [[Option<&Chunk>; 3]; 3] = std::array::from_fn(|dz| {
                std::array::from_fn(|dx| {
                    world
                        .get(&(cx + dx as i32 - 1, cz + dz as i32 - 1))
                        .map(AsRef::as_ref)
                })
            });
            let mut lit = (**chunk).clone();
            apply_lighting(&mut lit, light_chunk(&region, &tables, true));
            ((cx, cz), Arc::new(lit))
        })
        .collect();
    lit.into_iter().collect()
}

/// Write the edits, then relight the ones that can change light (what the
/// server's edit path does). Returns how many positions were relit.
fn edit(
    world: &mut World,
    tables: &LightTables,
    sky: bool,
    edits: &[(i32, i32, i32, u32)],
    changed: &mut LightChanges,
) -> usize {
    let mut positions: Vec<Pos> = Vec::with_capacity(edits.len());
    for &(x, y, z, next) in edits {
        let chunk = world.get_mut(&(x >> 4, z >> 4)).expect("chunk in world");
        let old = Arc::make_mut(chunk).set(x & 15, y, z & 15, next);
        if tables.differs(old, next) {
            positions.push((x, y, z));
        }
    }
    let ops = positions.len();
    if ops > 0 {
        relight(world, tables, sky, &positions, false, changed);
    }
    ops
}

fn block_at(world: &World, x: i32, y: i32, z: i32) -> u32 {
    world[&(x >> 4, z >> 4)].get(x & 15, y, z & 15)
}

/// The blocks at `edits`' positions as the world holds them now, so a phase
/// can put back exactly what was there at its entry (surface glowstone,
/// leaves, a trunk) instead of clearing to air. A position edited more than
/// once keeps its first entry value.
fn snapshot(world: &World, edits: &[(i32, i32, i32, u32)]) -> Vec<(i32, i32, i32, u32)> {
    let mut seen: HashSet<Pos> = HashSet::with_capacity(edits.len());
    let mut saved = Vec::with_capacity(edits.len());
    for &(x, y, z, _) in edits {
        if seen.insert((x, y, z)) {
            saved.push((x, y, z, block_at(world, x, y, z)));
        }
    }
    saved
}

/// Canonical hash of returned full-light results: every chunk key and every
/// packed block/sky nibble, expanded through `Light::get` so the storage
/// form (`Uniform`/`Sky`/`Full`) cannot change the answer.
fn lights_hash(lit: &[Vec<Light>], keys: &[(i32, i32)]) -> u64 {
    let mut hash = std::collections::hash_map::DefaultHasher::new();
    for (key, lights) in keys.iter().zip(lit) {
        key.hash(&mut hash);
        for section in lights {
            for i in 0..4096 {
                section.get(i).hash(&mut hash);
            }
        }
    }
    hash.finish()
}

fn world_hash(world: &World) -> u64 {
    let mut keys: Vec<(i32, i32)> = world.keys().copied().collect();
    keys.sort_unstable();
    let mut hash = std::collections::hash_map::DefaultHasher::new();
    let mut ids = Box::new([0u32; 4096]);
    for key in keys {
        key.hash(&mut hash);
        for section in &world[&key].sections {
            section.unpack(&mut ids);
            ids.hash(&mut hash);
            (0..4096)
                .map(|i| section.light.get(i))
                .for_each(|v| v.hash(&mut hash));
        }
    }
    hash.finish()
}

struct Phase {
    name: &'static str,
    ops_per_cycle: usize,
    median_ns: f64,
    min_ns: f64,
}

fn median(samples: &mut [f64]) -> f64 {
    samples.sort_by(f64::total_cmp);
    let n = samples.len();
    if n % 2 == 1 {
        samples[n / 2]
    } else {
        (samples[n / 2 - 1] + samples[n / 2]) / 2.0
    }
}

fn run_phase(
    name: &'static str,
    cycles: usize,
    reps: usize,
    world: &mut World,
    tables: &LightTables,
    mut scenario: impl FnMut(&mut World, &LightTables, &mut LightChanges) -> usize,
) -> Result<Phase, String> {
    let mut changed = LightChanges::default();
    // One untimed cycle: warms the scratch pools and fixes the hash the
    // balanced toggle must restore after every timed cycle.
    black_box(scenario(world, tables, &mut changed));
    let want = world_hash(world);
    let mut samples = Vec::with_capacity(cycles);
    let mut ops = 0;
    for cycle in 0..cycles {
        // One sample times `reps` whole scenarios, so a sub-microsecond
        // single-edit phase is measured over ~a millisecond, not one timer
        // read; the reported cycle time is the sample divided by `reps`.
        let started = Instant::now();
        for _ in 0..reps {
            let done = scenario(world, tables, &mut changed);
            if ops == 0 {
                ops = done;
                if ops == 0 {
                    return Err(format!("phase {name} relit nothing"));
                }
            } else if done != ops {
                return Err(format!(
                    "phase {name} changed work between cycles: {ops} -> {done}"
                ));
            }
        }
        let elapsed = started.elapsed().as_secs_f64() * 1e9 / reps as f64;
        if world_hash(world) != want {
            return Err(format!(
                "phase {name} cycle {cycle} left a different world (hash)"
            ));
        }
        samples.push(elapsed);
    }
    let min_ns = samples.iter().copied().fold(f64::INFINITY, f64::min);
    let median_ns = median(&mut samples);
    Ok(Phase {
        name,
        ops_per_cycle: ops,
        median_ns,
        min_ns,
    })
}

fn print_phase(phase: &Phase) {
    println!(
        "{:<18} {:>12.2} ns/cycle (min {:>12.2}), {:>9} ops/cycle, {:>10.2} ns/op",
        phase.name,
        phase.median_ns,
        phase.min_ns,
        phase.ops_per_cycle,
        phase.median_ns / phase.ops_per_cycle as f64,
    );
}

/// The full-light phase, timed apart from the edit phases: `light_chunk`
/// takes immutable chunks and returns fresh lighting, so the returned
/// lighting is retained and its canonical nibble hash checked outside the
/// timed interval — a changed result fails here even though the input world
/// (and its hash) never moves.
fn run_full_phase(cycles: usize, world: &World, tables: &LightTables) -> Result<Phase, String> {
    let mut keys: Vec<(i32, i32)> = world.keys().copied().collect();
    keys.sort_unstable();
    if keys.is_empty() {
        return Err("full_light_chunk lit nothing".to_owned());
    }
    let compute = |world: &World, retained: &mut Vec<Vec<Light>>| {
        for &(cx, cz) in &keys {
            let region: [[Option<&Chunk>; 3]; 3] = std::array::from_fn(|dz| {
                std::array::from_fn(|dx| {
                    world
                        .get(&(cx + dx as i32 - 1, cz + dz as i32 - 1))
                        .map(AsRef::as_ref)
                })
            });
            retained.push(light_chunk(&region, tables, true));
        }
    };
    let mut retained: Vec<Vec<Light>> = Vec::with_capacity(keys.len());
    compute(world, &mut retained);
    let want = lights_hash(&retained, &keys);
    let want_world = world_hash(world);
    let mut samples = Vec::with_capacity(cycles);
    for cycle in 0..cycles {
        retained.clear();
        let started = Instant::now();
        compute(world, &mut retained);
        let elapsed = started.elapsed().as_secs_f64() * 1e9;
        if lights_hash(&retained, &keys) != want {
            return Err(format!(
                "full_light_chunk cycle {cycle} returned different lighting (hash)"
            ));
        }
        if world_hash(world) != want_world {
            return Err(format!(
                "full_light_chunk cycle {cycle} left a different world (hash)"
            ));
        }
        samples.push(elapsed);
    }
    let min_ns = samples.iter().copied().fold(f64::INFINITY, f64::min);
    let median_ns = median(&mut samples);
    Ok(Phase {
        name: "full_light_chunk",
        ops_per_cycle: keys.len(),
        median_ns,
        min_ns,
    })
}

fn usage() -> &'static str {
    "usage: lighting_bench [--seed N] [--chunks N] [--repeats N] [--json] [--small|--callgrind]"
}

fn main() -> ExitCode {
    match run() {
        Ok(()) => ExitCode::SUCCESS,
        Err(error) => {
            eprintln!("lighting_bench: {error}");
            ExitCode::FAILURE
        }
    }
}

fn run() -> Result<(), String> {
    let mut seed: u64 = 1234;
    let mut chunk_radius: i32 = 2;
    let mut cycles: usize = 9;
    let mut json = false;
    let mut small = false;
    let mut args = std::env::args().skip(1).peekable();
    while let Some(arg) = args.next() {
        let (key, inline) = match arg.split_once('=') {
            Some((k, v)) => (k.to_owned(), Some(v.to_owned())),
            None => (arg.clone(), None),
        };
        let mut value = |name: &str| -> Result<String, String> {
            match inline.clone() {
                Some(v) => Ok(v),
                None => args
                    .next()
                    .ok_or_else(|| format!("{name} requires a value\n{}", usage())),
            }
        };
        match key.as_str() {
            "--json" => json = true,
            "--small" | "--callgrind" => small = true,
            "--seed" => seed = value("--seed")?.parse().map_err(|_| usage().to_owned())?,
            "--chunks" | "--radius" => {
                chunk_radius = value("--chunks")?.parse().map_err(|_| usage().to_owned())?
            }
            "--repeats" | "--cycles" => {
                cycles = value("--repeats")?
                    .parse()
                    .map_err(|_| usage().to_owned())?
            }
            "--help" | "-h" => {
                println!("{}", usage());
                return Ok(());
            }
            _ => return Err(format!("unknown argument {arg}\n{}", usage())),
        }
    }
    if !(1..=4).contains(&chunk_radius) || cycles == 0 {
        return Err(format!(
            "--chunks must be 1..=4 and --repeats >= 1\n{}",
            usage()
        ));
    }
    if small {
        chunk_radius = 1;
        cycles = cycles.min(3);
    }

    let table = tables();
    let mut world = build_world(seed, chunk_radius);
    let chunks = world.len();
    // Every phase must restore this world; checked again at the end.
    let initial_hash = world_hash(&world);

    // Seeded burst edits, fixed before timing, restored from a snapshot.
    let mut burst_rng = Rng(seed ^ 0xBEEF);
    let burst: Vec<(i32, i32, i32, u32)> = (0..192)
        .map(|_| {
            let x = burst_rng.below(25) as i32 - 12;
            let z = burst_rng.below(25) as i32 - 12;
            let y = top(x, z, seed) + 1 + burst_rng.below(12) as i32;
            let state = [TORCH, STONE, LEAVES, GLASS][burst_rng.below(4) as usize];
            (x, y, z, state)
        })
        .collect();

    let wall: Vec<(i32, i32, i32, u32)> = (-8..=8)
        .flat_map(|z| {
            let base = top(8, z, seed);
            (1..=6).map(move |dy| (8, base + dy, z, STONE))
        })
        .collect();
    // Touches the x=15/16 and z=15/16 chunk borders and the (-1,-1) corner.
    let border: Vec<(i32, i32, i32, u32)> = [
        (15, 8),
        (16, 8),
        (15, 15),
        (16, 16),
        (0, -1),
        (-1, -1),
        (-16, 0),
        (0, 16),
    ]
    .iter()
    .flat_map(|&(x, z)| {
        let y = top(x, z, seed) + 1;
        [(x, y, z, TORCH), (x, y + 1, z, STONE)]
    })
    .collect();

    // Phase-entry blocks, captured once up front: each phase restores its
    // entry state, so an entry snapshot stays the entry state for its phase.
    let surf8 = top(8, 8, seed);
    let at_saved = snapshot(&world, &[(8, surf8 + 1, 8, AIR)]);
    let sky_saved = snapshot(&world, &[(8, 120, 8, AIR)]);
    let variety_y = top(4, 4, seed) + 1;
    let variety_saved = snapshot(&world, &[(4, variety_y, 4, AIR)]);
    let wall_saved = snapshot(&world, &wall);
    let burst_saved = snapshot(&world, &burst);
    let border_saved = snapshot(&world, &border);
    let cave_saved = snapshot(&world, &[(0, 42, 0, TORCH)]);

    let mut phases: Vec<Phase> = Vec::new();
    phases.push(run_full_phase(cycles, &world, &table)?);
    if !json {
        print_phase(phases.last().unwrap());
    }

    let mut add =
        |name: &'static str,
         reps: usize,
         scenario: &mut dyn FnMut(&mut World, &LightTables, &mut LightChanges) -> usize|
         -> Result<(), String> {
            let reps = if small { (reps / 10).max(1) } else { reps };
            phases.push(run_phase(
                name,
                cycles,
                reps,
                &mut world,
                &table,
                |w, t, c| scenario(w, t, c),
            )?);
            if !json {
                print_phase(phases.last().unwrap());
            }
            Ok(())
        };

    // Each toggle captures its entry block before the phase, so restoring
    // puts back whatever the fixture held there (air, glowstone, leaves).
    let toggle = |at: Pos, next: u32, saved: Vec<(i32, i32, i32, u32)>| {
        move |world: &mut World, tables: &LightTables, changed: &mut LightChanges| {
            let place = [(at.0, at.1, at.2, next)];
            edit(world, tables, true, &place, changed) + edit(world, tables, true, &saved, changed)
        }
    };
    let at = (8, surf8 + 1, 8);
    add(
        "single_opaque",
        1000,
        &mut toggle(at, STONE, at_saved.clone()),
    )?;
    add("single_torch", 1000, &mut toggle(at, TORCH, at_saved))?;
    add(
        "single_sky_block",
        1000,
        &mut toggle((8, 120, 8), STONE, sky_saved),
    )?;
    let mut variety = move |world: &mut World, tables: &LightTables, changed: &mut LightChanges| {
        let mut ops = 0;
        for next in [GLOWSTONE, TORCH, LAMP, GLASS, LEAVES, WATER] {
            ops += edit(world, tables, true, &[(4, variety_y, 4, next)], changed);
        }
        ops + edit(world, tables, true, &variety_saved, changed)
    };
    add("emitter_variety", 200, &mut variety)?;

    let mut wall_phase = move |world: &mut World,
                               tables: &LightTables,
                               changed: &mut LightChanges| {
        edit(world, tables, true, &wall, changed) + edit(world, tables, true, &wall_saved, changed)
    };
    add("clustered_wall", 50, &mut wall_phase)?;

    let mut burst_phase =
        move |world: &mut World, tables: &LightTables, changed: &mut LightChanges| {
            edit(world, tables, true, &burst, changed)
                + edit(world, tables, true, &burst_saved, changed)
        };
    add("clustered_burst", 5, &mut burst_phase)?;

    let mut border_phase =
        move |world: &mut World, tables: &LightTables, changed: &mut LightChanges| {
            edit(world, tables, true, &border, changed)
                + edit(world, tables, true, &border_saved, changed)
        };
    add("chunk_border", 100, &mut border_phase)?;

    let mut cave = move |world: &mut World, tables: &LightTables, changed: &mut LightChanges| {
        let place = [(0, 42, 0, TORCH)];
        edit(world, tables, false, &place, changed)
            + edit(world, tables, false, &cave_saved, changed)
    };
    add("cave_torch_no_sky", 1000, &mut cave)?;

    let checksum = world_hash(&world);
    if checksum != initial_hash {
        return Err("phases did not restore the entry world (hash)".to_owned());
    }
    let checksum = format!("{checksum:016x}");
    if json {
        println!(
            "{}",
            serde_json::json!({
                "benchmark": "lighting",
                "unit": "ns/cycle",
                "seed": seed,
                "chunks": chunks,
                "chunk_radius": chunk_radius,
                "cycles": cycles,
                "small": small,
                "checksum": checksum,
                "phases": phases.iter().map(|p| serde_json::json!({
                    "name": p.name,
                    "ops_per_cycle": p.ops_per_cycle,
                    "median_ns": p.median_ns,
                    "min_ns": p.min_ns,
                    "median_ns_per_op": p.median_ns / p.ops_per_cycle as f64,
                })).collect::<Vec<_>>(),
            })
        );
    } else {
        println!(
            "lighting_bench seed {seed}, {chunks} chunks, {cycles} samples/phase: checksum {checksum}"
        );
    }
    Ok(())
}
