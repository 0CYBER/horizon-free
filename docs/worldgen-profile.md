# World generation profile

One-off profile of chunk generation on a Blacksmith testbox (16 vCPU,
AVX-512), release builds, prepared vanilla 26.3 resources. Absolute numbers
are for that shared VM only; the ranking and thread scaling are the point.

## Method

`chunkgen_bench <resources> --seed 3 --size 16 --threads {1,2} --json
--no-map`, with and without `--no-decorate`, plus `perlin_volume_bench`,
`deco_order_bench 32 32` and `palette_bench --json --repeats 3`.

## Results (per-chunk stage costs, seed 3, 16x16 chunks)

Stage percentages are of the summed stage timings (which track wall time
closely at 1 thread: 3.31 ms summed vs 3.33 ms/chunk wall).

| stage | 1 thread (ms/chunk) | % of proto | 2 threads (ms/chunk work) |
|---|---|---|---|
| carvers | 1.19–1.20 | 36% | 1.22 |
| noise | 1.15 | 35% | 1.17 |
| surface | 0.64–0.65 | 19% | 0.65 |
| structures | 0.17 | 5% | 0.34–0.35 (see note) |
| biomes | 0.16–0.17 | 5% | 0.17 |

Decorate (196 interior chunks): 239 ms wall at 1 thread (1.22 ms/chunk),
139 ms at 2 threads — so decorate costs about as much per chunk as the
carver stage, and scales like the proto stages.

Scaling 1 → 2 threads: proto wall 0.85 s → 0.46 s (300 → 554 chunks/s,
1.85x); decorate 239 ms → 139 ms (1.72x). Per-chunk stage *work* is
unchanged, as expected; the stage timings are worker wall time.

Note on `structures` at 2 threads: reported work doubles while everything
else stays flat. Structure-start lookups contend on shared caches under
parallel generation, so this stage scales worse than the others. It is
only ~5% at 1 thread, but it is the stage to watch when adding threads.

Micro-benches from the same run:

- `perlin_volume_bench`: a full 5x49x5 volume is 2.6–2.8 µs regardless of
  frequency; the 5x97x5 climate-volume shape is 5.2 µs — the Perlin
  primitive covered by this bench is cheap next to the whole noise stage,
  which is dominated by the density graph around it.
- `deco_order_bench 32 32`: vanilla decoration order at radius 32 costs
  ~625 µs/call.
- `palette_bench` (repeats 3): `set` 126 ns/op at palette size 1 rising
  to 483 ns at size 64; `compact` 2.6 ns at size 1 but 9.8–31.7 µs at
  sizes 4–64; `to_nbt` 157 ns at size 1 but 11–29 µs at sizes 4–64.

## What was uncovered, and the new benches

`chunkgen_bench` measures every stage but cannot isolate one, and needs
game resources loaded. Two stages had no isolated bench:

1. **Carvers** (36%, largest): `carver_bench` runs the production
   `generate_carving_mask` for the vanilla cave, cave_extra, canyon and
   nether_cave definitions (provider shapes/values embedded, decoded via
   `WorldCarver::from_json`) plus the combined cave+canyon biome case —
   no game resources needed. Each timed repeat hashes its mask columns
   (FNV-1a); the repeats must all agree or the process exits non-zero.
2. **Noise / density router** (35%): `perlin_volume_bench` covers the
   Perlin primitive, not the density graph. `density_router_bench`
   compiles a dimension's real router from the prepared
   `worldgen/{noises,densities,settings}.json` and times the production
   whole-chunk `sample_terrain` volume, the interpolated cell-lattice
   volume, and pointwise climate-field sampling. Repeatability is checked
   by hashing two untimed verification passes (FNV-1a over sample bits; the
   process exits non-zero if they differ, and the agreed hash is printed).
   The timed repeats themselves are not hashed — hashing stays outside the
   timed regions so it cannot dilute the measured cost.

Surface (19%) already has an exact-column path benched by
`lod_grid_bench`; structures (5%) and biomes (5%) are covered by
`chunkgen_bench --starts`/stage timings.

Baselines (same testbox, release, medians over 7 repeats):

`carver_bench` — ns per generated mask (one target chunk, 17x17 origins):

| case | ns/chunk | carved cells/chunk |
|---|---|---|
| cave | 60,300 | 752 |
| cave_extra | 16,900 | 246 |
| canyon | 4,900 | 50 |
| cave+canyon | 65,300 | 752 |
| nether_cave | 94,300 | 2,245 |

For scale, the whole carver stage in `chunkgen_bench` is 1.19 ms/chunk:
mask generation is ~5% of it for the cave case, so most of the stage is
applying the mask to terrain (aquifer/fluid handling and top-material
repair), not carving tunnels. Callgrind (`--small`, 1 seed x 1 target x
5 cases): 19,834,122 Ir.

`density_router_bench` (overworld) — final-density cell-lattice volume
291 µs/chunk, vs the 1.15 ms/chunk noise stage in `chunkgen_bench` (the
rest is aquifer setup, blending and chunk filling around the sampler);
climate fields average 85 ns per quart sample. Nether (small run):
103 µs/chunk terrain volume. The whole-chunk phase passes the production
`NoiseBasedAquifer` air-above limit per chunk (dimensions without an
aquifer keep the sign-only `i32::MIN`), so negative cells at/below that
height are exact-sampled as in production fill; the earlier 582 µs/chunk
whole-chunk figure passed the sign-only limit for the overworld too,
understated that cost, and should be re-measured before being quoted
against the 1.15 ms noise stage. Callgrind (`--small`): 235,365,337 Ir
(also predates the limit fix).
