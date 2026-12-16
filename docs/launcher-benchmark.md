# Launcher benchmarks

`tools/launcher_perf.py` compares a bench example built from the merge-base
with `origin/main` ("base") against the same example built from your worktree
("branch"), on one Blacksmith testbox: interleaved runs, per-phase
median/MAD, every repeat sample kept in the output JSON, and (with
`--callgrind`) a valgrind instruction count, which is the primary metric on
shared VMs where wall time drifts 20–40 %.

## Bench binary contract

An example used with this helper must (house pattern:
`crates/horizon-world/examples/palette_bench.rs`):

- accept `--json`, `--repeats N`, and ideally `--small` (a reduced fixture
  sized to run under valgrind);
- use fixed-seed / generated inputs only — no network, no wall-clock inputs,
  no real user dirs;
- print one JSON document whose phases are stats objects
  `{"samples": [...], "median": ..., "mad": ..., "mad_over_median": ...}`
  (medians/MAD in the `bench_support.rs` sense);
- carry an `"output_hash"` string computed over all produced outputs (not
  timings). The helper exits 3 if one side's hash changes across repeats in a
  run, and 4 if base and branch hashes differ (`--allow-hash-change`
  downgrades the second to a warning). `palette_bench` predates this clause
  and prints no `output_hash`; the helper treats a missing hash as vacuous
  (no exit 3/4), so new benches should add one.

## Running base vs branch

```sh
python3 tools/launcher_perf.py --example palette_bench --package horizon-world \
    --pairs 4 -- --repeats 3
python3 tools/launcher_perf.py --example my_bench --package horizon-launcher \
    --pairs 4 --callgrind -- --small --repeats 3
```

- One box is warmed (`--ref testbox/agents`), its id kept in
  `~/lbench-state.json`; `--keep-box` skips the stop at the end, `--box-id`
  or `--new-box` override that.
- On the box, the branch binary is built from the synced checkout and the
  base binary from a detached worktree at the merge-base sha, into separate
  `CARGO_TARGET_DIR`s (`~/lbench-<tag>-target-branch` / `-target-base`), each
  binary copied out to `bin/<side>/` after its build. Both sha256s are
  printed; identical hashes warn that the code under test did not change
  (expected when a PR touches no code the example links).
- Runs are detached (`nohup`, log at `~/lbench-results/<tag>.log` on the
  box), interleaved base/branch in alternating order, ≥4 pairs by default,
  each in a fresh scratch home (`HORIZON_HOME` etc. pointed at a temp dir,
  self-update and audio off). Results are downloaded to
  `~/lbench-results/<tag>/` immediately when done.
- `--from-results DIR` re-compares already-downloaded results without a box.
  `collect_phases`, `compare_results`, `parse_callgrind` and
  `compare_callgrind` are importable pure functions for other harnesses.

## Callgrind mode

`--callgrind` checks for valgrind on the box (installs it with
`sudo -n apt-get install -y valgrind` if missing and permitted; otherwise the
run log says `callgrind-no-valgrind` and only timings are compared). It runs
each binary once under `valgrind --tool=callgrind` with the same bench args —
pass `--small` so that stays fast — and reports total Ir for base/branch/is
delta plus best-effort top self-cost functions. Instruction counts are
deterministic; prefer them over wall-time deltas under ~10 % on a shared VM.

## Reading the output

The table prints, per phase: base median, branch median, % delta, and each
side's MAD/median spread (pooled over all runs' samples). The comparison JSON
(`<results>/comparison.json`, or `--out-json`) keeps every repeat sample per
side, per-run wall seconds, both binary sha256s, all hashes, and the
callgrind block. Exit codes: 0 clean, 2 remote/download failure, 3 hash
unstable within a side, 4 base/branch hash mismatch. Don't quote absolute
numbers off a shared box — quote base vs branch from the same run, and check
the spreads before believing a wall-time delta.

## Launcher targets: profile ranking and gaps

Helper smoke test (not a launcher ranking — `palette_bench` is the existing
fast example, chosen to validate the harness while launcher benches are
built by sibling work): box `tbx_01m9vvcq185n2ntywcr98p3sbz` (16 vCPU
Blacksmith testbox), base = merge-base `e80f0f25a61b…` with `origin/main`,
branch = synced worktree, `--pairs 4 --repeats 3`, base/branch code identical
for this example. Per-phase medians (ns/op, pooled over all runs):

| phase | base med | branch med | delta | base MAD% | branch MAD% |
|---|---|---|---|---|---|
| baselines[1]/set | 170.5 | 164.5 | −3.52 % | 6.65 | 3.83 |
| baselines[1]/compact | 2.366 | 2.51 | +6.11 % | 10.33 | 11.83 |
| baselines[1]/to_nbt | 127.5 | 123.2 | −3.35 % | 7.46 | 4.75 |
| baselines[4]/set | 196.7 | 194.8 | −0.95 % | 1.45 | 0.52 |
| baselines[4]/compact | 7212 | 6984 | −3.16 % | 1.32 | 1.26 |
| baselines[4]/to_nbt | 11420 | 11280 | −1.25 % | 0.87 | 2.46 |
| baselines[16]/set | 257.3 | 252.1 | −2.04 % | 1.43 | 1.30 |
| baselines[16]/compact | 10510 | 10470 | −0.39 % | 2.26 | 1.44 |
| baselines[16]/to_nbt | 12780 | 12660 | −0.94 % | 1.16 | 1.92 |
| baselines[64]/set | 444.6 | 440.2 | −1.00 % | 2.84 | 0.85 |
| baselines[64]/compact | 26800 | 26280 | −1.94 % | 1.89 | 0.53 |
| baselines[64]/to_nbt | 29510 | 29690 | +0.60 % | 0.82 | 1.16 |

Wall per run: base median 3.122 s (MAD 0.021), branch 3.096 s (MAD 0.015) —
i.e. ±3 % wall deltas at MAD% up to 12 % on the smallest phase are noise on
identical code, which is the point of the callgrind mode. Valgrind was
already installed on the box (`/usr/bin/valgrind`); `--repeats 3` under
callgrind took ~3 min per side. Total Ir: base 56,367,323,822, branch
56,367,282,695, delta −0.00007 % — instructions are deterministic, and the
near-zero delta on identical code is the sanity check. Binary sha256s
differed (`6fd3d049…` base, `78dcd882…` branch) despite identical example
code, because the base build's source path differs (`~/lbench-base-src`):
sha256 equality is a no-change *warning*, not proof of a code change.
A second end-to-end run of the fixed helper (same tag, incremental target
dirs, no `--callgrind`; the remote tar still carried run 1's callgrind
files for the identical binaries) reproduced the same picture (all deltas
within ±2.5 %, smallest phase again noisiest) and stopped the box cleanly.

Ranking of launcher targets for future benches, honestly:

1. **Download-pipeline workload** (ignored test bench in
   `launcher/src/downloads/tests.rs`) — closest real launcher hot path;
   port to an `--example` bench sized for callgrind.
2. **`horizon-launcher benchmark`** (`launcher/src/perf.rs`) — whole-session
   timing, needs a display; desktop smoke check only, not a testbox bench.
3. **Sibling Phase-0/1 `--example` benches** — none exist in `launcher/`
   yet; they land to the contract above.
4. `--help`/`--version` startup — excluded, not representative.

Gaps, as of this helper landing:

- `launcher/` has no `examples/` yet: no deterministic launcher bench exists.
  Sibling Phase-0/1 work adds them to the contract above.
- `launcher/src/perf.rs` (`horizon-launcher benchmark`) is a GUI/display
  benchmark: it needs a window and measures the whole session (start to first
  frame, release-list fetch, UI/scroll frame times, RSS and idle CPU). Useful
  as a smoke check on a desktop; not usable on a headless testbox and noisy
  by design.
- The ignored download-pipeline test bench
  (`launcher/src/downloads/tests.rs::benchmark_download_pipeline`, env
  `HORIZON_DOWNLOAD_BENCH_MODE`) is the closest existing launcher workload
  (2000 artifacts × 1 KiB through a local test server): a candidate to port
  to an `--example` bench, but as a `#[test]` it needs a ~40 min release test
  build and is not callgrind-sized.
- `horizon-launcher --help`/`--version` startup timing is **not**
  representative of any launcher hot path and is not used for ranking.
