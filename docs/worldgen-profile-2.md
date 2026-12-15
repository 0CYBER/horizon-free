# World generation profile, wave 2 (post wave-1 merges)

Re-profile of chunk generation on current main after the wave-1 merges
(#24300 carver deferral, #24295 carving-core runs, #24301 aquifer
threshold cache, #24293 decoration-order counters, #24315 structures
halo-helping), following [worldgen-profile.md](worldgen-profile.md)
(wave 0) and [worldgen-bench.md](worldgen-bench.md). Absolute numbers are
for the box below only; the ranking and thread scaling are the point.

Box: Blacksmith testbox, 16 vCPU AMD EPYC (AVX-512 detected), release
builds (`--release --locked`), prepared vanilla 26.3 resources outside
the synced checkout. One earlier micro-bench pass ran on an Intel Xeon
(AVX2) box; its Callgrind Ir totals came out identical to this box's
(carver `--small` 19,260,085 vs 19,260,163 Ir; deco 39,268,850 both), so
Ir comparisons across the two are safe, but wall numbers below are all
from the EPYC box.

## Method

`chunkgen_bench <resources> --seed 3 --size 16 --threads {1,2,8} --json
--no-map --repeats 3`, with and without `--no-decorate` (plus one
`--warmup` run at 1 thread), plus `carver_bench --json --repeats 7`,
`density_router_bench <resources> --json --repeats 7`,
`deco_order_bench 32 32`, `perlin_volume_bench` and
`palette_bench --json --repeats 3`. Callgrind Ir baselines use each
bench's `--small` mode (`deco_order_bench 3 32` for decoration order;
chunkgen `--small --check-hash`).

Oracle, all reproduced exactly on every run above (`hashes_match: true`
in every JSON): `hash_proto`
`eab98f6cb1c9ffbd7b73e4de9aa0552b54f4341c10c0f7a82a93401b1479c0f2`,
`hash_decorated`
`6b7ccaadc357bdb38b92001e29e9c8d7a7f4b1c244b5bbea2322d58bc902e81c`,
carver cave `b4cb8b09de5b568d`, density terrain `be63f19e0e116719`.
Binaries were bit-identical across the two profile passes
(chunkgen_bench sha256 `787b960e…c6812c`).

## Results (per-chunk stage costs, seed 3, 16x16 chunks)

Stage medians over 3 repeats (ms/chunk of worker time). The wall-clock
repeat 0 and the medians differ for `structures` only; see the note.

| stage | 1T median | % of proto | 2T median | 8T median |
|---|---|---|---|---|
| noise | 1.045 | 44.8% | 1.055 | 1.198 |
| surface | 0.594 | 25.5% | 0.611 | 0.703 |
| carvers | 0.486 | 20.8% | 0.495 | 0.573 |
| biomes | 0.152 | 6.5% | 0.156 | 0.194 |
| structures | 0.055 | 2.4% | 0.127 | 0.309 |
| sum | 2.334 | | 2.444 | 3.177 |

Against wave 0 (1 thread, same seed/size, no repeats): carvers
1.19–1.20 ms → 0.486 ms (−59%, the #24300 deferral), noise 1.15 → 1.045
(−9%), surface 0.64–0.65 → 0.594 (−8%), biomes 0.16–0.17 → 0.152.
Summed stage work 3.31 ms → 2.33 ms. The boxes are both 16-vCPU AVX-512
class but not the same machine, so read the deltas as the wave-1 changes
plus box noise, not as an A/B.

Note on `structures`: repeat 0 pays shared-cache fills that repeats 1–2
reuse (each repeat builds a fresh generator over the same loaded
`GeneratorData`). Cold first-repeat structures work is 0.156 ms/chunk at
1T, 0.284 at 2T and 0.976 at 8T — the wave-0 numbers (0.17 at 1T, 0.34
at 2T) are cold numbers, so use the cold column when comparing waves.
Either way structures is still the worst-scaling stage under threads:
its *work* grows ~6x from 1T to 8T cold while every other stage grows
only 15–27% (cache/contention inflation, visible in the 8T medians).
#24315's halo-helping improves wall time on contended builds; it does
not remove the shared-cache contention itself.

Decorate (196 interior chunks): median wall 226.7 ms at 1T (1.16
ms/chunk, wave 0: 1.22), 119.0 ms at 2T, 40.6 ms at 8T. Feature roots
placed 11,981, unsupported 0, failed 0 in all runs.

## Scaling 1 → 2 → 8 threads

Proto wall (repeat 0): 631 ms → 331 ms (1.91x) → 116 ms (5.43x).
Decorate median wall: 227 ms → 119 ms (1.90x) → 41 ms (5.59x).

Per-stage *work* is flat 1T→2T (≤3% growth) and inflates at 8T: noise
+15%, surface +18%, carvers +18%, biomes +27%, structures +460%
(median) / +525% (cold). At 8 threads the proto stage sum (3.18 ms of
worker time per chunk) times 256 chunks over 8 workers is 102 ms of the
116 ms wall, so the 8T scaling loss is mostly that work inflation plus
structures contention, not scheduling.

## Micro-benches and Callgrind Ir baselines

Medians, EPYC box. Wave-0 values in parentheses where the same bench
existed; boxes differ, so treat as indicative.

`carver_bench` (ns per generated mask, one target chunk):

| case | ns/chunk | carved cells/chunk |
|---|---|---|
| cave | 55,000 (60,300) | 752 |
| cave_extra | 14,900 (16,900) | 246 |
| canyon | 4,700 (4,900) | 50 |
| cave+canyon | 60,700 (65,300) | 752 |
| nether_cave | 72,500 (94,300) | 2,245 |

Mask generation is still only ~11% of the 0.486 ms carver stage for the
cave case: most of the stage is applying the mask (aquifer/fluid
handling and top-material repair), not generating tunnels — the same
conclusion as wave 0, now on a halved stage.

`density_router_bench` (overworld): final-density terrain volume
512 µs/chunk (wave 0: 582), cell-lattice volume 257 µs/chunk (291),
climate fields 78 ns/quart sample (85). Against the 1.045 ms noise
stage, the terrain sampler is about half; the rest is aquifer setup,
blending, preliminary-surface and chunk filling around the sampler.

`deco_order_bench 32 32`: 440 µs/call (wave 0: ~625). This bench times
`vanilla_order` alone, so it is not the decorate phase cost (1.16
ms/chunk above); it is the ordering input to it.

`perlin_volume_bench`: full 5x49x5 is 2.2–2.5 µs regardless of frequency
(wave 0: 2.6–2.8); the 5x97x5 climate shape is 4.6 µs (5.2). The Perlin
primitive is cheap next to the noise stage, as before.

`palette_bench` (repeats 3): `set` 120 ns/op at palette size 1 rising
to 454 ns at size 64; `compact` 2.6 ns at size 1, 8.6–29.0 µs at sizes
4–64; `to_nbt` 147 ns at size 1, 10.7–26.2 µs at sizes 4–64. Unchanged
shape from wave 0.

Callgrind Ir totals (`--small` modes; the baselines future waves diff
against):

| bench | Ir |
|---|---|
| chunkgen_bench `--small --check-hash` | 15,797,354,716 |
| density_router_bench `--small` | 236,828,424 |
| deco_order_bench `3 32` | 39,268,850 |
| carver_bench `--small` | 19,260,163 |

Wave-0 Ir for comparison: carver 19,834,122 (−2.9% here), density
235,365,337 (+0.6%). The chunkgen `--small` total is dominated by
resource loading and the `--check-hash` SHA-256 (776M Ir in
`sha2::compress256` alone), so per-stage Ir deltas there need the
top-function table, not just the total; the isolated benches above are
the clean signals. (An earlier wave-1 run recorded 15.41B Ir for
chunkgen `--small` on pre-merge code; not directly comparable.)

## What is uncovered now

Ranking by share of proto at 1T: noise 45%, surface 25%, carvers 21%,
biomes 7%, structures 2% (6% cold). Coverage:

- **Surface (25%) has no isolated bench.** Wave 0 said
  `lod_grid_bench` covers it; it does not — that bench times far-terrain
  `lod_grid` spans, not the `build_surface_shared` rule evaluation that
  makes up this stage. A faithful surface bench cannot be written as an
  `--example` today: the stage's inputs (`SurfaceQueries` over the
  generator pipeline, biome region, temperatures, surface grid) are
  generator-internal types, so it needs a small internal entry point
  (e.g. a worker method that runs only the surface lap over a prepared
  noise volume) before an example can time it. Until then the
  substitute is the chunkgen stage timing plus the Callgrind subtree,
  which is what #24248 used. This is the first bench to add in a wave
  that may touch generator internals; at 25% of proto it clears the
  >10% bar by a wide margin.
- **Noise remainder (~50% of the noise stage).** `density_router_bench`
  covers the sampler shapes (512 µs terrain volume vs 1.045 ms stage);
  aquifer setup, blending and filling around it have no isolated bench.
- **Carver application (~89% of the carver stage).** `carver_bench`
  covers mask generation only (see above).
- **Decorate placement.** `deco_order_bench` covers ordering only; the
  feature placement behind the 1.16 ms/chunk decorate wall has no
  isolated bench. By wall time decorate is ~26% of proto+decorate at 1T
  (227 ms vs 631 ms + decorate-only interior count), so it is the second
  uncovered-cost candidate after surface.
- Biomes (7%) and structures (2% median / 6% cold) stay under the 10%
  bar and remain covered by chunkgen stage timings; structures'
  thread-scaling contention (above) is the thing to watch, not its 1T
  share.

No new bench is added by this wave: the one stage over the bar without
coverage (surface) needs generator-internal entry points, which are
outside this wave's read/probe-only scope. Adding a bench that times a
lookalike path instead would measure the wrong thing.

## Neighbours / merge order

Duplicate-checked before profiling: open neighbours #20416 (density /
carver-gen, touches `library.rs`), #19038 (aquifer per-column fluid
levels), #23925 (generator_structures rings), #22427/#22419/#22790
(generator_decoration) — all disjoint from this docs-only change.
#24248 (surface-rule speed-up) is the wave-1 no-win whose subtree
numbers this doc cites; its issue is the natural owner for the surface
bench recommended above. This doc references the phase-0 benches from
#24223/#24237, so it reads best merged after them; it conflicts with
nothing either way.
