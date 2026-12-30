# Horizon mods

Horizon has its own mod system built around one package format (`.hmod`) and one Rust API (`horizon-mod-api`). A single `.hmod` zip holds a `horizon-mod.toml` manifest, optional `assets/` and `data/` folders (either or both may be omitted), and optionally Rust code or a compiled WebAssembly module.

## Three kinds of mod

| Kind | What it contains | How it runs |
| --- | --- | --- |
| **Content mod** | `assets/` and `data/`: blocks, items, recipes, loot, tags, models, textures, world generation | Read by the game at startup with no code or compiler required. |
| **Native mod** | A Rust crate targeting `horizon-mod-api` beside its content | Compiled by the launcher on the player's machine against the exact game build. Full speed and full access, including mixins. |
| **WebAssembly mod** | `mod.wasm`, compiled from the same `horizon-mod-api` Rust source | Executed in the game's sandbox with time and memory limits. No compiler required on the player's machine. |

Native and WebAssembly mods share the same core hooks, Parts, capabilities, attachments, and `[dependencies]` resolver.

## Where to go next

- **[Modding Book](modding/src/introduction.md)** — the hands-on manual for mod authors: [installing mods](modding/src/start/installing.md), [content mods](modding/src/how-to/content-mods.md), [native mods](modding/src/how-to/native-mods.md), [WebAssembly mods](modding/src/how-to/wasm-mods.md), and [publishing](modding/src/how-to/publish.md).
- **[Modding Roadmap](design/mod-api/roadmap.md)** — what works today, what is next to unlock flagship mod archetypes, and what comes later.
- **[Where the mod API is going](design/mod-api/direction.md)** — the architectural rules for hooks, side-typed hosts, Parts, capabilities, and published API stability.
- **[Official Mod Template](https://github.com/horizon-rust/horizon-mod-template)** — starter repository for new Horizon mods.
- **[Horizon Mod Registry](https://github.com/horizon-rust/horizon-mods)** — community and official mods indexed by the launcher's [Mod Browser](mod-browser.md).
- **[Native mod contract & SDK notes](native-mods.md)** — internal SDK layout and runtime contract details for engine/mod-system contributors.

## Java Mod Bridge policy

Running unmodified Java mods requires a Java bridge, which is only ever a separate, optional download — never installed or enabled by default. The player decides whether to enable it. Promotion out of beta requires MSPT and RAM benchmarks against the Java client running the same mods ([horizon-rust/horizon#13914](https://github.com/horizon-rust/horizon/issues/13914)).
