//! Deterministic microbenchmark for the structure reach test
//! (`structures::reaching`, the inner loop of `reaches_in` that natural
//! spawning runs per attempt): a fixed fortress/bastion/shipwreck
//! fixture probed at a fixed position sequence (see the harness in
//! `game/administration/structures_bench.rs`).
//!
//!     cargo build --locked --release -p horizon-client \
//!         --example structures_reach_bench --features structures-reach-bench
//!     ./target/release/examples/structures_reach_bench [--small] [--iters N]
//!         [--repeats N] [--json] [--expect-hash HASH]
//!
//! `--small` (2000 probes, 1 repeat) is for callgrind: it gives exact
//! instruction counts for the reach test. `--expect-hash` gates on the
//! reach results matching a recorded baseline (an optimisation that
//! changes any reach fails before printing); without it the run still
//! hashes its own repeats against each other. Exit code 2 on a
//! divergence or a hash mismatch.
use horizon_client::structures_bench::{BenchConfig, run};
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

fn main() -> ExitCode {
    match real_main() {
        Ok(code) => code,
        Err(error) => {
            eprintln!("structures_reach_bench: {error}");
            ExitCode::FAILURE
        }
    }
}

fn real_main() -> Result<ExitCode, String> {
    let args: Vec<String> = std::env::args().skip(1).collect();
    for arg in &args {
        if arg.starts_with("--")
            && !matches!(
                arg.split('=').next().unwrap_or(arg),
                "--small" | "--iters" | "--repeats" | "--json" | "--expect-hash"
            )
        {
            return Err(format!("unknown argument: {arg}"));
        }
    }
    let small = args.iter().any(|a| a == "--small");
    let config = BenchConfig {
        iters: parse(&args, "--iters", if small { 2_000 } else { 200_000 })?,
        repeats: parse(&args, "--repeats", if small { 1 } else { 3 })?,
    };
    let outcome = run(&config)?;
    if let Some(want) = flag_value(&args, "--expect-hash") {
        let want = u64::from_str_radix(want.strip_prefix("0x").unwrap_or(&want), 16)
            .map_err(|_| "expect-hash needs hex".to_owned())?;
        if want != outcome.hash {
            return Err(format!(
                "hash mismatch: expected {want:016x}, got {:016x}",
                outcome.hash
            ));
        }
    }
    if args.iter().any(|a| a == "--json") {
        println!(
            "{{\"bench\":\"structures_reach\",\"iters\":{},\"repeats\":{},\"hash\":\"{:016x}\",\"ns_per_iter\":{:.1}}}",
            config.iters, config.repeats, outcome.hash, outcome.ns_per_iter
        );
    } else {
        println!(
            "structures_reach_bench iters={} repeats={} hash={:016x} ns_per_iter={:.1}",
            config.iters, config.repeats, outcome.hash, outcome.ns_per_iter
        );
    }
    Ok(ExitCode::SUCCESS)
}
