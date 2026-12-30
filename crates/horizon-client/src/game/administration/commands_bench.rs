// game-module-visibility: pub
// game-module-cfg: feature = "commands-bench"
//! Deterministic server-command bench fixture for the `commands_bench`
//! example (`crates/horizon-client/examples/commands_bench.rs`).
//!
//! A server `Game` (the `with_game` construction) with prepared resources,
//! a stone floor, one player and no open world file. Each repeat resets the
//! player, the entity lists, the clocks, the weather and the level random
//! to the seed's start state, then runs one fixed mix of real vanilla
//! commands through `Game::run_command` -- the same dispatch a console,
//! command block or player line takes (`Commands.performCommand`): Brigadier
//! parse in `horizon-command`, then the execute match in
//! `game/administration/commands`. Feedback text is built as usual but
//! captured and discarded, so chat history is not part of the measured cost.
//!
//! No world tick runs between commands: summon/kill/give/teleport effects
//! that land immediately in dispatch are covered, tick-deferred effects
//! (mob death loot, item pickup) are not. Phases are timed per command and
//! bracketed by callgrind markers, so a `--small` run under Valgrind gives
//! exact instruction counts per phase.

use super::{Game, Options, Progress, Settings, load_resources};
use horizon_client::{chunk::Chunk, command::args::GameMode, motion::PlayerMotion};
use horizon_core::{geometry::Vec3, random::RandomSource};
use serde_json::{Value, json};
use std::{
    collections::BTreeMap,
    hash::{DefaultHasher, Hash, Hasher},
    path::PathBuf,
    sync::Arc,
    time::Instant,
};

/// What one `commands_bench` run measures.
#[doc(hidden)]
#[derive(Clone, Debug)]
pub struct BenchConfig {
    /// Prepared 26.3 client resources (registry, block facts, item data).
    pub resources: PathBuf,
    /// Scratch game directory, created by the run.
    pub work_dir: PathBuf,
    /// Seed for the level random, the weather draws and the entity ids.
    pub seed: i64,
    /// Measured repeats; each resets to the identical fixture state.
    pub repeats: usize,
    /// Untimed full mixes run before the measured repeats.
    pub warmup_repeats: usize,
    /// Commands per phase per repeat (the summon/kill phases use this many
    /// entities).
    pub iters: usize,
}

/// The outcome of [`run`]: the report JSON and whether every repeat ended
/// with the identical end-state hash and no phase ran zero commands ok.
#[doc(hidden)]
pub struct BenchOutcome {
    pub report: Value,
    pub deterministic: bool,
}

/// Entity ids restart here every repeat; the fixture player takes no id.
const FIRST_SPAWN_ID: u32 = 1_000_000;
/// High word of every summoned entity's UUID (`00006094-...`, as the tests
/// summon them).
const UUID_HIGH: u32 = 24_724;

fn uuid(index: usize) -> String {
    format!("{UUID_HIGH:08x}-0000-0000-0000-{:012x}", index + 1)
}

/// One phase's command list for `iters` iterations, built before timing.
fn phase_commands(phase: &str, iters: usize) -> Vec<String> {
    let mut out = Vec::with_capacity(iters);
    for i in 0..iters {
        // The kill phase kills every summoned entity but the last four.
        if phase == "kill" && i + 4 >= iters {
            break;
        }
        let cmd = match phase {
            "teleport" => {
                let spots = [
                    (8.5, 64.0, 8.5),
                    (0.5, 64.0, 0.5),
                    (-8.5, 64.0, 12.5),
                    (24.5, 64.0, -4.5),
                    (16.5, 64.0, 20.5),
                ];
                let (x, y, z) = spots[i % spots.len()];
                if i % 2 == 0 {
                    format!("tp @s {x} {y} {z}")
                } else {
                    format!("tp @p {x} {y} {z}")
                }
            }
            "gamemode" => match i % 4 {
                0 => "gamemode creative @s".to_owned(),
                1 => "gamemode survival @s".to_owned(),
                2 => "gamemode adventure @a".to_owned(),
                _ => "gamemode creative @s".to_owned(),
            },
            "time_weather" => match i % 8 {
                0 => "time set 6000".to_owned(),
                1 => "time set 12000".to_owned(),
                2 => "weather rain".to_owned(),
                3 => "time set 18000".to_owned(),
                4 => "weather clear".to_owned(),
                5 => "time set 0".to_owned(),
                6 => "weather thunder".to_owned(),
                _ => {
                    // doDaylightCycle is not a bool rule the command
                    // accepts here; advance_time is (the hot-paths fixture
                    // sets it by command), toggled from its reset `false`.
                    if (i / 8) % 2 == 0 {
                        "gamerule advance_time true".to_owned()
                    } else {
                        "gamerule advance_time false".to_owned()
                    }
                }
            },
            "summon" => {
                let kinds = ["minecraft:pig", "minecraft:cow", "minecraft:sheep"];
                let x = ((i % 16) as i32 - 8) * 3;
                let z = (((i / 16) % 16) as i32 - 8) * 3;
                format!(
                    "summon {} {}.5 64 {}.5 {{NoAI:1b,PersistenceRequired:1b,UUID:[I;{UUID_HIGH},0,0,{}]}}",
                    kinds[i % kinds.len()],
                    x,
                    z,
                    i + 1
                )
            }
            "selector" => match i % 4 {
                0 => {
                    "execute if entity @e[type=minecraft:cow,distance=..40] run time query gametime"
                        .to_owned()
                }
                // @p resolve-and-run (a direct `data get entity @p …` finds
                // no entity data for the fixture player).
                1 => "execute if entity @p run time query gametime".to_owned(),
                2 => "execute as @e[type=minecraft:pig,limit=1] run data get entity @s Health"
                    .to_owned(),
                _ => "execute if entity @a[distance=..32] run time query gametime".to_owned(),
            },
            "execute" => match i % 4 {
                0 => "execute as @e[type=minecraft:cow] run data get entity @s Health".to_owned(),
                1 => "execute at @e[type=minecraft:pig,sort=nearest,limit=4,distance=..48] \
                      if block ~ ~-1 ~ minecraft:stone"
                    .to_owned(),
                2 => "execute as @e[type=minecraft:sheep,limit=8] at @s \
                      if entity @a[distance=..40] run data get entity @s Pos"
                    .to_owned(),
                _ => "execute if block 1 63 1 minecraft:stone \
                      if entity @e[type=minecraft:pig,distance=..48] run time query gametime"
                    .to_owned(),
            },
            "tell" => {
                if i % 2 == 0 {
                    "tellraw @s {\"text\":\"commands_bench\"}".to_owned()
                } else {
                    "tell @s commands_bench".to_owned()
                }
            }
            // Kill every summoned entity but the last four alive; the dead
            // stay listed until a tick sweeps them (none runs here), and
            // the end-state hash reads both (the loop stops short above).
            "kill" => format!("kill {}", uuid(i)),
            "give" => match i % 4 {
                0 => "give @s minecraft:stone 1".to_owned(),
                1 => "give @a minecraft:bread 2".to_owned(),
                2 => "give @s minecraft:torch 4".to_owned(),
                _ => "give @s minecraft:iron_ingot 1".to_owned(),
            },
            other => unreachable!("unknown phase {other}"),
        };
        out.push(cmd);
    }
    out
}

const PHASES: &[&str] = &[
    "teleport",
    "gamemode",
    "time_weather",
    "summon",
    "selector",
    "execute",
    "tell",
    "kill",
    "give",
];

/// The fixed world: lit empty chunks -2..=2 and a stone floor at y=63 over
/// the summon grid. Built once; no phase changes blocks.
fn build_world(game: &mut Game<'_>) -> Result<(), String> {
    for x in -2..=2 {
        for z in -2..=2 {
            let mut chunk = Chunk::empty(x, z);
            chunk.lit = true;
            game.world.chunks.insert((x, z), Arc::new(chunk));
        }
    }
    let stone = game
        .pack
        .assets
        .registry
        .default_state("minecraft:stone")
        .ok_or("no stone state")?;
    for x in -32..48 {
        for z in -32..48 {
            game.world
                .set(x, 63, z, stone)
                .map_err(|e| format!("floor {x} {z}: {e}"))?;
        }
    }
    Ok(())
}

/// Reset everything a measured mix can move back to the seed's start state.
fn reset_fixture(game: &mut Game<'_>, seed: i64) -> Result<(), String> {
    game.mobs.clear();
    game.dropped.clear();
    game.orbs.clear();
    game.creatures = Default::default();
    game.died.clear();
    game.mob_index = Default::default();
    game.persist = Default::default();
    game.rand_sequences = Default::default();
    game.adv = Default::default();
    game.stats = Default::default();
    game.score = Default::default();
    game.level_events.clear();
    game.admin_feedback.clear();
    game.next_entity = FIRST_SPAWN_ID;
    game.world.random.set_seed(seed);
    game.world.game_time = 0;
    game.world.day_time = 1000;
    game.world.end_clock = 0;
    game.world.weather = Default::default();
    game.level.seed = seed;
    game.ui.difficulty = 2;
    game.ui.rules = Default::default();
    for rule in ["spawn_mobs", "advance_time", "advance_weather"] {
        let _ = game
            .ui
            .rules
            .set(rule, horizon_client::gamerules::Value::Bool(false));
    }
    let _ = game.ui.rules.set(
        "doDaylightCycle",
        horizon_client::gamerules::Value::Bool(true),
    );
    game.mode = GameMode::Survival;
    game.inventory = vec![None; 36];
    game.player = Some(
        PlayerMotion::new(game.motion, Vec3::new(8.5, 64.0, 8.5))
            .map_err(|e| format!("player: {e:?}"))?,
    );
    game.chat_capture = Some(Vec::new());
    Ok(())
}

type Milli = i64;
fn milli(v: f64) -> Milli {
    (v * 1000.0).round() as i64
}

/// The end-of-repeat state: surviving mobs, dropped items, the player's
/// position/mode/inventory, the clocks and weather, and each phase's ok
/// count -- hashed in a fixed order, so two repeats that diverge anywhere
/// differ here.
fn state_digest(game: &Game<'_>, phase_results: &[(&str, usize, usize)]) -> (String, usize, usize) {
    let mut mobs: Vec<(String, Milli, Milli, Milli, i32)> = game
        .mobs
        .iter()
        .map(|m| {
            (
                m.kind.id.to_owned(),
                milli(m.position.x),
                milli(m.position.y),
                milli(m.position.z),
                m.health.to_bits() as i32,
            )
        })
        .collect();
    mobs.sort();
    let mob_count = mobs.len();
    let mut dropped: Vec<(String, u32, Milli, Milli, Milli)> = game
        .dropped
        .iter()
        .map(|d| {
            (
                d.stack.item.to_string(),
                d.stack.count,
                milli(d.position.x),
                milli(d.position.y),
                milli(d.position.z),
            )
        })
        .collect();
    dropped.sort();
    let dropped_count = dropped.len();

    let mut hasher = DefaultHasher::new();
    mobs.hash(&mut hasher);
    dropped.hash(&mut hasher);
    if let Some(player) = &game.player {
        milli(player.position.x).hash(&mut hasher);
        milli(player.position.y).hash(&mut hasher);
        milli(player.position.z).hash(&mut hasher);
        player.yaw.to_bits().hash(&mut hasher);
        player.pitch.to_bits().hash(&mut hasher);
    } else {
        "no-player".hash(&mut hasher);
    }
    game.mode.name().hash(&mut hasher);
    for (slot, stack) in game.inventory.iter().enumerate() {
        slot.hash(&mut hasher);
        match stack {
            Some(stack) => {
                stack.item.hash(&mut hasher);
                stack.count.hash(&mut hasher);
                stack.damage.hash(&mut hasher);
            }
            None => "empty".hash(&mut hasher),
        }
    }
    game.world.day_time.hash(&mut hasher);
    game.world.game_time.hash(&mut hasher);
    game.world.end_clock.hash(&mut hasher);
    game.world.weather.clear_time.hash(&mut hasher);
    game.world.weather.rain_time.hash(&mut hasher);
    game.world.weather.thunder_time.hash(&mut hasher);
    game.world.weather.raining.hash(&mut hasher);
    game.world.weather.thundering.hash(&mut hasher);
    game.level.seed.hash(&mut hasher);
    game.next_entity.hash(&mut hasher);
    for (name, ok, total) in phase_results {
        name.hash(&mut hasher);
        ok.hash(&mut hasher);
        total.hash(&mut hasher);
    }
    (
        format!("{:016x}", hasher.finish()),
        mob_count,
        dropped_count,
    )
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
        "median_ns_per_cmd": med,
        "min_ns_per_cmd": sorted.first().copied().unwrap_or(0.0),
        "p90_ns_per_cmd": p90,
        "samples_ns_per_cmd": samples,
    })
}

/// Run one full mix (untimed when `timed` is false): every phase's commands
/// through `run_command`, in order. Returns (phase, ok, total, ns, failures)
/// rows; `failures` holds up to three distinct captured feedback lines,
/// kept only when some command in the phase failed, for diagnosis.
fn run_mix(
    game: &mut Game<'_>,
    programs: &[(&str, Vec<String>)],
    timed: bool,
) -> Vec<(String, usize, usize, f64, Vec<String>)> {
    let mut rows = Vec::with_capacity(programs.len());
    for (phase, commands) in programs {
        if let Some(capture) = game.chat_capture.as_mut() {
            capture.clear();
        }
        let label = std::ffi::CString::new(*phase).expect("phase name");
        if timed {
            horizon_threads::callgrind::start();
        }
        let started = Instant::now();
        let mut ok = 0usize;
        let mut failures: Vec<String> = Vec::new();
        for command in commands {
            // Lines appended by a failed command only: how a failing arm
            // is told apart from the successes around it.
            let before = game.chat_capture.as_ref().map_or(0, Vec::len);
            if game.run_command(command) {
                ok += 1;
            } else if failures.len() < 3
                && let Some(capture) = game.chat_capture.as_ref()
            {
                for text in &capture[before..] {
                    let line = text.plain();
                    if !line.is_empty() && !failures.contains(&line) {
                        failures.push(line);
                    }
                }
            }
        }
        let elapsed = started.elapsed();
        if timed {
            horizon_threads::callgrind::stop(&label);
        }
        let ns = elapsed.as_secs_f64() * 1e9 / commands.len().max(1) as f64;
        rows.push(((*phase).to_owned(), ok, commands.len(), ns, failures));
    }
    rows
}

/// Run the benchmark: warm up, then `config.repeats` measured repeats of the
/// full mix, each from the identical seeded fixture state.
#[doc(hidden)]
pub fn run(config: &BenchConfig) -> Result<BenchOutcome, String> {
    use mod_api::Authority;

    if config.repeats == 0 || config.iters == 0 {
        return Err("--repeats and --iters must be positive".into());
    }
    std::fs::create_dir_all(&config.work_dir)
        .map_err(|e| format!("work dir {}: {e}", config.work_dir.display()))?;
    let root = &config.resources;
    // The fixture's resource registration, as `with_game` does it in prod
    // form (its `register_game_keys` step is test-only).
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
    game.build_registries();
    game.set_allow_commands(true);
    game.ui.registries.permission = 4;
    build_world(&mut game)?;

    let programs: Vec<(&str, Vec<String>)> = PHASES
        .iter()
        .map(|phase| (*phase, phase_commands(phase, config.iters)))
        .collect();

    for _ in 0..config.warmup_repeats {
        reset_fixture(&mut game, config.seed)?;
        run_mix(&mut game, &programs, false);
    }

    let mut per_phase: BTreeMap<String, Vec<f64>> = BTreeMap::new();
    let mut success: BTreeMap<String, (usize, usize)> = BTreeMap::new();
    for phase in PHASES {
        per_phase.insert((*phase).to_owned(), Vec::with_capacity(config.repeats));
    }
    let mut repeat_rows = Vec::with_capacity(config.repeats);
    let mut expected: Option<String> = None;
    let mut deterministic = true;
    for repeat in 0..config.repeats {
        reset_fixture(&mut game, config.seed)?;
        let rows = run_mix(&mut game, &programs, true);
        let phase_results: Vec<(&str, usize, usize)> = rows
            .iter()
            .map(|(name, ok, total, _, _)| (name.as_str(), *ok, *total))
            .collect();
        let (hash, mobs, dropped) = state_digest(&game, &phase_results);
        match &expected {
            None => expected = Some(hash.clone()),
            Some(want) if *want == hash => {}
            Some(_) => deterministic = false,
        }
        for (name, ok, total, ns, _) in &rows {
            per_phase.get_mut(name).expect("phase row").push(*ns);
            let entry = success.entry(name.clone()).or_default();
            entry.0 += *ok;
            entry.1 += *total;
            if *total > 0 && *ok == 0 {
                deterministic = false;
            }
        }
        // One repeat's mix must leave the capture bounded again.
        if let Some(capture) = game.chat_capture.as_mut() {
            capture.clear();
        }
        repeat_rows.push(json!({
            "repeat": repeat,
            "hash": hash,
            "mobs": mobs,
            "dropped": dropped,
            "phases": rows.iter().map(|(name, ok, total, ns, failures)| json!({
                "phase": name, "ok": ok, "total": total, "ns_per_cmd": ns, "failures": failures,
            })).collect::<Vec<_>>(),
        }));
    }

    let mut phases = serde_json::Map::new();
    for (phase, samples) in &per_phase {
        let (ok, total) = success.get(phase).copied().unwrap_or_default();
        let mut stats = phase_stats(samples);
        stats["ok"] = json!(ok);
        stats["total"] = json!(total);
        phases.insert(phase.clone(), stats);
    }
    let report = json!({
        "benchmark": "commands_bench",
        "seed": config.seed,
        "iters_per_phase": config.iters,
        "repeats": config.repeats,
        "warmup_repeats": config.warmup_repeats,
        "deterministic": deterministic,
        "repeat_hash": expected,
        "repeat_reports": repeat_rows,
        "phases": phases,
        "coverage": {
            "tick_between_commands": false,
            "feedback": "built and captured-discarded, not rendered",
            "commands": PHASES,
            "note": "no world tick: tick-deferred effects (death loot, item pickup) are not covered",
        },
    });
    Ok(BenchOutcome {
        report,
        deterministic,
    })
}
