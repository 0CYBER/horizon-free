//! Deterministic random-tick *execution* bench (not selection: that is
//! `random_tick_eligibility_bench`). Drives the real server tick phases
//! from `horizon_world::level` — scheduled block/fluid ticks, then
//! `tick_chunk_random_masked` over every chunk (the game's masked path),
//! then block events — over a fixed-seed fixture with vanilla
//! `random_tick_speed` (3):
//!
//! - crops: wheat and beetroot on farmland (wet rows near a water
//!   trench, dry rows that drain), sugar-cane-style neighbour scans via
//!   the crop growth-speed query;
//! - ice/snow: an ice band with a snow layer on alternate columns under
//!   full block light (melts), plus precipitation snow forming on
//!   column tops;
//! - fire: oak-plank rows with scheduled fire ticks that age, spread
//!   and burn out (the scheduled phase);
//! - leaves: `distance=7, persistent=false` oak leaves decaying;
//! - grass: dirt under grass blocks spreading into neighbouring dirt.
//!
//! ```text
//! cargo run --profile fast -p horizon-client-lib \
//!   --example random_tick_execution_bench -- \
//!   .local/horizon-client/26.3 [--json] [--repeats N] [--small]
//!   [--ticks N] [--radius N] [--seed N]
//! ```
//!
//! Each repeat rebuilds the identical fixture (setup outside the timed
//! region), ticks `--ticks` world ticks, and hashes the end state
//! (every chunk section, emission count, scheduled-tick counts, RNG
//! state). All repeats must hash identically or the bench exits 2.
//! `--small` (3x3 chunks) is the callgrind-sized mode.
//! `--repeats` samples report median + MAD ns/tick per phase
//! (`scheduled`, `random`, `block_events`, `total`).
extern crate horizon_client_lib as horizon_client;

use horizon_client::{
    blocks::BlockFacts,
    chunk::{Chunk, MIN_Y},
    fast_hash::FxHashMap,
    random_tick_sections::RandomTickSections,
};
use horizon_core::{
    position::{BlockPos, ChunkPos},
    random::LegacyRandom,
    ticks::TickPriority,
};
use horizon_world::{
    level::{
        Behaviours, GameRules, LevelAccess, LevelEvent, Precipitation, PrecipitationKind,
        RandomTickMaskUpdate, Ticks, data,
    },
    registry::{BlockRegistry, BlockStateId},
};
use serde_json::{Value, json};
use std::{
    error::Error,
    hash::{DefaultHasher, Hash, Hasher},
    path::{Path, PathBuf},
    sync::Arc,
    time::Instant,
};

type BenchError = Box<dyn Error>;

/// Vanilla `randomTickSpeed` default and the `ServerLevel.tickChunk` draw count.
const SPEED: i32 = 3;
const DEFAULT_SEED: i64 = 1234;

/// In-memory level over `Chunk` storage, mirroring the game's storage
/// answer: reads outside loaded chunks are air, writes go through
/// `Chunk::set`. Block light is 15 in the crop/ice band (ice and snow
/// melt, crops pace with sky light) and 0 in the upper grass/fire band
/// so that band's snow layer persists instead of melting on its first
/// random tick. The precipitation answer is a snow biome whose column
/// top is found by scanning the column — this bench level's heightmap.
struct BenchLevel {
    chunks: FxHashMap<(i32, i32), Arc<Chunk>>,
    random: LegacyRandom,
    time: i64,
    events: u64,
    air: BlockStateId,
    water: BlockStateId,
}

impl horizon_world::level::BlockEntityNeighbors for BenchLevel {}

impl BenchLevel {
    fn column_top(&self, x: i32, z: i32) -> i32 {
        (MIN_Y..MIN_Y + 384)
            .rev()
            .find(|&y| self.block_state(BlockPos::new(x, y, z)) != self.air)
            .unwrap_or(MIN_Y)
            + 1
    }
}

impl LevelAccess for BenchLevel {
    fn block_state(&self, pos: BlockPos) -> BlockStateId {
        self.chunks
            .get(&(pos.x >> 4, pos.z >> 4))
            .map_or(self.air, |c| c.block(pos.x, pos.y, pos.z))
    }
    fn set_raw(&mut self, pos: BlockPos, state: BlockStateId) -> Option<BlockStateId> {
        let chunk = self.chunks.get_mut(&(pos.x >> 4, pos.z >> 4))?;
        Some(BlockStateId(
            Arc::make_mut(chunk).set(pos.x, pos.y, pos.z, state.0),
        ))
    }
    fn is_loaded(&self, pos: BlockPos) -> bool {
        self.chunks.contains_key(&(pos.x >> 4, pos.z >> 4))
    }
    fn random(&mut self) -> &mut LegacyRandom {
        &mut self.random
    }
    fn game_time(&self) -> i64 {
        self.time
    }
    fn game_rules(&self) -> GameRules {
        GameRules {
            random_tick_speed: SPEED,
            ..Default::default()
        }
    }
    fn block_light(&self, pos: BlockPos) -> i32 {
        if pos.y >= 80 { 0 } else { 15 }
    }
    fn is_raining(&self) -> bool {
        true
    }
    fn precipitation(&self, pos: BlockPos) -> Option<Precipitation> {
        let top = BlockPos::new(pos.x, self.column_top(pos.x, pos.z), pos.z);
        let freezes_below = self.block_state(BlockPos::new(pos.x, top.y - 1, pos.z)) == self.water;
        Some(Precipitation {
            top,
            freezes_below,
            snows_at_top: true,
            kind: PrecipitationKind::Snow,
        })
    }
    fn emit(&mut self, _event: LevelEvent) {
        self.events += 1;
    }
}

struct States {
    stone: u32,
    farmland: u32,
    wheat: u32,
    beetroot: u32,
    dirt: u32,
    grass: u32,
    ice: u32,
    snow: u32,
    leaves: u32,
    planks: u32,
    fire: u32,
    water: BlockStateId,
    air: BlockStateId,
}

fn resolve(registry: &BlockRegistry, name: &str, props: &[(&str, &str)]) -> BlockStateId {
    registry
        .tolerant_state_id(name, props)
        .unwrap_or_else(|| panic!("no state {name} {props:?} in registry"))
}

fn states(registry: &BlockRegistry) -> States {
    let mc = "minecraft:";
    let id =
        |name: &str, props: &[(&str, &str)]| resolve(registry, &format!("{mc}{name}"), props).0;
    States {
        stone: id("stone", &[]),
        farmland: id("farmland", &[("moisture", "7")]),
        wheat: id("wheat", &[("age", "0")]),
        beetroot: id("beetroots", &[("age", "0")]),
        dirt: id("dirt", &[]),
        grass: id("grass_block", &[]),
        ice: id("ice", &[]),
        snow: id("snow", &[("layers", "1")]),
        leaves: id("oak_leaves", &[("distance", "7"), ("persistent", "false")]),
        planks: id("oak_planks", &[]),
        fire: id("fire", &[("age", "0")]),
        water: resolve(registry, "minecraft:water", &[]),
        air: resolve(registry, "minecraft:air", &[]),
    }
}

#[derive(Default)]
struct Counts {
    wheat_beetroot: u64,
    farmland: u64,
    ice_snow: u64,
    leaves: u64,
    fires: u64,
    grass: u64,
}

/// Build one fixture world. `keys` are the chunk coordinates in tick
/// order (sorted, so hash-map order never enters the run).
fn build(
    behaviours: &Behaviours,
    st: &States,
    radius: i32,
    seed: i64,
) -> (BenchLevel, Ticks, Vec<(i32, i32)>, Counts) {
    let mut counts = Counts::default();
    let mut level = BenchLevel {
        chunks: FxHashMap::default(),
        random: LegacyRandom::new(seed),
        time: 0,
        events: 0,
        air: st.air,
        water: st.water,
    };
    let mut ticks = Ticks::new(seed as i32);
    let mut keys = Vec::new();
    let fire_block = behaviours.block(BlockStateId(st.fire));
    for cz in -radius..=radius {
        for cx in -radius..=radius {
            keys.push((cx, cz));
            let mut chunk = Chunk::empty(cx, cz);
            chunk.lit = true;
            let set = |chunk: &mut Chunk, lx: i32, y: i32, lz: i32, state: u32| {
                chunk.set(cx * 16 + lx, y, cz * 16 + lz, state);
            };
            for lz in 0..16 {
                for lx in 0..16 {
                    // Section 8 (y 64..66): crops / water / ice / leaves.
                    if lx < 8 {
                        set(&mut chunk, lx, 64, lz, st.farmland);
                        counts.farmland += 1;
                        set(
                            &mut chunk,
                            lx,
                            65,
                            lz,
                            if lx < 4 { st.wheat } else { st.beetroot },
                        );
                        counts.wheat_beetroot += 1;
                    } else if lx == 8 {
                        set(&mut chunk, lx, 64, lz, st.water.0);
                    } else if lx < 12 {
                        set(&mut chunk, lx, 64, lz, st.stone);
                        set(&mut chunk, lx, 65, lz, st.ice);
                        counts.ice_snow += 1;
                        if lz % 2 == 0 {
                            set(&mut chunk, lx, 66, lz, st.snow);
                            counts.ice_snow += 1;
                        }
                    } else {
                        set(&mut chunk, lx, 64, lz, st.dirt);
                        set(&mut chunk, lx, 65, lz, st.leaves);
                        set(&mut chunk, lx, 66, lz, st.leaves);
                        counts.leaves += 2;
                    }
                    // Section 9 (y 80..81): fire rows / grass rows.
                    if lx < 8 {
                        set(&mut chunk, lx, 80, lz, st.planks);
                        if lx % 3 == 0 && lz % 3 == 0 {
                            set(&mut chunk, lx, 81, lz, st.fire);
                            counts.fires += 1;
                        }
                    } else {
                        set(&mut chunk, lx, 80, lz, st.dirt);
                        // lx == 8 is a bare dirt strip: a valid spread
                        // target for the lx == 9 grass (dirt under grass
                        // never passes the top-face light test). A snow
                        // layer over the whole band keeps the grass alive
                        // (`snowy_can_stay_alive` accepts snow above) and
                        // makes the strip a valid target; the band's zero
                        // block light keeps that snow from melting.
                        // Snow directly above the block it protects: the
                        // dirt strip at 81, the grass rows at 82.
                        set(&mut chunk, lx, if lx > 8 { 82 } else { 81 }, lz, st.snow);
                        counts.ice_snow += 1;
                        if lx > 8 {
                            set(&mut chunk, lx, 81, lz, st.grass);
                            counts.grass += 1;
                        }
                    }
                }
            }
            level.chunks.insert((cx, cz), Arc::new(chunk));
            ticks
                .add_empty_chunk(ChunkPos::new(cx, cz))
                .expect("fixture chunk registration");
            // Stagger the first fire ticks deterministically.
            for lz in (0..16).filter(|lz| lz % 3 == 0) {
                for lx in (0..8).filter(|lx| lx % 3 == 0) {
                    let delay = ((lx * 16 + lz) % 29) + 1;
                    ticks.schedule_block(
                        0,
                        BlockPos::new(cx * 16 + lx, 81, cz * 16 + lz),
                        fire_block,
                        delay,
                        TickPriority::Normal,
                    );
                }
            }
        }
    }
    keys.sort_unstable();
    (level, ticks, keys, counts)
}

struct Run {
    scheduled_ns_per_tick: f64,
    random_ns_per_tick: f64,
    block_events_ns_per_tick: f64,
    hash: u64,
    events: u64,
    counts: Counts,
    /// Grass blocks (any state of the block, snowy or not) standing at
    /// the end: placed plus any the spreading ticks grew into the bare
    /// dirt strip, which sit under snow and so are `snowy=true`.
    grass_end: u64,
}

/// One full untimed build plus `nticks` timed world ticks. Setup and
/// the end-state hash are outside the timed phases.
fn run_once(
    behaviours: &Behaviours,
    facts: &BlockFacts,
    st: &States,
    radius: i32,
    seed: i64,
    nticks: usize,
) -> Run {
    let (mut level, mut ticks, keys, counts) = build(behaviours, st, radius, seed);
    let mut cache = RandomTickSections::default();
    let (mut scheduled_ns, mut random_ns, mut block_events_ns) = (0.0f64, 0.0f64, 0.0f64);
    for _ in 0..nticks {
        level.time += 1;
        ticks.begin_handling_tick();
        let start = Instant::now();
        behaviours.tick_scheduled(&mut level, &mut ticks);
        scheduled_ns += start.elapsed().as_secs_f64() * 1e9;
        let start = Instant::now();
        for &(x, z) in &keys {
            behaviours.tick_chunk_random_masked(
                &mut level,
                &mut ticks,
                ChunkPos::new(x, z),
                |lvl, from| {
                    let now = lvl.chunks[&(x, z)].clone();
                    cache
                        .next_masked(
                            (x, z),
                            &now,
                            facts,
                            |id| behaviours.random_tick_candidate(BlockStateId(id)),
                            from,
                        )
                        .map(|(y, mask)| (y, RandomTickMaskUpdate::Replace(Some(mask))))
                },
            );
        }
        random_ns += start.elapsed().as_secs_f64() * 1e9;
        let start = Instant::now();
        behaviours.run_block_events(&mut level, &mut ticks);
        block_events_ns += start.elapsed().as_secs_f64() * 1e9;
        ticks.end_handling_tick();
    }
    // End-state hash: every section's blocks in chunk order, plus the
    // emission count, scheduled queues and both RNGs' state.
    let mut hash = DefaultHasher::new();
    let mut ids = [0u32; 4096];
    let mut grass_end = 0u64;
    let grass_block = behaviours.block(BlockStateId(st.grass));
    for &(x, z) in &keys {
        (x, z).hash(&mut hash);
        let chunk = &level.chunks[&(x, z)];
        for section in &chunk.sections {
            section.unpack(&mut ids);
            grass_end += ids
                .iter()
                .filter(|&&id| behaviours.block(BlockStateId(id)) == grass_block)
                .count() as u64;
            ids.hash(&mut hash);
        }
    }
    level.events.hash(&mut hash);
    // The level RNG (advanced by precipitation draws among others) and
    // the random-tick LCG both feed the next tick's draws.
    level.random.state().hash(&mut hash);
    level
        .random
        .cached_gaussian()
        .map(f64::to_bits)
        .hash(&mut hash);
    ticks.random_tick_value.hash(&mut hash);
    level.time.hash(&mut hash);
    (ticks.blocks.count() as i64).hash(&mut hash);
    (ticks.fluids.count() as i64).hash(&mut hash);
    let n = nticks.max(1) as f64;
    Run {
        scheduled_ns_per_tick: scheduled_ns / n,
        random_ns_per_tick: random_ns / n,
        block_events_ns_per_tick: block_events_ns / n,
        hash: hash.finish(),
        events: level.events,
        counts,
        grass_end,
    }
}

fn median(values: &mut [f64]) -> f64 {
    values.sort_unstable_by(f64::total_cmp);
    let high = values.len() / 2;
    if values.len().is_multiple_of(2) {
        values[high - 1].midpoint(values[high])
    } else {
        values[high]
    }
}

fn stats(samples: &[f64]) -> Value {
    assert!(
        !samples.is_empty(),
        "benchmark must record at least one sample"
    );
    let mut scratch = samples.to_vec();
    let middle = median(&mut scratch);
    for (deviation, &sample) in scratch.iter_mut().zip(samples) {
        *deviation = (sample - middle).abs();
    }
    let mad = median(&mut scratch);
    let ratio = if middle != 0.0 {
        Some(mad / middle.abs())
    } else if mad == 0.0 {
        Some(0.0)
    } else {
        None
    };
    json!({
        "samples": samples,
        "median": middle,
        "mad": mad,
        "mad_over_median": ratio,
    })
}

fn usage() -> &'static str {
    "usage: random_tick_execution_bench [RESOURCES] [--json] [--repeats N] \
     [--small] [--ticks N] [--radius N] [--seed N] \
     (RESOURCES may also be --resources PATH or $HORIZON_RESOURCES)"
}

fn main() {
    if let Err(error) = real_main() {
        eprintln!("random_tick_execution_bench: {error}");
        eprintln!("{}", usage());
        std::process::exit(2);
    }
}

fn real_main() -> Result<(), BenchError> {
    // An explicit path (positional or --resources) always wins; the
    // environment is only a fallback.
    let env_resources = std::env::var_os("HORIZON_RESOURCES").map(PathBuf::from);
    let mut resources: Option<PathBuf> = None;
    let mut as_json = false;
    let mut small = false;
    let mut repeats: usize = 7;
    let mut ticks_override: Option<usize> = None;
    let mut radius_override: Option<i32> = None;
    let mut seed = DEFAULT_SEED;
    let mut args = std::env::args().skip(1);
    while let Some(arg) = args.next() {
        match arg.as_str() {
            "--json" => as_json = true,
            "--small" => small = true,
            "--repeats" => {
                repeats = args
                    .next()
                    .and_then(|value| value.parse().ok())
                    .filter(|&n| n > 0)
                    .ok_or("--repeats needs a positive count")?;
            }
            "--ticks" => {
                ticks_override = Some(
                    args.next()
                        .and_then(|value| value.parse().ok())
                        .filter(|&n| n > 0)
                        .ok_or("--ticks needs a positive count")?,
                );
            }
            "--radius" => {
                radius_override = Some(
                    args.next()
                        .and_then(|value| value.parse::<i32>().ok())
                        .filter(|&n| n >= 0)
                        .ok_or("--radius needs a non-negative count")?,
                );
            }
            "--seed" => {
                seed = args
                    .next()
                    .and_then(|value| value.parse().ok())
                    .ok_or("--seed needs an integer")?;
            }
            "--resources" => {
                resources = Some(PathBuf::from(
                    args.next().ok_or("--resources needs a path")?,
                ));
            }
            "--help" | "-h" => {
                println!("{}", usage());
                return Ok(());
            }
            other if !other.starts_with('-') && resources.is_none() => {
                resources = Some(PathBuf::from(other));
            }
            other => return Err(format!("unknown argument: {other}").into()),
        }
    }
    let root = resources
        .or(env_resources)
        .ok_or("expected prepared client resource directory")?;
    let (radius, nticks) = if small {
        (radius_override.unwrap_or(1), ticks_override.unwrap_or(120))
    } else {
        (radius_override.unwrap_or(8), ticks_override.unwrap_or(300))
    };
    let chunks = (2 * radius + 1) * (2 * radius + 1);

    let registry = data::load_registry(Path::new(&root))?;
    let (facts, behaviours) = BlockFacts::load_pair(Path::new(&root), &registry)?;
    let st = states(&registry);

    // One warmup run (discarded for timing) brings the code paths and
    // caches in; its hash must already match every measured repeat.
    let warmup = run_once(&behaviours, &facts, &st, radius, seed, nticks);
    let counts = &warmup.counts;
    let mut hashes: Vec<u64> = vec![warmup.hash];
    let (mut scheduled, mut random, mut block_events, mut total) =
        (Vec::new(), Vec::new(), Vec::new(), Vec::new());
    for _ in 0..repeats {
        let run = run_once(&behaviours, &facts, &st, radius, seed, nticks);
        hashes.push(run.hash);
        scheduled.push(run.scheduled_ns_per_tick);
        random.push(run.random_ns_per_tick);
        block_events.push(run.block_events_ns_per_tick);
        total.push(
            run.scheduled_ns_per_tick + run.random_ns_per_tick + run.block_events_ns_per_tick,
        );
    }
    let hash_match = hashes.windows(2).all(|w| w[0] == w[1]);
    let phases = [
        ("scheduled", stats(&scheduled)),
        ("random", stats(&random)),
        ("block_events", stats(&block_events)),
        ("total", stats(&total)),
    ];
    if as_json {
        let mut phases_map = serde_json::Map::new();
        for (name, value) in &phases {
            phases_map.insert((*name).to_string(), value.clone());
        }
        println!(
            "{}",
            serde_json::to_string_pretty(&json!({
                "benchmark": "random_tick_execution_bench",
                "seed": seed,
                "radius": radius,
                "chunks": chunks,
                "ticks_per_repeat": nticks,
                "random_tick_speed": SPEED,
                "small": small,
                "repeats": repeats,
                "fixture_blocks": {
                    "crops": counts.wheat_beetroot,
                    "farmland": counts.farmland,
                    "ice_and_snow": counts.ice_snow,
                    "leaves": counts.leaves,
                    "fires": counts.fires,
                    "grass": counts.grass,
                },
                "events_per_repeat": warmup.events,
                "grass_blocks_end": warmup.grass_end,
                "hash": format!("{:016x}", warmup.hash),
                "hashes": hashes.iter().map(|h| format!("{h:016x}")).collect::<Vec<_>>(),
                "hash_match": hash_match,
                "phases_ns_per_tick": phases_map,
            }))?
        );
    } else {
        println!(
            "random_tick_execution ({} chunks, {} ticks/repeat, speed {}, {} repeats)",
            chunks, nticks, SPEED, repeats
        );
        println!(
            "fixture: {} crops, {} farmland, {} ice/snow, {} leaves, {} fires, {} grass; {} events/run",
            counts.wheat_beetroot,
            counts.farmland,
            counts.ice_snow,
            counts.leaves,
            counts.fires,
            counts.grass,
            warmup.events,
        );
        println!(
            "grass: {} placed, {} standing at end (spread into the bare dirt strip counts here)",
            counts.grass, warmup.grass_end,
        );
        for (name, value) in &phases {
            println!(
                "{name}: median {:.2} ns/tick, MAD {:.2} ns/tick, MAD/median {:.2}%",
                value["median"].as_f64().unwrap(),
                value["mad"].as_f64().unwrap(),
                value["mad_over_median"].as_f64().unwrap() * 100.0,
            );
        }
        println!("hash {:016x} match={hash_match}", warmup.hash);
    }
    if !hash_match {
        eprintln!("error: end-state hash differs across repeats: {hashes:016x?}");
        std::process::exit(2);
    }
    Ok(())
}
