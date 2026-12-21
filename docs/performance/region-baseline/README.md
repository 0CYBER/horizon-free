# Region CPU baseline · 19–20 December 2026

[Horizon #25498](https://github.com/horizon-rust/horizon/issues/25498) measured the same release
binary with region ticking off and on. **Splitting players across areas cost CPU and memory, but
kept the simulation within budget at a load that saturated the serial tick.** At spawn, 100 stationary
bots never triggered a resident split and the CPU difference was about 1% in both rounds.

For an optimization PR, start with **solo-50** (steady worker CPU), **walk-100** (moving players)
and **solo-200** (capacity). Run the base and candidate back to back on the same host. Use the data
here to choose a workload and investigate causes. Shared VM performance varies too much for an
absolute regression threshold or a production player limit.

## What changed with regions

Each cell compares the same bot count, machine and workload. CPU is the server process tree's
user plus kernel time. 100% means one logical core. Deltas are relative to regions off.
Round 1 ran off then on. Round 2 reversed the order. Two repeats show variability, not confidence intervals.

| Case | Host | Round 1 CPU change | Round 2 CPU change |
| --- | --- | ---: | ---: |
| 10 separate | A | +85% | +84% |
| 50 separate | A | +78% | +92% |
| 100 separate | A | +40% | +43% |
| 50 in groups of five | A | +61% | +62% |
| 100 in groups of five | B | +99% | +97% |
| 200 in groups of five | B | +76% | +87% |
| 50 walking | B | +40% | +32% |
| 100 walking | B | +44% | +46% |
| 25 exploring | B | +12% | +10% |
| 50 exploring | B | +25% | +23% |
| 10 separate on normal terrain | B | +33% | +32% |

At 50 bots on A, moving from ten groups to fifty separate locations multiplied mean CPU by
4.55 with regions on and 3.96 with regions off. More locations also keep more chunks active.
This comparison cannot isolate thread overhead. At 100 separate bots, regions used about
3.6 times the RSS of the serial path. Check retained chunk data and per-region allocations alongside CPU.

**Keep solo-200 out of equal-work CPU comparisons.** The serial tick averaged 84.00 and 83.65 ms
against a 50 ms budget (about 12 TPS estimated). With regions, the global tick averaged 1.22 and
1.20 ms, with about 200 worker ticks per global tick and worker P99 of 0.6 ms in both runs.
Mean RSS was about 4.7 times higher with regions. Both modes delivered zero new chunks during the
steady window, so a chunk-rate check alone would incorrectly accept this pair.

## Where to investigate first

The separate [50-player capture](profile.csv) covers 29,996 worker ticks. Percentages below
divide inclusive CPU per tick by the root span's 0.458 ms. Children overlap their parents.

| Worker span | CPU share | Follow-up |
| --- | ---: | --- |
| Natural spawning (`spawn_natural`) | 40% | Count eligible chunks, mob-cap checks and attempts on both paths. Attempts alone took 36% of total worker CPU. |
| Networking (`region_network`) | 18% | Inspect guest processing and entity tracking per region. |
| Creature ticking (`tick_creature_entities`) | 14% | Compare entity populations and AI work. |
| Block processing (`region_blocks`) | 10% | Check work in lightly populated areas. |
| Topology (`region_topology`) | 0.4% | Recheck under movement before changing the scheduler. |

The ordinary solo-50 runs also attributed 43–44% of worker CPU to the spawning phase.
The detailed capture's complete windows covered 20,000 ticks, 3.38 million chunks scanned,
zero topology rebuilds and zero missed deadlines. The capture is separate from the timed pairs.

Two controls on A help separate the costs.

- **nospawn-50** disabled natural spawning. Compared with solo-50, mean CPU fell about 59% with
  regions and 79% without. The on/off gap shrank from 21.0 to 13.3 CPU percentage points
  (about 37%). This also changes entity counts and tracking. The spawn span alone cannot
  explain the gap. Preserve spawn rules, mob caps and observable RNG order when optimizing.
- **parallel-50** requested parallel ticking on both sides. Regions still increased CPU by 66%
  and 85%. Ordinarily enabling regions also enables parallel helpers, while off defaults to serial.

## Data and joins

The 44 pairs comprise 26 matched pairs, eight empty or unsplit controls, eight stress pairs
and two with unequal tick rates. A separate profiled run brings the total to 89 server runs.

- [rounds.csv](rounds.csv) has one row per pair. Filter on `status=matched` for CPU deltas.
  The columns include CPU, CPU ms per player-second, mean RSS in decimal MB, main MSPT,
  P95/P99, worker timing, readiness, total and unique chunks/s, waits and pullbacks.
  Main tick values average the periodic tick-query responses. The global tick excludes
  asynchronous worker time. Worker P95/P99 are the worst complete-window percentiles.
- [audit.csv](audit.csv) has one row per run. Join using `scenario = workload + "-" + bots`,
  round and regions. Within a scenario, `leg` 1–4 means off, on, on, off. The single
  profile-50 leg is on. Blank fields mean unavailable. Zero is a measured value.
- [process.csv](process.csv) and [bots.csv](bots.csv) join on scenario and leg. Each has its
  own clock. Process samples start at elapsed zero. Divide the change in cumulative CPU ticks
  by 100 Hz and elapsed seconds, then multiply by 100 for CPU percent. The benchmark timestamps
  just outside the reads differ slightly from the sample timestamps (within 0.025 percentage
  points when recomputed). Mean RSS excludes the initial sample. Bot time `t` includes warmup.
  Use counter differences inside the window to exclude initial teleports. Empty runs have no bots.
- [workers.json](workers.json) keys are `scenario-leg`. These are the harness's region windows
  and optional thread counters. The first partial window is dropped. Each complete window spans
  200 global ticks. Worker ticks divided by global ticks estimate concurrent areas when keeping up.
  Deadline and topology detail was enabled only for the profile and regrouping cases.
- [profile.csv](profile.csv) is the worker span tree from `horizon-perf query spans` with
  `--side server --thread "Region workers" --limit 500`. Times are ms per worker tick.
  `seen` counts ticks containing the span. Small values can round to zero.

For example, from this directory, list both rounds of every matched workload.

```sh
python3 - <<'PY'
import csv
with open("rounds.csv") as f:
    for r in csv.DictReader(f):
        if r["status"] == "matched":
            print(r["workload"], r["bots"], r["round"], r["cpu_delta_pct"], r["worker_p99_ms"])
PY
```

## Rerunning a comparison

Use the [server harness](../server-benchmarks.md#profiling-region-ticks) on Linux with prepared
resources and release binaries. Run from the repository root on the testbox. This stock command
approximates solo-50. It uses the harness's default terrain, 45-second grid settle and CPU reader.
Apply the differences below for a historical comparison. Keep both versions on the same settings.

```sh
python3 tools/server_bench.py --servers horizon --regions alternate --repeat 2 \
    --bots 50 --behaviour idle --seed 12345 --view-distance 4 --simulation-distance 4 \
    --join-every 0.06 --wait-ready --ready-timeout 45 --warmup 4 --seconds 30 \
    --grid 1024 --out solo-50.json
```

The measurement driver wrapped the harness without changing the game. It used fresh flat worlds
(`level-type=minecraft\:flat`, structures off) except for terrain-10, creative bots, easy difficulty
and anticheat off. Empty generator settings logged a missing layers key and used flat ground at
Y = −60. It read the server tree's user and kernel ticks from Linux `/proc/<pid>/stat` fields 14 and
15 and RSS from field 24 in pages. The stock `ps time` reader rounded to whole seconds here, enough
to change a 30-second result by 3.3 CPU percentage points. The bots ran outside the measured tree on
the same VM.

| Scenario prefix | Setup |
| --- | --- |
| cluster | Idle at spawn, no grid, 12 s warmup. Zero players measures the empty server. |
| solo, terrain, parallel, nospawn | One idle bot per grid cell. Terrain uses normal generation. Parallel sets `HORIZON_PARALLEL_TICK=1`. Nospawn adds `--gamerule spawn_mobs=false`. |
| group, walk, explore | Five bots per cell with `--grid-group 5`. Use idle, walk or explore respectively. Explore adds `--explore-speed 5`. |
| profile | As solo, with `--regions on --repeat 1 --region-profile --profile`. |
| entities | Five idle bots per cell at Y = −36. After at least 7 s, summon 50 persistent cows per cell on the ground in a 10 by 5 grid, two blocks apart from the cell origin. Allow 35 ms per command and 12 s after the last. |
| cycles | Five idle bots per cell with `--region-profile --seconds 32`. At 6 and 18 s, send every odd-indexed group to the previous cell. At 12 and 24 s, return them. Cells start at index zero. |

Check each placement after the initial readiness gate. The grid used the stock 13 columns, 1,024
blocks apart at Y = 169 except for entities. Allow at least 20 s after placement. Some bots stayed
at spawn despite being ready. Affected cases were rerun with missing teleport acknowledgements
retried at 3, 7 and 11 seconds. Require all intended bots online and ready throughout steady runs,
no reported failures, the expected worker tick ratio and comparable tick rates. Check both total
and unique chunks/s. The allowed difference is the larger of 1 chunk/s and 10% of the higher rate.

Treat entities and cycles separately. All intended summons succeeded in the retained entity runs,
but the live populations and AI can diverge. All scheduled teleports succeeded in cycles.
Readiness dipped during reloads. The event counters reported zero individual splits and merges
despite changing worker tick rates and topology rebuilds. Do not infer transition counts from those
zeros. At 100 bots, the complete windows had 97 and 95 rebuilds, zero missed deadlines, worker
P99 of 1.6 ms and maxima of 34.4 and 33.1 ms.

## Provenance

Both Blacksmith hosts had 16 vCPUs and 62 GiB of RAM. A was AMD EPYC and B Intel Xeon.
After A stopped, B used checksum-identical binaries and restarted the interrupted case.
Every pair and both repeats of each case stayed on one host. Avoid cross-host absolute comparisons.

The release build combined main `3bbd3aa2e9f1c0b7fb1637da291380d4b62db486` with the profiling
stack through [#25492](https://github.com/horizon-rust/horizon/pull/25492) at
`4606d221d143cb2f15a3703fce5bec4185036329`, including [#25486](https://github.com/horizon-rust/horizon/pull/25486).
The local merge resolved the CPU span gate in `crates/horizon-client-render/src/spans.rs` as
`(ENABLED.load(Ordering::Relaxed) && CPU.load(Ordering::Relaxed)) || WORKER_CPU.get()`.
The workflow checkout's HEAD did not identify the synced source.
