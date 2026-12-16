# Client-CPU bench instruments (Phase 0)

Deterministic, headless `--example` benches are the measurement surface for
client-CPU optimisation: fixed seed/input, a checksum or digest proving the
work is unchanged, and CPU time or instruction counts instead of frame times
(testboxes have no GPU). This doc inventories what exists, records the gaps,
and documents the two Phase-0 instruments that run them fairly:

- [`tools/cpu_bench_compare.py`](../tools/cpu_bench_compare.py) — ABBA/BAAB
  paired timing comparison of a base ref against the current worktree.
- [`tools/cpu_bench_callgrind.py`](../tools/cpu_bench_callgrind.py) —
  instruction-count (Ir) comparison and one-shot profiling under Callgrind.

Both scripts only drive `blacksmith testbox ...` locally; every build and run
happens on a Blacksmith testbox (`--ref testbox/agents`). Nothing compiles on
the operator's machine. No `src/` changes are needed to use them.

## Evidence bar (unchanged)

A change claims a win only with one of:

1. an **instruction-count drop** (valgrind callgrind/cachegrind Ir, small
   fixed input), or
2. a drop in **every** adjacent interleaved base/branch pair (≥ 4 pairs, both
   orders ABBA and BAAB) **beyond the within-side spread**.

`cpu_bench_compare.py` implements (2) literally: per-pair mean delta %, the
within-side `(max-min)/median` spread for each side, and `WIN` only when every
pair is lower *and* the smallest |pair delta| exceeds the larger spread.
Runs that exit nonzero are excluded from the evidence entirely, and `WIN`
additionally requires complete evidence (every requested pair, both
repetitions per side valid) — otherwise the verdict is
`INCONCLUSIVE (incomplete evidence)`.
`cpu_bench_callgrind.py` implements (1): `WIN (Ir drop)` iff branch Ir < base
Ir on identical fixed input **and both sides exited 0 with a usable Ir**;
otherwise the comparison is reported incomplete with partial counts kept for
diagnosis. In `--profile-all`, partial profiles (nonzero exit) are likewise
listed separately and excluded from the completed-work ranking/total/shares.
Checksum agreement is reported `identical` only when every valid run produced
a checksum and all agree; a missing reading on any run makes the oracle
unavailable, never a match. When a checksum oracle is configured it also
gates any WIN in both instruments — a mismatched (or missing) oracle reading
makes the verdict inconclusive, never a win. Base-vs-base runs must report
no win — the smoke test used while developing these instruments (see results below).

## `tools/cpu_bench_compare.py`

Warms a testbox (or reuses `--box-id`), then as one detached `nohup` job on
the box:

1. snapshots the branch (the synced worktree, uncommitted changes included)
   and the base (`git archive <base-ref>`, default: merge-base with
   `origin/main`) into separate directories under `~/cpu-bench/<run-id>/`;
2. builds the given `--example` for each side with **separate**
   `CARGO_TARGET_DIR`s (`target-branch` / `target-base`), copies each binary
   out, and records sha256 of both — the job fails if they are identical
   unless `--no-require-differ` is passed (base-vs-base smoke tests). Caveat,
   seen in the smoke test below: identical *source* built in two different
   directories still produces different binaries (source paths are embedded),
   so "differ" proves the builds were separate, not that the source changed.
   The sha check exists to catch accidentally running the same binary twice,
   which is the failure that matters;
3. runs one warmup per side (discarded), then the interleaved pairs:
   odd pairs `base branch branch base`, even pairs
   `branch base base branch`;
4. packs per-run stdout/stderr, exit codes and wall timings into
   `results.tar.gz`, which the script downloads, analyses and summarises in
   `<out-dir>/summary.json`. The box is stopped afterwards unless
   `--keep-box` (on job failure the box stays up for debugging unless
   `--stop-on-error`).

Metric extraction is per-bench, because benches do not share an output
schema:

| option | meaning |
|---|---|
| `--metric-json-key a.b.0.c` | dotted path into the bench's JSON stdout (last JSON line wins) or its `--json out.json` file |
| `--metric-regex '(?P<value>[0-9.]+)'` | first match with a `value` group in stdout |
| *(neither)* | per-run wall seconds from the `.timing` sidecar |
| `--checksum-json-key` / `--checksum-regex` | oracle value collected from every valid run; agreement is reported only when every valid run produced one (either option alone works) |

Bench arguments go after `--`. Two placeholders are substituted on the box:
`{RESOURCES}` (prepared client resources at `~/.local/horizon-client/26.3`,
copied from `--copy-resources-from` or `<repo>/.local/horizon-client/26.3`)
and `{OUT}` (a per-run JSON path, for benches taking `--json out.json`).
`TMPDIR` is redirected into the run directory so benches using
`std::env::temp_dir()` never touch the box's `/tmp`.

```sh
python3 tools/cpu_bench_compare.py -p horizon-world --example palette_bench \
    --metric-json-key baselines.0.set.median -- --json --repeats 3

python3 tools/cpu_bench_compare.py --analyze-only .local/cpu-bench/<run>
```

## `tools/cpu_bench_callgrind.py`

Same testbox/job/download plumbing, three modes:

- **compare** (default): build base + branch into separate target dirs,
  sha256 them (identical binaries fail unless `--no-require-differ`), run
  each once under `valgrind --tool=callgrind` on the same small input.
  Parses the `Ir` total from each callgrind file (summing `%p` files, since
  valgrind writes one per pid and benches like `gen_light_bench` re-exec
  themselves per worker count), plus bench stdout sha256 and an optional
  `--checksum-regex` oracle value. Debuginfo is off by default
  (`--debuginfo` to enable): on the testbox image valgrind failed to read
  the mold-linked debug info ("Can't make sense of .rodata section
  mapping") and fell back to raw addresses, while the symbol table alone
  resolves function names fine for Ir totals and top-function ranking.
- **--single**: profile the worktree build only; prints total Ir and the top
  self-Ir functions per bench.
- **--profile-all**: builds and profiles the four standard benches once
  (presets below) into one shared target dir on the box, and prints the
  ranked table. This is the one-shot profile recorded under Results.

Valgrind is installed on the box only (`apt-get install -y valgrind`, needs
passwordless sudo; verified present as 3.22.0 on the
`blacksmith-16vcpu-ubuntu-2404` image used for these results — the script
installs it if missing). Use small inputs: Callgrind slows execution roughly
20–50× and serialises threads, so `--radius 2`-scale presets, not defaults.

```sh
python3 tools/cpu_bench_callgrind.py -p horizon-world \
    --example deco_order_bench -- 16 32
```

## Inventory of deterministic client-CPU benches

All are `crates/<crate>/examples/<name>.rs` unless noted. "Input" is the
fixed seed/fixture that makes runs comparable; most print a checksum/digest
of their output — that checksum is the identical-output oracle for paired
runs. Frame/GPU benches (`tools/perf_bench.py`, `tools/graphics_bench.py`)
drive the real game and are not deterministic CPU instruments.

### Meshing, generation, light

| bench | package | input | output / oracle |
|---|---|---|---|
| `chunk_load_bench` | horizon-client-lib | seed (default 1234), centre, radius; real terrain gen+light, then single-thread mesh best-of-rounds + parallel mesh | mesh checksum (vertices/visibility), `--json out` |
| `gen_light_bench` | horizon-client-lib | seed, radius, worker counts (re-execs per count) | blocks+light checksum, `--json` |
| `chunkgen_bench` | horizon-world | seed, size, threads, dimension | sanity map / snapshot diff, `--json` |
| `deco_order_bench` | horizon-world | fixed centres, calls arg, radius arg | per-call timing on stderr; built to be divided into callgrind Ir ("so Callgrind can divide its instruction count by the call count") |
| `lod_grid_bench` | horizon-world | seed, tiles, levels | checksums of far tiles |

### Asset load / startup

| bench | package | input | output / oracle |
|---|---|---|---|
| `model_library_bench` | horizon-client-lib | prepared resources root (full load; no smaller input) | `block_ms`/`item_ms`/`total_ms`/`retained_bytes` lines; `--parity` mode |
| `pack_load_bench` | horizon-client-render | self-generated packs from a fixed PRNG stream, `--scale` | median ms per stage (generation excluded from timing) |
| `json_load_bench` | horizon-client-lib | `gameplay-facts.json`/`facts.json` under resources root, repetitions | reader-vs-slice medians; asserts both parses equal |
| `gameplay_decode_profile` | horizon-client-lib | one phase per process (`validate`/`typed`) | `phase_ms`/`total_ms` lines |
| `shared_json_startup_profile` | horizon-client-lib | facts+behaviour phases, one mode per process | CPU/RSS per phase |
| `model_states_bench` | horizon-client-lib | synthetic blockstate fixture in a temp dir (sized by arg) | old-vs-new catalog timings |

### Chunk encode/decode and save codecs

| bench | package | input | output / oracle |
|---|---|---|---|
| `chunk_encoding_bench` | horizon-client-lib | synthetic filled columns for separated players | encode batches timed; bodies built from fixed fixtures |
| `save_codec_bench` | horizon-client-lib | deterministic synthetic overworld columns (no game files); optional real `--world` region dir for NBT rows | NBT/wire/zlib/lz4 stages, medians + range; read-back equality asserted |
| `save_batch_bench` | horizon-client-lib | synthetic village/storage batches | snapshot + full NBT encode, `--split` stage timings; exact NBT equality asserted |
| `palette_bench` | horizon-world | fixed synthetic sections, 100k edits | `--json` medians/MAD per op; independent expected-NBT model asserted |
| `tag_lookup_bench` | horizon-world | fixed synthetic tags | `--json` medians/MAD |
| `region_write_bench` | horizon-world | scratch dir; digest covers the published region | stage timings + digest |

### Entity, particles, misc CPU

| bench | package | input | output / oracle |
|---|---|---|---|
| `portal_scan_bench` | horizon-client-lib | synthetic entity reaches vs resident section cache | scan timings |
| `random_tick_eligibility_bench` | horizon-client-lib | synthetic sections from resources facts | selection-cost timings |
| `fx_bench` | horizon-cosmetics | companions/trails/auras at format limits, 0–64 wearers | CPU per frame by wearer count (cosmetics particles-adjacent, not the particle system) |
| `audio_bench` | horizon-client-render | synthetic sounds, 1 s cache | occlusion/attenuation/mixing timings |
| `perlin_volume_bench` | horizon-core | fixed-seed synthetic volumes; `HORIZON_SIMD` env picks ISA | per-op timings |
| `level_ticks_bench` | horizon-core | synthetic ticks | collection/dispatch timings |
| `compression_bench`, `nbt_write_bench` | horizon-protocol | capture replay / synthetic packet bodies | `--json` samples; `--digest` oracle mode |
| `entity_occlusion_bench.py` | tools (game-driven) | drives the game; not an `--example` | — |

### Gaps

- **Particles**: no bench spawns/updates the particle system itself;
  `fx_bench` covers cosmetics helpers only.
- **Entity update/culling**: no `--example` bench for entity ticking,
  frustum/occlusion culling or animation pose work. `portal_scan_bench`
  covers the portal section scan only; occlusion exists only as the
  game-driven `tools/entity_occlusion_bench.py`.
- **Chunk decode on the receive path**: encoding is covered
  (`chunk_encoding_bench`, `save_codec_bench`), and save-codec decode is
  asserted, but the network chunk-decode path (wire bytes → sections/light)
  has no isolated timing bench.
- **Light alone**: `gen_light_bench` bundles generation+decoration+light;
  there is no fixed-column light-only bench. Callgrind self-Ir top functions
  can split it after the fact.
- **Textures/sprite atlas**: `sprite_cache_parity` is a parity fixture, not a
  timing bench; atlas building has no deterministic CPU measurement.
- **No common output schema**: each bench invented its own keys/units, so
  every `cpu_bench_compare.py` invocation needs a `--metric-json-key` or
  `--metric-regex` (documented above). A shared `--json` schema would remove
  that per-bench config.

## Results (recorded on a testbox, 2026-12-15)

<!-- RESULTS: filled in from the smoke runs before opening the PR. -->

### ABBA smoke test (base-vs-base must be NO WIN)

`palette_bench --json --repeats 3`, metric `baselines.0.set.median` (ns/op),
base = branch = `HEAD` (`--no-require-differ`), 4 pairs ABBA/BAAB + warmups,
box `tbx_01m9vvtf66v92ezsx4b18rvb1d`:

| pair | order | base mean | branch mean | delta % |
|---:|---|---:|---:|---:|
| 1 | ABBA | 116.163 | 115.364 | −0.688 |
| 2 | BAAB | 114.800 | 114.537 | −0.230 |
| 3 | ABBA | 115.824 | 117.111 | +1.111 |
| 4 | BAAB | 115.788 | 115.581 | −0.179 |

Within-side spread 4.124%; verdict **NO WIN** as required (pair 3 is positive
and every delta is inside the spread). The two binaries' sha256 differ despite
identical source — see the path-embedding caveat above.

### Callgrind smoke test (base-vs-base must show delta 0)

`deco_order_bench 16 32`, base = branch = `HEAD`, valgrind 3.22.0 on the box,
box `tbx_01m9vvtf66v92ezsx4b18rvb1d`:

| side | Ir |
|---|---:|
| base | 180,029,559 |
| branch | 180,029,575 |

Delta +16 Ir (+0.000%) → **NO WIN**, as required for identical code (the
residual is valgrind bookkeeping jitter, not program work). Bench stdout is
empty for this bench (it reports on stderr), and both stdout hashes match.

### One-shot profile of the four standard benches (--profile-all, ranked by Ir)

Presets: `gen_light_bench {RESOURCES} --seed 1234 --radius 2 --threads 1
--repeat 1`; `chunk_load_bench {RESOURCES} --seed 1234 --radius 2 --rounds 1
--threads 1 --mesh-threads 1`; `model_library_bench {RESOURCES}` (full load —
the only input it has); `pack_load_bench --scale 1`. One `--profile-all` run
on box `tbx_01m9vvtf66v92ezsx4b18rvb1d` (valgrind 3.22.0, exit codes in
parentheses):

| rank | bench | Ir | share | top self-Ir function |
|---:|---|---:|---:|---|
| 1 | `pack_load_bench` (exit 0) | 164,668,400,454 | 74.1% | `sha2::sha256::compress256` (45.7B) |
| 2 | `chunk_load_bench` (exit 139 — see note) | 32,111,675,843 | 14.4% | `core::str::converts::from_utf8` (0.64B) |
| 3 | `gen_light_bench` (exit 139 — see note) | 22,198,830,251 | 10.0% | `core::str::converts::from_utf8` (0.62B) |
| 4 | `model_library_bench` (exit 0) | 3,256,933,506 | 1.5% | `<serde_json::read::SliceRead>::skip_to_escape` (0.12B) |

Notes on reading this table:

- `pack_load_bench`'s total includes its fixture generation (PNG encoding
  and zip deflate of generated files) and content hashing
  (`sha2::sha256::compress256` alone is 28% of its Ir) — the bench's own
  stage timings exclude generation, the Ir total cannot. Ranked by Ir it is
  first by a wide margin, but that is mostly fixture work, not pack loading.
- `gen_light_bench` and `chunk_load_bench` crashed under valgrind
  (SIGSEGV, exit 139; "brk segment overflow" / main-stack) after collecting
  most of their work, so their totals are partial lower bounds — do not use
  them as complete-work measurements. Their top functions are still the
  observed hot spots of the parts that ran: JSON parsing
  (`serde_json`/`from_utf8`) dominates the asset-load prefix of both, ahead
  of perlin noise (`PerlinNoise::get3_y0`, `horizon_simd` volume kernels)
  in `chunk_load_bench`.
- `model_library_bench` at 3.26B Ir is the only complete, small-input row:
  full asset+item load, JSON token skipping and path component iteration
  lead, `horizon_assets::bake::bake_face` is the top Horizon function
  observed (38M).

Rerun attempts with `--main-stacksize=256MiB` and `MALLOC_MMAP_THRESHOLD_` crash at the same point (~21.96B Ir, rustix vdso auxv init on first `thread_cpu` clock call, exit 139): those two benches need a valgrind-compatible clock path, which is a src change outside this slice.
