# Lesson 1: Set up the mod tool

In this lesson you install `cargo horizon-mod`, the tool that makes, builds, checks and packs Horizon mods,
and you map out the places on your computer where mods live. Every later lesson uses both.

## 1. Install the tool

Use Rust 1.95 or newer with Cargo. **Build from source for now.** There is no separate mod tool
release yet, and the [Nightly and SDK releases](../reference/sdk/01-release.md) don't include it.

Install from Git:

```sh
cargo install --locked --git https://github.com/horizon-rust/horizon cargo-horizon-mod
```

If you have a Horizon checkout on your machine, you can install from its root instead:

```sh
cargo install --locked --path crates/cargo-horizon-mod
```

**Prebuilt option, once released:** If you have [cargo-binstall](https://github.com/cargo-bins/cargo-binstall),
you can skip compilation once a `cargo-horizon-mod-v<version>` release includes an archive for your
platform. For the current tool version, that tag would be `cargo-horizon-mod-v0.1.0`.

```sh
cargo binstall --git https://github.com/horizon-rust/horizon --strategies crate-meta-data cargo-horizon-mod
```

`--git` reads the tool's manifest from the Horizon repository instead of crates.io.
`--strategies crate-meta-data` uses only the download instructions in that manifest. If the matching
release or platform archive is missing, the command won't compile the tool. Use either source install above.

After installing, check that Cargo lists the mod commands, including `new`, `build` and `run`:

```sh
cargo horizon-mod --help
```

## 2. Find your game folder

Install the Horizon launcher and make an instance. Each instance has a **game folder**: the folder that holds
`options.txt`. Open it from the launcher with **Open folder** in the instance's ⋮ menu in the sidebar.

Mods live in and beside that folder:

| Path | What it holds |
| --- | --- |
| `horizon-mods/` | Content mods and WebAssembly mods (`.hmod` files, or folders holding `horizon-mod.toml`) |
| `horizon-native-mods/` | Native mods (`.hmod` files with Rust source), built by the launcher for that instance |
| `horizon-mods.txt` | Which mods are on: a line `mod.<id>:true` per enabled mod |

A fresh install has no mods folder and plays exactly like vanilla 26.4.1. Mods are off until you install and
turn them on. For the full rules see [Installing and using mods](../start/installing.md).

## 3. Pick your mod kind

Horizon mods come in three kinds. One package, one `.hmod` file, can hold content and code together.

| Kind | What it holds | Who runs it | What you need to make it |
| --- | --- | --- | --- |
| **Content mod** | `assets/` and `data/`: blocks, items, recipes, loot, models, textures, world generation | The game reads it at start-up. No code. | The mod tool, JSON files |
| **Native mod** | A Rust crate using the mod API, beside its content | The launcher compiles it on the player's machine against the exact game build it runs with | Rust; no launcher needed to develop |
| **WebAssembly mod** | `mod.wasm`, built from the same Rust source | The game runs it in a sandbox with limits on time and memory | Rust and `rustup` |

Native and WebAssembly mods are written against the same API, `mod_api` (the `horizon-mod-api` crate), with the
same hooks, Parts, attachments and `[dependencies]`.

## Key ideas

- One tool, `cargo horizon-mod`, scaffolds, builds, checks, runs and updates every kind of mod.
- The launcher builds native mods; the game itself loads content and WebAssembly mods.
- Mods are off by default. A line in `horizon-mods.txt`, or the launcher's Mods page, turns one on.

## Next

- [Lesson 2: Make a content mod](02-content-mod.md) — no Rust, a block in a few files.
- [Lesson 3: Make a native mod](03-native-mod.md) — start with code instead.
