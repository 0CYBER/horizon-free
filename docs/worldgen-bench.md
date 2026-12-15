# World-generation benchmarks

How to A/B a worldgen change on a Blacksmith testbox and prove the generated
chunks did not change. The helper is [`tools/worldgen_bench_ab.py`](../tools/worldgen_bench_ab.py);
this page is the bench inventory it wraps and the gaps it works around.
Resource paths come from `tools/lab.py` (the pinned version in
`research-lock.json`); each invocation uses a unique remote job directory
and clears stale local results, so a reused box/`--out-dir` cannot leak a
previous run's numbers into the next report.

## Oracle

Perf numbers are meaningless if the output changed. The oracle for this area
is **byte-identical chunk output (hash) for a fixed seed over a fixed
region**: repeats of one binary must hash identically, and base vs branch
must hash identically, or the comparison is invalid and the helper exits
non-zero. How each bench supplies that hash differs today (see gaps):

| bench | output hash today | how the helper gets it |
|---|---|---|
| `chunkgen_bench` | none in `--json` | sha256 of the `--snapshot` payloads (`-terrain.bin` + `-decorated.bin`), computed on the box per run outside the timed region |
| `gen_light_bench` | `checksum` in its BENCH JSON | parsed from stdout |
| `region_write_bench` | `sha256` in its JSON | parsed from stdout |
| `palette_bench`, `deco_order_bench`, `perlin_volume_bench` | none | `null`; oracle check skipped and reported as a gap |

`chunkgen_bench --verify <dir>` separately checks proto chunks against
vanilla post-carver dumps; that is a parity check, not a repeatability hash.

## Inventory

All are `--example` binaries (never `#[test]` benches). Wall-clock runs use
`--release`; numbers are only comparable on the same machine/profile.

| bench | crate | what it measures | interface |
|---|---|---|---|
| `chunkgen_bench` | `horizon-world` | proto generation + decoration throughput for an N×N chunk region; per-stage times (`biomes`, `noise`, `structures`, `surface`, `carvers` from `StageTimings`, ms/chunk) | `<resources> --seed S --size N --threads T --center X Z --dimension D --warmup --json --no-map --snapshot PATH --datapack PATH...`; JSON is one `BENCH {...}` line per phase (`proto`, `decorate`) with `wall_s`, `cpu_s`, `chunks`, `threads` |
| `gen_light_bench` | `horizon-client-lib` | full client pipeline (proto → decorate → finish/light) throughput vs worker count, coordinator share, per-job-kind CPU | `<resources> --seed --radius --threads 1,2,4,8 --period-ms --repeat --json`; prints `checksum` (must match across builds/worker counts) |
| `deco_order_bench` | `horizon-world` | `decoration_order::vanilla_order` only; a few calls per run **so Callgrind can divide its instruction count by the call count** (its header says so) | positional `[calls] [radius]`, timing to stderr; the cleanest small Callgrind target |
| `perlin_volume_bench` | `horizon-core` | `PerlinNoise::add_to_volume`/`add_to_needed` full+sparse; `HORIZON_SIMD` (scalar, sse2, sse41, avx2, avx512, auto) selects ISA | no args; human-readable stdout |
| `palette_bench` | `horizon-world` | block-section `PalettedContainer` baseline (headless engine baselines in [benchmark.md](benchmark.md)) | `--json --repeats 7` (median/MAD via `support/bench_support.rs`) |
| `region_write_bench` | `horizon-world` | region-file write throughput (512 chunk records), `ns_per_chunk`, `finish_ns` | `<scratch-dir>`; one JSON line incl. `sha256` of the published region |

Other bench scripts in `tools/` (`perf_bench.py`, `server_bench.py`,
`bench.py`, `pacing_bench.py`, …) measure frame times or server throughput
with bots; none of them does an interleaved base-vs-branch comparison of a
worldgen example, and none reports instruction counts. `tools/hot_paths.py`
does Callgrind instruction counting, but for whole-game workloads driven
through client requests, not for these examples.

## Gaps (as of this page)

1. **`chunkgen_bench --json` has no output hash.** The helper works around
   it by hashing `--snapshot` output externally. An in-binary `output_sha256`
   (tracked alongside this helper) would let the snapshot stay opt-in.
2. **No small-input mode is documented for Callgrind.** `deco_order_bench`
   is built for it; for `chunkgen_bench` the small input is
   `--size 3 --threads 1` (decorate needs ≥3). Even that pays full
   resource/generator loading under valgrind, so Ir deltas there are
   diluted; prefer `deco_order_bench` for a pure-noise signal.
3. **No interleaved A/B compare existed** — sequential "run base, then run
   branch" wall numbers on a shared VM are drift-dominated. The helper
   alternates AB/BA pairs and reports medians with MAD/median.
4. `palette_bench`/`perlin_volume_bench`/`deco_order_bench` print no output
   hash, so for them the oracle cannot be enforced by the helper. (Their
   wall measurements *are* read — nested JSON, stderr timing line, and
   `ns/vol` text lines respectively — and an arm with no parsed
   measurements fails the run rather than passing unmeasured.)

## Using the helper

Locally it only drives `blacksmith`/`ssh`/`rsync` and parses small result
files — all compiling and bench-running happen on the testbox. It warms a
box (`--ref testbox/agents`), rsyncs the prepared game files to
`~/.local/horizon-client/26.3` **outside** the synced checkout, builds base
and branch into separate `CARGO_TARGET_DIR`s (`~/target-base-ab`,
`~/target-branch-ab`), verifies the two binaries' sha256 differ (refusing
to compare identical binaries unless `--allow-identical`), runs the bench
interleaved as a detached `nohup` job with result-file polling and
keepalives, copies results back, and stops the box.

```sh
# Wall-clock A/B: base origin/main vs the synced worktree, 4 AB/BA pairs
python3 tools/worldgen_bench_ab.py --bench chunkgen_bench --pairs 4 --size 16 --threads 2

# Instruction counts on a small input (callgrind, cachegrind fallback;
# valgrind is apt-installed on the box if missing)
python3 tools/worldgen_bench_ab.py --mode callgrind --bench deco_order_bench
python3 tools/worldgen_bench_ab.py --mode callgrind --bench chunkgen_bench   # --size 3 --threads 1 on the box

# Both, with a base ref; results land in .local/worldgen-bench-ab/<ts>-.../
python3 tools/worldgen_bench_ab.py --mode both --base origin/main --pairs 4
```

Wall mode reports, per phase, median ns/chunk for base and branch, the
branch-vs-base delta %, MAD/median (compare only when it is ≲0.05 with
≥5 runs, the same rule as [benchmark.md](benchmark.md)), and per-stage
medians. Callgrind mode writes `{binary, ir_total, ir_by_function_top20}`
JSON per arm on the box (`--parse-callgrind` extracts it) and reports the
Ir delta % plus a merged top-20 function table. `--self-test` proves the
plumbing with base == branch: separate target dirs, `--allow-identical`,
hashes must come out identical and Ir totals identical within 0.1% (two runs
of the same binary vary by ~0.004% in practice: allocator/ASLR).
`--analyze-only <results-dir>`
re-runs that oracle/report locally on a downloaded results dir (no testbox)
and exits non-zero if an arm's hash is missing or differs — useful for
tamper/negative tests. A missing/empty hash on either arm (including a
missing chunkgen `--snapshot` payload) always fails the run; benches with no
hash at all are the noted gap above.

Caveats: builds are `--release --locked` per arm and dominate the runtime
(two cold target dirs); the box VM is shared, so even interleaved wall
numbers need the MAD check and repeat runs. Do not edit Rust sources while
a job is polling — each keepalive re-syncs the worktree into the checkout
the branch arm builds from.
