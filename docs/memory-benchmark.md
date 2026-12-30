# Memory benchmarks: inventory, ranking, and the ABBA helper

How Horizon's memory is measured today, where the gaps are, and how to get a
base-vs-branch memory comparison that survives machine noise. For frame-time
methodology see [benchmark.md](benchmark.md); for in-game heap accounting
see [memory.md](memory.md). This page is the *bench* side: deterministic,
headless, `--example` binaries run on a Blacksmith testbox.

## Tools

| Tool | Role |
|---|---|
| `tools/memory_swarm_bench.py` | Warm a testbox, sync the worktree, build base (merge-base with `origin/main`, via `git archive`) and branch into **separate** `CARGO_TARGET_DIR`s, require the binary sha256s to differ, run both interleaved ABBA/BAAB as a detached `nohup` job, stream results back, stop the box. An interrupted wait/download can be resumed with `--copy-back-only` — only while the runner still accepts SSH (see caveat below). |
| `tools/memory_compare.py` | Offline half: compare an already-downloaded `results/` folder (no box), including `--callgrind-only`. |
| `tools/hot_paths.py` | Older game-level callgrind driver (whole client, `--instr-atstart=no`); reuse its valgrind flags, don't duplicate it. |
| `docs/memory.md` | In-game alloc census / `system-allocator` / heaptrack notes for the full game (too large for profilers; see there). |

```sh
# canonical evidence run (>= 4 pairs; identical bench output hash required)
python3 tools/memory_swarm_bench.py --crate horizon-world \
    --example palette_bench --bench-args '--json --repeats 2' \
    --pairs 4 --out ~/work/memory-swarm/palette1

# plumbing smoke test when base==branch by construction (tools-only PRs):
# the sha256 check otherwise (correctly) refuses to run
python3 tools/memory_swarm_bench.py ... --allow-same-binary

# after an interrupted wait/download: download + compare, no rebuild
# (only while the runner still accepts SSH; a finished session cannot be
# copied back -- see "Copy-back caveat" below)
python3 tools/memory_swarm_bench.py --copy-back-only --out ~/work/memory-swarm/palette1

# compare only, no box involved
python3 tools/memory_compare.py ~/work/memory-swarm/palette1/results

# instruction counts (small bench-args! valgrind is 20-50x slower)
python3 tools/memory_swarm_bench.py --crate horizon-world --example palette_bench \
    --bench-args '--json --repeats 1' --callgrind [--massif] \
    --out ~/work/memory-swarm/palette-cg
```

Evidence bar: a memory win is claimed only when **(a)** every adjacent
interleaved pair improves (both orders occur: ABBA then BAAB), **(b)** there
are >= 4 pairs, and **(c)** *every* run prints hash/checksum/digest fields
and they are all identical. A run set with fewer pairs or incomplete/
missing hashes is still compared, but can only ever be `no-signal` and
never satisfies `--require-win`. (A callgrind `Ir` drop on identical
output is separate evidence: Ir is deterministic, re-run it once before
claiming.) Anything else is reported as `no-signal`.
Per-run records carry exit code, wall time, and child peak RSS
(`wait4`/`ru_maxrss`); bench JSON metrics are flattened with workload
identity in the keys (so multi-workload JSON-line benches such as
`chunk_encoding_bench` keep each workload's metrics and hashes) and
repeated samples per workload are median-aggregated.

**Copy-back caveat.** `--copy-back-only` retrieves results over SSH, so
it works only while the runner accepts connections. A Blacksmith session
ends at its idle timeout or the 120-minute job limit (`docs/ci-runners.md`);
after that the VM is reclaimed and its files are gone — `state.json`
cannot recover them, and the run must restart. It only resumes an
interrupted local wait/download. Copy results back before the session
ends; `--copy-back-only` refuses to stop a box whose run has no
`DONE`/`FAILED` marker yet.

Caveats: RSS is process peak (includes allocator retention, page-cache
effects are absent since the binary is warm on disk); counting-allocator
benches report *requested* live bytes, which is the more sensitive metric
when a bench prints it. `--allow-same-binary` must never be used to claim a
win.

## Inventory of existing benches

`Time` = wall/CPU time, `Allocs` = allocation counts or live/retained
requested bytes, `RSS` = resident set (peak sampled or `ru_maxrss`),
`Hash` = output checksum printed (identity check available).

| Bench | Crate / path | Time | Allocs | RSS | Hash | Notes |
|---|---|---|---|---|---|---|
| `attribute_memory` | `horizon-world` example | – | held-live set | **yes (external `/proc` VmRSS/VmHWM)** | `health_sum` in JSON | Holds 20k entity attribute maps live, blocks on stdin; driven by `tools/measure_attribute_memory.py` (5 fresh processes, median RSS/peak, source+catalog sha256 pinned). Best existing retained-bytes probe for entities. |
| `resource_memory` | `horizon-client` example | per-step | **yes, live + step-peak requested heap (counting allocator over System)** | **yes, per step (`ps`/`footprint`)** | – | Each resource loader in game start order; needs prepared resources root. The richest single memory bench. |
| `model_library_bench` | `horizon-client` example + `tools/model_library_bench.py` | **yes** | **yes, `retained_bytes`/`block_retained_bytes` (only `HORIZON_BENCH_COUNT_ALLOCATIONS=1`)** | yes (`wait4` `ru_maxrss` in the .py, 10 alternating samples after 2 warmups) | `--parity` mode | Full block/assets + item startup. The .py already does interleaving — the pattern `memory_swarm_bench.py` generalises. |
| `alloc_count_bench` | `horizon-threads` example | **yes (ns/pair)** | counts the *cost* of counting, not payload bytes | – | – | 10M 64B alloc+free, 1/8 threads, mimalloc vs `CountingAllocator` vs heap sampler. Measures instrumentation overhead. |
| `palette_bench` | `horizon-world` example | **yes (ns/op, median/MAD, `--json --repeats N`)** | – (no allocator accounting) | external only (via swarm helper `ru_maxrss`) | asserts expected NBT internally | Tiny, synthetic, no resources needed — the default smoke-test target for the swarm helper. |
| `chunkgen_bench` | `horizon-world` example | **yes** (`--json`, per phase) | – | external only | snapshot/verify modes | Needs client resources. Generation throughput, not memory. |
| `chunk_load_bench` | `horizon-client-lib` example | **yes** (gen + mesh, per column/section) | – (vertex bytes computed, not allocated) | external only | mesh checksum printed | Needs resources; checksum makes A/B identity checkable. |
| `chunk_encoding_bench` | `horizon-client-lib` example | **yes** (cpu/wall µs per phase) | **output `bytes` per phase** (encoded size) | external only | `hash` per phase JSON | Needs resources. Encoded-size regressions are memory-on-wire. |
| `compression_bench` | `horizon-protocol` example | **yes** (`--json --repeats`) | output `bytes` | external only | `--digest` hashes emitted streams | Capture replay; no network. |
| `nbt_write_bench` | `horizon-protocol` example | **yes** | **yes, `allocs_per_op` + `bytes_per_op`** (counting allocator, separate pass) | external only | – | One JSON sample per process; packet-body writes only. |
| `deco_order_bench` | `horizon-world` example | few calls per run, by design | – | – | – | Explicitly shaped for callgrind (Ir per call). |
| `tools/bench.py` | server load (bots) | TPS/MSPT | – | **mean/max MB, 1 Hz `ps` tree** | – | Whole-server; horizon/vanilla/pumpkin. |
| `tools/server_bench.py` | server vs vanilla 26.4.1 | MSPT p50/p95/p99 | engine `memory` report + anon/peak RSS | **yes, peak + steady + post-linger give-back** | chunks/s fairness check | The server-level memory story; `--linger` measures what is *returned*. |
| `tools/perf_bench.py` (+ `docs/benchmark.md`) | client vs vanilla | frame times, start/world-open | GPU allocator total | **peak + steady (4 Hz external sample)** | same world/path/settings | The published player-facing numbers; GPU/shared-machine caveats in benchmark.md. |
| `tools/far_bench.py`, `antidupe_survival_bench.py`, `entity_occlusion_bench.py`, `bench_sprite_mips.py`, `graphics_bench.py`, `pacing_bench.py` | misc drivers | yes | – | RSS retained in reports (antidupe) | – | Interleaved where noted (`far_bench`); none is a deterministic `--example` A/B. |

## Subsystems lacking a deterministic memory bench

No `--example` bench prints requested/live bytes (and most print no RSS)
for these paths; the swarm helper can measure their *process* peak RSS via
`ru_maxrss` today, but a counting-allocator example would be far more
sensitive:

- **Chunk cache / resident chunk & section storage** beyond palette ops
  (`chunk_load_bench` times it, doesn't account it).
- **Light engine propagation buffers** (`gen_light_bench` is throughput).
- **Entity storage/world state retention** (only attributes are probed, by
  `attribute_memory`); brain/sensor buffers, POI, tickets, tick lists.
- **Save/load whole-world retention** (`save_codec_bench`/`save_batch_bench`
  time stages, next to `region_write_bench`'s digest).
- **Client meshing retention** (mesh buffers per section, cull caches).
- **Network encode buffers** beyond output bytes (`chunk_encoding_bench`).
- **Mod content load** peak vs retained (partly covered by
  `resource_memory` with a `GAME_DIR`).
- **Texture/atlas & audio buffers** (GPU-side; off-box numbers only via
  `perf_bench`).

## Preliminary ranking (by peak/retained bytes, from bench design)

Ranking by *what the bench can prove*, largest blast radius first — fill
with swarm-helper numbers per PR; do not quote absolute RSS across machines:

1. **`resource_memory`** — per-loader live + step-peak heap and RSS; the
   only bench that attributes retained bytes to individual loaders.
2. **`model_library_bench`** (`HORIZON_BENCH_COUNT_ALLOCATIONS=1`) —
   retained requested bytes for the whole block/item startup, alternating
   fresh processes.
3. **`attribute_memory` + `measure_attribute_memory.py`** — held-live
   per-entity retained RSS at fixed count (20k), defaults vs active.
4. **`server_bench.py --linger`** — whole-server peak/steady RSS and
   give-back after bots leave.
5. **`perf_bench.py`** — whole-client peak/steady RSS vs vanilla.
6. **`nbt_write_bench`** — `allocs_per_op` for the packet hot path.
7. **`palette_bench`** — no allocation accounting; RSS only externally
   (the swarm helper's `__maxrss_kib`). Time/Ir only until instrumented.

## Callgrind mode

`--callgrind` on the box: checks for `valgrind`, tries
`sudo -n apt-get install -y valgrind` if missing (result in
`valgrind-check.txt`), then per side:

```sh
valgrind --tool=callgrind --callgrind-out-file=callgrind-<side>.out \
    <example-binary> <small bench-args> \
&& callgrind_annotate --auto=no callgrind-<side>.out   # Ir in PROGRAMME TOTALS
valgrind --tool=massif --massif-out-file=massif-<side>.out <example-binary> ...  # --massif
```

Use a *small* input (e.g. `--repeats 1`): valgrind is 20–50× slower and
Ir is per-run deterministic, so one run per side suffices; `Ir` drops with
identical output hash are claimable. If valgrind is uninstallable on the
box, fall back to the counting-allocator examples (`nbt_write_bench`,
`model_library_bench` with `HORIZON_BENCH_COUNT_ALLOCATIONS=1`,
`resource_memory`) run through the swarm helper — requested bytes are the
deterministic metric there. `heaptrack`/`massif` for the whole game need
multi-GB and are documented in [memory.md](memory.md), not recommended for
swarm runs.

## Validation run

2026-12-15, testbox `tbx_01m9vw2nqqe0vdpwwk4qjvh3ak`, `horizon-world` /
`palette_bench --json --repeats 2`, `--pairs 4 --callgrind` (base =
merge-base `e80f0f25a61b` with `origin/main`). This PR changes no bench
code, so base and branch are the same source: the correct verdict is
no-signal, and that is what the helper reports. (The binaries still
differ — separate `CARGO_TARGET_DIR`s embed different paths — so the
sha256-differ guard passes; `--allow-same-binary` was passed anyway as
the documented smoke-test escape hatch.)

```
base   sha256 9f1396f45b16da16d4b8f1fe37b0b415bcd2e9c640b6fdef67d285cfbae65b9a
branch sha256 78dcd882ac1bc99f7d836eb14ac3fa348a5991167e9785eb55c1d0f4527add88
sequence: base branch branch base branch base base branch   (ABBA, BAAB)
```

Per adjacent pair (child peak RSS from `ru_maxrss`, wall seconds):

| pair | base RSS KiB | branch RSS KiB | Δ RSS | base wall | branch wall |
|---|---|---|---|---|---|
| seq 0/1 | 408516 | 408640 | +124 | 1.999 | 1.990 |
| seq 3/2 | 408644 | 408516 | −128 | 2.002 | 1.981 |
| seq 5/4 | 408648 | 408644 | −4 | 1.970 | 1.986 |
| seq 6/7 | 408644 | 408640 | −4 | 1.972 | 1.972 |

Compare summary: `__maxrss_kib` median 408600 vs 408600 (−0.00%, wins
3/4 pairs), `__wall_s` 1.985 vs 1.983 (−0.08%, 2/4) — every cost metric
`no-signal`. `palette_bench` prints no hash fields (it asserts the
expected NBT internally; all 8 runs exited 0). Two dispersion metrics
(`baselines.1.set.mad*`) happened to win 4/4 pairs on identical code,
which is why the compare excludes MAD/stdev-style metrics from wins.

Callgrind (valgrind was not preinstalled; the helper installed
valgrind 3.22.0 via `sudo -n apt-get` on the box, ~3.5 min/side at
`--repeats 2`):

```
base:   Ir=38211214372   (38,211,214,372 PROGRAM TOTALS)
branch: Ir=38211257189   (38,211,257,189 PROGRAM TOTALS)
Ir delta: +0.00%  (+42,817 instructions; address/layout noise only)
```

The box was stopped by the helper after download. (`state.json` lets
`--copy-back-only` resume an interrupted download/wait, but only while
the runner still accepts SSH; after the session ends — idle timeout or
120-minute job limit, see `docs/ci-runners.md` — the results cannot be
retrieved that way and the run must restart.)
