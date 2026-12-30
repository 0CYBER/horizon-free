# Horizon documentation

To play, use [the launcher](../launcher/README.md); the project site is [playhorizon.dev](https://playhorizon.dev). These pages are for developers, modders, and server operators. See [Contributing](../CONTRIBUTING.md) to report bugs, suggest changes, or pick a task.

## Start Here & Workflow

- [AGENTS.md](../AGENTS.md) and [Architecture](architecture.md): crate layout, `Game` organisation, and which harness checks each area.
- [Build from source](native-client.md#run-from-a-checkout): prepare resources from your own copy of Minecraft 26.4.1 and run with `cargo run`.
- [Preparing without Java](prepare-without-java.md): `horizon-prepare pack-facts` writes computed tables once and `assemble` combines them with your own client jar and assets on a machine with no JDK.
- [How Horizon is built](how-horizon-is-built.md): who writes Horizon, how changes are checked, and why it is safe to run.
- [Layers](layers.md): the engine, platform, and Horizon dependency boundary, how Horizon crates plug in, and how CI enforces it.
- [Forking](forking.md): the `horizon-extras` feature (cosmetics, Friends, Horizon settings), building without it, and Microsoft sign-in rules for forks.
- [Release flow](release-flow.md): pull request checks, merging, and automatic Nightly releases.
- [Versioning](versioning.md): release numbering from 0.2 (`v0.2.x`, `launcher@0.2.x`, Nightly tags) and upgrades from pre-0.2 installs.
- [Operations](operations.md): running Horizon by hand when no agent is running — merging, releases, offline runners, the mods registry, Kira, the official server, and security.
- [Security](security.md): protecting code, CI, and automatic releases against untrusted input.
- [Scoped source reviews](security-reviews.md): JSON records in `docs/security-reviews/` capturing what a reviewer inspected at a specific commit and file hash.
- [Build times](build-times.md): `tools/build_times.py` for measuring cold and incremental crate builds and critical paths.
- [Tuned release build](tuned-build.md): `tools/tuned_build.py` profile-guided optimisation (PGO) builds and trade-offs.
- [Known issues](known-issues.md): player-facing issues tracked per release and removed as PRs fix them.

## Playing & Client

- [Native client](native-client.md): options, controls, musl Linux installation, dedicated server usage, `horizon-ctl` scripting, packaging, and architecture.
- [Graphics](graphics.md): the graphics settings screen (pages, search, descriptions) and graphics benchmark notes.
- [HDR and render passes](hdr-passes.md): colour and pass requirements so upscaling, AA, frame generation, post effects, and captures preserve HDR.
- [Controllers](controllers.md): PlayStation, Xbox, Nintendo Switch Pro, and Steam Deck controls, analog movement, and the input layer.
- [Extras](extras.md): optional built-in features (dynamic lights, auto-reconnect) and features moved to official mods.
- [PvP & HUD](pvp.md): optional client settings for PvP players (custom crosshair, block outline, hit colour, HUD widgets) and fair-play boundaries.
- [Cosmetics](cosmetics.md): optional Horizon-only cosmetics, emotes, and badges — rules, service protocol, and settings.
- [Play with Friends](play-with-friends.md): invite codes, encrypted tunnels, and the relay for sharing a local world without port forwarding.
- [Narrator](narrator.md): vanilla text-to-speech (`Ctrl+B`), platform voices, `horizon-ctl narration`, and remaining differences from vanilla.
- [Resource packs](resource-packs.md): what a 26.4.1 resource pack can change, whether Horizon honours it, and verification.
- [Realms availability](realms-availability.md): vanilla's Realms check, its five results, caching, and testing consumers.
- [Translations](translations.md): language coverage across ~85 languages and human review of machine-written strings.

**Menus:** every screen follows vanilla (title, world list, create world, multiplayer, options, pause), except Horizon's graphics settings, drawn in the design system's Blocks palette. Horizon's own settings hang off vanilla's Options: **Video Settings...** opens graphics settings and shader packs, **Controls → Controller Settings...** opens controller settings, and **Mods...** and **Horizon Settings...** take the last two slots of the Options grid. The title screen and pause menu Friends buttons open Join a Friend and Play with Friends ([play-with-friends.md](play-with-friends.md)).

## Modding & APIs

- **[Modding Roadmap](design/mod-api/roadmap.md)**: what mod authors can ship today, what is next to unlock flagship mod archetypes, and what comes later.
- **[Horizon Mods Hub](mods.md)**: overview of content, native Rust, and WebAssembly `.hmod` packages, official template, registry, and Java bridge policy.
- **[The Modding Book](modding/src/introduction.md)**: hands-on manual for building, testing, and publishing Horizon mods.
- **[Where the mod API is going](design/mod-api/direction.md)**: architectural principles for hooks, side-typed hosts, Parts, capabilities, and published API stability.
- [Horizon APIs](api/README.md): every external surface (mods, shaders, agent control, servers, launcher, launch, content, data formats), generated references, changelogs, and the [stability and versioning policy](api/stability.md).
- [Native mods](modding/src/how-to/native-mods.md) & [SDK contract notes](native-mods.md): how the launcher builds native mods, prebuilt SDK layout, and runtime contracts.
- [Hook counterparts](https://github.com/horizon-rust/horizon/tree/main/crates/horizon-mod-vocab/src/hooks): NeoForge and Fabric catalog conventions in `horizon-mod-vocab`.
- [Writing the modding book](modding-book.md): Diátaxis structure, preprocessors, prose rules, and wasm fixture checks for contributors to `docs/modding/`.
- [Block pick results](native-block-clone-item.md): how `BlockPart::clone_item_stack` handles creative/middle-click pick results across local and guest paths.
- [Exact-build native dylib probe](native-dylib-probe.md): developer probe checking exact-build dynamic linking against a prebuilt SDK.
- [Shader packs](shaders.md): Horizon's WGSL shader packs — how to author and validate one with `horizon-shader`.
- [Upgrading a 26.2 data pack](datapack-upgrade.md): `horizon-port-pack upgrade-datapack` and how rewrites are verified against vanilla.
- [Modpacks](modpacks.md): porting whole packs (ATM10 and smaller) — import, inventory, carry-over, and verification.
- [Agent control](agent-control.md) & [horizon-ctl commands](horizon-ctl-commands.md): driving the launcher and game over the control socket, CLI, and MCP.

## Dedicated Server

- [Host a server](hosting.md): install `horizon-server`, prepare game files, `server.toml`, commands, server mods, web panel, backups, services, and Docker.
- [For server owners](owners.md): every `server.properties` key mapped to its `server.toml` field.
- [Proxmox VE](proxmox.md): unprivileged LXC setup, importing game files, persistent storage, and backups.
- [A server's levels](server-levels.md): how the dedicated server and single-player server thread tick, save, and travel between dimensions.
- [The anticheat](anticheat.md): built-in server checks (`combat`, `ground`, `timer`, `prediction`), `[anticheat]` settings, violation levels, and writing checks.
- [Mutes and temporary bans](mutes.md): server mods for moderation, legacy data migration, and `chat_guard` filtering.
- [The anti-dupe ledger](antidupe.md): opt-in item identity tracking (`[antidupe]`), `/antidupe`, files, checkpoints, and downgrades.
- [Velocity forwarding](velocity-forwarding.md): player-information exchange behind a Velocity proxy.
- [Pregeneration](pregeneration.md): `/pregen` for generating, lighting, and saving chunks ahead of players.
- [Natural spawning on the parallel tick](parallel-natural-spawning.md): how `HORIZON_PARALLEL_TICK` proposes chunk spawns in parallel and commits serially.
- [Parallel mob tick](mob-islands.md): reach and acceptance requirements for the opt-in `upstream-parallel-mobs` mob-island loop.
- [Survival multiplayer](smp.md): the official server's `smp` native mod (economy, market, auction house, trades, spawn, homes, warps, claims).
- [Hosting a server: design](server.md): `horizon-server` architecture, CLI, web panel, backups, Docker, and bot benchmarks.
- [Browser status experiment](browser-status.md): checking a local server's protocol, ping, and player counts over WSS.

## Parity & Worldgen

- [Parity workflow](parity-workflow.md): `tools/parity.py`, the parity gate, multi-machine runs, and merging ([reading vanilla](parity-workflow.md#reading-vanilla)).
- [Port ledger](port-ledger.md): `tools/port_ledger.py`, mapping vanilla methods to Rust ports in both directions.
- [Shared state dump](shared-state-dump.md): per-tick JSONL state digests from vanilla and Horizon, diffs, and scripted sessions.
- [RNG tape](rng-tape.md): recording vanilla random draws per source per tick and replaying them into Horizon.
- [Paper event parity](paper-parity.md) & [Paper/Bukkit porting ledger](paper-ledger.md): trace comparisons against Paper and mapping Paper/Bukkit services to Horizon native-mod routes.
- [CI runners](ci-runners.md): GitHub vs self-hosted runners, `SELF_HOSTED_CI`, and fork PR execution rules.
- Area notes: [block behaviours and ticking](parity/blocks.md), [section meshing](parity/meshing.md), [redstone tick-by-tick diff](parity/redstone-diff.md), [seed comparison](parity/world-compare.md).
- [Version ports](version-ports.md): detecting, diffing, and porting new Minecraft releases.
- [World generation](world-generation.md): the pipeline from noise to features and per-stage parity harnesses.
- [World height](world-height.md): dimension-type level shapes and taller data-pack worlds.
- [World data](world-data.md): chunk storage, palettes, and region files.

## Performance & Benchmarks

- [Benchmark](benchmark.md): Horizon vs vanilla 26.4.1 on the same machine, world, path, and settings (recorded performance-mod comparison is on 26.3).
- [Benchmark report format](benchmark-report.md): versioned JSON written by game, launcher, and `tools/perf_bench.py`.
- [Server benchmarks](performance/server-benchmarks.md): Horizon's server vs vanilla 26.3, Paper, Fabric + Lithium, and Pumpkin at 0–100 players.
- [Region CPU baseline](performance/region-baseline/README.md): comparing regions off vs on for 0–200 bots, with worker profiles and rerun guidance.
- [Hot-path performance trends](hot-path-trends.md): instruction and allocation counts across tick, commands, chunk saving, and mod dispatch.
- [Memory](memory.md): `horizon-ctl memory`, the `alloc-census` heap census, resident memory tracking, and heap profilers.
- [Performance platform (Spec P)](perf-platform.md): `.hzperf` capture format, `horizon-perf` dev tool, and web viewer design.
- [JFR analysis for Java comparisons](profiling.md): profiling vanilla Java runs with Java Flight Recorder.
- [Opt-in data collection](telemetry.md): consent switches (all off by default) and what stays local.

## Launcher & Platforms

- [Launcher](../launcher/README.md): installing, updating, and starting builds, plus its CLI and MCP server.
- [Launcher commands](launcher-commands.md): `horizon-launcher` subcommands, CLI flags, and `horizon-launcher mcp` tools.
- [Moving launcher data](launcher-data-location.md): relocating launcher data, worlds, and build caches to another drive.
- [The launcher's mod browser](mod-browser.md): searching Modrinth and the Horizon registry with compatibility and checksum checks.
- [Launcher resource preparation](launcher-preparation.md): compiling Java exporter classes into release bundles and verifying assets against `research-lock.json`.
- [Microsoft account sign-in](microsoft-account.md): OAuth device-code sign-in, online-mode servers, and the ownership gate.
- [Nix and NixOS](nix.md): flake packages (server, engine, prepare, client, launcher) and the `services.horizon-server` NixOS module.
- [Windows allocators](windows-allocators.md): mimalloc defaults, optional `windows-segment-heap`, and manifest validation.
- [Windows ARM64](windows-arm64.md): building, cross-compiling, and packaging native `aarch64-pc-windows-msvc` binaries.

## Architecture & Design

- [Design system](design-system.md): shared tokens and UI rules for the launcher, website, and Horizon-only game overlays.
- [HUD kit](ui-kit.md): shared overlay primitives (`Room` and `Plate`) for Horizon's own HUD notices.
- [Linear light for HDR and shader packs](design/hdr-linear-light.md): proposed shader API 0.2 colour contract and frame format for HDR output.
- [The shader API 0.2 frame](design/shader-api-frame.md): proposed stage layout, post chain, tone curve, AA, and room for LabPBR and ray tracing.
- [Live mod reloading](design/mod-hotload.md): loading, enabling, and updating mods from inside the game without a restart.
- [Wasm group faults](design/wasm-group-faults.md): how a wasm dependency group handles traps and interruption budgets.
- [Mod registry v2](design/registry-v2.md): project kinds, metadata, installation locations, and registry rollout.
