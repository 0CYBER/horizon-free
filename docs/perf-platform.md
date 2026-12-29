# Spec P: one performance platform: the `.hzperf` capture, the `horizon-perf` dev tool, and the web UI

The design behind #15304. The contract, meaning the `.proto` schema and the fixtures, changes through review like
any other code (no CODEOWNERS).

It supersedes the output side of spec H (HTML report, PR 4b viewer), the `memory-diff` command and `.hzap` file of
spec D, and every ad-hoc perf script. Producers stay as their specs define them (H
sampler, C GPU detail, D counters, A scenarios, B scene corpus).

The rule it serves (user, 2026-11-07): few good tools, not many. There is one file format and one dev tool that answers
questions about it. The web UI draws what that tool computes. Nothing new reads perf data any other way.

Audiences, all from day one:

- **AI agents**: `horizon-perf summary` (1,500 tokens) and `horizon-perf query`, from the CLI or `horizon-perf mcp`.
- **Server owners**: `horizon-report` writes a file; they drag it into the web UI (§7).
- **Developers**: the same CLI, `diff` with statistics, and the web UI's tree, flame graph and compare mode.

Line numbers are on `origin/main` = `1d63e0a5a3` unless a branch is named (`branch:path:line`). Vanilla citations are
in `.local/minecraft/26.4.1/sources/server/`.

## 2. Architecture

Two crates. The game ships the small one; everything that reads a capture lives in the dev-only one.

```
 producers                                                    shipped: horizon-perf-format
 horizon-threads: sampler, work contexts, aggregation, symbols ─┐  ┌─ generated types (Capture, …)
 horizon-client-render: spans, FrameStats, PassTiming, streaming─┼─►│  gzip writer + writer thread
 game: tick_profile, lan hub bytes, levels, memory              ─┘  └─ health recorder, counter registry
                                                                         │
                                                       reports/profile-*.hzperf
                                                                         │
                                         dev-only, never shipped: horizon-perf (lib + bin)
                                         reader · follow reader · query · stats · summary · ids · diff · export
                                              │                    │                     │
                                       CLI subcommands      horizon-perf mcp     wasm32 build ──► web UI
                                                                                                 (horizon-site)
```

### 2.1 `crates/horizon-perf-format` (shipped)

It holds exactly three things:

- **The generated types.** It holds the `.proto` files under `proto/horizon/perf/v1/` and a `build.rs` that compiles
  them with `protox` (a pure-Rust `.proto` compiler, so neither volunteers nor CI install `protoc`). `prost-build`'s
  `compile_fds` turns the descriptor set into Rust types. The runtime dependency is `prost`.
- **The gzip writer.** It sits on `flate2` (pure-Rust backends only: `miniz_oxide` in standalone and wasm builds; in
  the game, Cargo's feature unification turns on the workspace's `zlib-rs`, also pure Rust). It runs on its own writer
  thread, which drains a bounded channel; a full channel makes the producer drop the message and count it, never
  block, except `Stop`, which waits (§3.4).
- **The in-memory health recorder and the counter registry** (§3.6), as pure data structures fed by the game.

One recorded exception: `files` (capture file names, retention, the saved line, `is_complete`) lives here because
`horizon-server` and the game both need it and the server cannot depend on `horizon-client` (§11, J).

Nothing else goes in: no reader, no query, no statistics, no JSON, no serde. It builds for `wasm32-unknown-unknown`, so
`horizon-perf` and the web UI share its types. No size budget is set for now. If the crate grows, compile features
can gate parts of it later.

New dependencies: `prost` (runtime), `protox` and `prost-build` (build only). None of them is in `Cargo.lock` on
`1d63e0a5a3`.

### 2.2 `crates/horizon-perf` (dev-only)

It is a workspace member with `publish = false`, and no release workflow packages it. It is one library and one
binary, `horizon-perf`. Modules: `read` (whole-file reader), `follow` (incremental reader), `ids` (§5.2), `query` (§6),
`stats` (§6.6), `summary` (§5), `export` (pprof, folded, Perfetto), `attach`, `cli`, `mcp` (§8), `wasm` (C-ABI exports
for the web UI, behind feature `wasm`).

Dependencies: `horizon-perf-format`, `prost`, `flate2`, `serde_json` (query replies are JSON for agents; this is
not an export of the capture). It depends on no other internal crate. The library builds for `wasm32-unknown-unknown`,
so it uses no `libc`, no threads, no clock and no file system outside `cli` and `mcp`.

Benchmark reports are read through a small mirror struct of the fields `horizon-perf` queries, rather than by
depending on `horizon-bench`. That crate pulls in `horizon-telemetry` (hardware probes, `getrandom`), which is not
known to build for wasm32. A dev-dependency test checks that a report written by `horizon-bench` parses.

### 2.3 Dependency direction

| Crate | Depends on | Notes |
|---|---|---|
| `horizon-perf-format` | `prost`, `flate2` (pure-Rust backends); build: `protox`, `prost-build` | no internal crates |
| `horizon-client-render` | `horizon-perf-format` | converts `horizon_threads` aggregates, spans and `PassTiming` into messages (`perf_capture.rs`) |
| `horizon-client-lib`, `horizon-client` (game, dedicated server) | `horizon-perf-format` | triggers, the writer, the remote channel (§4.2) |
| `horizon-threads` | nothing new | stays free of internal dependencies; it keeps producing its in-memory `Profile` |
| `horizon-perf` | `horizon-perf-format` | never a dependency of anything shipped |
| web UI (`horizon-rust/horizon-site`) | `horizon_perf.wasm`, a build artifact of this repo | draws only |

The conversion from `horizon_threads::Profile` to the `samples` message lives in horizon-client-render. It replaces
`profile/viewer.rs`, which today builds the same columnar data inside horizon-threads

`horizon-ctl` and `horizon-server` gain no reading code. They trigger captures, and the game prints the written path
and the web UI's address.

## 3. The capture: `.hzperf`

### 3.1 Encoding

A `.hzperf` file is one gzip stream (RFC 1952, a single member) whose inflated bytes are one protobuf `Capture`
message. Sections are fields of `Capture`. There are no frames, no index and no per-section codecs. The format offers no
partial reads and no crash recovery: a reader inflates the whole stream. Readers are our own tools (`horizon-perf` and
the web UI's wasm), never raw `protoc --decode`.

Why protobuf (decision Q2): the schema is the contract, decoding is fast and uses little memory, and the timeline
scales. As a measured point of comparison, the 2-minute server profile's columnar JSON is 547 KB raw and 120 KB
deflated. pprof stays an export.

### 3.2 Live-follow rules (part of the contract)

These rules let a reader watch a capture grow while it is being written.

1. **Whole fields only.** The writer appends whole top-level fields of `Capture` (tag, length, message) and nothing
   else. After each one it does a deflate sync flush (`FlushCompress::Sync` through `flate2`), so the bytes on disk always
   inflate to a whole number of top-level fields.
2. **Live data is repeated and appended.** Anything meant to be visible live (health samples, counters, the slow
   ring, span blocks, timeline chunks, marks, warnings, memory snapshots) is a `repeated` field. Each new value is one
   more element, appended. This relies on protobuf's rules that concatenated messages merge and that repeated fields
   append.
3. **End-only data is written last.** This covers the call-tree aggregate (`samples`), span totals and worst ticks,
   `gpu`, `net`, `workers` and `bench`. `Stop` is each side's last field.
4. **Every top-level field except `format` is repeated, and every message except the capture-wide `Attachment` carries its `side`.** Two sides' streams
   can then be concatenated without a singular field of one overwriting the other's (§4.2).
5. **The follow reader** (`horizon_perf::follow`) inflates incrementally, buffers, and yields each top-level field once
   its last byte has arrived. A side is complete when its `Stop` has arrived. A file whose sides lack a `Stop` is a
   capture still being written, or one cut short by a crash. The whole-file reader refuses such a file with
   `this capture has no end for its server side: it is still being written or the game stopped` and never tries to
   salvage it.

The file is written under its final name, so `horizon-perf follow` can open it while it grows. Retention (§3.7)
counts only finished files.

### 3.3 Schema and versioning

- **The contract** is `crates/horizon-perf-format/proto/horizon/perf/v1/*.proto`. A change to it, or to the fixtures,
  needs the contract owner's review.
- **Field rules are protobuf's.** Never reuse a field number. Removed fields are listed under `reserved`, both
  numbers and names. A new field is a new number; old readers skip it. A field never changes type or meaning. A change
  that would need that is a new field.
- **`Capture.format`** is `1`. It changes only if the live-follow rules themselves change. A reader refuses a larger
  value with `this capture is format N; this horizon-perf reads up to M: update it`.
- **Frozen fixture:** `crates/horizon-perf-format/tests/fixtures/v1.hzperf`, a few KB, written once by hand-built
  messages and never regenerated. It must always decode, with the values the test lists. Every later schema version
  adds its own frozen fixture beside it.
- **Unknown fields:** `prost` drops unknown fields when it decodes. So the tools that rewrite a capture (`attach`, the
  remote merge in §4.2) work on the wire bytes, never decode and re-encode, and keep fields they do not know.
- **Canonical JSON compatibility.** There is no JSON export for now, but no construct may break protobuf's canonical
  JSON mapping, so one can be added later. Concretely:
  - proto3 only, and no groups;
  - field names in `lower_snake_case`, with no two fields mapping to the same JSON name;
  - every enum has a `*_UNSPECIFIED = 0` value;
  - map keys are strings or integers only;
  - no `google.protobuf.Any`;
  - times are integer milliseconds or seconds as `double`, never a home-made string format.

  A test over the compiled descriptor set enforces this list.

### 3.4 Writing

- One writer thread per process, named `horizon-perf-writer`, owns the file and the deflate state. Producers send
  finished messages through a bounded channel (4,096 messages). A full channel drops the message and increments
  `Stop.overhead.dropped_messages`. A tick or frame never waits on the writer.
- Strings in live data are interned: the first use of a string by a side appends a `StringEntry` (`side`, `id`, `text`),
  and messages refer to `id`. The end-only `samples` uses the same table.
- `t` is seconds since that side's `Start.started_unix_ms`. Ticks are the server's tick counter; frames are the client's
  frame counter. Units are in field names (`_ms`, `_mb`, `_bytes`, `_per_s`).

### 3.5 The `Capture` message

Sketch: the top-level field numbers are meant to be final; nested messages that a comment only describes (`Build`,
`Machine`, `Options`, `Functions`, `Overhead`, the enums `Kind`, `Trigger`, `WarningCode`, `StopReason`…) are spelled
out in `capture.proto`. Comments mark each
top-level field: **start** means written once per side when the capture starts, **live** means appended during the
capture, **end** means written once per side at stop, before `Stop`.

```proto
syntax = "proto3";
package horizon.perf.v1;

message Capture {
  uint32 format = 1;                       // start: 1; the only singular field
  repeated Start start = 2;                // start: one per side, the side's first field
  repeated StringEntry strings = 3;        // live: interned strings, appended on first use
  repeated HealthWindow history = 4;       // start: the in-memory tiers from before the capture
  repeated SlowEvent slow_history = 5;     // start: the slow ring from before the capture
  repeated WorldSnapshot world = 6;        // start and end: label "start" / "stop"
  repeated Mark marks = 7;                 // live
  repeated Warning warnings = 8;           // live
  repeated HealthSample health = 9;        // live: one per second per side
  repeated CounterDef counter_defs = 10;   // live: appended when a counter first reports
  repeated CounterSample counters = 11;    // live: one per second per side
  repeated SlowEvent slow = 12;            // live
  repeated SpanBlock span_blocks = 13;     // live: one per block per thread
  repeated MemorySnapshot memory = 14;     // live: start, every 10 s, stop
  repeated TimelineChunk timeline = 15;    // live: one per second per thread while the timeline is on
  repeated SpanSummary spans = 16;         // end
  repeated Workers workers = 17;           // end
  repeated SampleProfile samples = 18;     // end: the call-tree aggregate
  repeated GpuPasses gpu = 19;             // end: clients only
  repeated NetTraffic net = 20;            // end: servers, and a client's own bytes
  repeated BenchResult bench = 21;         // end
  repeated Attachment attachments = 22;    // end: added by drivers through horizon-perf attach
  repeated Stop stop = 23;                 // end: the side's last field
  repeated GpuFrames gpu_frames = 24;      // live: clients only, the timed frames, a block about every second
}

enum Side { SIDE_UNSPECIFIED = 0; SIDE_CLIENT = 1; SIDE_SERVER = 2; }
enum Unit { UNIT_UNSPECIFIED = 0; UNIT_TICK = 1; UNIT_FRAME = 2; }

message StringEntry { Side side = 1; uint32 id = 2; string text = 3; }

message Start {
  Side side = 1;
  Kind kind = 2;                           // DEDICATED, INTEGRATED (single-player server thread), CLIENT
  Trigger trigger = 3;                     // CONSOLE, CTL, KEY (F3+O, old captures), ENV, BENCHMARK, REMOTE, COMMAND
  int64 started_unix_ms = 4;
  double uptime_s = 5;
  Build build = 6;                         // version, commit, profile, target, features, symbols (DWARF/SYMTAB/NONE)
  Machine machine = 7;                     // os, os_version, arch, cpu, cpu_threads, cpu_cores, ram_mb, cgroup limits, gpu
  Options options = 8;                     // hz, threads, ticks_over_ms, wall, timeline, gpu mode, samples on/off
  Settings settings = 9;                   // typed allowlist: view/simulation distance, max players, compression threshold
  GameRules game_rules = 10;               // typed allowlist
  HorizonOptions horizon_options = 11;     // typed allowlist of Horizon switches, boolean or numeric
  repeated Mod mods = 12;                  // id, version, kind, crate
  bool same_process = 13;                  // the integrated server shares the client's OS process
  uint32 players = 14;
  uint64 world_fs_used_mb = 15;
  uint64 world_fs_total_mb = 16;
  ClientSettings client_settings = 17;     // client's view and graphics choices at capture start
}

message HealthSample {
  Side side = 1;
  double t = 2;
  optional float tps = 3;                  // servers
  optional float mspt_avg = 4;
  optional float mspt_p50 = 5;
  optional float mspt_p95 = 6;
  optional float mspt_max = 7;
  optional float fps = 8;                  // clients
  optional float frame_ms_p50 = 9;
  optional float frame_ms_p95 = 10;
  optional float frame_ms_p99 = 11;
  optional float frame_ms_max = 12;
  optional float frame_cpu_ms_p50 = 13;
  optional float frame_gpu_ms_p50 = 14;
  float cpu_process_cores = 15;
  float cpu_system_cores = 16;
  float rss_mb = 17;
  float physical_used_mb = 18;
  float swap_used_mb = 19;
  optional float allocator_commit_mb = 20;
  optional float allocs_per_s = 21;        // alloc-count builds
  optional float alloc_mib_per_s = 22;
  uint32 players = 23;
  uint32 chunks = 24;
  uint32 entities = 25;
}

message HealthWindow { Side side = 1; float step_s = 2; double t0 = 3; repeated HealthSample samples = 4; }

message CounterDef { Side side = 1; uint32 id = 2; uint32 name = 3; repeated Label labels = 4; uint32 unit = 5; }
message Label { uint32 key = 1; uint32 value = 2; }        // string ids
message CounterSample { Side side = 1; double t = 2; repeated uint32 ids = 3; repeated double values = 4; }

message SlowEvent {
  Side side = 1; double t = 2; Unit unit = 3; uint64 counter = 4; float wall_ms = 5; float cpu_ms = 6;
  repeated SpanCost top = 7;               // the 8 largest spans
}
message SpanCost { uint32 name = 1; float wall_ms = 2; float cpu_ms = 3; uint32 depth = 4; }

message SpanBlock {                        // per thread, per block of block_s (default 5 s)
  Side side = 1; uint32 thread = 2; uint32 block = 3; double t0 = 4; float block_s = 5; uint32 units = 6;
  repeated uint32 span = 7; repeated uint32 parent = 8;
  repeated float wall_ms = 9; repeated float cpu_ms = 10; repeated uint32 seen = 11;
}

message TimelineChunk {                    // columnar events of one thread over about one second
  Side side = 1; uint32 thread = 2;
  repeated uint32 name = 3; repeated uint64 start_us = 4; repeated uint32 dur_us = 5; repeated uint32 depth = 6;
}

message MemorySnapshot { Side side = 1; double t = 2; uint32 label = 3; repeated uint32 path = 4; repeated double value_mb = 5; }
message Mark { Side side = 1; double t = 2; string name = 3; }
message Warning { Side side = 1; double t = 2; WarningCode code = 3; repeated double args = 4; }

message SpanSummary {
  Side side = 1; uint32 thread = 2; Unit unit = 3; uint64 count = 4;
  repeated SpanTotal spans = 5;            // name, parent, depth, wall_ms, cpu_ms, seen
  Histogram histogram = 6;                 // edges_ms, counts
  repeated WorstUnit worst = 7;            // the 16 worst ticks or frames with their full span trees
}

message Workers { Side side = 1; repeated WorkerKind kinds = 2; }  // kind, jobs, cpu_cores, ms_per_job

message SampleProfile {
  Side side = 1;
  repeated SampleKind kinds = 2;           // cpu (ms), wall (ms), alloc and live (bytes), with period
  repeated SampledThread threads = 3;      // name, units, slow_units, unit
  float block_s = 4;
  repeated BlockUnits block_units = 5;     // ticks or frames per block, per thread
  Functions functions = 6;                 // columnar, deduplicated: name, file, line, crate, addr
  Nodes nodes = 7;                         // columnar: parent, function, thread_root
  Contexts contexts = 8;                   // columnar: span, entity, block, dim (string ids), chunk_x, chunk_z (sint32)
  Weights weights = 9;                     // columnar: node, thread, kind, state, slow, context, block, count
}

message GpuPasses { Side side = 1; GpuDevice device = 2; repeated GpuPass passes = 3; repeated GpuCounter counters = 4; GpuSource source = 5; }
message GpuFrames { Side side = 1; repeated GpuFrame frames = 2; repeated float cpu_frame_ms = 3; }
message GpuFrame { GpuSource source = 1; double t = 2; optional float total_ms = 3; repeated GpuPass passes = 4; }
message NetTraffic { Side side = 1; float block_s = 2; repeated PlayerTraffic players = 3; }
message WorldSnapshot { Side side = 1; double t = 2; uint32 label = 3; repeated DimensionCounts dims = 4; repeated EntityCost entity_costs = 5; }
message BenchResult { Side side = 1; string format = 2; string report_json = 3; string corpus_id = 4; }
message Attachment { string name = 1; string media_type = 2; string body = 3; }

message Stop {
  Side side = 1; double t = 2; StopReason reason = 3;  // NORMAL, WINDOW_CAP, DISCONNECTED, SHUTDOWN
  Overhead overhead = 4;                   // fields listed below the sketch
}
```

Notes on fields:

- `Start.mods` includes loaded content, native and wasm mods. `ModKind` adds the
  protobuf value `MOD_KIND_WASM = 3`; existing values keep their numbers. Native membership comes
  from the validated compiled inventory, wasm membership from selected wasm manifests. Unknown
  code provenance remains unspecified, not guessed to be native or wasm. A crate name is recorded
  only when canonical metadata supplies one.
- `Stop.overhead`: `spans_ms_per_tick`, `spans_share`, `sampler_share_of_thread`, `writer_core_share`,
  `dropped_samples`, `dropped_messages`, `timeline_stopped_t`, `heap_samples`, `heap_sample_ns`.
  `effective_cpu_hz` measures delivered CPU signals per CPU second between each sampled thread's first
  and last CPU signal, pooling their intervals. It includes signals whose records were dropped and
  excludes wall signals; fewer than two CPU signals on every thread leaves it absent. CPU-time timer
  delivery can be limited by the kernel's accounting rate even when `Options.hz` requests 1,000 Hz.
  The summary and `query meta` distinguish achieved resolution from that request; `SampleKind.period`
  remains the nominal sample weight, and CPU and wall counts remain separate.
- `Start.settings`, `game_rules`, `horizon_options` and `client_settings` are typed allowlists, never a dump of a file
  or of the environment (§4).
- `query meta` shows the client's choices at capture start under `client_settings`, separate from the server's
  limits. `render_distance`, `simulation_distance` and `lod_distance` are in chunks (0 for far terrain off).
  `far_detail` is `full` or `reduced`; `graphics_preset` and `horizon_preset` name the vanilla and Horizon presets,
  respectively. Server rows and older captures omit `client_settings`.
- `Start.build.symbols` tells the summary why inlined frames merged.
- Clients fill the `frame_*` fields and `fps`; servers fill `tps` and `mspt_*`. `cpu_*_cores` are in cores, not
  percent. There are no GC counts, because there is no GC: `allocs_per_s` and `allocator_commit_mb` take their place in
  the health bar.
- `SampleProfile.weights.state` is 0 for a CPU sample, 1 for wall running, 2 for wall waiting (as
  `perf/sampler-viewer:…/profile/agg.rs:17-37`).
- `SampleProfile` as built: `nodes` has no row for the thread or the wall-state frames, because `weights.thread` and
  `weights.state` carry them; a root node has `thread_root = 1 + thread index`. An inlined call is a chain of nodes, and
  `weights.node` is the innermost. `slow_over_ms` is the duration from which a tick counts as slow; read it there, because
  `Start.options.ticks_over_ms` is left unset. Nodes are unique per (parent, function): addresses of one function under one
  caller share a node. Time blocks are `block_s` long (1 s, at most 1800 of them: 30 minutes); the last block takes whatever follows it. A time range in a query selects every block it overlaps and the reply's `selection.from`/`to` say the blocks it used.
- Sample queries as built (they read `samples`; `meta`'s `Sections.samples` counts it):
  - Functions are merged by normalized name (`horizon_perf::names`), so every monomorphization and address of one function is one row; ids are `f:` over that name, `p:` over the thread and the normalized frames.
  - Weights are `count × kind.period`; "per tick" divides by the thread's units in the selection (`block_units` over the window's blocks; slow units are scaled by the window's share, with a warning).
  - A function's inclusive time counts a recursion once (the outermost call). Percentages are shares of the selection's weight.
  - `callers` and `callees` rows are merged over occurrences and carry `f:` ids; `tree` rows carry `p:` ids where one call path explains them, else `f:`. `--depth` counts levels of children (`tree`) or of rows (`callers`, `callees`).
  - A chunk of (0, 0) in `contexts` means none was set. `split --by state` divides the selected kind, so use `--select wall` to see running against waiting. `group --by thread` ignores `--thread`.
  - `--where chunk=` takes `dimension/x,z` (a comma inside a chunk value continues it).
- `functions` is deduplicated, unlike the viewer blob's per-node names. This is what makes function ids (§5.2) and
  bottom-up views cheap.
- `addr` is the module-relative address, kept so that a later split-debug-file design can symbolize offline (the
  H 4b note). With `symbols = NONE`, names are `crate+0xOFF`.
- `block` is the time block. It multiplies keys by at most the blocks the session spans (one a second, up to 1800), and aggregation stays bounded by `MAX_KEYS = 1<<18`
  (`agg.rs:8-10`). When the table is full, further samples are dropped and counted in `dropped_samples`.
- `SpanBlock` replaces `perf-*.json`'s per-tick spans for statistics (§6.6). `SpanSummary.worst` keeps 16 ticks with
  full trees; today there are 10 ticks with 8 spans each (`report.rs:25`, `:159-171`).
- `NetTraffic.players` identifies players by join-order index (`p1`, `p2`, …): bytes and packets in and out per block,
  plus `joined_t` and `left_t`. Today's totals are at `report.rs:217-252`. A `by_packet` field comes later, because the
  hub does not count packets by type yet.
- `WorldSnapshot` holds chunks, block entities and entities by type per dimension (today `report.rs:297-341`).
  `entity_costs` holds timed ms/tick per type and dimension, from `tick_profile.rs` (today `mob_costs`,
  `report.rs:177-194`).
- `GpuPasses` holds `PassTiming` medians, C's dispatch parts and counters, `parts_mode` and `fragment_unit` (as
  `perf/gpu-pass-detail-output:…/pack_timing.rs:852`), plus adapter, backend and driver. The per-frame GPU time is the
  `frame_gpu_ms_p50` health field.
  - **As built:** one `GpuPasses` per timer (`source`: Horizon's own passes or the shader pack's), written at stop
    from the medians over each timer's last 15 timed frames. A pass has `ms` (unset when only its parts or counters
    were seen), its `parts`, and `GpuCounter`s with the totals, the target's `pixels` and the segments. The device
    carries `fragment_unit` and `fragments_per_pixel` is derived when reading (`query gpu`), so the unit travels
    with the counts. `--gpu` without a device that times passes writes `WARNING_CODE_GPU_UNAVAILABLE` and no field.
    `Options.gpu` records `--gpu` as asked. `HORIZON_SHADER_PACK_TIMING` and `HORIZON_GPU_PASS_DETAIL` start a capture
    (`--gpu`, `--gpu=detail`) at launch; the renderer no longer reads them.
  - **Per frame:** every frame a timer times during a capture goes into `gpu_frames` (`GpuFrame`: its start on the
    capture clock, `total_ms` from its first timestamp to its last, each pass and part with a name's occurrences
    summed), about one block a second, with the CPU ms of every frame the window drew (`cpu_frame_ms`). `GpuPasses`
    `ms` is then the median over the whole capture. Where the device has timestamps inside passes
    (`GpuDevice.pass_split` = `DRAW_GROUPS`), the world passes are split into their draw groups (sky, solid terrain,
    entities, translucent terrain, clouds, weather, hand...) and compute passes into their dispatches in every timed
    frame; Metal keeps pass boundaries (`PASSES_ONLY`). `query gpu` adds each pass's and part's samples, p50, p95,
    p99, max and share of the GPU frame p50, and a summary row with the GPU and CPU frame percentiles and a `bound`
    verdict; `query gpu_frames` lists the frames, flagging those inside a slow frame.
- `Mark.name` is the only free text in a capture. It is typed by the person profiling (`profile mark NAME`).
  `Warning`s are codes with numbers, so tools render them in their own language.
- `BenchResult.report_json` embeds a `horizon-benchmark-report` v1 verbatim (or `scene_replay --json`, with
  `corpus_id`).
- The span, world, net, memory and workers messages are spelled out in `capture.proto`. Their conventions:
  - String id 0 means none: a root span's `parent`, or an unset counter unit.
  - `SpanBlock.span[i]` ran under `parent[i]`; a span that runs under several parents is one row per parent, and tools
    merge them by name.
  - `SpanSummary` adds `wall_ms_total` and `cpu_ms_total`, the units' own time, so `%MSPT` has a denominator.
  - `Histogram.counts[i]` holds the units with a wall time in `[edges_ms[i-1], edges_ms[i])`, the first from 0, and the
    last bucket is open, so `counts` has one more entry than `edges_ms`.
  - `WorstUnit.spans` is the whole span tree, parents before children, with `depth`.
  - `PlayerTraffic` arrays start at the capture's start; a block before the player joined is 0.
  - `MemorySnapshot.value_mb` holds MB when the path's last key (before any `[name]`) ends in `_mb`, otherwise a count.
- What the dedicated server fills:
  - `span_blocks` and `spans` are for the thread `Server thread`, in blocks of 5 s from the capture's start. A tick's
    spans are merged by (name, parent name); `Histogram.edges_ms` is fixed in the server (`server_perf/spans.rs`).
  - `net` counts the wire bytes of each connection once a second and leaves `packets_in` and `packets_out` empty,
    because the hub does not count packets yet.
  - `world` has the labels `start` and `stop`; `entity_costs` and `workers` come at the stop. Loose entities are
    counted as `minecraft:item`, `minecraft:experience_orb`, `minecraft:minecart` and `minecraft:boat`, and all
    projectiles together as `horizon:projectile`.
  - `Start.game_rules` and `Start.horizon_options` are the allowlists in `capture.proto`; a field is added there
    when a switch starts to matter for what a tick costs.
  - `TickDetail.spans` holds the tick's own spans only; the spans recorded between ticks (the chunk pump) are left out
    of `span_blocks`, `spans` and a slow tick's `top`, so span sums stay consistent with the tick's wall time.
  - `HorizonOptions.max_view_distance` is 0 when the far ring was not created, even if `server.toml` sets a distance.
  - `Overhead.mob_timing_ms_per_tick` and `mob_timing_share` price the mob tick sampling next to `spans_*`.
  - `memory` snapshots are `horizon-ctl memory` flattened (`game/runtime/memory.rs`, described in `docs/memory.md`), at the start, every 10 s and at the stop. A dedicated server names its columns `columns` (single player keeps `client_columns` and `server_columns`) and adds `entities`, `players`, `chunk_send`, `light_queue`, `generation_queue` and `allocator`. Every side has `named_mb` and `unattributed_mb`: `unattributed_mb = process.resident_mb - named_mb`, where `named_mb` adds the byte totals of the columns (a section the window and its server thread both hold once), `server_generation`, `entities`, `players`, `chunk_send`, the two queues, `renderer.cpu` (client) and the far tiles' `kept_mb`. All are estimates from capacities, so a negative `unattributed_mb` means overlap.
- `horizon-perf query` rounds numbers to 3 decimals. `spans --slow` averages over the slow ticks; `ticks` and `tick`
  prefer a unit's whole tree from `spans.worst` over the 8 largest spans of `slow` and `slow_history`.

### 3.6 Health recorder and counter registry

- **Always on, in memory, on servers and clients.** The tiers are fixed: 1 s × 600 (10 min), 10 s × 360 (1 h),
  60 s × 1440 (24 h) and 15 min × 672 (7 days). With ~25 fields of f32 this is about 300 KB, constant however long the
  game runs. A capture copies the tiers into `history` at start, so even a 60 s capture shows TPS over 1, 5 and
  15 minutes and last night. After that, `health` gets one sample per second.
- **No health file.** Nothing is written to disk unless a capture runs. If a rolling health file is ever added, it is
  off by default.
- **The slow ring** keeps the last 256 ticks or frames over the `HORIZON_SPIKES` threshold (dedicated default 250 ms,
  `dedicated.rs:673-676`), each with its top 8 spans. Captures copy it into `slow_history` at start and append new ones
  to `slow`.
- **Counters:** `horizon_perf_format::counter("streaming.cap", &[("kind", "light")])` returns a handle; `add` and
  `set` are relaxed atomics. Names are dotted. Labels are part of a counter's identity from day one (`CounterDef.labels`),
  so a Prometheus exporter is one small PR later: it would map `CounterDef` straight onto metric names and labels.
  Counters are the one place where ad-hoc instrumentation goes, instead of new log lines like the `s3:` lines.
- **Section Hi-Z culling** counts completed compute readbacks in `hiz.readbacks`, including probes.
  Divide the increase in `hiz.hidden_indices` by the increase in `hiz.readbacks` for the mean hidden
  index count per result, or by the increase in `hiz.solid_indices` for the weighted hidden share.
  Skip intervals with a zero denominator. Results can arrive several frames late. The separate GPU
  culling path measures quads and does not contribute to these counters.
- **Memory:** `horizon-ctl memory`'s reply (`game/memory.rs:153-170`), flattened to paths, at start, every 10 s and
  at stop. Spec D's `flatten`/`diff` logic becomes `horizon-perf query memory --diff`.

### 3.7 Files and lifecycle

- **Where:** a dedicated server writes to `reports/` in its folder, as documented today (`docs/hosting.md:358-368`).
  A client writes to `<game home>/reports/`, beside `logs/` and `crash-reports/`. The game home is `--home`, else
  `HORIZON_HOME`, else the platform data folder (`crates/horizon-client-render/src/logging.rs:111-121`). Today the
  sampler branch writes into the working directory. Moving to the game home also keeps
  agent runs isolated by their scratch `HORIZON_HOME`. `HORIZON_PROFILE=DIR` overrides the folder.
- **Names:** `profile-<YYYYMMDD-HHMMSS>Z.hzperf` (UTC).
- **On finish:** saving is local, Open is local, Share is the only upload, and none of the three reads the telemetry switches. An in-game `/profiler stop` saves the file and prints its name (a click opens the folder). Only a build with a captures part (`horizon-official`: `Hooks::captures`, `horizon-perf-share`) adds `[Open]` and `[Share]` to that line; they run `/profiler open <id>` and `/profiler share <id>`, `<id>` being the file's stem (no id: the last capture this player saved). Only the client's own buttons and the player's typing reach the local `/profiler`: a server's `run_command` click is sent to the server like any other, and on a server whose command tree has its own `profiler` a typed `/profiler` and its completion are the server's. Open serves the file once on 127.0.0.1 behind a random token and opens the viewer on it (`<viewer>#local=http://127.0.0.1:<port>/<token>`); Share uploads it (§7.3) and prints the link. A build without the part replies "not available in this build" and `profile stop` has no `open_at`. Control-socket, environment and dedicated-console captures print the local path; `horizon-ctl profile open|share FILE` and `horizon-perf open|share FILE` do the same from outside. A server capture a Horizon client asks for arrives in the client's `reports/` and gets the same buttons; a Java client on a Horizon server gets none, and a plain dedicated server (no captures part, by design) prints the file's path in its log. The viewer and upload addresses are `horizon-addresses`' `PERF_VIEWER` and `PERF_CAPTURES` (`HORIZON_PERF_VIEWER`, `HORIZON_PERF_CAPTURES` override them).
- **Retention:** after writing, the game deletes the oldest `profile-*.hzperf` beyond 30 files or 1 GiB in that folder,
  and logs what it deleted. Files that don't match the pattern, for example files the user renamed, are never touched.
  Old `perf-*.json` and `.txt` files are left alone.
- **Caps:** the window is at most 600 s, as today (`report.rs:23`). The timeline stops after 60 s or 256 MiB of
  chunks, whichever comes first, and records `Stop.overhead.timeline_stopped_t` and a warning.

### 3.8 Who writes what

| Field | Dedicated `horizon-report` | Client `profile client` / `/profiler` | Single player, both sides | Remote server via `profile server` | `--benchmark --profile` |
|---|---|---|---|---|---|
| start, history, slow, health, counters, marks, warnings, stop | server | client | both | server (on the server and in the client's file) | client |
| span_blocks, spans | server | client | both | server | client |
| samples | by default where the sampler exists (Linux today); `--no-samples` | by default | both | by default | with `--profile` |
| gpu | — | with `--gpu` (on when F3 pass timing is on) | client | — | yes |
| net | yes | its own bytes | server | server | — |
| world, workers | yes | integrated server only | server | server | — |
| timeline | `horizon-trace` | `--timeline`, `trace` | both | `--timeline` | — |
| bench | — | — | — | — | yes |

`horizon-report` samples by default. Its measured cost is about 0.05% of the tick thread plus 0.13% of a core for the
writer (measured during the sampler work). `--no-samples` turns it off.

## 4. Capturing, permissions and privacy

### 4.1 Triggers (in the game; they only start and stop the writer)

```
horizon-ctl profile [server|client] start [--seconds S] [--hz N] [--over MS] [--threads main|all]
                                          [--wall] [--gpu[=detail]] [--timeline] [--no-samples]
horizon-ctl profile [server|client] stop|status
horizon-ctl profile mark NAME
```

- **No side given:** both sides, as separate sections (`side`) of one capture. In single player the server thread is
  the window's own `serving` Game, so it needs no permission (`game/world/integrated.rs`). On a remote server, §4.2 applies;
  if that is refused, the capture holds the client side and a warning says why.
- **`client`:** the window only. **`server`:** the server only. In single player that is the integrated server
  thread; when connected to a server, it is that server, through §4.2.
- **`stop`** replies with the written path and the web UI's address. **`status`** gives the running sides, elapsed
  time and the local capture file size in `bytes`. An empty file reports `0`. If the file size is unavailable,
  `bytes` is `null` even while `capturing` is true.
- **`/profiler start|stop [client|server]`** in chat runs `profile start` / `profile stop`. **`HORIZON_PROFILE=DIR`** captures the whole run and
  writes it into DIR at exit.
- **`/profiler start [client|server] detailed [SECONDS]`** requests CPU and wall samples on registered threads,
  a span timeline and, for the window, detailed GPU timings. The window lasts 1–60 seconds (default 60).
  Extra instrumentation can affect timings. In single player each side keeps its own main thread and the first
  sampler gets the other available workers. The timeline and heap recorder are process-wide.
  A local writer also saves `profile-….hzperf.summary.json` with its main thread's timing, up to ten root phases
  and five worst frames or ticks. Phase means include units where the phase was absent. Largest spans can
  include child work. The companion stays local and expires with the capture.
  Client slow events and worst frames include `redraw_gap` for complete wall intervals seen during capture.
  Add the previous redraw's remaining work, handler and skipped totals, both outside times and the arriving
  redraw's setup to recover the interval. `outside_pending_ms` is time outside measured callbacks with a redraw
  outstanding. It includes native dispatch, sleep and scheduling. Request latency overlaps these times and
  runs from the first coalesced request to native delivery. Mouse counts are callbacks, so a physical move
  can contribute both a cursor move and raw motion. No coordinates, keys or device identifiers are recorded.
  Local detailed completion reports `summary_saved`. If publication fails, chat warns and the capture is still usable. A remote server sends only the capture.
- **As built:** in single player a bare `profile` writes both sides into the window's file. The server thread
  (`game/world/integrated/capture.rs`) is handed the file's writer, a clone of its sender, and the capture's start as an
  instant, so both sides' `t` count from the same zero; it writes `Start` (kind `INTEGRATED`), its ticks, spans,
  mob costs and `tick` thread samples, and its own `Stop`, and the window finishes the file once both are in. A bare
  `profile start` before a world opens, `HORIZON_PROFILE` and `/profiler` are joined by the server when it comes up (once per
  capture). `profile server start` makes a file of the server thread alone (on a server joined over the network, see §4.2).
  `stop` ends the capture with every side it holds (a `--side` it does not hold is an error), `status` lists
  the sides that run, and `mark` goes to every running side or the one `--side` names. Replies list `sides`, server first; on `start` they are the sides asked for, and `status` and `stop` confirm which wrote. A `mark` reply's `t` is the window's game clock for every side, while the file stores it from the capture's start. With `--threads all`
  the window leaves the tick thread available for the integrated server sampler and the server leaves the render thread
  available for the window. Each side can still record spans if its sampler fails to start.
- **As built:** `crates/horizon-client-perf/src/perf_net.rs` is the wire (a `Request` of `Start` or `Stop`, a `Reply` of
  `Started`, `Finished` or `Refused`, and the client's `Link` state) and `game/interface/perf_remote.rs` the server's half. A request
  is checked where it arrives: the guest must be a Horizon client (brand `horizon`) and at operator level 4, else
  `Denied`; the guest's switches are held to `profile start`'s limits on decode and never carry a file or a GPU switch. A
  `Start` is carried out between two ticks by the server thread (`Target::Own`, trigger `REMOTE`) or by a dedicated
  server's tick loop (`serve_perf_requests`, which maps it to the `horizon-report` capture); a second one while any
  capture runs, the console's or `profile server` included, gets `AlreadyRunning`. Only the guest that started a
  capture may stop it (`NotRunning` otherwise). The server answers `Started` with its `reports/` file and `Finished` once
  the file is whole, whichever way the capture ended (stop, window or shutdown), and logs `Horizon: NAME started a server
  profile (...)` and `Horizon: NAME's server profile saved to PATH`. The client treats a server as Horizon when its brand
  is `horizon`: `horizon:block_registry` is only sent when content mods are loaded, so it would miss ordinary Horizon
  servers. `profile server start|stop` on such a server waits for those answers (10 s for the first); a bare `profile start`
  also sends `Start` and a refusal becomes the warning `SERVER_NOT_HORIZON`, `SERVER_DENIED` or `SERVER_ALREADY_RUNNING` in
  the client's file, and `Started` leaves the mark `server_started`. The server's file follows.
  For tests only, `horizon-ctl lan op NAME LEVEL` sets a connected guest's operator level on a LAN host.
- **As built:** `Finished` carries the size of the server's file, and that many bytes follow as `Chunk` replies of at most
  32 KiB. The server sends a chunk only when one is due, at least 125 ms after the last (never above 256 KiB in any second), and
  only while the guest has at most 64 KiB queued, so gameplay packets go first. The client feeds the chunks to
  `horizon_perf_format::PartMerger`, which inflates the stream and yields whole top-level fields without `format`, unknown fields
  included. A window capture that asked for the server (a bare `profile start`) keeps its writer open from `Started` on and appends
  those fields to its own stream, so its file finishes once the part has arrived. `profile server stop` alone saves the server's gzip
  bytes unchanged as a file of its own in the client's `reports/` (with retention) and replies with that path. A lost connection, a
  bad stream, an error from the server or 30 s without progress ends the transfer: the window's file keeps the whole fields received
  and gets `SERVER_PART_INCOMPLETE` after the client's `Stop` (the cut is only known then), plus a server `Stop` with reason
  `DISCONNECTED` when the part had begun without one, so the whole-file reader still opens it; a file of its own is removed.
- **As built:** `profile client` captures the window only. A client capture without `--seconds` stops at the 600 s window cap with
  `STOP_REASON_WINDOW_CAP`, so `HORIZON_PROFILE` records the first 10 minutes of a run. The client's slow ring takes
  frames over `HORIZON_SPIKES`, else 50 ms. The health gauges (process and machine probes) are read on a thread of their
  own so a frame never waits on `ps`.
- **As built:** `--timeline` on `profile start` and `horizon-report`, `horizon-ctl trace FILE [SECONDS]`,
  `HORIZON_TRACE=FILE` (client once the first hardware probe has finished, server from its first tick) and `horizon-trace [SECONDS]` start a
  timeline-only capture; with FILE it is written exactly there and retention leaves the folder alone. One `timeline`
  chunk per thread per second, `start_us` since the capture began, `thread` a string id of the thread name (threads
  alive together under one name get `#2`, `#3`). The process has one timeline: a second capture asking for it
  records without. A thread keeps at most 262144 spans between two drains (one second); a thread busier than that drops
  the rest silently, so a very dense second can be incomplete. A cap warning carries `[seconds recorded, bytes written]`.
- **Dedicated console:** `horizon-report [SECONDS|stop|status] [--no-samples]` and `horizon-server report` capture the
  server side.
- The `profile` row in `horizon-ctl` stays a trigger; it has no reading subcommands.

### 4.2 Profiling a dedicated or remote server from a client

1. **Is it Horizon?** A Horizon server sends `horizon:block_registry` during configuration
   (`crates/horizon-client/src/lan/conn.rs:1331`), and the client records it (`net.rs:1121`). Without it,
   `profile server` fails with `this server isn't running Horizon` (translation key `horizon.perf.not_horizon`), and
   `profile` with no side captures the client only, with that warning.
2. **Request.** The client sends `Start` options on a Horizon-only custom payload channel, `horizon:perf`.
3. **Permission.** The server requires operator level 4, as vanilla's `/perf` does
   (`net/minecraft/server/commands/PerfCommand.java:38`, `Commands.LEVEL_OWNERS`). A LAN host applies the same rule to
   its guests. A refusal replies `Denied`. As vanilla's `commands.perf.alreadyRunning` does, only one server capture
   runs at a time; a second request gets `AlreadyRunning`.
4. **Log.** The server logs who profiled and when, at start and stop:
   `Horizon: Steve started a server profile (60 s, samples on)` and `Horizon: Steve's server profile saved to
   reports/profile-20261107-143204Z.hzperf`. The capture names each connection's player too (§4.3).
5. **Server copy.** The server writes its side as any server capture, into its own `reports/` (with retention).
6. **Transfer.** At stop, the server sends the finished file's gzip bytes to the admin's client on `horizon:perf` in
   chunks of 32 KiB, rate-limited to 256 KiB/s and lower under bandwidth pressure. Gameplay packets go first, so the
   transfer never delays them.
7. **Merge.** Every top-level field of the server's stream carries `side = SERVER`, and only `format` is singular. So
   the client merges without decoding: it inflates the server's stream and appends those bytes, minus the leading
   `format` field, to its own deflate stream before closing. The client's file stays one gzip stream. For
   `profile server` alone, the client saves the server's bytes unchanged.
8. **Alignment.** The client records a `server_started` mark when the server acknowledges the start, which aligns the
   two sides' `t` to within one round trip.
9. **Failure.** If the client disconnects mid-transfer, its own side is closed with warning `SERVER_PART_INCOMPLETE`.
   The server's copy remains on the server.

#### Resident regions

A player in a resident region can use `/profiler start server` and `/profiler stop server` as usual. The
region forwards the request to the server thread, which owns the recording and checks who can stop it.
The same worker measurements are available in console and integrated-server captures.

When workers complete ticks, `horizon-perf summary` includes a **Region workers** phase table.
The ordinary server table measures the main thread. A unit in the worker table is one completed region
tick across all resident workers. Parallel wall times overlap, so adding them to server MSPT would
overstate tick latency. Each worker tick has its own `region_tick` tree. It includes inbox work, global
state, tasks and references, hooks, streaming, tickets, postprocessing, inbound packets, simulation,
outbound traffic, handoffs, saves, topology and reporting. Nested spans retain the detail of mob spawning
and AI. CPU is measured on the executing thread where supported.

```sh
horizon-perf query spans FILE --side server --thread "Region workers"
horizon-perf query ticks FILE --side server --thread "Region workers" --worst 5
horizon-perf query tick k:42 FILE --side server --thread "Region workers"
```

Worker tick IDs count completions in the capture. They are independent of server tick IDs. Times refer
to the server tick that collected each batch. Use `--timeline` for individual thread timing. The main
thread owns the slow ring. The worker queue is capped at 262,144 spans between drains. If it fills, the
`region_profile.dropped_ticks` counter records skipped ticks. An in-flight tick that crosses a capture
boundary does not enter the next recording.

To exercise the request and read the saved file without a display, run
`python3 tools/server_profile_e2e.py --regions-only --bin-dir target/fast` with the prepared resources
and the Horizon client, bots and perf binaries.

### 4.3 Privacy: what never goes into a capture

This is the same promise as `perf-*.json` (`report.rs:8-9`) and the telemetry rules (`docs/telemetry.md:57`, `:63`),
enforced by construction. Every message is typed, and the only strings from outside our code are registry ids, mod ids
and versions, function and file base names, and `Mark.name`.

| Never | How |
|---|---|
| UUIDs, account ids, skins | `net` names each connection by player name, client brand and view distance, nothing else; `world` counts types only |
| IP addresses, server address, LAN/relay codes, MOTD | not in any message |
| World seed, world name, level folder name | not in any message; `settings` is an allowlist without `level-seed`/`level-name` |
| Entity custom names, sign/book/chat/command text | contexts hold registry ids (entity type, block type), never component data |
| User paths (home, game dir, working dir) | symbol file names are base names only (as the sampler already does, commit `bd412b6d62`); no paths in `Start` |
| Environment variables, command line, host name, MAC, serials | `horizon_options` is an allowlist of Horizon switches with boolean or numeric values |
| Block coordinates | only chunk coordinates |

Memory rows never name a player: `players.*[p31]` is the player with entity id 31, and row names that look like a path,
UUID, IP address or e-mail are written as one `redacted` row, their sum. A snapshot the single-player server thread did
not answer in time for holds `server_part_missing`, and a diff leaves out the rows only the other snapshot has.

Included on purpose: chunk coordinates per dimension, entity and block type names, mod ids and versions. This is spec
H's decision ("they are what a server owner needs to find the lag"). A server side's `net` section holds player names
too: a server owner has to know which connection floods or lags. The web UI's first screen and the summary's footer
say so in one line.

Test: a fixture dedicated server has named players, a seed, a world name, a custom-named mob, a
sign and a connected player's IP. It writes a capture; the test inflates it and asserts that none of those strings
occurs in the bytes, except the players' names, which `net` must hold.

That is two checks. `a_capture_of_a_server_with_names_text_and_a_seed_holds_none_of_them` (in `report.rs`) has no
connected player and is `#[ignore]`d: it needs `HORIZON_TEST_RESOURCES`, so run it with `--ignored`. IP addresses are
covered by `tools/server_perf_e2e.py`, which joins bots named `SteveSecret` from `127.0.0.1` to a fixture server and checks
the capture names them in `net` (build with `cargo build --profile fast -p horizon-game -p horizon-bots -p horizon-perf`, then run
`python3 tools/server_perf_e2e.py --bin-dir target/fast`). It is not in CI yet: run it by hand before merging a change to what a capture holds.

Uploads (§7.3) change nothing in the file: what a shared capture holds is exactly what the local one holds. Sharing is
an explicit action (the UI's Share button, `horizon-perf share`, or `[Share]` and `/profiler share` in game); a capture is never uploaded by stopping it;
the upload server stores the bytes as sent, keeps no account data, logs no capture contents, and drops IPs from its
logs after the rate-limit window.

## 5. The agent report: `horizon-perf summary`

`horizon-perf summary FILE --json` returns the text summary and a `sides` array. Each side includes the live
workload means, metadata, warnings, phase costs, five worst recorded units inside the capture, CPU, waiting
and allocation hotspots, CPU by thread and client GPU data. Query sections retain their units, selection,
warnings and errors. Missing samples can mean the platform or build lacks a sampler. Source files and lines
depend on debug symbols. Waiting includes idle time and does not by itself identify a lock.
`--slow` selects slow phases and samples. The worst units and workload still cover the recording.
`--budget` and `--baseline` apply to the text. Use `diff --calls --json` for machine-readable deltas.


### 5.1 Rules

- **Budget:** 1,500 tokens by default (≈ 6 KB, measured as bytes / 4); `--budget N` raises or lowers it. Sections are
  cut from the bottom of their lists, never mid-row. The last line always survives.
- **Order:** what an agent needs first.
  1. One header: what, where, how long, build.
  2. Health verdict.
  3. Where the tick goes (spans).
  4. Hot functions.
  5. Splits by context.
  6. Worst ticks.
  7. One line each for net, memory, GPU and world.
  8. Warnings and measured cost.
  9. `next:`, the exact drill-down commands.

  A capture with both sides gives each side its own header, health and spans, server first.
- **Units:** every column header names its unit: ms/tick on servers, ms/frame on clients. "ms/tick" from samples is
  samples × period ÷ ticks in the selection, so on a fully busy tick thread the CPU column sums to about the MSPT.
- **Ids:** every row ends in a stable id in brackets, which every `query` accepts.
- **Baseline:** with `--baseline B.hzperf`, numeric rows gain `Δ` and a verdict word from §6.6: `slower`, `faster`,
  `~` (within noise, or negligible), or `?` (too few blocks). Rows absent from one side say `new` or `gone`.

### 5.2 Stable ids

An id is `<kind>:<key>`. The same thing gets the same id in every capture whose build has the same function names. Ids
carry no side: `--side` selects it, so an id from a server-only capture works on a both-sides capture.

| Kind | Key | Example |
|---|---|---|
| `s` span | its name | `s:tick_lan` |
| `f` function | 8 lowercase base32 characters of FNV-1a 64 over the normalized name | `f:2n7xq4ka` |
| `p` call path | the same hash over the thread name and normalized frames, root to node | `p:k3m0d9tr` |
| `e` entity type, `b` block type, `d` dimension, `t` thread | registry or thread name | `e:zombie`, `b:hopper`, `d:the_nether`, `t:tick` |
| `c` chunk | `dimension/x,z` | `c:overworld/12,-4` |
| `k` tick or frame | its counter | `k:48812` |
| `g` GPU pass, `n` player, `m` memory row, `h` health field, `x` counter | name / join index / flattened path / field / name and labels | `g:terrain`, `n:p17`, `m:heap_by_tag_mb[chunk columns]`, `h:mspt_p95`, `x:streaming.cap{kind=light}` |

Normalization rules are the ones `inclusive.py` and `s1_children.py` needed:

- closures `{closure#N}` become `{closure}`;
- generic arguments are removed;
- `<X as Trait>::f` becomes `X::f`.

The short display name is the last two path segments (`Game::tick_blocks`); the full name is in the JSON. With 8
characters (40 bits), the probability of a collision among 20,000 functions is about 2×10⁻⁴. If two functions in one
capture collide anyway, the later one in table order gets `~2` appended.

### 5.3 Example: a 200-bot server

`horizon-perf summary reports/profile-20261107-143204Z.hzperf` (≈ 1,250 tokens):

```
profile-20261107-143204Z.hzperf: dedicated server, 120.0 s, 1152 ticks, Horizon 0.42.1 (1d63e0a5a3) release, Linux x86_64, 24 threads
health  TPS 9.6/20 (1m 9.5, 5m 9.8, 15m 11.2) · MSPT p50 98.7 p95 141.3 p99 188.0 max 312.4 ms · 1152 of 1152 ticks over 50 ms
        CPU 3.1 cores (system 7.9 of 24) · RSS 5.8 GB (+212 MB over the window) · 200 players · 61,842 chunks · 9,310 entities
tick phases            ms/tick  %MSPT  cpu ms  waited
  tick_lan               41.3   39.6   40.0     1.3   [s:tick_lan]
  level_overworld        38.9   37.3   38.6     0.3   [s:level_overworld]
    tick_blocks          14.1   13.5   14.0     0.1   [s:tick_blocks]
    tick_mobs             9.8    9.4    9.8     0.0   [s:tick_mobs]
    streaming             6.2    6.0    5.1     1.1   [s:streaming]
    spawn_natural         3.9    3.7    3.9     0.0   [s:spawn_natural]
  lan_waypoints          12.4   11.9   12.4     0.0   [s:lan_waypoints]
  level_the_nether        2.1    2.0    2.1     0.0   [s:level_the_nether]
hot functions, tick thread, CPU, all ticks    self ms/tick  total ms/tick
  Waypoints::tick_level                          6.10         12.2   [f:2n7xq4ka]
  Hub::track_entities                            3.42         14.8   [f:x0c41mvh]
  PalettedContainer::get                         2.95          2.95  [f:9qe2b7ws]
  ChunkEncoder::bodies_with                      2.61          5.30  [f:m4t8yh2c]
  mi_free                                        1.31          1.31  [f:t5ga8w0n]
  Sim::set_block_limit                           0.95          3.15  [f:vd3k1z8p]
  HashMap<TickTypeId,…>::get                     0.85          0.85  [f:j7r2n5qa]
  Clientbound::encode                            0.81          4.02  [f:c6w9e3fu]
by entity type (sampled ms/tick): zombie 3.1 [e:zombie] · item 2.2 [e:item] · villager 1.4 [e:villager] · skeleton 0.9 [e:skeleton]
by block type: hopper 1.2 [b:hopper] · water 0.8 [b:water] · redstone_wire 0.4 [b:redstone_wire]
by chunk: overworld/12,-4 1.9 [c:overworld/12,-4] · overworld/13,-4 1.1 [c:overworld/13,-4] · the_nether/-3,7 0.6 [c:the_nether/-3,7]
worst ticks: 312.4 ms at 71.4 s (tick_lan 180.2, streaming 61.0) [k:48812] · 288.0 ms at 15.0 s (spawn_natural 120.5) [k:47681]
net     out 38.1 MiB/s, in 1.2 MiB/s · per player out p50 180 p95 240 max 410 KiB/s [n:p17 max]
memory  heap: chunk columns 2104 MB (+96) [m:heap_by_tag_mb[chunk columns]] · lod 410 MB (+0) · entities 220 MB (+31)
workers generate 2.31 cores · light 0.88 · decorate 0.52 · mesh 0.00 (server)
cost    spans 0.61 ms/tick (0.6% of MSPT) · sampler 0.05% of tick thread · writer 0.13% of a core · 0 samples dropped
note    chunk coordinates and entity/block type names are included; the net section holds no player names, marks what was typed; no UUIDs, addresses, seed or world name
next    horizon-perf query callers f:2n7xq4ka · horizon-perf query split s:tick_lan --by thread · horizon-perf query ticks --worst 5
```

With `--baseline reports/profile-20261107-101500Z.hzperf`, the phase table becomes:

```
tick phases            ms/tick    Δ ms   verdict       [id]
  tick_lan               41.3    -12.8   faster        [s:tick_lan]
  level_overworld        38.9     +0.4   ~             [s:level_overworld]
  lan_waypoints          12.4    -14.9   faster        [s:lan_waypoints]
```

The header gains `baseline: profile-20261107-101500Z.hzperf, same build kind, 24 vs 24 blocks of 5 s`.

## 6. Queries: `horizon-perf` subcommands

### 6.1 Command grammar

```
horizon-perf summary [FILE|latest] [--baseline FILE] [--budget TOKENS] [--side S] [--thread T] [--slow|--all] [--json]
horizon-perf query   OP [ARGS] [FILE...] [FILTERS]                     JSON always
horizon-perf diff    A B [--min-ms X] [--json]
horizon-perf list    [DIR]                                             one line per capture
horizon-perf follow  [FILE|latest] [--every S] [--json]                health and slow events as they are written
horizon-perf export  [FILE|latest] --pprof|--folded|--perfetto [--out PATH] [--side S] [--thread T] [--select K] [--slow]
horizon-perf attach  FILE --name NAME --body JSONFILE                  adds an Attachment at the wire level
horizon-perf mcp                                                       §8
```

`FILE` defaults to `latest`: the newest finished `.hzperf` in `--dir DIR`, else in `$HORIZON_HOME/reports`, else in
`./reports`. A bare `benchmarks/*.json` is accepted wherever a capture is.

### 6.2 Operations

| OP | Arguments | Answers | Replaces |
|---|---|---|---|
| `hot` | `--by self\|total`, `--match TEXT` | functions ranked | `inclusive.py`, `h5_perf_top.py` |
| `tree` | `ID` (`p:` or `f:`; merged over its occurrences), `--depth N`, `--min-pct X` | top-down subtree | the viewer's tree |
| `callers` | `ID`, `--depth N` | bottom-up callers of a function, merged across the tree | the viewer's bottom-up view |
| `callees` | `ID`, `--depth N` | children of a function, merged | `s1_children.py` |
| `split` | `ID`, `--by span\|entity\|block\|chunk\|dim\|thread\|state\|slow` | that node's or span's weight split by one context | the viewer's detail panel |
| `group` | `--by span\|entity\|block\|chunk\|dim\|thread` | total sampled weight per context value | group tables, mob costs |
| `frames` | `NAME…` (id, exact short name or `/regex/`) | inclusive and self per name; one column per capture | `s1_breakdown.py`, `s1_table.py`, `s3_table.py` |
| `spans` | `--names a,b`, `--slow` | per span: ms/tick, cpu, waited, seen; one column per capture | `slowticks.py`, `spikes.py`, `s1a_spans.py` |
| `ticks` | `--worst N`, `--over MS` | worst ticks/frames with span trees, from `spans.worst`, `slow_history` and `slow` | worst-ticks lines |
| `tick` | `k:ID` | one tick's span tree, and `hot`: the top 30 functions of the samples in the 1 s blocks overlapping the tick (slow samples only when the tick is slow), with `samples_from`/`samples_to` for the window used; a second's worth, not the tick's own samples | |
| `series` | `FIELD…` (`h:` fields, `span:NAME`, `x:` counters), `--every S` | time series, resampled; `--from` before 0 reaches into `history`; the web UI and MCP can add `stats` (min, mean over the window, median, p95, max, last) to each series | `s3_windows.py`, `s3_counters.py` |
| `world`, `net`, `gpu`, `gpu_frames`, `meta`, `bench`, `marks`, `warnings` | section filters | the section, filtered and ranked | `s3a_table.py`, `s1b_table.py` |
| `memory` | `--diff [LABEL_A LABEL_B]`, `--min-mb X` | a snapshot, or spec D's diff of two (`grew_mb`, `shrank_mb`, `counts`, `only_in_a/b`) | spec D's `memory-diff` |
| `memory_labels` (`memory-labels`) | | every snapshot as `{label, t, side, rows}` in time order | |
| `counters` | | every counter as `{id, name, unit, kind, labels, side, samples}` | |

Filters, common to the sample-based ops:

| Filter | Meaning |
|---|---|
| `--side client\|server` | default `server` when the capture has one, else `client` |
| `--thread T` | thread name; default the side's main thread (`tick` on servers, `render` on clients) |
| `--select cpu\|running\|waiting\|wall\|alloc\|live` | sample kind and state; default `cpu` |
| `--slow` / `--all` | only samples of ticks over the threshold, or every tick (default: all) |
| `--where k=v[,k=v]` | AND of `span`, `entity`, `block`, `chunk`, `dim`; a repeated key is OR (`entity=zombie,entity=husk`) |
| `--from T --to T` | seconds; negative counts from the end (`-60`); `mark:NAME` |
| `--limit N` | rows (default 25) |

An ambiguous name returns an error that lists the candidates with their ids, so an agent can pick one without a second
search.

### 6.3 JSON shapes

These are query replies, not a capture export. Every reply has one envelope:

```json
{"ok": true, "op": "hot",
 "captures": [{"file": "profile-20261107-143204Z.hzperf", "sides": ["server"], "kind": "dedicated", "seconds": 120.0}],
 "selection": {"side": "server", "thread": "tick", "select": "cpu", "slow": false, "where": {}, "from": 0.0, "to": 120.0,
               "ticks": 1152, "samples": 27007},
 "unit": "ms_per_tick", "rows": [], "warnings": []}
```

Row shapes:

| OP | Row |
|---|---|
| `hot` | `{"id": "f:2n7xq4ka", "name": "Waypoints::tick_level", "full": "horizon_client_lib::lan::waypoints::Waypoints::tick_level", "file": "waypoints.rs", "line": 211, "self": 6.10, "total": 12.2, "self_pct": 5.9, "total_pct": 11.7, "samples": 3513}` |
| `tree`, `callers`, `callees` | `{"id": "p:…", "function": "f:…", "name": "…", "total": 1.2, "self": 0.1, "pct": 1.1, "samples": 690, "children": [ … ], "folded": {"rows": 17, "total": 0.08}}` |
| `split`, `group` | `{"by": "entity", "key": "e:zombie", "label": "zombie", "value": 3.1, "pct": 21.0, "samples": 1786}` |
| `frames`, `spans` | `{"id": "s:tick_lan", "name": "tick_lan", "values": [41.3, 54.1], "cpu": [40.0, 52.2], "waited": [1.3, 1.9]}`, one value per capture |
| `ticks` | `{"id": "k:48812", "t": 71.35, "wall_ms": 312.4, "cpu_ms": 290.1, "spans": [["tick", 0, 312.4, 290.1]]}` |
| `series` | `{"field": "h:mspt_p95", "step_s": 30, "t": [0, 30, 60, 90], "values": [130.2, 141.0, 152.3, 140.8]}` |
| `diff` rows | `{"id": "s:tick_lan", "a": 54.1, "b": 41.3, "diff": -12.8, "diff_pct": -23.7, "ci95": [-14.0, -11.6], "confidence": 0.95, "blocks": [24, 24], "verdict": "faster"}` |

Numbers are computed unrounded and printed rounded to 3 significant decimals, as spec A rounds.

### 6.4 Exports

- `--pprof`: the sampler branch's hand-encoded writer, moved to
  `horizon_perf::export`. It carries labels `span`, `entity`, `block`, `chunk`, `dim`, `slow` and `state`, and one
  sample type per kind.
  Samples also carry `side` and `thread` labels, and both sides share one function table.
- All three: `horizon-perf export [FILE|latest] --pprof|--folded|--perfetto [--out PATH] [--side] [--thread] [--select] [--slow]`;
  without `--out` the bytes go to stdout.
- `--folded`: one line per stack (`side;thread;frame;...;frame count`), for `inferno` and old scripts; it counts `--select` (cpu by default), and waiting wall samples end in `[waiting]`.
- `--perfetto`: the Chrome trace JSON of `spans.rs:303-454` (the same `{"ph":"X"}` events and thread-name metadata),
  built from the `timeline` chunks. Both sides become separate processes in the trace.
- The web UI offers the same three, through the same wasm code.

### 6.5 Agent session, worked

Goal: the 200-bot server runs at TPS 9.6. Find what to fix, then check the fix.

1. `horizon-perf summary` gives the report in §5.3. `tick_lan` is 40% of the tick and `lan_waypoints` takes
   12.4 ms/tick; `Waypoints::tick_level` has the most self time.
2. `horizon-perf query callers f:2n7xq4ka --depth 3`:
   ```json
   {"ok": true, "op": "callers", "unit": "ms_per_tick", "rows": [
     {"id": "p:r8d2kq0m", "name": "Game::lan_update_waypoints", "total": 12.2, "pct": 11.7, "samples": 3513,
      "children": [{"id": "p:b1n6zx4e", "name": "Game::tick_lan", "total": 12.2, "pct": 11.7, "samples": 3513,
                    "children": [{"id": "p:h0w3vy7s", "name": "Game::tick_server", "total": 12.2, "samples": 3513}]}]}]}
   ```
3. `horizon-perf query split f:2n7xq4ka --by dim` gives `overworld 11.9`, `the_nether 0.3`. Then
   `horizon-perf query callees f:2n7xq4ka --depth 1` gives `Waypoints::update_or_create 7.4`, `waypoint_team 2.9`,
   `(self) 6.1`. The cost is per player pair, not per dimension.
4. `horizon-perf query series h:players span:lan_waypoints --every 30` shows `lan_waypoints` growing faster than the
   player count: `[3.1, 6.0, 9.8, 12.4]` ms/tick for `[50, 100, 150, 200]` players. That is quadratic, which matches
   spec S1.
5. After the fix, take a new capture under the same load, then run
   `horizon-perf diff reports/profile-20261107-101500Z.hzperf latest --min-ms 0.5`:
   ```
   A profile-20261107-101500Z.hzperf  B profile-20261107-143204Z.hzperf  (24 vs 24 blocks of 5 s, server tick thread, CPU)
   MSPT p50         124.0 → 98.7    -25.3 ms   CI [-28.1, -22.0]  faster
   s:lan_waypoints   27.3 → 12.4    -14.9 ms   CI [-15.6, -14.1]  faster
   s:tick_lan        54.1 → 41.3    -12.8 ms   CI [-14.0, -11.6]  faster
   s:level_overworld 38.5 → 38.9     +0.4 ms   CI [-0.6, +1.3]    ~ within noise
   f:2n7xq4ka        19.8 → 6.1     -13.7 ms   CI [-14.4, -13.0]  faster
   warning: A's MSPT drifts upward over its window (Theil–Sen +0.21 ms/s): bots were still joining
   ```

While the capture in step 5 runs, `horizon-perf follow latest` prints one health line per second, so an agent sees
the load settle before stopping it.

### 6.6 Statistics (`horizon_perf::stats`)

- **Two captures** (two runs, not paired): each capture's window is cut into time blocks of `block_s` (default 5 s;
  at most 32 blocks).
  - **Block values.** Per block, a metric's value is its ms/tick in that block. Samples use the `block` column of
    `weights`; spans use `span_blocks`; health uses the mean of the block's `health` samples.
  - **Effect.** The effect is the two-sample Hodges–Lehmann shift: the median of all `b_j − a_i`.
  - **Confidence interval.** The 95% CI is the exact Mann–Whitney interval for up to 32 + 32 blocks, computed by
    dynamic programming over the U distribution.
  - **Why blocks and medians.** Blocks, not ticks, because neighbouring ticks are correlated. Medians, because tick
    times are heavy-tailed.
- **Verdicts** (spec A's words):
  - `too_few_blocks`: fewer than 6 blocks on a side;
  - `within_noise`: the CI contains 0;
  - `negligible`: |effect| < max(0.05 ms, 2% of A);
  - `slower` or `faster` otherwise.
- **Drift warning:** the Theil–Sen slope of each side's per-block MSPT. If its CI excludes 0 and the slope × window
  exceeds 5% of the median, the result says the window was not steady.
- **Paired designs** (spec A's B A A B blocks in one run): the game computes `Report.ab` with `horizon-bench`'s
  Hodges–Lehmann and exact Wilcoxon code, which must ship for the launcher. `horizon-perf diff` on two benchmark
  reports prints `ab` when present and never recomputes it. Without `ab`, each `Frames` repeat is a block for the
  two-capture statistic.
- Spec B's nightly regression rule (permutation test, MAD history) stays in its own tool. It is a CI policy over a
  history, not a question about two captures.

## 7. The web UI (`horizon-rust/horizon-site`)

### 7.1 What it is and where it lives

- **Location and stack.** The browser UI and upload API live in horizon-rust/horizon-site, the Next.js App Router website behind playhorizon.dev. The UI has its own root layout under `app/perf/`; helpers live under `lib/perf/`, translations under `messages/perf/`, and static assets under `public/perf/`. The routes are `/perf`, `/perf/c/<id>` and `/api/perf/captures`; configuration stays in environment variables. The game's defaults are playhorizon.dev's (`PERF_VIEWER` and `PERF_CAPTURES` in `horizon-addresses`), and `HORIZON_PERF_VIEWER` and `HORIZON_PERF_CAPTURES` point a build elsewhere.
- **The wasm does the computing.** The page loads `horizon_perf.wasm`, the `horizon-perf` library built for
  `wasm32-unknown-unknown` with feature `wasm`, for reading, queries and statistics. The UI only draws, and every
  number it shows comes from a wasm call. So the web UI and the CLI cannot disagree, and no second implementation
  needs shared test vectors (as `bench_stats.py` did for `compare.rs`).
- **The wasm interface** is a C ABI with JSON in and out. It has no `wasm-bindgen` dependency.

  | Export | Does |
  |---|---|
  | `hp_alloc(len) -> ptr`, `hp_free(ptr, len)` | memory for the UI to pass bytes in |
  | `hp_open(ptr, len) -> handle` | decodes a file; returns an error JSON on failure |
  | `hp_query(handle, req_ptr, req_len) -> reply` | the request is the same op and filters as `horizon-perf query`, as JSON; the reply is §6.3's envelope |
  | `hp_summary(handle, req) -> text` | the §5 summary |
  | `hp_diff(a, b, req) -> reply` | the §6.6 statistics |
  | `hp_export(handle, kind) -> bytes` | pprof, folded or Perfetto |
  | `hp_close(handle)` | frees a decoded capture |

  A ~60-line `horizon_perf.js` shipped beside the wasm wraps these, so the UI does not manage wasm memory itself.
  The wasm returns data, ids and warning codes, never English sentences except `summary`. UI strings live in the
  UI's own translation files (`messages/perf/` in the site repository, translation-ready from the start).
- **The build.** `cargo xtask perf-wasm` writes `target/perf-wasm/{horizon_perf.wasm,horizon_perf.js}`. The `perf-wasm` workflow tests the ABI and uploads that bundle. The site imports the matching reader and wrapper with `npm run perf:import -- HORIZON_SOURCE_DIR PERF_WASM_DIR`, records their source revision and checksums, and checks them before every build. Normal site builds need Node only.
- **Local first, upload by choice.** The page opens a `.hzperf` from a file picker or drag and drop and reads it in
  the browser; nothing leaves the machine unless the user presses **Share**, which uploads and pins it through §7.3
  after a one-line notice of what the file holds (§4.3) and returns a link `…/perf/c/<id>`. Opening a link fetches the capture
  from the same API. Compare mode opens two files or two links. The page's CSP allows `connect-src 'self'` only.
- **No HTML from the game.** There is no `profile-*.html`, and no per-report JS or CSS.
### 7.2 Features

These are spark-style features, plus what `perf/sampler-viewer` already had.

| Feature | Data |
|---|---|
| Health bar: TPS 1/5/15 min, MSPT min/median/p95/max, CPU process and system, memory process/physical/swap, disk, allocator counts (in place of GC) | `history`, `health`, `Start` |
| Metadata panel: platform, OS, CPU, uptime, capture duration; tabs for memory, network, flags (build features and Horizon switches), config (`settings`), world, game rules, mods; one tab per side | `Start`, `world`, `net`, `memory` |
| Call tree "all": ms per tick, %, self %, samples; single-child chains collapsed (`a > b > c`, expandable); siblings under 0.05% folded into "N smaller"; lazy rendering of expanded rows only | `tree` (as `perf/sampler-viewer:…/viewer.js:62-117`) |
| Colour by crate: `horizon_world`, `horizon_client*`, `horizon_*`, std/core/alloc, third-party, native mods | `functions.crate` |
| Group by none/thread/span/entity/block/chunk/dimension; selection: all ticks, slow ticks only, wall running, wall waiting, allocations, live bytes; side and thread pickers | `group`, filters |
| Detail panel: the selected node's split by every context (top 10 each) and its merged callers | `split`, `callers` |
| Search (highlight, auto-open), focus a node, collapse all, auto-open the hottest path | `tree`, `hot` |
| Flat view: top 250 functions, top-down or bottom-up, sorted by total or self | `hot` |
| Mods view: the profile split by mod, from `functions.crate` mapped through `Start.mods[].crate` | `group --by mod` |
| Merge mode: when on, identical functions merge regardless of caller path; wrapper frames (`spans::time`, `FnOnce::call_once` and others in a `known.rs` table) are hidden | `tree --merge` |
| Info points: tooltips on well-known frames and spans (`tick_blocks`, `tick_lan`, `streaming`…), keyed by stable id | the UI's translations, keyed `s:`/`f:` ids |
| Flame graph (canvas) for the current selection | `tree` |
| Ticks tab: tick-time histogram, worst ticks; clicking one shows its span tree | `ticks`, `tick` |
| GPU, Network, World, Bench and Marks tabs | their queries |
| Compare: two files; every view shows Δ and the §6.6 verdict colour | `hp_diff` |
| Copy id: every row copies its stable id, so a human can hand an agent `f:2n7xq4ka` | §5.2 |
| Export: pprof, folded, Perfetto | `hp_export` |
| Short names, with the full name on hover | `hot.full` |

### 7.3 Upload API (Next.js route handlers)

Same conventions as the site's API: JSON replies, `cache-control: no-store` on every JSON reply, errors as
`{"error": {"code": "...", "message": "..."}}` with a matching status. Paths are relative to the app.

| Method and path | Request | Reply |
|---|---|---|
| `POST /api/perf/captures` | body: the raw `.hzperf` bytes, `content-type: application/vnd.horizon.perf` (or `application/octet-stream`);  | `201 {"id": "k3m0d9tr2q", "url": "https://…/perf/c/k3m0d9tr2q", "delete_token": "…", "shared": false, "expires_utc": "<upload + 1 h>", "bytes": 182311, "summary": {"kind": "dedicated", "seconds": 120.0, "version": "0.42.1"}}` |
| `GET /api/perf/captures/{id}` | | the raw bytes, `content-type: application/vnd.horizon.perf`, `cache-control: public, max-age=31536000, immutable` (a capture never changes) |
| `GET /api/perf/captures/{id}/meta` | | `200 {"id", "bytes", "created_utc", "expires_utc", "summary"}`, `no-store` |
| `POST /api/perf/captures/{id}/share` | header `authorization: Bearer <delete_token>` | `200 {"id", "url", "shared": true, "expires_utc"}`: pins the capture (§ retention) |
| `DELETE /api/perf/captures/{id}` | header `authorization: Bearer <delete_token>` | `204` |

- **Validation on upload:** the server decodes the capture with the same wasm/`horizon-perf` reader (built for the
  server's runtime) and refuses anything that is not a valid `.hzperf` (`415 invalid_capture`), a newer major format
  (`422 unsupported_format`) or over the size cap (`413 too_large`, default 64 MiB). It stores the bytes as uploaded,
  never re-encoded.
- **Ids:** 10 random base32 characters; links are unguessable, not listed anywhere.
- **Storage:** an S3-compatible bucket, configured through the `PERF_S3_*` environment variables.
- **Retention, two states:** every upload starts **temporary** and is deleted 1 hour after upload (enough to open it
  in the UI from another machine or hand it to an agent). `POST …/share` pins it as **shared**: it then lives 30 days
  (`PERF_SHARED_DAYS`) or until deleted with the token. A sweep runs every 5 minutes. When the bucket is above
  90 % of its size (`PERF_S3_*`), new uploads get `507 storage_full`; shared captures are never evicted early.
- **Abuse limits:** per-IP rate limit (default 20 uploads an hour), size cap, no executable content served (the bytes
  are only ever served with the capture content type).
- **The CLI:** `horizon-perf share FILE` uploads and pins (posts to `PERF_UPLOAD_URL`, else `HORIZON_PERF_CAPTURES`, else the address list's) and
  prints the link and delete token; `horizon-perf upload FILE` makes a 1-hour temporary upload; `horizon-perf summary|query|diff` accept a share link wherever they accept a file.
- **The game:** nothing uploads by itself. `[Share]` or `/profiler share [id]` uploads the capture in the background and prints a clickable `/perf/c/<id>` link in chat; a failure keeps the file and offers `/profiler share` to retry. An adjacent `.hzperf.share.json` receipt stores the endpoint and owner/delete token (mode 0600 on Unix), so a retry after a failed share pin reuses the upload; when the server no longer has that upload (404 or 410 on the pin) the capture is uploaded again and the receipt replaced. Control-socket, environment and dedicated report captures remain local unless explicitly shared through the CLI. Do not share the owner receipt.

## 8. `horizon-perf mcp`

`horizon-perf mcp` is an MCP server on stdio, in the dev tool, registered by a developer or agent with for example
`claude mcp add horizon-perf -- horizon-perf mcp`. It is a small JSON-RPC loop of its own, in the style of
`crates/horizon-server/src/mcp.rs`, without depending on that crate. Each tool calls the same library function as the
CLI subcommand of the same name, so CLI and MCP replies are identical.

| Tool | Params | Returns |
|---|---|---|
| `perf_summary` | `file`, `baseline`, `budget`, `side`, `thread`, `slow` | the summary text (it has no structured form, so there is no `json` flag) |
| `perf_query` | `op`, `args`, `files`, `filters` | §6.3's envelope |
| `perf_diff` | `a`, `b`, `min_ms`, `side`, `thread`, `limit` | `{text, reply}`: the text table and the rows `diff --json` prints |
| `perf_list` | `dir` | captures with time, sides, kind, seconds, size |
| `perf_follow` | `file`, `cursor` | `{events, cursor, done}`: every `follow --json` event (health samples unthrottled) written since `cursor`, the next cursor, and `done: true` once every side has its `Stop` |

The tools open only files ending in `.hzperf`; `perf_diff` also takes benchmark-report `.json`. Anything else is refused whatever it holds. A `perf_follow` cursor is the number of top-level fields already read; each call re-reads the file, so no state outlives it.

What leaves the game: there are no `profile-summary`, `-query`, `-diff`, `-list` or `-export` rows in `horizon-ctl`
(`crates/horizon-ctl/src/commands.rs:314-617`). There are no such tools in `horizon-server mcp`
(`crates/horizon-server/src/mcp.rs:32-207`), and no `game_profile_*` tools in the launcher's MCP
(`launcher/src/game_tools.rs:1-4`). An agent drives the game with `horizon-ctl profile …`, as with every other
`horizon-ctl` command, and reads the result with `horizon-perf`.

## 10. Overhead budgets

The summary's `cost` line uses the estimates in `Stop.overhead`. These do not include the full cost of
recording a client frame. To measure that path separately, run
`cargo run --profile fast -p horizon-client-perf --example client_recording_bench`.

The benchmark reports median wall nanoseconds per frame across nine runs after warmup. Compare always-on
health recording with a capture of the same frames, then with a capture that also copies and aggregates three
pre-timed spans per frame. Each run feeds 60 seconds at 60 fps without sleeping, including the once-a-second
gauge updates through `ServerPerf::tick`. Timing excludes capture setup, shutdown and readback. It includes
queueing work for background threads, but does not measure their CPU time. No rendering, sampling, slow frames,
GPU queries or timeline recording are involved. These synthetic costs cannot establish a live frame-rate change.

| Producer | When on | Budget | Known measurement |
|---|---|---|---|
| Health recorder and slow ring | always, in memory | < 0.05% of the tick/render thread; one `/proc` read per second off-thread | status.rs and the supervisor already sample at this rate |
| Spans aggregate | during a capture; always on dedicated servers (it feeds the slow ring) | ≤ 1% of MSPT | "usually well under 1%" (`docs/hosting.md`), calibrated per machine (`report.rs:282-293`) |
| CPU samples, 250 Hz | during a capture | < 1% of the sampled thread; writer < 0.5% of a core | ~0.05% + 0.13% of a core (measured during the sampler work) |
| Wall samples | `--wall` | < 1% of the sampled thread | same handler |
| Heap samples (`alloc`, `live`) | with the CPU samples, one session per process; every 512 KiB on average (`HORIZON_HEAP_SAMPLE_KIB`, 0 turns it off) | < 3% of MSPT; off: one relaxed load per alloc and per free | 200 walking bots: 1.2% of the tick thread's CPU, most of it `.eh_frame` unwinding (~40-70 µs a sample without frame pointers); captures +22-35%. Off: within the margin of error |
| Context stores | always (plain stores) | < 2 ns each | within the margin of error |
| Alloc counters | `alloc-count` builds | +1-2 ns per allocation | `docs/memory.md` on `perf/alloc-count` |
| Counters | always | one relaxed atomic per `add` | |
| Mob cost timing | during a capture | 1 tick in 4, two clock reads per mob | `tick_profile.rs:4-5`, `:16` |
| GPU pass timing | `--gpu` | ≤ 0.1 ms GPU per frame; never a CPU wait | async readback (`pack_timing.rs:16-20`) |
| GPU detail | `--gpu=detail` | half the timed frames, plus one calibration wait at enable | C's alternation (`perf/gpu-pass-detail-output:…/pack_timing.rs:342-353`, `:767`) |
| Timeline | `--timeline` | ≤ 3% while on; capped at 60 s | global mutex per span (`spans.rs:335`, `:363`) |
| Memory snapshots | during a capture | < 2 ms every 10 s, on the thread that answers `memory` | |
| Writer: encode, deflate, sync flush per field | during a capture | off the game threads; never blocks a tick; < 0.5% of a core | sync flush costs a few bytes per field |
| Symbolization | at stop | off the game threads | already on the "horizon-profile-report" thread |
| Remote transfer | after stop | ≤ 256 KiB/s, behind gameplay packets | |

## Capture-wide timing lows

`SpanSummary.timing` optionally records the unit count and average duration of the slowest 1% and 0.1% of all captured frames or ticks. Each tail contains `ceil(count / 100)` or `ceil(count / 1000)` units. These are tail means, not p99 or p99.9 thresholds. The recorder retains up to one million f32 durations per active side (about 4 MiB), sorts once at capture completion, and writes only the summary. Invalid durations or exceeding that bound omit the timing summary instead of silently using a partial sample.

`horizon-perf query meta` and the shared WASM reader expose `timing.count`, `slowest_1pct_ms`, `slowest_01pct_ms`, `low_1pct`, and `low_01pct`. FPS lows are `1000 / tail_mean_ms`. Tick lows are work-based TPS capacity, `min(20, 1000 / tail_mean_ms)`, and exclude scheduling delays. The website shows both lows and both tail durations, with the captured count and rounding rule. Old captures remain readable and have no timing lows; the reader never reconstructs them from health percentiles, coarse buckets, or the small worst-unit list. Benchmarks already store both FPS lows and the website exposes both.
