# Horizon Modding Roadmap

Horizon is building a first-class, Rust-native modding ecosystem for Minecraft: Java Edition 26.4.1 — one API (`horizon-mod-api`), one package format (`.hmod`), and two execution targets (full-speed native crates and sandboxed WebAssembly modules) from the same source code.

This roadmap explains what mod authors can ship today, what is being built next to unlock flagship mod archetypes, and what comes later as the ecosystem matures. For the architectural rules behind every API decision, see [Where the mod API is going](direction.md). For hands-on documentation of what works on `main` right now, see the [Modding Book](../../modding/src/introduction.md).

---

## Now — Usable Today

Horizon already supports end-to-end modding across content, gameplay, world generation, rendering, UI, and server plugins:

- **Three mod kinds in one `.hmod` package:**
  - **Content mods** (`assets/` + `data/`): custom blocks, items, recipes, loot tables, tags, models, textures, and world generation with zero code.
  - **Native mods** (Rust): compiled against the exact game build for full speed and full access, including mixins when a mod needs a supported source edit.
  - **WebAssembly mods** (`mod.wasm`): compiled from the same `horizon-mod-api` Rust source and run in the game's sandbox with time and memory limits — no compiler needed on the player's machine.
- **Core gameplay & inter-mod architecture:**
  - **Parts** (`BlockPart`, `BlockEntityPart`, `ItemPart`, `EntityPart`, `MenuPart`, plus library-defined Part kinds) attached by registry key or tag.
  - **Capabilities & transactional transfer** (`ITEMS`, `FLUIDS`, `ENERGY`) backed by a single game-owned transaction journal.
  - **Attachments** for persistent, synced data on worlds, chunks, block entities, and entities.
  - **ModHooks & Server Services** for typed cross-mod events, shared server services, and server-side code registries.
  - **Data-pack registries & data maps** (`declare_datapack_registry`, `data_map_types`) with server world-load and reload lifecycle support.
  - **Configs & settings** (`Client`, `Common`, `Server`) with automatic per-world loading and UI integration.
- **World generation & dimensions:** custom dimensions, chunk generators, biome sources, density function types, biome regions, code-declared and data-file biome modifiers, feature/placement types, structure types, and ticket controllers.
- **Client rendering & UI:** custom screens and widgets, HUD layers, F3 debug entries, world-space debug renderers, entity renderers and layers, block-entity and special item model renderers, particle providers, and custom tint/colour resolvers.
- **Discovery & installation:** built-in launcher Mod Browser searching Horizon's registry ([horizon-mods](https://github.com/horizon-rust/horizon-mods)) and Modrinth with SHA-512 verification, plus the official starter repository ([horizon-mod-template](https://github.com/horizon-rust/horizon-mod-template)).

### Being polished right now

- **Prebuilt `cargo-horizon-mod` binaries:** faster first-time mod setup without compiling the CLI tool from source.
- **Launcher mod management ergonomics:** dependency version ranges, compatible build switching when a mod targets an older Nightly, and clean Vanilla ↔ Modded profile separation.
- **Leak-free reloads:** tightening resource, data, and live mod reload lifecycles so long sessions and rapid iteration stay clean.

---

## Next — Unlocking Flagship Mod Archetypes

The next wave of mod API and engine work is organized around the concrete capabilities needed by major mod genres:

### Developer Experience & Iteration
- **Live native mixin hot-reload:** rebuild and reload native mods (including mixin-bearing mods) in a running game without full restarts.
- **Sharper diagnostics:** clearer load-time refusal messages, capability/part conflict reports, and hook tracing.
- **Flagship reference mods:** maintained, real-world mods demonstrating idioms across tech, worldgen, rendering, and server administration.

### Client Prediction & Snappy Gameplay
- **Predicted interactions:** client-side prediction for block, block-entity, and held-item interactions as well as continuous item-use ticks, eliminating rubber-banding on custom tools and machines.
- **Hand-action persistence across screens:** preserving active hand/use state cleanly across menu and screen transitions.

### Worldgen, Structures & Content Completeness
- **Jigsaw assembly in registered structure types:** first-class jigsaw pool assembly hooks for mod-registered structures.
- **Custom raiders & projectile templates:** raid participant registration and data-driven arrow/projectile content templates.

### Physics, Contraptions & "Create-class" Mods
- **Compound oriented entity colliders & rotational sweep CCD:** accurate collision and continuous collision detection for rotating and moving multi-block contraptions ([moving structures design](moving-structures.md)).
- **Open-level rendering in native world views:** rendering live sub-worlds and contraption scenes through the native world-view pipeline.
- **Per-type entity draw distance & culling:** letting large or decorative entities opt into custom render distances and frustum bounds.
- **Custom lead and leash distances:** configurable leash tension, snap distance, and physics for custom entities and contraptions.

### Multiplayer, Servers & Region/Minigame Mods
- **Pre-join server configuration tasks:** custom client-server configuration tasks during the login/configuration phase before a player enters the world.
- **Region protection hooks:** cohesive pre-action veto hooks for claims, plots, and minigame arenas.
- **`session_join` identity proof:** verifiable session-join hooks for custom server authentication and proxy integrations.
- **Paper-parity ergonomics:** closing remaining gaps in the [Paper/Bukkit porting ledger](../../paper-ledger.md) so server operators can migrate plugins cleanly.

---

## Later — Ecosystem & Modpacks

- **SDK SemVer & stability guarantees:** formalizing versioned SDK releases and long-lived stability windows on top of the [API stability policy](../../api/stability.md) and [published-surface rules](direction.md#what-is-published-stays).
- **Full modpack lockfiles & conflict explanations:** reproducible modpack manifests with exact hashes, cross-mod version solving, and human-readable conflict diagnostics in the launcher.
- **Optional Java Mod Bridge (beta):** running unmodified Java mods will only ever be a separate, opt-in download — never installed or enabled by default. Promotion out of beta requires MSPT and RAM benchmarks against the Java client running the same mods ([horizon-rust/horizon#13914](https://github.com/horizon-rust/horizon/issues/13914)).

---

## How Priorities Are Chosen

Horizon's mod API grows from real mods, not speculative checklists:

1. **Driven by real target mods and community PRs:** new hooks, handles, and subsystems are prioritized when a concrete mod (or a contributor porting one) needs them and cannot build them cleanly on the existing surface.
2. **One API, one shape:** every addition follows [Where the mod API is going](direction.md) — NeoForge 26.3+ naming and contracts where a counterpart exists, side-typed `Host` traits, handle-based methods, and plain-data types that work identically on native and WebAssembly targets.
3. **Requesting a hook:** open a GitHub issue titled `mod API: ...` describing the hook or call you need and the mod behaviour it enables, or discuss it in `#modding` on [Discord](https://discord.gg/playhorizon).
