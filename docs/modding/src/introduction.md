# Modding Horizon

<p class="lede">Horizon is Minecraft: Java Edition 26.4.1 rewritten in Rust. This book shows you how to build mods
for it — from data-only blocks and items to Rust code that hooks directly into the game.</p>

![A Horizon mod is one .hmod package. Its horizon-mod.toml manifest, assets/ and data/ are read by every
game. A content mod stops there; a code mod adds a Rust crate, built either natively by the launcher or to
mod.wasm for the game's sandbox.](images/mod-kinds.svg)

## Three kinds of mod, one package

Every Horizon mod ships as a single `.hmod` archive containing a `horizon-mod.toml` manifest, `assets/` and
`data/` folders, and, for code mods, either a Rust crate or a compiled `mod.wasm` binary.

| Kind | What it holds | How it runs |
| --- | --- | --- |
| **Content mod** | `assets/` and `data/`: blocks, items, recipes, loot, tags, models, textures, world generation | The game reads it at start-up. No code or compiler required. |
| **Native mod** | A Rust crate using `horizon-mod-api`, beside its content | The launcher compiles it on your machine against the exact game build. Full speed, full trust. |
| **WebAssembly mod** | `mod.wasm`, compiled from the same Rust source | The game runs it in a sandbox with time and memory limits. No compiler needed on the player's machine. |

Native and WebAssembly mods target the same API, `mod_api` (the `horizon-mod-api` crate), sharing core hooks,
Parts, capabilities, attachments, and `[dependencies]`. A WebAssembly mod runs in the game's sandbox (not a
browser) and receives only the host capabilities the game grants; unlike a native mod, it does not have
[system clipboard access](how-to/client/camera-and-collision-reads.md).

## Where to start

<div class="cards">

[**Install and play with mods**](start/installing.md)
Where mods live, how to enable them, and what the Mods screen shows.

[**Make a content mod**](start/first-content-mod.md)
Add a new block with its item, model, recipe, and loot in a few files.

[**Make a native mod**](start/first-mod.md)
Write a Rust mod that answers a hook, built and launched by the Horizon launcher.

[**Make a WebAssembly mod**](start/first-wasm-mod.md)
Compile the same Rust source to `mod.wasm` and run it inside the game's sandbox.

[**Follow the guided lessons**](tutorials/index.md)
Fourteen step-by-step lessons that take you from setup to a published mod.

</div>

## How this book is organised

- **Getting started** takes you from a fresh setup to a working mod.
- **Tutorials** walks through fourteen guided lessons, from your first block to publishing.
- **Concepts** explains how the system fits together: hooks and the `Host`, Parts, capabilities, attachments,
  transactions, and the native routes into engine code.
- **How-to** guides solve one concrete task each, grouped by the part of the game you are changing.
- **Reference** documents the manifest, package, and registry formats, and links the
  [API reference](reference/api.md) covering every hook, event, and `Host` method.

Start from the official mod template at <https://github.com/horizon-rust/horizon-mod-template>, or inspect a
complete machine example at <https://github.com/arismoko/horizon-machine-sample>.
Coding agents can start from [`llms.txt`](llms.txt); to port a Java mod, use the
[porting skill](https://github.com/horizon-rust/horizon/tree/main/.claude/skills/port-mod-to-horizon).
