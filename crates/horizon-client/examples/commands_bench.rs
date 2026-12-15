//! Deterministic server-command microbenchmark: a fixed seeded fixture
//! (stone floor, one player) on a server `Game`, then a repeatable mix of
//! real vanilla commands -- teleport, gamemode, time/weather, summon,
//! selector and execute-if queries over the summoned set, tellraw/tell,
//! kill by UUID and give -- each run through the real dispatch path
//! (`Game::run_command`: parse in `horizon-command`, execute in
//! `game/administration/commands`). See the harness in
//! `game/administration/commands_bench.rs`.
//!
//! Every repeat resets to the identical state first and must end with the
//! same end-state hash; a divergence exits 2. Phases are reported as
//! ns/cmd (median/min/p90 over the repeats) and bracketed by callgrind
//! markers, so a `--small` run under Valgrind gives exact Ir per phase.
//! No world tick runs between commands, so tick-deferred effects (death
//! loot, item pickup) are not covered; feedback text is built, then
//! captured and discarded rather than rendered.
//!
//!     cargo build --locked --release -p horizon-client \
//!         --example commands_bench --features commands-bench
//!     ./target/release/examples/commands_bench \
//!         --resources .local/horizon-client/26.3 --json out.json
//!     # callgrind: ...same binary... --small --json cg.json
//!     valgrind --tool=callgrind ./commands_bench --small --resources DIR
//!
//! Flags: `--resources DIR` (or a positional DIR, or `$HORIZON_TEST_RESOURCES`),
//! `--seed N` (1234), `--iters N` (200), `--repeats N` (5), `--warmup N` (1),
//! `--small`/`--callgrind` (16 iters, 1 repeat, no warmup), `--json [PATH]`,
//! `--work-dir DIR`. Exit code 2 when the repeats do not end identical.
use horizon_client::commands_bench::{BenchConfig, run};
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
    "usage: commands_bench [--resources DIR|--resources=DIR] [DIR] [--seed N] [--iters N] \
     [--repeats N] [--warmup N] [--small|--callgrind] [--json [PATH]] [--work-dir DIR]"
}

fn main() -> ExitCode {
    match real_main() {
        Ok(code) => code,
        Err(error) => {
            eprintln!("commands_bench: {error}");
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
        "--seed",
        "--iters",
        "--repeats",
        "--warmup",
        "--small",
        "--callgrind",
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

    let small = args.iter().any(|a| a == "--small" || a == "--callgrind");
    let json_path: Option<Option<String>> = args.iter().position(|a| a == "--json").map(|i| {
        args.get(i + 1)
            .filter(|next| !next.starts_with("--"))
            .cloned()
    });
    let own_work_dir = flag_value(&args, "--work-dir").is_none();
    let work_dir = flag_value(&args, "--work-dir")
        .unwrap_or_else(|| format!(".commands-bench-work-{}", std::process::id()));

    let config = BenchConfig {
        resources: PathBuf::from(resources),
        work_dir: PathBuf::from(&work_dir),
        seed: parse(&args, "--seed", 1234)?,
        iters: parse(&args, "--iters", if small { 16 } else { 200 })?,
        repeats: parse(&args, "--repeats", if small { 1 } else { 5 })?,
        warmup_repeats: parse(&args, "--warmup", if small { 0 } else { 1 })?,
    };

    let outcome = run(&config)?;
    if own_work_dir {
        let _ = std::fs::remove_dir_all(&config.work_dir);
    }

    let report = &outcome.report;
    println!(
        "commands_bench seed={} iters/phase={} repeats={} warmup={}{}",
        report["seed"],
        report["iters_per_phase"],
        report["repeats"],
        report["warmup_repeats"],
        if small { " small(callgrind)" } else { "" },
    );
    for row in report["repeat_reports"]
        .as_array()
        .cloned()
        .unwrap_or_default()
    {
        println!(
            "repeat {}: mobs={} dropped={} hash={}",
            row["repeat"], row["mobs"], row["dropped"], row["hash"],
        );
        for phase in row["phases"].as_array().cloned().unwrap_or_default() {
            println!(
                "  {:12} ok={}/{} {:.0} ns/cmd",
                phase["phase"], phase["ok"], phase["total"], phase["ns_per_cmd"],
            );
            for failure in phase["failures"].as_array().cloned().unwrap_or_default() {
                println!("    failure: {failure}");
            }
        }
    }
    println!("phase median_ns/cmd min_ns/cmd p90_ns/cmd ok/total");
    for (phase, stats) in report["phases"].as_object().cloned().unwrap_or_default() {
        println!(
            "{phase} {:.0} {:.0} {:.0} {}/{}",
            stats["median_ns_per_cmd"],
            stats["min_ns_per_cmd"],
            stats["p90_ns_per_cmd"],
            stats["ok"],
            stats["total"],
        );
    }
    println!(
        "deterministic: {}",
        if outcome.deterministic {
            "yes"
        } else {
            "NO (repeats diverged, or a phase ran nothing ok)"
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
