# Your first native mod

A native mod is a Rust crate that implements hooks from the mod API. `cargo horizon-mod` compiles it on your machine
against the exact Horizon build it pins, then runs that build with your mod loaded. In this page you
make a mod that greets every player who joins.

With Rust 1.95 or newer, [install the mod tool from Git](first-content-mod.md#1-install-the-mod-tool).
If you already have a Horizon checkout, you can instead install from its root:

```sh
cargo install --locked --path crates/cargo-horizon-mod
```

You don't need the launcher. Make the mod outside the Horizon checkout. Choose a build with
[SDK](../reference/sdk.md) files for your platform. The compiler must match that SDK: if the tool
reports a Rust version mismatch, run `rustup toolchain install VERSION` with the version it requests.

## 1. Make the project

```sh
cargo horizon-mod new greeter --template native
cd greeter
```

By default `new` pins the current Nightly. If it reports that Nightly has no SDK, choose a
[signed SDK release](../reference/sdk/01-release.md) with client files for your platform.
Run `cargo horizon-mod new greeter --template native --horizon BUILD` instead, replacing `BUILD`
with the full commit after `sdk-` in the release tag.

The tool writes a flat project and fetches the pinned SDK:

```text
greeter/
├── horizon-mod.toml     # the manifest; [native] pins the exact Horizon build
├── Cargo.toml           # depends on horizon-mod-api in .horizon/sdk/, never on the game
├── src/lib.rs           # the hooks
├── assets/
├── data/
└── .horizon/sdk/        # the pinned SDK: fetched by the tool, never committed or packed
```

After cloning a mod, run `cargo horizon-mod build` before opening the project in an editor to restore
`.horizon/sdk/`.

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
```

`build` packs the source into `target/horizon-mod/greeter.hmod`, then fetches the pinned SDK's compiled
client files into your user cache and compiles a local library. Share the `.hmod`, not the library.
The [player's launcher](../how-to/native-mods/04-what-the-launcher-does.md) builds the source for their instance.

To play, you also need prepared game resources. `run` doesn't prepare them. If you haven't already,
[run `horizon-prepare` from a matching checkout](https://github.com/horizon-rust/horizon/blob/main/docs/native-client.md#run-from-a-checkout)
with your own copy of Minecraft: Java Edition. Back in the mod project, replace `/path/to/resources`
with the absolute path to the output folder containing `horizon-resources.json`:

```sh
cargo horizon-mod run -- --resources /path/to/resources
```

`run` compiles the library and starts the client in a scratch game folder. If the client reports
`inconsistent code declaration` for the staged mod, it requires source files that `run` hasn't copied.
Use a [launcher instance build](../how-to/native-mods/04-what-the-launcher-does.md) from your mod
folder instead. Preparing the resources again won't fix that error.

Join a world; the greeting appears in chat. After an edit, repeat `run` to try the change or `build`
to repack the `.hmod`.

Both commands save compiler output in `target/horizon-mod/native/<commit>/build.log`, where `<commit>`
is the first 12 characters of the pinned Horizon commit. For failures before compilation, read the
terminal output instead.

## Next

- [Writing hooks](writing-hooks.md): the crate root, the hook factory, events and hosts.
- [Hooks and the Host](../concepts/hooks-and-the-host.md) and [Parts](../concepts/parts.md): how a mod reaches
  the game.
- [Your first WebAssembly mod](first-wasm-mod.md): the same code, sandboxed.
- [Native mods: building and shipping](../how-to/native-mods.md): what the launcher does, trust, multiplayer and
  servers.
