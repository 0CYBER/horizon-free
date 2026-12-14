# Your first native mod

A native mod is a Rust crate that implements hooks from the mod API. `cargo horizon-mod` compiles it on your machine
against the exact Horizon build it pins, then runs that build with your mod loaded. In this page you
make a mod that greets every player who joins.

You need Rust's `cargo` and the `cargo horizon-mod` tool
([as in the content mod tutorial](first-content-mod.md#1-install-the-mod-tool)); no launcher is required for
local development.

## 1. Make the project

```sh
cargo horizon-mod new greeter --template native
cd greeter
```

This writes a flat project, pinned to the build of the current Nightly (or to `--horizon <build>`), and fetches
that build's [SDK](../reference/sdk.md):

```text
greeter/
├── horizon-mod.toml     # the manifest; [native] pins the exact Horizon build
├── Cargo.toml           # depends on horizon-mod-api in .horizon/sdk/, never on the game
├── src/lib.rs           # the hooks
├── assets/
├── data/
└── .horizon/sdk/        # the pinned SDK: fetched by the tool, never committed or packed
```

After a fresh clone, run any `cargo horizon-mod` command once before opening the project in an editor: it fetches
`.horizon/sdk/` again.

`cargo horizon-mod update` moves the pin to a newer Horizon later.

## 2. Read the hook

`src/lib.rs` implements one method of `mod_api::Hooks`:

```rust,ignore
{{#include ../../examples/src/greeter.rs:mod}}
```

- Each method of `Hooks` is one moment in the game. You implement only the ones you need; the game calls
  your mod only for those.
- `#[mod_api::horizon_mod]` marks the one `impl Hooks` at the crate root and subscribes the mod to exactly the
  methods it implements.
- The `host` is your handle on the game. A server hook gets a `ServerHost`, a client hook a `ClientHost`, so a call
  on the wrong side does not compile.
- The `event` carries the moment's data. Values you may change are writable fields of the event.

[Writing hooks](writing-hooks.md) explains these rules in full.

## 3. Build and play

```sh
cargo horizon-mod build
cargo horizon-mod run
```

`cargo horizon-mod build` fetches the pinned build's compiled SDK slices into your user cache (verified against
the signed SDK index), compiles your crate against the prebuilt game, and prints the paths to the built library
and build log.

`cargo horizon-mod run` builds the mod if needed and starts the pinned SDK's `horizon-client` with your mod loaded
in a scratch game folder (pass extra game arguments after `--`, or `--game <path>` to use another client binary).
Join a world; the greeting appears in chat.

After an edit, run `cargo horizon-mod build` or `cargo horizon-mod run` again. When a build fails, the compiler's
output is also saved to the build log printed by `build`.

## Next

- [Writing hooks](writing-hooks.md): the crate root, the hook factory, events and hosts.
- [Hooks and the Host](../concepts/hooks-and-the-host.md) and [Parts](../concepts/parts.md): how a mod reaches
  the game.
- [Your first WebAssembly mod](first-wasm-mod.md): the same code, sandboxed.
- [Native mods: building and shipping](../how-to/native-mods.md): what the launcher does, trust, multiplayer and
  servers.
