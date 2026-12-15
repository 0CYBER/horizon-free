# Testbox bench wrapper (`tools/testbox_job.sh`)

`tools/testbox_job.sh` is a **thin box-lifecycle wrapper** around the existing
merged bench drivers. It owns only: warm/reuse one Blacksmith testbox,
optionally rsync prepared game files to the box once, delegate, and stop the
box iff it warmed it. It has no bench, compare format, or verdict of its own.

Why so thin: six domain-helper PRs were already open (#24278 cpu_bench,
#24219 startup, #24191 launcher_perf, #24204 build_bench, #24205
save_load_bench, #24190 memory_swarm_bench). A seventh generic helper would
duplicate them. When one merges, add it as a `--driver` arm in
`tools/testbox_job.sh` instead of forking the wrapper.

## Drivers (all merged, all tested; everything compiles only on the box)

| `--driver` | Script | Covers | Separate base/branch target dirs + sha256 | Interleaved runs | Instr counts |
|---|---|---|---|---|---|
| `worldgen` | `tools/worldgen_bench_ab.py` | chunkgen, gen_light, palette, region_write, deco_order, perlin_volume benches; oracle output hashes | yes (`~/target-{base,branch}-ab`) | ABBA/BABA pairs | callgrind, cachegrind fallback |
| `chunkload` | `tools/chunk_loading_bench.py` | any `--example-cmd` example with JSON phases (e.g. `level_ticks_bench`, `palette_bench`) | yes (`~/tgt-{base,branch}-<id>`) | ABBA/BABA pairs | `--callgrind`/`--cachegrind` with `--small` |

Not wrapped: `tools/hot_paths.py` (no testbox mode; measures a locally built
game binary — build it on a box with a driver above, download, then measure),
`tools/server_bench.py` (whole-server recipe in
`docs/performance/server-benchmarks.md`).

## Usage

```sh
# Worldgen driver, wall + callgrind, 4 pairs (default):
tools/testbox_job.sh --driver worldgen --bench palette_bench --mode both

# Generic example via chunkload (note: wrapper strips --release/--locked
# from the cargo head, see "Known driver bug" below):
tools/testbox_job.sh --driver chunkload \
  --example-cmd "cargo run --release -p horizon-core --example level_ticks_bench -- --json --repeats 7" \
  --pairs 4

# Reuse an already-warmed box (never stopped by the wrapper):
tools/testbox_job.sh --driver worldgen --bench chunkgen_bench --box-id tbx_...

# Bench needs prepared game files (synced once by the wrapper to the box's
# ~/.local/horizon-client/<version>/, outside the synced checkout):
tools/testbox_job.sh --driver worldgen --bench chunkgen_bench --with-data

# Plumbing self-test: same commit both arms, must agree.
tools/testbox_job.sh --driver worldgen --bench palette_bench --self-test \
  --mode both --pairs 3
```

Exit code is the driver's. Driver output is teed to `<out-dir>.driver.log`
(beside the out dir, so chunkload's fresh-dir guard is not tripped). A dead
box loses nothing but time — rerun on a new box; a new box rebuilds. For
chunkload retries, pick a **fresh** `--out-dir` (or omit it, for a new
timestamped `benchmarks/chunk-loading/<run-id>/`): that driver rejects a
nonempty `--out` dir left by the failed run (exit 2). If the failed run used
an explicit `--run-id` (via `--driver-arg=--run-id=...`), the retry must
also omit or change that ID — reusing it reselects the same directory and
exits 2. Keep the old dir for partial results, with this caveat: after a
poll failure there is no `sequence.json`, and `--compare-only <old-dir>`
scans only top-level JSONs, so it prints an empty `NO-WIN` and ignores the
copied runs (the driver's own "compare-only {out}" hint is wrong on this
path). Point it at the wrapped per-run files instead:
`tools/chunk_loading_bench.py --compare-only <old-dir>/runs` (verified: this
reads `runs/<seq>-<label>.json`), or compare two wrapped files directly.

Timeouts: if chunkload times out, it prints that the detached job continues
on the box with a poll command. The wrapper honours that even for a box it
warmed itself (without `--keep-box`): the box is retained — stop it manually
with `blacksmith testbox stop --id <id>` when done. Protection for reused
boxes and `--keep-box` is unchanged (never stopped).

## Valgrind / instruction counts

On the 2026-12-15 testbox (`blacksmith-16vcpu-ubuntu-2404`, valgrind absent
from the image): the worldgen driver detects this, apt-installs with
`sudo -n apt-get install -y valgrind` (3.22.0; `sudo -n` works on these
boxes), and runs `valgrind --tool=callgrind`, falling back to cachegrind.
If the install fails the driver fails the job with its install log — no
numbers are fabricated. Same-binary repeat Ir is *not* always bit-exact
(observed +0.0001% from ASLR-sensitive `memcmp` counts); the worldgen
driver's 0.1% same-code tolerance is the established bar, not exactness.

## Known driver bug (worked around in the wrapper)

`tools/chunk_loading_bench.py` as merged re-adds `--release --locked` to its
own build line while also keeping them from `--example-cmd`, so its
documented example command fails on current box cargo:
`error: the argument '--release' cannot be used multiple times`.
`tools/testbox_job.sh` strips `--release`/`--locked` from the cargo head of
`--example-cmd` (bench args after `--` untouched) before delegating. The
real fix belongs in that driver; this wrapper only notes it.

## End-to-end verification (2026-12-15, `palette_bench`, box `tbx_01m9w5nj8mgn0f8h8m7pbv71h7`)

Worldgen arm, self-test (base = committed `HEAD` 84bc1503, branch = synced
worktree, same code), `--mode both --pairs 3`, 6.0 min, exit 0. Binaries
differ (different source paths). Wall medians (ns/op), branch vs base:

| phase | base | branch | delta |
|---|---|---|---|
| P1 set | 114.69 | 114.65 | −0.04% |
| P1 compact | 3.12 | 2.85 | −8.38% |
| P1 to_nbt | 150.21 | 145.01 | −3.46% |
| P4 set | 169.29 | 168.95 | −0.20% |
| P4 compact | 8647.01 | 8303.81 | −3.97% |
| P4 to_nbt | 10444.48 | 10157.54 | −2.75% |
| P16 set | 229.86 | 229.52 | −0.15% |
| P16 compact | 13285.67 | 13362.60 | +0.58% |
| P16 to_nbt | 12098.47 | 12092.10 | −0.05% |
| P64 set | 435.61 | 439.62 | +0.92% |
| P64 compact | 27891.88 | 28225.43 | +1.20% |
| P64 to_nbt | 26794.57 | 27169.11 | +1.40% |

Honest read: 9 of 12 phases agree within 2.75% at the same commit; the
exceptions are the tiny/noisy P1 phases (3 ns/op, MAD/median ≈ 12%) and
P4 compact (−3.97%). So 3-run agreement is *not* uniformly within 2–3% —
treat small phases with their MADs, not point deltas.

Callgrind (small input): base Ir 20,101,084,664 vs branch 20,101,105,059,
delta +20,395 (+0.0001%) — near-exact, not bit-exact (see valgrind note).

Chunkload arm, `--pairs 2`, same bench/commit: exit 1 with driver verdict
`NO-WIN` (the correct verdict for identical code), phase deltas within
±5% on the noisiest tiny phases and ±2% on the substantial ones.
