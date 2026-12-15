//! Deterministic hot-path hook-dispatch benchmark. Run optimized, never as a timing
//! assertion in CI:
//! cargo build -p horizon-mod-vocab --profile fast --example mod_hooks_bench
//! This package on purpose: horizon-mod-api's dev-dependency enables
//! horizon-mod-vocab/testing, which resolver = "2" would unify into an example
//! build there, measuring the test `listened()` lookup instead of production. This
//! package's graph has no `testing` feature (verify with
//! `cargo tree -p horizon-mod-vocab -i horizon-mod-vocab -e features`, or check the
//! binary has no `TEST_MODS` symbol). The mod-facing facade (`mod_api`, a
//! dev-dependency here) is what the listener implements against, as mods do.
//! One process installs exactly one scenario (production installs are once-per-process,
//! so 0/1/many listeners are separate invocations):
//! target/fast/examples/mod_hooks_bench --listeners 0|1|16 [--iters N] [--samples N]
//!     [--warmup N] [--json] [--callgrind]
//! Every phase is checked for exact determinism (per-iteration output sum, listener
//! call count, and a rolling hash identical across samples); any mismatch exits 1.
use mod_api::*;
use std::{
    hint::black_box,
    sync::{
        Arc,
        atomic::{AtomicU64, Ordering},
    },
    time::Instant,
};

/// A minimal host no listener calls into: dispatch is what is measured, not host work.
struct World;
impl Host for World {}
mod_api::impl_host_areas!(World);
impl ServerHost for World {}
mod_api::impl_server_host_areas!(World);
impl ClientHost for World {}
mod_api::impl_client_host_areas!(World);

/// Counts every listener call and touches each event's carried values, so a dispatch
/// loop cannot be optimized away; it changes no event output.
struct BenchListener(Arc<AtomicU64>);
impl BenchListener {
    fn hit(&self) {
        self.0.fetch_add(1, Ordering::Relaxed);
    }
}
#[mod_api::__subscriptions]
impl Hooks for BenchListener {
    fn client_tick_pre(&self, _: &mut dyn ClientHost, event: &mut ClientTickPreEvent) {
        black_box(event);
        self.hit();
    }
    fn level_tick_pre(&self, _: HostSide, event: &mut LevelTickPreEvent) {
        black_box(event.level);
        self.hit();
    }
    fn mob_spawned(&self, _: &mut dyn ServerHost, event: &mut MobSpawnedEvent<'_>) {
        black_box((event.dimension, event.kind, event.pos, event.natural));
        self.hit();
    }
    fn potential_spawns(&self, _: &dyn Host, event: &mut PotentialSpawnsEvent<'_>) -> Flow {
        black_box((
            event.dimension,
            event.category,
            event.pos,
            event.entries.len(),
        ));
        self.hit();
        Flow::Continue
    }
    fn player_spawn_phantoms(
        &self,
        _: &mut dyn ServerHost,
        event: &mut PlayerSpawnPhantomsEvent<'_>,
    ) -> Option<PhantomSpawnResult> {
        // The one output-changing listener: the count grows by exactly one per listener.
        *event.phantoms = event.phantoms.map(|count| count + 1);
        self.hit();
        None
    }
}

struct Config {
    listeners: usize,
    iterations: u64,
    samples: u32,
    warmup: u64,
    json: bool,
}

struct Phase {
    name: &'static str,
    /// The constant output chunk one iteration must produce in this scenario.
    chunk: u64,
    /// Listener calls one iteration must make (0 for `listened()` phases).
    calls_per_iter: u64,
    median_ns_per_call: f64,
    hash: u64,
}

fn flag_value(args: &mut impl Iterator<Item = String>, flag: &str) -> String {
    args.next().unwrap_or_else(|| {
        eprintln!("missing value for {flag}");
        std::process::exit(2);
    })
}

fn flag_parsed<T: std::str::FromStr>(args: &mut impl Iterator<Item = String>, flag: &str) -> T {
    let raw = flag_value(args, flag);
    raw.parse().unwrap_or_else(|_| {
        eprintln!("bad value for {flag}: {raw}");
        std::process::exit(2);
    })
}

fn parse_args() -> Config {
    let mut config = Config {
        listeners: 1,
        iterations: 1_000_000,
        samples: 3,
        warmup: 50_000,
        json: false,
    };
    let mut callgrind = false;
    let mut args = std::env::args().skip(1);
    while let Some(arg) = args.next() {
        match arg.as_str() {
            "--listeners" => config.listeners = flag_parsed(&mut args, "--listeners"),
            "--iters" => config.iterations = flag_parsed(&mut args, "--iters"),
            "--samples" => config.samples = flag_parsed(&mut args, "--samples"),
            "--warmup" => config.warmup = flag_parsed(&mut args, "--warmup"),
            "--json" => config.json = true,
            "--callgrind" => callgrind = true,
            "--help" | "-h" => {
                eprintln!(
                    "usage: mod_hooks_bench [--listeners 0|1|16] [--iters N] [--samples N] \
                     [--warmup N] [--json] [--callgrind]"
                );
                std::process::exit(2);
            }
            other => {
                eprintln!("unknown argument: {other}");
                std::process::exit(2);
            }
        }
    }
    if config.iterations < 100 || config.samples == 0 || config.samples > 99 {
        eprintln!("bad --listeners/--iters/--samples value");
        std::process::exit(2);
    }
    if callgrind {
        // Small fixed work for callgrind's exact instruction counts; timing is not the point.
        config.iterations = 20_000;
        config.samples = 1;
        config.warmup = 1_000;
    }
    config
}

fn fail(message: &str) -> ! {
    eprintln!("mod_hooks_bench: FAIL: {message}");
    std::process::exit(1);
}

/// Warm `step` up, then time `samples` runs of `iterations`. Every sample must produce
/// the identical chunk sum and listener-call count and the identical rolling hash.
fn bench(
    name: &'static str,
    config: &Config,
    calls: &Arc<AtomicU64>,
    chunk_per_iter: u64,
    calls_per_iter: u64,
    mut step: impl FnMut() -> u64,
) -> Phase {
    for _ in 0..config.warmup {
        black_box(step());
    }
    let expected_sum = chunk_per_iter.checked_mul(config.iterations).unwrap();
    let expected_calls = calls_per_iter.checked_mul(config.iterations).unwrap();
    let mut samples = Vec::new();
    let mut hash = 0u64;
    for _ in 0..config.samples {
        let before = calls.load(Ordering::Relaxed);
        let mut sample_hash = 0x9e37_79b9_7f4a_7c15u64;
        let mut sum = 0u64;
        let start = Instant::now();
        for _ in 0..config.iterations {
            let chunk = step();
            sum = sum.wrapping_add(chunk);
            sample_hash = sample_hash
                .wrapping_mul(0x100_0000_01b3)
                .wrapping_add(chunk);
        }
        let elapsed = start.elapsed();
        let done = calls.load(Ordering::Relaxed) - before;
        if sum != expected_sum {
            fail(&format!(
                "{name}: chunk sum {sum} != expected {expected_sum}"
            ));
        }
        if done != expected_calls {
            fail(&format!(
                "{name}: listener calls {done} != expected {expected_calls}"
            ));
        }
        if samples.is_empty() {
            hash = sample_hash;
        } else if sample_hash != hash {
            fail(&format!("{name}: hash changed across samples"));
        }
        samples.push(elapsed.as_nanos() as f64 / config.iterations as f64);
    }
    samples.sort_by(f64::total_cmp);
    Phase {
        name,
        chunk: chunk_per_iter,
        calls_per_iter,
        median_ns_per_call: samples[samples.len() / 2],
        hash,
    }
}

fn main() {
    if cfg!(debug_assertions) {
        eprintln!("run with --profile fast or --release (see the header for the build command)");
        std::process::exit(2);
    }
    let config = parse_args();
    let calls = Arc::new(AtomicU64::new(0));
    let mods: Vec<ModEntry> = (0..config.listeners)
        .map(|index| {
            let id: &'static str = Box::leak(format!("bench-listener-{index}").into_boxed_str());
            ModEntry::new(id, Box::new(BenchListener(calls.clone())))
        })
        .collect();
    mod_api::__private::install(mods.into());

    let mut world = World;
    let level = LevelRef::new(WorldEpoch::new(1), DimensionKey::OVERWORLD);
    let mut entries = vec![
        SpawnEntry {
            entity: "minecraft:zombie".into(),
            weight: 10,
            min: 1,
            max: 2,
            constant: false,
        },
        SpawnEntry {
            entity: "minecraft:skeleton".into(),
            weight: 5,
            min: 1,
            max: 1,
            constant: true,
        },
    ];
    let listeners = config.listeners as u64;
    let mut phases = Vec::new();

    phases.push(bench(
        "client_tick_pre",
        &config,
        &calls,
        1,
        listeners,
        || {
            dispatch_client_tick_pre(&mut world);
            1
        },
    ));
    phases.push(bench(
        "level_tick_pre",
        &config,
        &calls,
        1,
        listeners,
        || {
            dispatch_level_tick_pre(HostSide::Server(&mut world), level);
            1
        },
    ));
    phases.push(bench("mob_spawned", &config, &calls, 1, listeners, || {
        dispatch_mob_spawned(
            &mut world,
            "minecraft:overworld",
            "minecraft:zombie",
            [1.5, 64.0, 2.5],
            true,
        );
        1
    }));
    let entry_count = entries.len() as u64;
    phases.push(bench(
        "potential_spawns",
        &config,
        &calls,
        entry_count,
        listeners,
        || {
            let mut canceled = false;
            dispatch_potential_spawns(
                &world,
                "minecraft:overworld",
                "monster",
                [0, 64, 0],
                &mut entries,
                &mut canceled,
            );
            entries.len() as u64 + u64::from(canceled)
        },
    ));
    phases.push(bench(
        "player_spawn_phantoms",
        &config,
        &calls,
        3 + listeners,
        listeners,
        || {
            let mut count = Some(3);
            let mut result = None;
            dispatch_player_spawn_phantoms(
                &mut world,
                7,
                "Probe",
                [0, 64, 0],
                &mut count,
                &mut result,
            );
            count.unwrap_or(-1) as u64
        },
    ));

    // The listened() fast paths the game branches on before building or dispatching
    // anything (production build only; see the header note about `testing`).
    let listened_hooks: [(&str, HookId, bool); 9] = [
        (
            "listened_client_tick_pre",
            HookId::ClientTickPre,
            config.listeners > 0,
        ),
        (
            "listened_level_tick_pre",
            HookId::LevelTickPre,
            config.listeners > 0,
        ),
        (
            "listened_mob_spawned",
            HookId::MobSpawned,
            config.listeners > 0,
        ),
        (
            "listened_potential_spawns",
            HookId::PotentialSpawns,
            config.listeners > 0,
        ),
        (
            "listened_player_spawn_phantoms",
            HookId::PlayerSpawnPhantoms,
            config.listeners > 0,
        ),
        ("listened_mob_killed", HookId::MobKilled, false),
        ("listened_entity_tame", HookId::EntityTame, false),
        ("listened_use_item_on_block", HookId::UseItemOnBlock, false),
        ("listened_server_tick", HookId::ServerTick, false),
    ];
    for (name, hook, expected) in listened_hooks {
        phases.push(bench(name, &config, &calls, u64::from(expected), 0, || {
            u64::from(mod_api::__private::listened(hook))
        }));
    }

    if config.json {
        let rows: Vec<String> = phases
            .iter()
            .map(|phase| {
                format!(
                    "{{\"phase\":\"{}\",\"ns_per_call\":{:.3},\"chunk\":{},\"calls_per_call\":{},\"hash\":{}}}",
                    phase.name, phase.median_ns_per_call, phase.chunk, phase.calls_per_iter, phase.hash
                )
            })
            .collect();
        println!(
            "{{\"listeners\":{},\"iterations\":{},\"samples\":{},\"phases\":[{}]}}",
            config.listeners,
            config.iterations,
            config.samples,
            rows.join(",")
        );
    } else {
        for phase in &phases {
            println!(
                "{} listeners={} ns_per_call={:.3} chunk={} calls_per_call={} hash={} ok",
                phase.name,
                config.listeners,
                phase.median_ns_per_call,
                phase.chunk,
                phase.calls_per_iter,
                phase.hash
            );
        }
    }
}
