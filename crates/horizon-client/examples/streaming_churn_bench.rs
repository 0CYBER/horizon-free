//! Coordinator churn: what a join, a leave, a teleport, a ticket change and
//! an unload cost the streaming coordinator, replayed deterministically on
//! one worker with an instant generator, so the time left is the
//! coordinator's own (`Streaming::update` in `horizon-client-render`):
//! refreshing the extra/forced covers, re-ranking queued work for the new
//! areas, planning the next generation scan and sweeping out-of-range
//! columns. Generation itself is the trivial simulated kind
//! (`gen_light_bench --simulate 0,0,0`): the proto is its coordinates,
//! decoration does nothing and the finished column is empty, so a column's
//! result never depends on worker timing, only on the areas the script
//! asked for.
//!
//!     cargo run --release -p horizon-client-lib --example streaming_churn_bench -- \
//!         <client resource dir> [--seed 1234] [--radius 6] [--extra-radius 3] \
//!         [--rounds 12] [--repeats 7] [--small] [--json]
//!
//! The resources directory is the prepared game files (the asset tables a
//! `WorkerContext` needs); it may also come from `HORIZON_TEST_RESOURCES`
//! or default to `.local/horizon-client/26.3`. `--small` shrinks the areas
//! and the script for callgrind (`--radius 2 --extra-radius 1 --rounds 2`).
//!
//! Script (per repeat, fresh `Streaming` and `World`, one worker pool of
//! one): settle at the first slot, then per round a player joins an extra
//! area, the main player teleports to a new slot, a 3x3 forced-ticket area
//! is added, the joined player leaves, the ticket is removed, and every
//! area is dropped (`radius = -1`, no extras) so the sweep unloads what
//! remains; the main area is then restored untimed for the next round.
//! Slots are 48 chunks apart, all shifted by `(seed mod 1000) * 48` chunks,
//! so the script is identical for every repeat and process at a fixed seed.
//!
//! Timing: each scripted step mutates the ticket state (centre, `extra`
//! or forced set) and runs exactly one `Streaming::update`; that mutation
//! plus update is the timed op for its phase (`join`, `leave`,
//! `teleport`, `ticket`, `unload`), measured in this thread's CPU time
//! (`spans::thread_cpu`, falling back to wall time) so worker and
//! scheduler noise stay out of the coordinator's own cost. Between steps
//! the bench drains untimed -- pumping `update` until the streamer is idle
//! and the column count is stable -- so every timed op starts from a
//! settled state and
//! worker generation never leaks into a phase. `settle_ms` reports the
//! drained time per repeat as a diagnostic only.
//!
//! Oracle: after the last step's drain, a hash over the sorted final
//! columns (position, lit flag, block ids and light per section) plus the
//! final centre, radius, extra areas and forced set. Every repeat must
//! produce the same hash; otherwise the bench prints its table and exits
//! non-zero. `--json` follows the `palette_bench` shape: per phase, the
//! per-repeat ns/op samples with median, MAD and MAD/median.
extern crate horizon_client_lib as horizon_client;

use horizon_client::{
    assets::Assets,
    biome::Biomes,
    blocks::BlockFacts,
    chunk::Chunk,
    light::LightTables,
    mesher::MeshTables,
    models,
    streaming::{ChunkGenerator, Proto, Streaming, WorkerContext},
    world::World,
};
use horizon_world::registry::BlockStateId;
use serde_json::{Value, json};
use std::{
    hash::{DefaultHasher, Hash, Hasher},
    hint::black_box,
    io::Write,
    path::PathBuf,
    sync::Arc,
    thread,
    time::{Duration, Instant},
};

type Error = Box<dyn std::error::Error>;

const PHASES: [&str; 5] = ["join", "leave", "teleport", "ticket", "unload"];
const JOIN: usize = 0;
const LEAVE: usize = 1;
const TELEPORT: usize = 2;
const TICKET: usize = 3;
const UNLOAD: usize = 4;

/// The instant generator: identity protos, no decoration, empty columns.
struct InstantGen;

impl ChunkGenerator for InstantGen {
    type Worker = ();

    fn worker(&self) {}

    fn proto(&self, _worker: &mut (), x: i32, z: i32) -> Proto {
        Box::new((x, z))
    }

    fn decorates(&self) -> bool {
        true
    }

    fn decorate(&self, _worker: &mut (), _region: &mut [Proto; 9]) {}

    fn finish(&self, proto: Proto) -> Chunk {
        let &(x, z) = proto.downcast_ref::<(i32, i32)>().expect("instant proto");
        Chunk::empty(x, z)
    }

    fn light_view(&self, proto: &Proto) -> Option<Chunk> {
        let &(x, z) = proto.downcast_ref::<(i32, i32)>()?;
        Some(Chunk::empty(x, z))
    }
}

struct Params {
    slot_base: i32,
    radius: i32,
    extra_radius: i32,
    rounds: usize,
    repeats: usize,
}

struct Repeat {
    /// Timed nanoseconds per op, summed per phase over this repeat.
    phase_ns: [f64; PHASES.len()],
    ops: [u64; PHASES.len()],
    unloaded: [u64; PHASES.len()],
    settle: Duration,
    hash: u64,
    columns: usize,
}

/// Fixed player slots 48 chunks apart, shifted by the seed's base slot;
/// script positions derive from these.
fn slot(base: i32, i: usize) -> (i32, i32) {
    (base + (i as i32) * 48, ((i % 3) as i32) * 48 - 48)
}

/// Pump `update` until nothing is queued or in flight and the column
/// count stops moving for sixteen consecutive updates. Sixteen, not
/// five: the unload sweep runs only when `(center, radius)` changes or
/// every eighth update (`scan_age >= 8` in
/// `Streaming::begin_plan_update`), and changing `extra` alone does not
/// trip it, so five quiet updates after a LEAVE could return before any
/// sweep, with the extra area's columns still loaded into the next timed
/// phase. Sixteen consecutive idle, stable updates necessarily span a
/// sweep (at most nine updates away) and a stable set after it; a sweep
/// that unloads resets the count through the column-count change. Never
/// settling within the deadline below is an error, never a silent pass.
fn drain(streaming: &mut Streaming, world: &mut World) -> Result<Duration, Error> {
    let started = Instant::now();
    let mut quiet = 0;
    loop {
        let before = world.chunks.len();
        let (uploads, _) = streaming.update(world);
        streaming.free(uploads);
        let idle = !streaming.busy() && streaming.pending() == 0 && before == world.chunks.len();
        quiet = if idle { quiet + 1 } else { 0 };
        if quiet >= 16 {
            return Ok(started.elapsed());
        }
        if started.elapsed() > Duration::from_secs(120) {
            return Err(format!(
                "streaming never settled: busy={}, pending={}, stages={:?}, columns={}",
                streaming.busy(),
                streaming.pending(),
                streaming.stages(),
                world.chunks.len(),
            )
            .into());
        }
        thread::sleep(Duration::from_millis(1));
    }
}

/// Hash of the settled end state: final ticket areas and every column's
/// contents (block ids and light), in sorted column order.
fn end_hash(streaming: &Streaming, world: &World) -> u64 {
    let mut hash = DefaultHasher::new();
    streaming.center.hash(&mut hash);
    streaming.radius.hash(&mut hash);
    let mut extra = streaming.extra.clone();
    extra.sort_unstable();
    extra.hash(&mut hash);
    let mut forced: Vec<(i32, i32)> = streaming.forced.iter().copied().collect();
    forced.sort_unstable();
    forced.hash(&mut hash);
    let mut keys: Vec<(i32, i32)> = world.chunks.keys().copied().collect();
    keys.sort_unstable();
    keys.len().hash(&mut hash);
    let mut ids = [0u32; 4096];
    for key in &keys {
        let chunk = &world.chunks[key];
        key.hash(&mut hash);
        chunk.lit.hash(&mut hash);
        for section in &chunk.sections {
            section.unpack(&mut ids);
            ids.hash(&mut hash);
            for i in 0..4096 {
                section.light.get(i).hash(&mut hash);
            }
        }
    }
    hash.finish()
}

/// One full replay: settle, run the scripted rounds, hash the end state.
fn replay(context: &Arc<WorkerContext>, params: &Params, rounds: usize) -> Result<Repeat, Error> {
    let mut streaming = Streaming::new(Arc::new(InstantGen), context.clone(), 1);
    streaming.mesh = false;
    streaming.radius = params.radius;
    streaming.center = slot(params.slot_base, 0);
    let mut world = World::new(BlockStateId(0), 0);
    let mut settle = drain(&mut streaming, &mut world)?;

    let mut repeat = Repeat {
        phase_ns: [0.0; PHASES.len()],
        ops: [0; PHASES.len()],
        unloaded: [0; PHASES.len()],
        settle: Duration::ZERO,
        hash: 0,
        columns: 0,
    };

    // One timed step: mutate the ticket state, run a single update, then
    // drain untimed so the next step starts settled. Timed in this
    // thread's CPU time (wall as fallback where there is no CPU clock).
    macro_rules! step {
        ($phase:expr, $mutate:block) => {{
            let cpu_start = horizon_client::spans::thread_cpu();
            let wall_start = Instant::now();
            $mutate
            let (uploads, gone) = streaming.update(&mut world);
            streaming.free(uploads);
            let spent = match cpu_start {
                Some(start) => horizon_client::spans::thread_cpu()
                    .map_or_else(|| wall_start.elapsed(), |end| end.saturating_sub(start)),
                None => wall_start.elapsed(),
            };
            repeat.phase_ns[$phase] += spent.as_secs_f64() * 1e9;
            repeat.ops[$phase] += 1;
            repeat.unloaded[$phase] += gone.len() as u64;
            black_box(gone.len());
            settle += drain(&mut streaming, &mut world)?;
        }};
    }

    for round in 0..rounds {
        let join_at = slot(params.slot_base, 10 + round);
        let teleport_at = slot(params.slot_base, 30 + round);
        let ticket_at = slot(params.slot_base, 50 + round);
        step!(JOIN, {
            streaming.extra.push((join_at, params.extra_radius));
        });
        step!(TELEPORT, {
            streaming.center = teleport_at;
        });
        step!(TICKET, {
            streaming.set_forced_area(
                ticket_at,
                (ticket_at.0 + 2, ticket_at.1 + 2),
                true,
                |_, _, _| {},
            );
        });
        step!(LEAVE, {
            streaming.extra.retain(|&(area, _)| area != join_at);
        });
        step!(TICKET, {
            streaming.set_forced_area(
                ticket_at,
                (ticket_at.0 + 2, ticket_at.1 + 2),
                false,
                |_, _, _| {},
            );
        });
        step!(UNLOAD, {
            streaming.radius = -1;
            streaming.extra.clear();
        });
        // Restore the main area for the next round (setup, untimed).
        streaming.radius = params.radius;
        streaming.center = teleport_at;
        settle += drain(&mut streaming, &mut world)?;
    }

    repeat.settle = settle;
    repeat.hash = end_hash(&streaming, &world);
    repeat.columns = world.chunks.len();
    Ok(repeat)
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

/// The `palette_bench` reporting shape: samples, median, MAD, MAD/median.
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

fn usage() -> ! {
    eprintln!(
        "usage: streaming_churn_bench <resources> [--seed 1234] [--radius 6] \
         [--extra-radius 3] [--rounds 12] [--repeats 7] [--small] [--json]"
    );
    std::process::exit(2)
}

fn main() -> Result<(), Error> {
    let args: Vec<String> = std::env::args().skip(1).collect();
    let mut resources: Option<PathBuf> = None;
    let mut seed: i64 = 1234;
    let mut radius: Option<i32> = None;
    let mut extra_radius: Option<i32> = None;
    let mut rounds: Option<usize> = None;
    let mut repeats: Option<usize> = None;
    let mut small = false;
    let mut json = false;
    let mut iter = args.iter();
    while let Some(arg) = iter.next() {
        let value = |iter: &mut std::slice::Iter<'_, String>| -> String {
            iter.next().unwrap_or_else(|| usage()).clone()
        };
        match arg.as_str() {
            "--seed" => {
                seed = value(&mut iter).parse().unwrap_or_else(|_| usage());
            }
            "--radius" => {
                radius = Some(value(&mut iter).parse().unwrap_or_else(|_| usage()));
            }
            "--extra-radius" => {
                extra_radius = Some(value(&mut iter).parse().unwrap_or_else(|_| usage()));
            }
            "--rounds" => {
                rounds = Some(value(&mut iter).parse().unwrap_or_else(|_| usage()));
            }
            "--repeats" | "--repeat" => {
                repeats = Some(value(&mut iter).parse().unwrap_or_else(|_| usage()));
            }
            "--small" => small = true,
            "--json" => json = true,
            _ if arg.starts_with("--") => usage(),
            _ => {
                if resources.is_some() {
                    usage();
                }
                resources = Some(PathBuf::from(arg));
            }
        }
    }
    let params = Params {
        slot_base: (seed.rem_euclid(1000) as i32) * 48,
        radius: radius.unwrap_or(if small { 2 } else { 6 }),
        extra_radius: extra_radius.unwrap_or(if small { 1 } else { 3 }),
        rounds: rounds.unwrap_or(if small { 2 } else { 12 }),
        repeats: repeats.unwrap_or(7),
    };
    if params.radius < 0 || params.extra_radius < 0 || params.rounds == 0 || params.repeats == 0 {
        usage();
    }
    let root = match resources {
        Some(root) => root,
        None => std::env::var_os("HORIZON_TEST_RESOURCES")
            .map(PathBuf::from)
            .unwrap_or_else(|| PathBuf::from(".local/horizon-client/26.3")),
    };
    if !root.join("items.json").exists() {
        return Err(format!(
            "no prepared game files at {} (pass <resources> or set HORIZON_TEST_RESOURCES)",
            root.display()
        )
        .into());
    }

    // One worker thread in the shared pool: the coordinator is driven from
    // this thread alone, as on a single-core replay. The pool reads
    // HORIZON_JOB_THREADS at first use and it beats `configure`, so pin
    // the environment first, then verify the pool that was actually made:
    // a pool already started with another size cannot be resized, and
    // silently replaying on it would void the single-worker contract.
    // SAFETY: startup, before any thread is spawned or the pool exists,
    // so no other thread can observe the environment concurrently.
    unsafe { std::env::set_var("HORIZON_JOB_THREADS", "1") };
    horizon_threads::jobs::configure(1);
    let pool_threads = horizon_threads::jobs::pool().threads();
    if pool_threads != 1 {
        return Err(format!(
            "worker pool has {pool_threads} threads, not 1: it was already started \
             (HORIZON_JOB_THREADS must be unset or 1 when this bench starts)"
        )
        .into());
    }

    // Setup outside every timed region: the asset tables a streamer needs.
    let assets = Arc::new(Assets::load(&root)?);
    let render = Arc::new(assets.reload(
        &horizon_assets::resource_source::ResourceRoot::directory(root.to_path_buf()),
    )?);
    let facts = BlockFacts::load(&root, &assets.registry)?;
    let visibility = models::load_visibility(&root, &assets.registry)?;
    let biomes = Arc::new(Biomes::load(
        &horizon_assets::resource_source::ResourceRoot::directory(root.to_path_buf()),
    )?);
    let context = Arc::new(WorkerContext {
        tables: Arc::new(MeshTables::new(&assets, &render, &facts, visibility, None)?),
        light: Arc::new(LightTables::load(&root, &assets.registry, &facts)?),
        biomes,
        assets,
        render,
        hidden_states: Arc::from([]),
        part_tables: Default::default(),
    });

    // Warm the pool and coordinator paths on a short replay, untimed.
    let warmup = replay(&context, &params, 1)?;
    black_box(warmup.hash);

    let mut repeats = Vec::with_capacity(params.repeats);
    for _ in 0..params.repeats {
        repeats.push(replay(&context, &params, params.rounds)?);
    }
    let hashes_match = repeats.windows(2).all(|w| w[0].hash == w[1].hash);

    let phase_stats: Vec<Value> = PHASES
        .iter()
        .enumerate()
        .map(|(phase, name)| {
            let samples: Vec<f64> = repeats
                .iter()
                .map(|r| r.phase_ns[phase] / r.ops[phase] as f64)
                .collect();
            json!({ "phase": name, "ns_per_op": stats(&samples) })
        })
        .collect();
    let operations: serde_json::Map<String, Value> = PHASES
        .iter()
        .enumerate()
        .map(|(phase, name)| {
            (
                (*name).to_string(),
                json!({
                    "ops_per_repeat": repeats[0].ops[phase],
                    "unloaded_per_repeat": repeats[0].unloaded[phase],
                }),
            )
        })
        .collect::<serde_json::Map<_, _>>();
    let operations = Value::Object(operations);
    let settle_samples: Vec<f64> = repeats
        .iter()
        .map(|r| r.settle.as_secs_f64() * 1e3)
        .collect();
    let hashes: Vec<String> = repeats.iter().map(|r| format!("{:016x}", r.hash)).collect();

    if json {
        println!(
            "{}",
            json!({
                "benchmark": "streaming_churn",
                "unit": "ns/op",
                "seed": seed,
                "small": small,
                "params": {
                    "radius": params.radius,
                    "extra_radius": params.extra_radius,
                    "rounds": params.rounds,
                    "repeats": params.repeats,
                    "workers": 1,
                },
                "operations": operations,
                "phases": phase_stats,
                "settle_ms": stats(&settle_samples),
                "columns_final": repeats[0].columns,
                "hash": format!("{:016x}", repeats[0].hash),
                "hashes": hashes,
                "hashes_match": hashes_match,
            })
        );
    } else {
        println!(
            "Streaming coordinator churn (ns/op; {} repeats, radius {}, extra radius {}, {} rounds, 1 worker)",
            params.repeats, params.radius, params.extra_radius, params.rounds
        );
        for row in &phase_stats {
            let phase = row["phase"].as_str().unwrap();
            let row_stats = &row["ns_per_op"];
            println!(
                "{phase:>9}: median {:.2}, MAD {:.2}, MAD/median {:.2}%",
                row_stats["median"].as_f64().unwrap(),
                row_stats["mad"].as_f64().unwrap(),
                row_stats["mad_over_median"].as_f64().unwrap_or(0.0) * 100.0,
            );
        }
        let settle = stats(&settle_samples);
        println!(
            "settle (untimed drain, ms/repeat): median {:.2}, MAD {:.2}",
            settle["median"].as_f64().unwrap(),
            settle["mad"].as_f64().unwrap(),
        );
        println!(
            "hash {:016x} ({} uniques over {} repeats, warmup {:016x}), hashes_match={}, columns_final={}",
            repeats[0].hash,
            hashes
                .iter()
                .collect::<std::collections::HashSet<_>>()
                .len(),
            params.repeats,
            warmup.hash,
            hashes_match,
            repeats[0].columns,
        );
    }
    let _ = std::io::stdout().flush();
    if !hashes_match {
        eprintln!("streaming_churn_bench: end-state hashes differ across repeats");
        std::process::exit(1);
    }
    Ok(())
}
