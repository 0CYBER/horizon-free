//! Deterministic mob-tick microbenchmark: a fixed seeded world and mob set,
//! ticked `N` times per repeat over `R` repeats that each reset to the
//! identical state, with per-phase span times (see the harness in
//! `game/mobs/mob_tick_bench.rs`). Compare a base and a branch build on the
//! same machine, alternately, by their phase medians; `tools/mob_tick_compare.py`
//! prints the deltas from two `--json` reports.
//!
//!     cargo build --locked --release -p horizon-client \
//!         --example mob_tick_bench --features mob-tick-bench
//!     ./target/release/examples/mob_tick_bench \
//!         --resources .local/horizon-client/26.3 --json out.json
//!
//! Flags: `--resources DIR` (or a positional DIR, or `$HORIZON_TEST_RESOURCES`),
//! `--mobs N` (1500), `--ticks N` (80), `--repeats N` (15), `--seed N` (1234),
//! The default tick count stays below the first repeat-divergence window
//! (ticks 91-100 at the default seed, traced with `MOB_TICK_BENCH_TRACE=1`):
//! runs asking for more ticks may legitimately exit 2 until that carrier
//! state is found, so they are measurements, not determinism proofs.
//! `--spawning on|off` (on), `--warmup N` (20), `--json [PATH]`,
//! `--work-dir DIR`. Exit code 2 when the repeats do not end identical.
use horizon_client::mob_tick_bench::{BenchConfig, run};
use std::path::PathBuf;
use std::process::ExitCode;

fn flag_value(args: &[String], name: &str) -> Option<String> {
    args.iter()
        .position(|arg| arg == name)
        .and_then(|i| args.get(i + 1).cloned())
}

fn parse<T: std::str::FromStr>(args: &[String], name: &str, default: T) -> Result<T, String> {
    match flag_value(args, name) {
        Some(value) => value
            .parse()
            .map_err(|_| format!("{name} needs a number, got {value:?}")),
        None => Ok(default),
    }
}

fn usage() -> &'static str {
    "usage: mob_tick_bench [--resources DIR|--resources=DIR] [DIR] [--mobs N] [--ticks N] \
     [--repeats N] [--seed N] [--spawning on|off] [--warmup N] [--json [PATH]] [--work-dir DIR]"
}

fn main() -> ExitCode {
    match real_main() {
        Ok(code) => code,
        Err(error) => {
            eprintln!("mob_tick_bench: {error}");
            ExitCode::FAILURE
        }
    }
}

fn real_main() -> Result<ExitCode, String> {
    let args: Vec<String> = std::env::args().skip(1).collect();
    if args.iter().any(|a| a == "--help" || a == "-h") {
        println!("{}", usage());
        return Ok(ExitCode::SUCCESS);
    }
    let known = [
        "--resources",
        "--mobs",
        "--ticks",
        "--repeats",
        "--seed",
        "--spawning",
        "--warmup",
        "--json",
        "--work-dir",
    ];
    for arg in &args {
        if arg.starts_with("--") {
            let name = arg.split('=').next().unwrap_or(arg);
            if !known.contains(&name) {
                return Err(format!("unknown argument: {arg}\n{}", usage()));
            }
        }
    }
    // `--name=value` forms, folded into the `--name value` lookup below.
    let args: Vec<String> = args
        .iter()
        .flat_map(|arg| match arg.split_once('=') {
            Some((name, value)) if name.starts_with("--") => {
                vec![name.to_owned(), value.to_owned()]
            }
            _ => vec![arg.clone()],
        })
        .collect();

    let resources = flag_value(&args, "--resources")
        .or_else(|| {
            args.iter()
                .find(|a| !a.starts_with("--") && PathBuf::from(a).is_dir())
                .cloned()
                .or_else(|| {
                    std::env::var_os("HORIZON_TEST_RESOURCES")
                        .map(|v| v.to_string_lossy().into_owned())
                })
                .or_else(|| {
                    let local = PathBuf::from(".local/horizon-client/26.3");
                    local.is_dir().then(|| local.to_string_lossy().into_owned())
                })
        })
        .ok_or_else(|| format!("no resources directory\n{}", usage()))?;

    let spawning = match flag_value(&args, "--spawning").as_deref().unwrap_or("on") {
        "on" => true,
        "off" => false,
        other => return Err(format!("--spawning needs on or off, got {other:?}")),
    };
    let json_path: Option<Option<String>> = args.iter().position(|a| a == "--json").map(|i| {
        args.get(i + 1)
            .filter(|next| !next.starts_with("--"))
            .cloned()
    });
    let own_work_dir = flag_value(&args, "--work-dir").is_none();
    let work_dir = flag_value(&args, "--work-dir")
        .unwrap_or_else(|| format!(".mob-tick-bench-work-{}", std::process::id()));

    let config = BenchConfig {
        resources: PathBuf::from(resources),
        work_dir: PathBuf::from(&work_dir),
        seed: parse(&args, "--seed", 1234)?,
        mobs: parse(&args, "--mobs", 1500)?,
        ticks: parse(&args, "--ticks", 80)?,
        repeats: parse(&args, "--repeats", 15)?,
        warmup_ticks: parse(&args, "--warmup", 20)?,
        spawning,
    };

    let outcome = run(&config)?;
    // Our own scratch save goes away with the run; a caller-named --work-dir
    // is theirs to keep or remove.
    if own_work_dir {
        let _ = std::fs::remove_dir_all(&config.work_dir);
    }

    let report = &outcome.report;
    println!(
        "mob_tick_bench seed={} mobs={} ticks/repeat={} repeats={} spawning={}",
        report["seed"],
        report["mobs"],
        report["ticks_per_repeat"],
        report["repeats"],
        if config.spawning { "on" } else { "off" },
    );
    for row in report["repeats_detail"]
        .as_array()
        .cloned()
        .unwrap_or_default()
    {
        println!(
            "repeat {}: entities={} hash={} total={:.0} ns/tick",
            row["repeat"],
            row["entities"],
            row["hash"],
            row["total_ns_per_tick"].as_f64().unwrap_or(0.0),
        );
    }
    let mut phases: Vec<(&String, &serde_json::Value)> = report["phases"]
        .as_object()
        .map(|phases| phases.iter().collect())
        .unwrap_or_default();
    phases.sort_by(|a, b| {
        b.1["median_ns_per_tick"]
            .as_f64()
            .unwrap_or(0.0)
            .total_cmp(&a.1["median_ns_per_tick"].as_f64().unwrap_or(0.0))
    });
    println!("phase median_ns/tick min_ns/tick p90_ns/tick");
    for (phase, stats) in phases {
        println!(
            "{phase} {:.0} {:.0} {:.0}",
            stats["median_ns_per_tick"].as_f64().unwrap_or(0.0),
            stats["min_ns_per_tick"].as_f64().unwrap_or(0.0),
            stats["p90_ns_per_tick"].as_f64().unwrap_or(0.0),
        );
    }
    println!(
        "deterministic: {}",
        if outcome.deterministic {
            "yes"
        } else {
            "NO (repeats diverged)"
        }
    );
    if let Some(path) = &json_path {
        let text = serde_json::to_string_pretty(report).map_err(|e| e.to_string())?;
        match path {
            Some(path) => std::fs::write(path, text).map_err(|e| format!("{path}: {e}"))?,
            None => println!("{text}"),
        }
    }
    Ok(if outcome.deterministic {
        ExitCode::SUCCESS
    } else {
        ExitCode::from(2)
    })
}
