# Lesson 4: Build the same mod for WebAssembly

A WebAssembly mod is the same Rust you write for a native mod, built to `mod.wasm` instead. The game runs it in a
sandbox with limits on time and memory, so a player needs no compiler and no trust prompt for native code. In
this lesson you build the greeter from [Lesson 3](03-native-mod.md) as a WebAssembly mod.

You need the mod tool ([Lesson 1](01-setup.md)) and [rustup](https://rustup.rs): the first build installs the
pinned Rust toolchain with `rust-src`.

## 1. Start from the native project

```sh
cargo horizon-mod new greeter --template wasm
cd greeter
```

The wasm template is the native project without the `[native]` table: a mod carries native code or WebAssembly,
never both, and the build writes its own `[wasm]` table. The SDK build the mod is made for is pinned in
`Cargo.toml` instead, under `[package.metadata.horizon] sdk` ([the pin](../reference/sdk/03-in-a-project.md#the-pin)).

Keep the code in `src/lib.rs` as it is:

```rust,ignore
use mod_api::{self, Hooks, PlayerLoggedInEvent, ServerHost, Text};

#[derive(Default)]
struct Mod;

#[mod_api::horizon_mod]
impl Hooks for Mod {
    /// A player joined the server: greet them.
    fn player_logged_in(&self, host: &mut dyn ServerHost, event: &mut PlayerLoggedInEvent<'_>) {
        let line = format!("greeter says hello, {}!", event.name);
        if let Some(player) = host.player(event.player) {
            let _ = player.tell(host, Text::literal(line));
        }
    }
}
```

## 2. Build it

```sh
cargo horizon-mod build --wasm
```

The tool compiles the crate with the pinned toolchain, writes `mod.wasm` beside `horizon-mod.toml`, records it in
a `[wasm]` table, and packs `target/horizon-mod/greeter.hmod`:

```toml
[wasm]
sha512 = "…"                    # mod.wasm's hash, checked when the game loads it
toolchain = "<version> <commit>" # every mod linked together is built by the same one
```

Never write `[wasm]` by hand; rebuild instead.

## 3. Play it

Copy `greeter.hmod` into the game folder's `horizon-mods/` (in the launcher: **Open folder** in the instance's ⋮
menu), and turn it on with a line `mod.greeter:true` in `horizon-mods.txt` beside `options.txt`. The game loads
it at start-up; join a world and the greeting appears. If the game refuses the mod — a wrong layout, a missing
dependency, a limit — the Mods screen shows why in red.

## What differs from native

- Hooks, Parts, attachments, `[dependencies]` and the manifest mean the same on both targets.
- A WebAssembly mod cannot use the [native route](../concepts/native-route.md) (`[native.*]` tables), and an API
  item marked **Not on wasm** in the [API reference](../reference/api.md) is unavailable to it.
- `mod.wasm` must start with `\0asm`, be at most 64 MiB, and match the `sha512` the manifest records; each
  failure refuses the package with its reason.
- Values cross between the game and `mod.wasm` in one shared encoding; your own types cross when they derive
  [`Wire`](../concepts/wire-types.md).
- A wasm mod group gets 1 GiB of memory unless a member declares more with `wasm_memory_mib`.

[WebAssembly mods](../how-to/wasm-mods.md) covers dependencies, memory, limits and the module cache.

## Key ideas

- One Rust source, two targets: native mods carry `[native]` and source; wasm mods carry `mod.wasm` and a
  `[wasm]` table written by the build.
- The game runs `mod.wasm` in a sandbox; the player needs no compiler.
- Wasm mods install like content mods, in `horizon-mods/`.

## Next

- [Lesson 5: Hooks, events and hosts](05-hooks.md) — the shared heart of both targets.
- [Your first WebAssembly mod](../start/first-wasm-mod.md) — the quick version of this lesson.
- [WebAssembly mods](../how-to/wasm-mods.md) — limits and the module cache.
