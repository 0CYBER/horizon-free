// game-module-visibility: pub
// game-module-cfg: feature = "mob-tick-bench"
//! Deterministic mob-tick microbenchmark fixture for the `mob_tick_bench`
//! example (`crates/horizon-client/examples/mob_tick_bench.rs`).
//!
//! A `Game` with no world open (the same construction the `with_game` test
//! fixture uses) gets a fixed flat floor, one player at the origin and a
//! fixed, seed-scattered set of persistent mobs. Each measured repeat resets
//! the mob list, the level random, the game time and the entity-id counter
//! to the same seed, so every repeat ticks an identical world and must end
//! with the same entity count and state hash. Phases are attributed with the
//! tick span timers (`horizon_client::spans`, enabled the way
//! `tick_profile::want_spans` enables them for a report): `tick_mobs` wraps
//! `Game::tick_mobs`, whose inside laps are `creature_prepare`,
//! `creature_loop` and the `creature_*` finish laps, and `spawn_natural`
//! (with its `sn_*` laps) runs inside it. `tick_blocks` and `tick_items` are
//! ticked first, in vanilla's order, under spans of their own.

use super::{Game, Options, Progress, Settings, load_resources};
use horizon_client::{
    chunk::Chunk,
    mobs::{Mob, MobType},
    motion::PlayerMotion,
    ticket_levels::Sources,
};
use horizon_core::{geometry::Vec3, random::RandomSource};
use serde_json::{Value, json};
use std::{
    collections::BTreeMap,
    hash::{DefaultHasher, Hash, Hasher},
    path::PathBuf,
    sync::Arc,
    time::Instant,
};

/// What one `mob_tick_bench` run measures.
#[doc(hidden)]
#[derive(Clone, Debug)]
pub struct BenchConfig {
    /// Prepared 26.3 client resources (registry, mob types, block facts).
    pub resources: PathBuf,
    /// Scratch game directory, created and removed by the run.
    pub work_dir: PathBuf,
    /// Seed for the level random and for mob placement.
    pub seed: i64,
    /// Fixture mobs to place (the example defaults to about 1500).
    pub mobs: usize,
    /// Measured ticks per repeat.
    pub ticks: usize,
    /// Measured repeats; each resets to the identical fixture state.
    pub repeats: usize,
    /// Untimed ticks run once before the repeats, so buffer capacities and
    /// lazy goal state are warm in every repeat.
    pub warmup_ticks: usize,
    /// The `spawn_mobs` gamerule: natural spawning attempts on or off. The
    /// `spawn_natural` scan itself runs either way, as in vanilla.
    pub spawning: bool,
    /// Percent of the fixture mobs standing past the simulation distance: in
    /// loaded chunks inside the view distance, so only checked for despawning.
    /// Zero leaves the level without tickets, where everything ticks.
    pub idle_percent: usize,
}

/// The outcome of [`run`]: the report JSON and whether every repeat ended
/// with the identical entity count and state hash.
#[doc(hidden)]
pub struct BenchOutcome {
    pub report: Value,
    pub deterministic: bool,
}

/// The fixture mix at 1500 mobs, scaled to the requested count.
const MIX: [(&str, usize); 10] = [
    ("minecraft:chicken", 200),
    ("minecraft:cow", 180),
    ("minecraft:sheep", 180),
    ("minecraft:pig", 180),
    ("minecraft:zombie", 200),
    ("minecraft:skeleton", 160),
    ("minecraft:villager", 120),
    ("minecraft:cod", 140),
    ("minecraft:bat", 80),
    ("minecraft:spider", 60),
];
const MIX_TOTAL: usize = 1500;
/// The pond the cod swim in: stone floor, two blocks of water.
const POND: (i32, i32, i32, i32) = (28, 52, 28, 52);
/// Entity ids for spawned mobs restart here every repeat; the fixture mobs
/// take the low ids, so nothing collides.
const FIRST_SPAWN_ID: u32 = 1_000_000;
/// The server distances of a run with idle mobs, and the chunk its idle mobs
/// start at, east of the player: past the simulation distance, inside the view.
const SIMULATION_DISTANCE: i32 = 6;
const VIEW_DISTANCE: i32 = 12;
const IDLE_CHUNK: i32 = 9;

/// Phases reported per tick, slowest first in the printed table. `total` is
/// the wall time of the whole bench tick (blocks, items and mobs), measured
/// outside the spans; the rest are span sums.
const PHASES: &[&str] = &[
    "tick_mobs",
    "tick_creature_entities",
    "creature_prepare",
    "creature_loop",
    "creature_retain",
    "creature_villagers",
    "creature_events",
    "creature_projectiles",
    "creature_systems",
    "creature_outbox",
    "spawn_natural",
    "spawn_raids",
    "spawn_custom",
    "sn_candidates",
    "sn_inhabited",
    "sn_shuffle",
    "sn_level",
    "sn_materialize",
    "sn_state",
    "sn_categories",
    "sn_attempts",
    "tick_blocks",
    "tick_items",
];

struct Lcg(u64);
impl Lcg {
    fn next(&mut self) -> u64 {
        self.0 = self
            .0
            .wrapping_mul(6364136223846793005)
            .wrapping_add(1442695040888963407);
        self.0 >> 33
    }
    /// A coordinate in `[lo, lo + span)` at a block centre.
    fn place(&mut self, lo: i32, span: u64) -> f64 {
        f64::from(lo) + (self.next() % span) as f64 + 0.5
    }
}

struct Placement {
    kind: Arc<MobType>,
    position: Vec3,
    yaw: f32,
}

/// The fixed placements for one seed: land mobs scattered over the floor
/// outside the pond, cod in the pond, bats in the air above the floor.
fn placements(game: &Game<'_>, seed: i64, mobs: usize) -> Result<Vec<Placement>, String> {
    let mut rng = Lcg((seed as u64) ^ 0x9e37_79b9_7f4a_7c15);
    let mut out = Vec::with_capacity(mobs);
    let mut placed = 0usize;
    for (index, &(id, base)) in MIX.iter().enumerate() {
        let count = if index == 0 {
            // The first kind takes the scaling remainder, so the total is exact.
            mobs.saturating_sub(
                MIX[1..]
                    .iter()
                    .map(|&(_, n)| n * mobs / MIX_TOTAL)
                    .sum::<usize>(),
            )
        } else {
            base * mobs / MIX_TOTAL
        };
        let kind = game
            .res
            .mob_types()
            .get(id)
            .ok_or_else(|| format!("no mob type {id}"))?
            .clone();
        for _ in 0..count {
            let yaw = ((rng.next() % 360) as f32).to_radians();
            let position = match id {
                "minecraft:cod" => Vec3::new(
                    rng.place(POND.0 + 2, (POND.1 - POND.0 - 4) as u64),
                    64.5,
                    rng.place(POND.2 + 2, (POND.3 - POND.2 - 4) as u64),
                ),
                "minecraft:bat" => Vec3::new(
                    rng.place(-56, 113),
                    70.0 + (rng.next() % 5) as f64,
                    rng.place(-56, 113),
                ),
                _ => {
                    let mut x = rng.place(-56, 113);
                    let z = rng.place(-56, 113);
                    // Keep land mobs out of the pond.
                    if x >= f64::from(POND.0) && x <= f64::from(POND.1) && z >= f64::from(POND.2) {
                        x -= 80.0;
                    }
                    Vec3::new(x, 64.0, z)
                }
            };
            out.push(Placement {
                kind: kind.clone(),
                position,
                yaw,
            });
            placed += 1;
        }
    }
    debug_assert_eq!(placed, mobs, "the mix must scale to the requested count");
    Ok(out)
}

/// The fixed world: lit empty chunks from -8..=8, a stone floor at y=63 over
/// -64..64, a grass patch (random-tickable) and the pond. Built once; the
/// mob tick does not change these blocks, so repeats reuse them.
fn build_world(game: &mut Game<'_>, idle: bool) -> Result<(), String> {
    let reach = if idle { VIEW_DISTANCE } else { 8 };
    for x in -reach..=reach {
        for z in -reach..=reach {
            let mut chunk = Chunk::empty(x, z);
            chunk.lit = true;
            game.world.chunks.insert((x, z), Arc::new(chunk));
        }
    }
    let registry = &game.pack.assets.registry;
    let stone = registry
        .default_state("minecraft:stone")
        .ok_or("no stone state")?;
    let grass = registry
        .default_state("minecraft:grass_block")
        .ok_or("no grass_block state")?;
    let water = registry
        .default_state("minecraft:water")
        .ok_or("no water state")?;
    for x in -64..64 {
        for z in -64..64 {
            game.world
                .set(x, 63, z, stone)
                .map_err(|e| format!("floor {x} {z}: {e}"))?;
        }
    }
    for x in -64..-48 {
        for z in 28..52 {
            game.world
                .set(x, 64, z, grass)
                .map_err(|e| format!("grass {x} {z}: {e}"))?;
        }
    }
    for x in POND.0..POND.1 {
        for z in POND.2..POND.3 {
            game.world
                .set(x, 64, z, water)
                .map_err(|e| format!("pond {x} {z}: {e}"))?;
            game.world
                .set(x, 65, z, water)
                .map_err(|e| format!("pond {x} {z}: {e}"))?;
        }
    }
    Ok(())
}

/// Reset everything a measured tick can move back to the seed's start state:
/// the fixture world blocks (a repeat's grazing and random ticks change
/// them), the mob, item and orb lists, the level random, the game time, the
/// entity id counter, the player at the origin, and the tick's side tables
/// and counters. Left alone those carry one repeat into the next repeat's
/// start, which is exactly the divergence the repeat hashes exist to catch.
fn reset_fixture(
    game: &mut Game<'_>,
    config: &BenchConfig,
    placements: &[Placement],
) -> Result<(), String> {
    build_world(game, config.idle_percent > 0)?;
    game.world.revision = 0;
    game.mobs.clear();
    game.dropped.clear();
    game.orbs.clear();
    game.creatures = Default::default();
    game.died.clear();
    game.last_hurt_by_player.clear();
    game.lead_killers.clear();
    game.love_cause.clear();
    game.mob_index = Default::default();
    game.spawn_scratch = Default::default();
    game.persist = Default::default();
    game.ordered = Default::default();
    game.combat = Default::default();
    game.tick_chunks = Default::default();
    game.block_ticks = game.levels.new_ticks(config.seed as i32);
    // Deaths and ticking also advance the loot random streams, the
    // advancement/stat progress and the scoreboard; a repeat that starts
    // from a later point in any of them is not the seeded start state.
    game.rand_sequences = Default::default();
    super::game_world_lifecycle::reset_world_progress(&mut game.adv, &mut game.stats);
    game.score = Default::default();
    game.next_entity = FIRST_SPAWN_ID;
    game.attack_ticks = 0;
    game.world.random.set_seed(config.seed);
    game.world.game_time = 0;
    game.world.inhabited.clear();
    if let Some(writes) = game.world.path_writes.as_mut() {
        writes.clear();
    }
    game.ui.difficulty = 2;
    let _ = game.ui.rules.set(
        "spawn_mobs",
        horizon_client::gamerules::Value::Bool(config.spawning),
    );
    game.player = Some(
        PlayerMotion::new(game.motion, Vec3::new(8.5, 64.0, 8.5))
            .map_err(|e| format!("player: {e:?}"))?,
    );
    game.tickets
        .update((config.idle_percent > 0).then(|| Sources {
            players: vec![(0, 0)],
            view_distance: VIEW_DISTANCE,
            simulation_distance: SIMULATION_DISTANCE,
            ..Sources::default()
        }));
    for (index, placement) in placements.iter().enumerate() {
        let mut position = placement.position;
        // Spread evenly through the join order, so idle and ticking mobs
        // interleave as they do in a level.
        if (index * 37) % 100 < config.idle_percent {
            position.x = f64::from(IDLE_CHUNK * 16) + (position.x + 64.0) * 0.375;
        }
        let mut mob = Mob::new(
            (index + 1) as u32,
            placement.kind.clone(),
            position,
            placement.yaw,
        );
        // Persistent, so the count a repeat ends with is the fixture's plus
        // whatever spawning added, never a despawn's draw.
        mob.persistent = true;
        game.mobs.push(mob);
    }
    Ok(())
}

/// One bench tick in vanilla's order: block phases, items, then the mobs
/// (their spawners run before the creature entities inside `tick_mobs`).
fn bench_tick(game: &mut Game<'_>) -> Result<(), String> {
    game.world.game_time += 1;
    horizon_client::spans::time("tick_blocks", || game.tick_blocks())
        .map_err(|e| format!("tick_blocks: {e:?}"))?;
    horizon_client::spans::time("tick_items", || {
        let _ = game.tick_items();
    });
    horizon_client::spans::time("tick_mobs", || game.tick_mobs())
        .map_err(|e| format!("tick_mobs: {e:?}"))?;
    horizon_client::spans::time("entity_contacts", || game.tick_entity_contacts())
        .map_err(|e| format!("entity_contacts: {e:?}"))?;
    Ok(())
}

/// The end-of-repeat state: entity count and a hash of every mob's kind,
/// milli-block position and health, sorted, so join order cannot differ.
fn state_digest(game: &Game<'_>) -> (String, usize) {
    let mut rows: Vec<(String, i64, i64, i64, i32)> = game
        .mobs
        .iter()
        .map(|m| {
            (
                m.kind.id.to_owned(),
                (m.position.x * 1000.0).round() as i64,
                (m.position.y * 1000.0).round() as i64,
                (m.position.z * 1000.0).round() as i64,
                m.health.to_bits() as i32,
            )
        })
        .collect();
    rows.sort();
    let count = rows.len();
    let mut hasher = DefaultHasher::new();
    rows.hash(&mut hasher);
    (format!("{:016x}", hasher.finish()), count)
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

fn phase_stats(samples: &[f64]) -> Value {
    let mut sorted = samples.to_vec();
    let med = median(&mut sorted);
    let p90 = sorted[((sorted.len() * 9).div_ceil(10))
        .saturating_sub(1)
        .min(sorted.len() - 1)];
    json!({
        "median_ns_per_tick": med,
        "min_ns_per_tick": sorted.first().copied().unwrap_or(0.0),
        "p90_ns_per_tick": p90,
        "samples_ns_per_tick": samples,
    })
}

/// Run the benchmark: warm up once, then `config.repeats` measured repeats of
/// `config.ticks` ticks, each from the identical seeded fixture state.
#[doc(hidden)]
pub fn run(config: &BenchConfig) -> Result<BenchOutcome, String> {
    use mod_api::Authority;

    if config.mobs == 0 || config.ticks == 0 || config.repeats == 0 {
        return Err("--mobs, --ticks and --repeats must be positive".into());
    }
    if config.idle_percent > 100 {
        return Err("--idle is a percentage".into());
    }
    std::fs::create_dir_all(&config.work_dir)
        .map_err(|e| format!("work dir {}: {e}", config.work_dir.display()))?;
    // The game over the loaded resources, built the way the `with_game` test
    // fixture builds it, with the scratch save under the work dir.
    // `loaded` stays in this scope: the game borrows its resources.
    let root = &config.resources;
    super::mods::register_iterated_registries(root).map_err(|e| format!("registries: {e}"))?;
    super::mods::resolve_particle_providers(
        &horizon_assets::resource_source::ResourceSource::directory(root.to_path_buf()),
    )
    .map_err(|e| format!("particles: {e}"))?;
    let settings = Settings::default();
    let loaded = load_resources(
        horizon_assets::resource_source::ResourceRoot::directory(root.clone()),
        Vec::new(),
        None,
        root,
        &settings,
        Instant::now(),
        false,
        super::execution_role::ExecutionRole::IntegratedServer,
        &Progress::new(),
        &mut |_, _| unreachable!(),
    )
    .map_err(|e| format!("load_resources: {e:?}"))?;
    // The test fixture's `Options::parse` is test-only; production builds the
    // same value from an empty launch line.
    // The scratch dir stands in for the game home, so launch reads stay out
    // of the real one.
    let launch = horizon_mod_package::selection::LaunchArguments::parse(
        std::iter::empty(),
        &std::env::current_dir().map_err(|e| format!("cwd: {e}"))?,
        &config.work_dir.join("home"),
        None,
    )
    .map_err(|e| format!("launch arguments: {e:?}"))?;
    let mut options = Options::from_launch(launch)
        .map_err(|e| format!("options: {e:?}"))?
        .ok_or("options vanished")?;
    options.resources = root.clone();
    options.execution_role = super::execution_role::ExecutionRole::IntegratedServer;
    options.game_dir = Some(config.work_dir.clone());
    options.dedicated = Some(Vec::new());
    let mut game = Game::new(
        &loaded.resources,
        loaded.pack,
        loaded.gui.expect("integrated server loads the gui bundle"),
        options,
        settings,
        horizon_client::audio::Audio::silent(
            &horizon_assets::resource_source::ResourceSource::directory(root.to_path_buf()),
        ),
        None,
    )
    .map_err(|e| format!("Game::new: {e:?}"))?;
    game.reset_entity_residency();
    game.native_lifecycle
        .begin_open(Authority::IntegratedServer);
    super::api_values::resolve_block_definitions(&game.pack.assets.registry)
        .map_err(|e| format!("block definitions: {e}"))?;
    mod_api::__private::resolve_items(game.items().registry_order.iter().map(|id| &**id))
        .map_err(|errors| format!("fixture item keys refused: {errors:?}"))?;
    game.resolve_parts()
        .map_err(|e| format!("resolve_parts: {e}"))?;
    game.save = Arc::new(horizon_client::save::SaveDir::new(
        config.work_dir.clone(),
        horizon_client::save::LevelShape::OVERWORLD,
    ));
    build_world(&mut game, config.idle_percent > 0)?;
    let placements = placements(&game, config.seed, config.mobs)?;

    horizon_client::spans::enable(true);
    let _ = horizon_client::spans::take_raw();

    // Warm up on a fixture the measured repeats then reset away.
    reset_fixture(&mut game, config, &placements)?;
    for _ in 0..config.warmup_ticks {
        bench_tick(&mut game)?;
    }
    let _ = horizon_client::spans::take_raw();

    let mut per_phase: BTreeMap<&'static str, Vec<f64>> = BTreeMap::new();
    per_phase.insert("total", Vec::with_capacity(config.repeats));
    for phase in PHASES {
        per_phase.insert(phase, Vec::with_capacity(config.repeats));
    }
    let mut repeat_rows = Vec::with_capacity(config.repeats);
    let mut expected: Option<(String, usize)> = None;
    let mut tick_ns = Vec::new();
    let mut deterministic = true;
    // `MOB_TICK_BENCH_TRACE=1` prints the state hash every 10 ticks of every
    // repeat, for finding where two repeats first part company.
    let trace = std::env::var_os("MOB_TICK_BENCH_TRACE").is_some();
    for repeat in 0..config.repeats {
        reset_fixture(&mut game, config, &placements)?;
        let mut phase_ns: BTreeMap<&'static str, f64> = BTreeMap::new();
        let started = Instant::now();
        for tick in 0..config.ticks {
            let tick_start = Instant::now();
            bench_tick(&mut game)?;
            tick_ns.push(tick_start.elapsed().as_nanos() as u64);
            if trace && (tick + 1) % 10 == 0 {
                let (hash, entities) = state_digest(&game);
                eprintln!(
                    "repeat {repeat} tick {}: entities={entities} hash={hash}",
                    tick + 1
                );
            }
            for span in horizon_client::spans::take_raw() {
                *phase_ns.entry(span.name).or_default() += f64::from(span.ms) * 1e6;
            }
        }
        let total = started.elapsed().as_secs_f64() * 1e9 / config.ticks as f64;
        let (hash, entities) = state_digest(&game);
        match &expected {
            None => expected = Some((hash.clone(), entities)),
            Some((want_hash, want_entities))
                if *want_hash == hash && *want_entities == entities => {}
            Some(_) => deterministic = false,
        }
        repeat_rows.push(json!({
            "repeat": repeat,
            "entities": entities,
            "hash": hash,
            "total_ns_per_tick": total,
        }));
        per_phase.get_mut("total").unwrap().push(total);
        for &phase in PHASES {
            let ns = phase_ns.get(phase).copied().unwrap_or(0.0) / config.ticks as f64;
            per_phase.get_mut(phase).unwrap().push(ns);
        }
    }
    horizon_client::spans::enable(false);
    let _ = horizon_client::spans::take_raw();

    let mut phases = serde_json::Map::new();
    for (phase, samples) in &per_phase {
        phases.insert((*phase).to_owned(), phase_stats(samples));
    }
    tick_ns.sort_unstable();
    let report = json!({
        "benchmark": "mob_tick_bench",
        "seed": config.seed,
        "mobs": config.mobs,
        "ticks_per_repeat": config.ticks,
        "warmup_ticks": config.warmup_ticks,
        "repeats": config.repeats,
        "spawning": config.spawning,
        "idle_percent": config.idle_percent,
        "deterministic": deterministic,
        "p99_tick_ns": tick_ns.get((tick_ns.len() * 99).div_ceil(100).saturating_sub(1)),
        "repeat_hash": expected.as_ref().map(|(hash, _)| hash.clone()),
        "repeat_entities": expected.as_ref().map(|(_, count)| *count),
        "repeats_detail": repeat_rows,
        "phases": phases,
    });
    Ok(BenchOutcome {
        report,
        deterministic,
    })
}
