# Chunk-loading bench helper and Phase 0 profile

`tools/chunk_loading_bench.py` is the shared Phase 0 infra for the chunk-loading
perf swarm: it builds a bench example on a Blacksmith testbox at base
(merge-base with `origin/main`) and at the branch in **separate**
`CARGO_TARGET_DIR`s (`~/tgt-base-<run>`, `~/tgt-branch-<run>`), copies both
binaries out, sha256s them, then either runs interleaved wall-clock pairs or a
valgrind instruction count, and prints a verdict under a fixed evidence bar.
Stdlib only. It never runs cargo locally; local modes are pure JSON handling.

This doc records the sibling-helper survey, how to use the helper, and the one
time-boxed profile run that ranks Phase 1 targets. Numbers are from that run
only; skipped rows say why.

## Sibling helpers (surveyed first, on `main` at survey time)

| Helper | What it does | Why it does not cover this |
| --- | --- | --- |
| `tools/perf_bench.py` | Whole-game Horizon vs vanilla 26.3 benchmark (`docs/benchmark.md`) | Measures the game, not a base-vs-branch `--example` binary; needs a display/GPU-class setup and prepared game data. |
| `tools/server_bench.py` | Horizon server (+ vanilla/Paper/Fabric) under `horizon-bots`, MSPT/RSS per bot count | Whole-server throughput with bots on the same box; cannot isolate a chunk-load subsystem or run valgrind on a small input. |
| `tools/bench.py` | Server load bench (Horizon/vanilla/Pumpkin) with bots | Same limitation as `server_bench.py`. |
| `tools/graphics_bench.py`, `tools/pacing_bench.py`, `tools/far_bench.py`, `tools/entity_occlusion_bench.py`, `tools/model_library_bench.py`, `tools/antidupe_survival_bench.py`, `tools/bench_sprite_mips.py` | Rendering/entity-specific benches | Not chunk-load related; none builds base+branch of an arbitrary `--example` in separate target dirs. |
| Headless examples (`palette_bench`, `region_write_bench`, `compression_bench`, `nbt_write_bench`, `tag_lookup_bench`, …) | The benches themselves; `--json --repeats 7` gives samples/median/MAD per `docs/benchmark.md` "Headless engine baselines" | They emit JSON but do not build a base, interleave pairs, enforce hash equality, or apply a shared verdict. That comparison layer is what `chunk_loading_bench.py` adds. |

Searches at survey time: `gh pr list --search "chunk bench"`,
`--search "testbox bench"`, `--search "chunk_loading"` — open PRs are
per-change optimisations (e.g. palette packing, SIMD unpack) with their own
one-off evidence; none is a shared base/branch `--example` helper on `main`.
Duplication is therefore limited to reusing the JSON shapes of the existing
headless examples (see below), not re-implementing any sibling driver.

## Usage

```sh
# Wall-clock: base + branch, 4 interleaved ABBA/BABA pairs (default), on a fresh testbox
python3 tools/chunk_loading_bench.py \
  --example-cmd "cargo run -p horizon-world --example palette_bench -- --json --repeats 7" \
  --pairs 4 --out benchmarks/chunk-loading/20261215T040000Z

# Reuse an existing box (not stopped at the end): --box tbx_EXAMPLEID
# Keep the box afterwards: --keep-box
# Prepared game files (only benches that need them): --resources

# Instruction count on a --small input (valgrind must be passable to the bench via --small)
python3 tools/chunk_loading_bench.py --example-cmd "cargo run -p horizon-world --example palette_bench -- --json --repeats 1" --callgrind --small
python3 tools/chunk_loading_bench.py --example-cmd "cargo run -p horizon-world --example palette_bench -- --json --repeats 1" --cachegrind --small

# Local only (no cargo, no box):
python3 tools/chunk_loading_bench.py --compare-only base.json branch.json
python3 tools/chunk_loading_bench.py --compare-only benchmarks/chunk-loading/20261215T040000Z   # sequence.json inside
python3 tools/chunk_loading_bench.py --self-test --out benchmarks/chunk-loading/selftest
```

Rules baked into the helper:

- Base is `git merge-base HEAD origin/main` on the box, in its own worktree
  (`~/base-<run>`) and its own `CARGO_TARGET_DIR`; branch likewise. Binaries are
  copied to `~/chunkbench-results/<run>/bin/{base,branch}` right after each
  build and sha256summed. Identical sha256 on both sides is an error (exit 2) —
  the base and branch builds did not actually differ.
- Wall runs are a detached `nohup` job on the box writing
  `~/chunkbench-results/<run>/`; the local side polls with short
  `blacksmith testbox run` calls and copies results back immediately with
  `testbox download` (absolute `/home/runner/…` paths; `~` is not expanded by
  download). If the box dies, already-copied JSONs stay valid for
  `--compare-only`; the poll output prints resume instructions.
- A fresh box is warmed with `testbox.yml --ref testbox/agents
  --idle-timeout 15` and stopped at the end unless `--keep-box` or `--box`.
- Instruction mode checks `which valgrind` on the box; if absent it tries a
  bounded `sudo -n apt-get update` + `apt-get install -y valgrind` (240 s each)
  and otherwise reports unavailable honestly (exit 2). Callgrind totals come
  from the `summary:` line; cachegrind totals use `I refs` only — data refs
  and misses are diagnostics, not instructions, and never count toward a
  verdict. Raw valgrind outputs are copied into the out dir. A valgrind run
  that exited nonzero is an error (exit 2) even if it printed a total.
- Bench JSON is normalised to per-phase samples. Understood shapes:
  canonical `{"phases": …}`, `palette_bench` baselines (per `palette_size`),
  `region_write_bench` (`ns_per_chunk` + `sha256`), `compression_bench`
  session (`ns_per_packet`, `*_sha256`) and plain runs (per level),
  `nbt_write_bench` (`nbt_mix.ns_per_op`), `tag_lookup_bench` stats, and
  `chunk_load_bench --json` flat fields. Phases are only compared when the same
  phase exists on both sides; hash-like fields (`sha256`, `checksum`, …) must
  match wherever both sides report them.

### Evidence bar (exact)

Exit 0 = PROVEN, 1 = NO-WIN/INCONCLUSIVE, 2 = error.

PROVEN only if **(a)** the instruction count drops (callgrind/cachegrind), or
**(b)** the branch wins **every** adjacent interleaved pair beyond the
within-run spread (sum of the two runs' MADs for that phase) — for every
compared phase. Every scheduled pair counts: a missing run, a run with
`rc != 0`, or a phase absent from either run makes that pair not won, never
skipped. Separate base/branch inputs are compared as aggregates only —
concatenating them must not fabricate an interleaving. A single aggregate
JSON per side cannot prove a wall win. Hash mismatch (across sides **or**
inconsistent digests within one side's runs) and missing/identical binary
sha256 in either mode are exit 2, naming the hashes; both binary hashes are
required before any verdict. Each output dir gets `verdict.json`, and wall
mode also writes `sequence.json` (recorded as wall evidence, so instruction
counts inside it cannot prove the wall run on replay) so
`--compare-only <out-dir>` re-derives the verdict locally.

## Phase 0 profile (one run, testbox)

Box: `tbx_01m9vwg35c0e111wbb5aqcdy8y` (stopped after copying results back),
16 vCPU AMD EPYC 9D25-class (`AMD EPYC`, family 26 model 68), 62 GiB RAM,
Linux 6.6.141 x86_64, KVM. Head `e80f0f25a61bbe07f770cc83b28f8d99b93257a1`.
These absolute numbers are for ranking on this box only — re-measure
base-vs-branch interleaved for any claim (shared VM, neighbour noise).

Builds (single `~/tgt-profile` target dir, `--release --locked`, detached):

```sh
cargo build --release --locked -p horizon-world \
  --example palette_bench --example region_write_bench --example tag_lookup_bench
cargo build --release --locked -p horizon-protocol \
  --example compression_bench --example nbt_write_bench
palette_bench        --json --repeats 7            # ×2
region_write_bench   ~/chunkbench-results/profile1/scratch   # ×2 (512 chunks)
tag_lookup_bench     --json --repeats 7            # ×2
nbt_write_bench                                   # ×2
compression_bench --make-capture current ~/chunkbench/captures/current.cap
compression_bench --make-capture 1.20.3 ~/chunkbench/captures/legacy.cap
compression_bench --session current --digest --json --repeats 7 ~/chunkbench/captures/current.cap
compression_bench --session 1.20.3 --digest --json --repeats 7 ~/chunkbench/captures/legacy.cap
compression_bench --json --repeats 7 ~/chunkbench/captures/current.cap
```

### Results (median of the two runs' medians unless noted)

| Subsystem bench | Phase | Result | Unit / caveat |
| --- | --- | --- | --- |
| `palette_bench` P=16 | `set` | 231 ns/op | per section (4096 entries) |
| `palette_bench` P=16 | `compact` | 13,221 ns/op | per section |
| `palette_bench` P=16 | `to_nbt` | 11,524 ns/op | per section |
| `palette_bench` P=4 | `compact` / `to_nbt` | 8,760 / 10,040 ns/op | per section |
| `palette_bench` P=64 | `compact` / `to_nbt` | 29,719 / 28,388 ns/op | per section; run B compact MAD/median 0.036 — noisier |
| `palette_bench` P=1 | `set` / `to_nbt` | 120 / 143 ns/op | per section |
| `region_write_bench` | write | 1,572 and 1,504 ns/chunk | 512 tiny pre-built records (xPos/zPos only); excludes fixture compression and hashing, and real chunk NBT size — **not** a full-chunk write cost |
| `region_write_bench` | `finish` | 1.76 / 1.25 ms per 512 chunks | same caveat; sha256 identical both runs (`6f34ce50…`) |
| `compression_bench --session current` | replay | 19.96 / 19.57 ns/packet | 16,384 clientbound packets/pass, MAD/median ≈0.003 |
| `compression_bench --session 1.20.3` | replay | 91.0 ns/packet | legacy layout, one run only in this profile |
| `compression_bench` plain | level 6 / 2 | 23.79 / 23.47 ms per 819,200 packets | ≈29 ns/packet; 10.1 MB output |
| `nbt_write_bench` | `nbt_mix` | 347 ns/op (648 B/op, 8 allocs) | synthetic mix, 500k iterations |
| `tag_lookup_bench` | lookup | 9.1–9.6 ns/lookup | `minecraft:fire`, 512 tags |

Scaled to a chunk (24 sections), palette `compact`+`to_nbt` at P=16 is
≈24 × 24,745 ≈ **594 µs/chunk** if both run per section on the load/save path;
at P=64 ≈1.39 ms/chunk, at P=4 ≈0.45 ms/chunk. `set` is three orders smaller
(≈5.5 µs/chunk at P=16). These are bench-op costs, not a claim that both ops
run for every section of every chunk — check the call site before budgeting.

Skipped / not measured, honestly:

- **Region read**: no existing read bench was run (only `region_write_bench`
  exists among the cheap examples); a read-side bench is Phase 1 work.
- **`chunk_load_bench`** (`horizon-client-lib` example): skipped — cold-building
  `horizon-client` on the testbox was judged too big for this time-boxed
  profile; it remains the end-to-end per-section loader number to build once
  (its `--json` shape is already understood by the helper).
- **Legacy session second run** and plain-compression legacy: not run in this
  profile (script ran legacy session once, plain current only).
- **Valgrind instruction counts**: see below; profile itself is wall-clock.

### Ranked Phase 1 targets

1. **Palette `compact` + `to_nbt`** — by far the largest per-section costs at
   every palette size ≥4 (µs/op vs ns/op for everything else). Candidates:
   `PalettedContainer::compact` and `::to_nbt` in
   `crates/horizon-world/src/chunk.rs:828` and `:867` (block-state container at
   `:634` `set`), bench in `crates/horizon-world/examples/support/palette_workload.rs:134`.
2. **Compression session replay (legacy especially)** — 91 ns/packet legacy vs
   20 ns/packet current session replay. These numbers are **not** directly
   comparable to the plain mode (≈29 ns/packet at levels 2/6): plain mode
   times a thresholded compression loop, session replay uses
   version-specific captures normalised by clientbound inputs, so the gap
   does not isolate replay overhead — a matched workload is needed before
   assigning cost to compression vs replay. Candidates:
   `deflate_into` in `crates/horizon-protocol/src/frame.rs:116` (production
   level-2 encoder), session replay in
   `crates/horizon-protocol/examples/compression_bench.rs:110`.
3. **NBT write mix** — 347 ns/op with 8 allocs/op for 648 B/op; matters where
   `to_nbt` above already dominates, so likely secondary. Candidates:
   `crates/horizon-core/src/nbt.rs:1015` (Writer), `:1192` `write_named`.
4. **Region write** — cheap as benched (1.5 µs/chunk of tiny records) but the
   bench excludes real chunk payloads; re-bench with realistic records before
   ranking it. Candidates: `crates/horizon-world/src/region.rs:1077`
   (`RegionWriter`), `:1197` (`finish`).
5. **Tag lookup** — 9 ns/lookup; only relevant if a load path does many
   lookups per chunk (none shown here).

Parity risk of this helper/doc: none (infra and docs only, no game code).

## Valgrind on the testbox

Not installed by default (`which valgrind` → absent in the profile's
`machine.txt`). A bounded `sudo -n apt-get install -y valgrind` on the same box
succeeded (`/usr/bin/valgrind`, `callgrind_annotate` present). Smoke test:
`valgrind --tool=callgrind` on the wiring-test `palette_bench` binary
(`--repeats 1`) completed rc=0 with `summary: 20095172673` Ir, which is the
line the helper's parser reads. Cachegrind was not run end-to-end in this
profile; its parser is covered by the synthetic self-test only.

## Verification of the helper itself

- `--self-test` (synthetic JSONs in a scratch dir inside `--out`, no cargo):
  24/24 pass — instruction-drop PROVEN, interleaved-pairs PROVEN, one-lost-pair
  NO-WIN, hash mismatch exit 2 naming the hash, identical-binary exit 2,
  palette/region shape normalisation, callgrind/cachegrind (I-refs-only)
  parsers, single-aggregate INCONCLUSIVE, compare-only sequence PROVEN,
  invalid-phases exit 2, within-side digest change exit 2, lost/`rc!=0` pair
  NO-WIN at 1/2, separate dirs not interleaved, quoted bench arrays with
  per-token placeholder expansion, valgrind-failure and missing-hash errors,
  `{out}` JSON preserved through wrapping, stale `--out` refused, confirmed
  box stop only, wall-evidence replay.
- Wiring test on the profile box (`--box tbx_…`, run-id `wiring1`):
  `palette_bench` base==branch (same source, separate target dirs), 2 pairs.
  Verdict **NO-WIN** (exit 1 path): per-phase deltas within ±2.6 % except the
  noisy P=1 `compact`, pair wins 0/2–1/2 — correctly not proven. Binaries
  differ in sha256 only because build paths differ (`~/base-wiring1` vs the
  synced checkout), which is why the identical-binary guard is also covered
  synthetically where paths cannot confound it.
- No sibling Phase 0 bench example is merged yet, so no real branch-vs-base
  interleaved run was claimed; the wiring test above is the box evidence.

Testbox used for the profile and wiring test was stopped after results were
copied back; no orphan box from this task remains.
