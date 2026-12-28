# Horizon's server against vanilla, Paper, Fabric + Lithium and Pumpkin

Five servers under the same bots, world seed and settings, measured on 2026-12-07:

| Server | Version | Language |
|---|---|---|
| **Horizon** | main `03ce1483e9`, release build | Rust |
| **Vanilla** | 26.3, the official server jar | Java 25 |
| **Paper** | 26.3 build 273, Paper's own defaults | Java 25 |
| **Fabric + Lithium** | vanilla 26.3 on Fabric loader 0.20.1 with Lithium `mc26.3-0.26.5-fabric` | Java 25 |
| **Pumpkin** | `master` at `3a28fa8db` (0.2.2+26.3-26.63), release build | Rust |

Every run: [benchmarks/server-five-way-2026-12-07.json](../../benchmarks/server-five-way-2026-12-07.json).

## Summary

- **Tick time.** Up to 50 bots Pumpkin ticks fastest. Horizon is within 11–18 % of it and takes 34–44 % less
  time than vanilla. Paper is level with Horizon (slightly faster at 10 and 25 bots, slower at 50).
  At 100 bots only Horizon and Pumpkin keep 20 TPS (46.7 and 44.2 ms). Paper, Fabric + Lithium and vanilla
  drop to 13–15 TPS, and vanilla and Fabric fall behind on terrain as well.
- **Slow ticks.** From 50 bots up, Horizon's 99th-percentile tick is the shortest of the five (36.7 ms at 50,
  61.2 ms at 100). At 50 bots the Java servers' worst 5-second P99 is 1.4–3 times Horizon's.
- **CPU.** Horizon uses the least CPU of the five at every load: 1.8 cores at 100 bots, against 2.4 for Pumpkin
  and 3.4–3.8 for the Java servers.
- **Memory.** Pumpkin uses the least up to 50 bots and Horizon the least at 100 (1.25 GB). Both use roughly a
  quarter of what the Java servers do (3.7–4.8 GB with a 4 GB heap). Idle, Pumpkin needs 80 MB and Horizon 353 MB.
- **Start.** Pumpkin 0.1 s, Horizon 1.6 s, vanilla 6.1 s, Fabric + Lithium 7.3 s, Paper 7.7 s.
- **Chunk throughput.** With 25 bots flying outwards as fast as terrain arrives, Horizon generated 329 new
  chunks a second. That is 1.9 times Pumpkin, 4.2 times vanilla, 5 times Fabric + Lithium and 14 times Paper.
  It is the only server that let its tick go over budget for it (17.7 TPS); the others held 20 TPS and made
  the bots wait.
- **Joining.** Every bot is in within 170 ms on Horizon. Pumpkin's median join is the fastest (24 ms). The
  Java servers' slowest join is 1.8–3 s.

## Setup

- **Machine:** AMD Ryzen 5 5600X (6 cores, 12 threads), 32 GB, Linux. The servers ran one at a time, pinned
  to 4 cores (8 threads: CPUs 0–3 and 6–9). The bots ran on the same machine, on the other 2 cores (CPUs 4,
  5, 10, 11), so they didn't take the servers' CPU. The desktop was otherwise idle but not shut down.
- **World:** a fresh world per run with seed 12345, view and simulation distance 10, creative, offline mode,
  difficulty easy, the same `server.properties` for all five. Horizon ran with its anticheat off; the Java
  servers had a fixed 4 GB heap (`-Xms4g -Xmx4g`). Pumpkin got the same settings in its own `pumpkin.toml`,
  with its Bedrock and LAN listeners, query, plugins and telemetry off.
- **Bots:** `horizon-bots`, one joining every 0.5 s, then 60 s of warm-up and a 120 s measured window.
- **Two passes:**
  - **A, equal work:** `mixed` bots (60 % walk, 20 % explore, 20 % idle) at 0, 10, 25, 50 and 100 bots. The
    explore bots fly at 4 blocks a second, about walking speed, so every server has the same terrain to
    generate and the tick times compare fairly.
  - **B, throughput:** 25 `explore` bots flying outwards at full speed (22 blocks a second, as fast as each
    server sends them chunks): how much new terrain each server can generate and send.
- **Rounds:** two rounds of each pass, the servers alternated. The tables show the mean of the two. Round 2
  of pass A ran in two parts: the runner was stopped after its first 8 runs, and the other 17 ran two hours
  later on the same build and settings.

What is measured:

- **MSPT** (avg, P50, P95, P99): each server's own `tick query`, asked every 5 s on the console, averaged
  over the window. **Worst P99** is the highest 5-second P99. 50 ms is the 20 TPS budget; **TPS** is
  `min(20, 1000 / MSPT avg)`.
- **CPU %**: the server's whole process tree, sampled every second; 100 % is one thread, 800 % all of them.
- **RSS**: the resident memory of the server's process tree, mean and max over the window.
- **Chunks/s sent** and **new chunks/s**: the chunks the bots received a second, and those they had never had
  before (new terrain the server generated or loaded for them).
- **Join**: from a bot's first packet to its spawn position, P50 and max.
- **Start**: from launch to the server's `Done` (Pumpkin: `Server is now running`), on a fresh world.

## Pass A: equal work

### Idle (0 bots)

| Server | Start s (mean, range) | RSS MB | CPU % | MSPT avg |
|---|---:|---:|---:|---:|
| Horizon | 1.56 (1.3–3.5) | 353 | 0.0 | 0.10 |
| Pumpkin | 0.13 (0.1–0.3) | 80 | 0.8 | 0.07 |
| Paper | 7.73 (6.9–12.8) | 2,529 | 1.2 | 0.03 |
| Fabric + Lithium | 7.25 (6.7–10.2) | 2,020 | 0.0 | 0.00 |
| Vanilla | 6.07 (5.8–6.4) | 2,011 | 0.0 | 0.10 |

The start time is the mean over all 12 starts of each server, from both passes.

### 10 bots

| Server | MSPT avg | P50 | P95 | P99 | worst P99 | TPS | CPU % | RSS MB | RSS max MB | chunks/s sent | new chunks/s | join P50 ms | join max ms |
|---|---:|---:|---:|---:|---:|---:|---:|---:|---:|---:|---:|---:|---:|
| Horizon | 9.9 | 9.4 | 13.1 | 17.6 | 20.8 | 20.0 | **40** | 800 | 854 | 70 | 9.8 | 77 | **116** |
| Pumpkin | **8.6** | **8.3** | 12.0 | **14.7** | **19.2** | 20.0 | 50 | **577** | **653** | 76 | 14.9 | **24** | 224 |
| Paper | 8.8 | 8.5 | **11.7** | 18.7 | 39.3 | 20.0 | 48 | 4,181 | 4,183 | 69 | 10.0 | 87 | 1,850 |
| Fabric + Lithium | 11.6 | 11.2 | 14.7 | 25.5 | 41.0 | 20.0 | 86 | 3,783 | 3,824 | 69 | 10.1 | 158 | 1,876 |
| Vanilla | 15.0 | 14.4 | 19.1 | 32.1 | 50.5 | 20.0 | 96 | 3,723 | 3,819 | 69 | 10.1 | 130 | 2,046 |

### 25 bots

| Server | MSPT avg | P50 | P95 | P99 | worst P99 | TPS | CPU % | RSS MB | RSS max MB | chunks/s sent | new chunks/s | join P50 ms | join max ms |
|---|---:|---:|---:|---:|---:|---:|---:|---:|---:|---:|---:|---:|---:|
| Horizon | 17.4 | 16.7 | 23.0 | 26.5 | 34.3 | 20.0 | **79** | 941 | 1,033 | 181 | 31.9 | 78 | **102** |
| Pumpkin | **14.8** | **14.3** | 21.1 | **24.9** | **30.0** | 20.0 | 88 | **761** | **910** | 189 | 37.9 | **24** | 214 |
| Paper | 16.8 | 16.3 | **20.9** | 29.5 | 48.5 | 20.0 | 103 | 4,276 | 4,445 | 179 | 31.5 | 102 | 1,866 |
| Fabric + Lithium | 22.3 | 21.2 | 30.9 | 48.1 | 96.5 | 20.0 | 193 | 4,288 | 4,715 | 180 | 31.8 | 150 | 1,982 |
| Vanilla | 28.5 | 27.5 | 37.9 | 53.4 | 98.5 | 20.0 | 222 | 4,101 | 4,434 | 180 | 31.9 | 156 | 2,014 |

### 50 bots

| Server | MSPT avg | P50 | P95 | P99 | worst P99 | TPS | CPU % | RSS MB | RSS max MB | chunks/s sent | new chunks/s | join P50 ms | join max ms |
|---|---:|---:|---:|---:|---:|---:|---:|---:|---:|---:|---:|---:|---:|
| Horizon | 26.7 | 25.9 | 32.9 | **36.7** | **47.7** | 20.0 | **119** | 1,074 | **1,196** | 358 | 60.7 | 93 | **140** |
| Pumpkin | **24.0** | **23.0** | **32.8** | 38.0 | 48.5 | 20.0 | 141 | **1,028** | 1,236 | 379 | 73.6 | **24** | 234 |
| Paper | 28.0 | 27.4 | 33.1 | 50.1 | 68.3 | 20.0 | 180 | 4,495 | 4,801 | 356 | 60.7 | 89 | 1,873 |
| Fabric + Lithium | 40.3 | 39.3 | 48.9 | 69.0 | 140.9 | 20.0 | 337 | 4,513 | 5,026 | 357 | 60.4 | 125 | 1,955 |
| Vanilla | 47.7 | 46.8 | 55.5 | 71.9 | 143.2 | 20.0 | 295 | 4,277 | 4,557 | 353 | 57.9 | 126 | 1,986 |

### 100 bots

| Server | MSPT avg | P50 | P95 | P99 | worst P99 | TPS | CPU % | RSS MB | RSS max MB | chunks/s sent | new chunks/s | join P50 ms | join max ms |
|---|---:|---:|---:|---:|---:|---:|---:|---:|---:|---:|---:|---:|---:|
| Horizon | 46.7 | 46.0 | **54.7** | **61.2** | **86.0** | **20.0** | **182** | **1,252** | **1,416** | 720 | 119.7 | 82 | **168** |
| Pumpkin | **44.2** | **42.6** | 57.8 | 66.6 | 97.5 | **20.0** | 242 | 1,397 | 1,773 | 761 | 149.0 | **24** | 228 |
| Paper | 73.9 | 71.1 | 100.7 | 131.5 | 182.2 | 14.6 | 351 | 4,757 | 5,042 | 703 | 119.4 | 148 | 3,008 |
| Fabric + Lithium | 70.4 | 70.1 | 79.1 | 96.8 | 142.4 | 14.2 | 380 | 4,284 | 4,555 | 639 | 58.6 | 148 | 2,470 |
| Vanilla | 74.6 | 74.6 | 84.3 | 92.7 | 100.1 | 13.4 | 340 | 4,167 | 4,432 | 624 | 46.9 | 130 | 2,206 |

At 100 bots vanilla and Fabric + Lithium generated less than half the new terrain the others did (47 and 59
against 119–149 new chunks a second), so their tick times there are a lower bound: with the same work they
would be slower still.

### Round to round

MSPT avg, round 1 / round 2:

| Server | 10 | 25 | 50 | 100 |
|---|---:|---:|---:|---:|
| Horizon | 10.0 / 9.8 | 16.4 / 18.3 | 25.6 / 27.7 | 44.3 / 49.2 |
| Pumpkin | 7.6 / 9.5 | 13.2 / 16.4 | 22.4 / 25.6 | 43.4 / 45.0 |
| Paper | 8.7 / 8.9 | 16.0 / 17.5 | 27.3 / 28.6 | 54.2 / 93.5 |
| Fabric + Lithium | 11.0 / 12.3 | 21.6 / 22.9 | 39.7 / 40.9 | 69.4 / 71.5 |
| Vanilla | 14.9 / 15.1 | 28.1 / 28.9 | 46.6 / 48.8 | 73.0 / 76.2 |

Round 2 was slower in all but one cell (it ran later in the day, in two parts). The gaps between Horizon,
Pumpkin and Paper up to 50 bots are about as large as the gap between rounds, so read them as close. Paper
at 100 bots varied most: 54 ms in round 1, 94 ms in round 2.

## Pass B: chunk throughput

25 `explore` bots flying outwards at full speed:

| Server | new chunks/s | per round | MSPT avg | P99 | worst P99 | TPS | CPU % | RSS MB | bots waited (ticks/s) |
|---|---:|---|---:|---:|---:|---:|---:|---:|---:|
| Horizon | **329** | 326 / 331 | 56.4 | 76.9 | 111.6 | 17.7 | 423 | **1,432** | 82 |
| Pumpkin | 172 | 99 / 245 | **16.2** | **35.1** | **76.5** | 20.0 | 400 | 1,573 | **63** |
| Paper | 24 | 24 / 24 | 20.3 | 77.5 | 579.7 | 20.0 | **289** | 5,076 | 129 |
| Fabric + Lithium | 66 | 67 / 65 | 19.4 | 138.8 | 1,067.2 | 20.0 | 314 | 5,032 | 146 |
| Vanilla | 79 | 75 / 83 | 23.5 | 96.0 | 362.1 | 20.0 | 400 | 4,856 | 117 |

**Bots waited** is the ticks a second that a bot stood still because the chunk under it hadn't arrived (out
of 500: 25 bots × 20 ticks).

- **Horizon** generated the most terrain by far, and spent tick time on it: its tick went over the 50 ms
  budget (17.7 TPS).
- **Pumpkin** came second and kept a short tick, but varied between rounds (99 and 245 new chunks a second).
- **The Java servers** kept 20 TPS by generating less. Vanilla and Fabric + Lithium managed 65–83 chunks a
  second, and their bots stood waiting for chunks about a quarter of the time. Their worst P99 (360 ms to
  over 1 s) shows stalls while chunks load. Paper, with its default chunk-loading settings, sent only 24 new
  chunks a second.

## Reading the results

- **Pumpkin does slightly more chunk work in pass A.** At the same view distance and bot speed its bots got
  20–50 % more new chunks a second than on the other four, which match each other within 5 % up to 50 bots. Its tick
  times include that extra work.
- **The servers don't simulate the same game.** Horizon, vanilla and Fabric + Lithium run vanilla's rules.
  Paper changes some vanilla behaviour for speed (its defaults are used here). Pumpkin doesn't check
  movement: it pulled back none of the bots' moves, where the other four pulled back 15–65 a second. How
  much of vanilla's mob simulation Pumpkin runs isn't measured here.
- **Java memory follows the heap.** With `-Xms4g -Xmx4g` the JVM reserves its 4 GB heap up front, so the
  Java servers' RSS shows the heap they were given more than what they need. A smaller heap lowers it until
  garbage collection starts to cost tick time.
- **One machine, two rounds.** These numbers are for this 4-core slice of a desktop CPU; with more cores,
  or another CPU, the order can change.
- **Not measured:** online mode and encryption (the bots are offline players), redstone and farms, players
  spread far apart (`--spread`), and Horizon's optional features (anticheat, DAB).

## Where Horizon loses

1. **Tick time against Pumpkin at every bot count:** 6–18 % slower (9.9 against 8.6 ms at 10 bots, 46.7
   against 44.2 at 100), though Pumpkin generated more terrain. Against Paper at 10 and 25 bots: 12 % and
   4 % slower.
2. **Idle memory:** 353 MB against Pumpkin's 80 MB, before anyone joins. Up to 50 bots Pumpkin stays lower
   (577 against 800 MB at 10).
3. **Start:** 1.6 s against Pumpkin's 0.1 s, though 4–5 times faster than the Java servers.
4. **Median join:** 77–93 ms against Pumpkin's 24 ms. Horizon's slowest join is the shortest of the five.
5. **Tick under fast exploration:** in pass B Horizon is the only server that went over 50 ms a tick (17.7
   TPS). It generated 1.9 times Pumpkin's terrain, but the others protect their tick by making players wait
   for chunks instead.

## Run it again

On Linux with the vanilla data prepared (`python3 tools/lab.py prepare`, [parity-workflow.md](../parity-workflow.md))
and Java 25:

```sh
# Horizon: the server, the engine beside it, and the bots
cargo build --release -p horizon-game --bin horizon-client
cargo build --release -p horizon-server -p horizon-bots
# Pumpkin: your own build, run as a black box (GPL-3.0: don't read or copy its source into Horizon)
git clone https://github.com/Pumpkin-MC/Pumpkin && (cd Pumpkin && git checkout 3a28fa8db && cargo build --release)

# Servers on CPUs 0-3 and 6-9, bots on 4, 5, 10 and 11 (adjust to your CPU's core layout: lscpu -e)
COMMON="--servers horizon,vanilla,paper,fabric,pumpkin --pumpkin Pumpkin/target/release/pumpkin
  --join-every 0.5 --warmup 60 --seconds 120 --repeat 2
  --bots-via 'taskset -c 4,5,10,11' --bots-bin $PWD/target/release/horizon-bots"
# Pass A: equal work
eval taskset -c 0-3,6-9 python3 tools/server_bench.py $COMMON --bots 0,10,25,50,100 --behaviour mixed \
  --explore-speed 4 --out mixed.json
# Pass B: chunk throughput
eval taskset -c 0-3,6-9 python3 tools/server_bench.py $COMMON --bots 25 --behaviour explore --out explore.json
```

Pass A takes about 3 hours and pass B about 40 minutes. `tools/server_bench.py` downloads Paper's newest
26.3 build and the Fabric loader and Lithium pinned in `tools/benchmark-deps/`, checking their hashes. The
vanilla server jar is your own copy from `lab.py prepare`. How the benchmark works is in
[server.md](../server.md#9-benchmark).

## Profiling region ticks

Before investigating a regression, check the [December 2026 region baseline](region-baseline/README.md).
It includes paired CPU, RSS and tick times, a worker profile and the placement and tick-rate checks
needed to tell which runs did comparable work.

Start with the existing bot benchmark and a fixed seed. This example runs the same player counts with regions
off and on, reversing the order in the second round. Use the same release binaries, machine, view distance,
simulation distance and world for both sides. A fresh copy of a prepared world (`--world DIR`) helps separate
steady tick cost from terrain generation.

```sh
python3 tools/server_bench.py --servers horizon --regions alternate --repeat 2 \
    --bots 10,50,100 --behaviour stand --grid 1024 --wait-ready --seed 42 \
    --warmup 30 --seconds 120 --region-profile --out separated.json
```

Change one condition at a time.

- Pass `--grid 0` for players together at spawn (omitting `--grid` uses `HORIZON_BENCH_GRID` when it is set).
  One group may never form resident regions.
- Add `--grid-group 5` to put five players at each location. The grid uses the original 13 columns at Y 169,
  with 45 seconds to settle after teleporting. `HORIZON_BENCH_GRID` still supplies the default spacing.
  The readiness gate runs **before** teleportation. Inspect `ready_min` and chunk throughput afterwards.
  A location is not guaranteed to become a separate region.
- Use `--behaviour walk` for movement or `explore` for terrain generation. Check new and total chunks per
  second, waits and pullbacks. Use `--churn` or `--hop` separately to exercise joins or dimension transfers.
- Repeat without `--region-profile` (and with `HORIZON_REGION_PROFILE` unset) to check measurement overhead. Use the existing `--profile` capture for
  function-level attribution. Do not mix instrumented and uninstrumented runs in a speedup claim.

### Reading the report

The benchmark applies its selected `--regions` mode to the Horizon child process even if the shell sets
`HORIZON_REGIONS`. Regions-on runs also enable parallel ticking and region threads for that process.

`region_pairs` compares CPU and RSS in each alternate round against regions off. Positive percentages mean
higher cost. It omits tick-time percentages because moving work to region threads changes what the global
clock measures. The table labels those timings `global`. Use `/tps` to see individual regions on a live server.
Pairs with errors, incomplete populations, missing CPU or chunk samples, no measured region ticks, or
unequal work under the benchmark's chunk rule carry an exclusion reason. Equal chunk rates alone do not
guarantee equal simulation work. Check tick counts, deadlines and world load before interpreting CPU savings.

- Runs with regions enabled omit `tps` and explain why in `tps_unavailable_reason`. The `mspt` and
  `mspt_worst_p99` fields use `/tick query`, which measures the global server thread. The run marks
  that scope as `mspt_scope: global_server_thread`. Use `region_windows` for region tick timings.
- `cpu_ms_per_player_second` covers the whole server process tree per connected player per real second.
  `worker_cpu_ms_per_player_server_tick` covers only measured region workers, divided by the server ticks
  in those windows and the player count. It requires CPU samples for every reported region tick.
  Neither assumes the server sustained 20 TPS. Runs with `--slow` or `--churn` omit both costs because
  the benchmark does not sample the extra players' connected time.
- `region_windows` uses summaries emitted before teardown. The first summary can overlap warmup and is
  discarded, as are worker lines without a closing summary. Allow at least two 200-tick periods. Split and
  merge events count across the measured interval. The older `regions_profile` field keeps the last six
  raw summaries for inspection.
- `worker_cpu` and `worker_wall` are milliseconds per **region tick**, weighted by completed samples.
  CPU excludes time waiting on the executing thread. Elapsed time includes preemption and waits.
  A gap does not identify a specific lock. The CPU field is absent without a thread clock.
  `server_ms_per_tick` is elapsed time on the server thread. Its streaming substeps overlap `stream`.
- `--region-profile` sets `HORIZON_REGION_PROFILE=1` for Horizon. It separates inbox work, stray entity
  handoff, saving, topology and reporting from setup and finish. `worker_detail` counts loaded chunks visited
  during topology fingerprinting and attempts to rebuild the partition. Start lag includes prior overruns
  and time parked for the server. A tick misses its deadline when start lag plus execution exceeds the
  configured interval. Sprints have no deadline.
- On Linux, `region_threads` samples the region pool, including parked threads, separately from the shared
  job pool. CPU cores, busy share and voluntary and involuntary context switches use only intervals with
  unchanged thread identities. Check `sample_seconds` for coverage. The result is null without stable samples.
