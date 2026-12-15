//! Deterministic world-side chunk-loading baseline (no resources needed):
//! `cargo run --release -p horizon-world --example chunk_loading_bench --
//!   <scratch-dir> --json out.json --repeats 7`
//!
//! `<scratch-dir>` holds a bench-owned fixture subdirectory
//! (`chunk_loading_bench_fixtures_<pid>_<n>`) containing the synthetic
//! `r.<x>.0.mca` fixtures; only that subdirectory is written to and removed,
//! so pre-existing caller files in the scratch dir are never deleted or
//! overwritten, and `--json` must not point inside it. Use a box-local path
//! such as `~/chunkbench-scratch`, never a shared system temp dir; the
//! scratch dir is passed as the positional CLI argument, or with
//! `--scratch-dir`. `--small=<seconds>` (finite, non-negative) instead loops the full load until
//! the deadline with at most 2 chunks per class, for callgrind/cachegrind.
//! Exit is non-zero if any in-process hash (computed twice) differs.
use std::{path::PathBuf, process::ExitCode};

#[path = "support/bench_support.rs"]
mod bench_support;
#[path = "support/chunk_loading_workload.rs"]
mod chunk_loading_workload;

fn parse_seed(value: &str) -> Result<u64, String> {
    let value = value.trim();
    if let Some(hex) = value.strip_prefix("0x") {
        u64::from_str_radix(hex, 16).map_err(|e| e.to_string())
    } else {
        value.parse::<u64>().map_err(|e| e.to_string())
    }
}

fn take_value(
    args: &mut std::iter::Peekable<std::iter::Skip<std::env::Args>>,
    inline: &Option<String>,
    name: &str,
) -> Result<String, String> {
    if let Some(v) = inline {
        return Ok(v.clone());
    }
    args.next()
        .ok_or_else(|| format!("{name} requires a value\n{}", usage()))
}

fn usage() -> &'static str {
    "usage: chunk_loading_bench [scratch-dir|--scratch-dir DIR] [--json[=FILE.json]] \
     [--repeats N] [--seed N] [--chunks N] [--small[=SECONDS]]"
}

fn run() -> Result<(), String> {
    let mut scratch: Option<PathBuf> = None;
    let mut seed = 1234u64;
    let mut chunks = 8usize;
    let mut repeats = 7usize;
    let mut json: Option<Option<PathBuf>> = None;
    let mut small_seconds: Option<f64> = None;

    let mut args = std::env::args().skip(1).peekable();
    while let Some(arg) = args.next() {
        let (key, inline) = match arg.split_once('=') {
            Some((k, v)) => (k.to_owned(), Some(v.to_owned())),
            None => (arg.clone(), None),
        };
        match key.as_str() {
            "--json" => {
                if let Some(v) = inline {
                    json = Some(Some(PathBuf::from(v)));
                } else if args
                    .peek()
                    .is_some_and(|next| !next.starts_with('-') && next.ends_with(".json"))
                {
                    json = Some(Some(PathBuf::from(args.next().unwrap())));
                } else {
                    json = Some(None);
                }
            }
            "--repeats" => {
                repeats = take_value(&mut args, &inline, "--repeats")?
                    .parse()
                    .map_err(|_| format!("--repeats requires a positive integer\n{}", usage()))?;
                if repeats == 0 {
                    return Err(format!(
                        "--repeats requires a positive integer\n{}",
                        usage()
                    ));
                }
            }
            "--seed" => seed = parse_seed(&take_value(&mut args, &inline, "--seed")?)?,
            "--chunks" => {
                chunks = take_value(&mut args, &inline, "--chunks")?
                    .parse()
                    .map_err(|_| format!("--chunks requires a positive integer\n{}", usage()))?;
            }
            "--small" => {
                let seconds = if let Some(v) = inline {
                    v.parse::<f64>()
                        .map_err(|_| format!("--small requires seconds\n{}", usage()))?
                } else if args.peek().is_some_and(|next| next.parse::<f64>().is_ok()) {
                    args.next().unwrap().parse::<f64>().unwrap()
                } else {
                    2.0
                };
                if !seconds.is_finite() || seconds < 0.0 {
                    return Err(format!(
                        "--small requires a finite, non-negative duration in seconds, got {seconds}\n{}",
                        usage()
                    ));
                }
                small_seconds = Some(seconds);
            }
            "--scratch-dir" | "--scratch" => {
                scratch = Some(PathBuf::from(take_value(
                    &mut args,
                    &inline,
                    "--scratch-dir",
                )?));
            }
            "--help" | "-h" => {
                println!("{}", usage());
                return Ok(());
            }
            _ if !key.starts_with('-') && inline.is_none() => match &scratch {
                None => scratch = Some(PathBuf::from(key)),
                Some(_) => return Err(format!("unexpected argument {arg}\n{}", usage())),
            },
            _ => return Err(format!("unknown argument {arg}\n{}", usage())),
        }
    }

    let scratch = scratch.unwrap_or_else(|| PathBuf::from("chunk_loading_bench_scratch"));
    let config = chunk_loading_workload::Config {
        scratch,
        seed,
        chunks,
        repeats,
        json,
        small_seconds,
    };
    chunk_loading_workload::report(config).map_err(|e| e.to_string())
}

fn main() -> ExitCode {
    match run() {
        Ok(()) => ExitCode::SUCCESS,
        Err(e) => {
            eprintln!("chunk_loading_bench: {e}");
            ExitCode::FAILURE
        }
    }
}
