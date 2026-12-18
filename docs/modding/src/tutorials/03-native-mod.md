# Lesson 3: Make a native mod

A native mod is a Rust crate that implements hooks from the mod API. `cargo horizon-mod` compiles it against the
exact Horizon build it pins, then runs that build with your mod loaded. In this lesson you make a mod that greets
every player who joins.

You need Rust 1.95 or newer and the mod tool from [Lesson 1](01-setup.md). You do not need the launcher. Make the
mod outside any Horizon checkout.

## 1. Make the project

```sh
cargo horizon-mod new greeter --template native
cd greeter
```

`new` pins the current Nightly. If the tool reports that Nightly has no SDK, pick a
[signed SDK release](../reference/sdk/01-release.md) with client files for your platform and pin it instead:
`cargo horizon-mod new greeter --template native --horizon BUILD`, where `BUILD` is the full commit after `sdk-`
in the release tag.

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

After cloning a mod, run `cargo horizon-mod build` before opening it in an editor to restore `.horizon/sdk/`.
`cargo horizon-mod update` moves the pin to a newer Horizon later.

## 2. Read the hook

`src/lib.rs` implements one method of `mod_api::Hooks`:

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

Line by line:

- `use mod_api::{self, Hooks, PlayerLoggedInEvent, ServerHost, Text};` brings in the API crate, the hooks
  trait, the event and host for this hook, and the text type for chat.
- `#[derive(Default)] struct Mod;` is the mod type. The game makes one value of it per mod; `Hooks` methods take
  `&self`.
- `#[mod_api::horizon_mod]` marks the one `impl Hooks` at the crate root. It generates the mod's `hooks()`
  factory and subscribes the mod to exactly the methods written in the block — the game calls your mod only for
  those moments.
- `fn player_logged_in(&self, host: &mut dyn ServerHost, event: &mut PlayerLoggedInEvent<'_>)` is the hook:
  one moment in the game, here "a player joined the server". The `host` is your handle on the game, typed by
  side — a server hook gets a `ServerHost`, a client hook a `ClientHost`, so a call on the wrong side does not
  compile. The `event` carries the moment's data; fields you may change are writable.
- `host.player(event.player)` turns the id the event carries into a handle on that player. Handles come from
  the event; writes go through the host.
- `player.tell(host, Text::literal(line))` sends the greeting to that player's chat.

The full rules of this shape are in [Writing hooks](../start/writing-hooks.md).

## 3. Build it

```sh
cargo horizon-mod build
```

`build` packs the source into `target/horizon-mod/greeter.hmod`, then fetches the pinned SDK's compiled client
files into your user cache and compiles a local library. Share the `.hmod`, not the library: the
[player's launcher](../how-to/native-mods/04-what-the-launcher-does.md) builds the source for their instance.

## 4. Play it

To play, you also need prepared game resources. `run` does not prepare them. If you have a Horizon checkout, run
[`horizon-prepare` from it](https://github.com/horizon-rust/horizon/blob/main/docs/native-client.md#run-from-a-checkout)
with your own copy of Minecraft: Java Edition. Back in the mod project, replace `/path/to/resources` with the
absolute path to the output folder holding `horizon-resources.json`:

```sh
cargo horizon-mod run -- --resources /path/to/resources
```

`run` compiles the library and starts the client in a scratch game folder. Join a world; the greeting appears in
chat. After an edit, repeat `run` to try the change or `build` to repack the `.hmod`.

If the client reports `inconsistent code declaration` for the staged mod, it requires source files that `run`
has not copied: use a launcher instance build from your mod folder instead, as
[What the launcher does](../how-to/native-mods/04-what-the-launcher-does.md) describes. Preparing the resources
again does not fix that error.

Both commands save compiler output in `target/horizon-mod/native/<commit>/build.log`, where `<commit>` is the
first 12 characters of the pinned Horizon commit. For failures before compilation, read the terminal output
instead.

## Key ideas

- A code mod is one crate whose root implements `mod_api::Hooks`, marked with `#[mod_api::horizon_mod]`.
- Each method of `Hooks` is one moment in the game; you implement only the ones you need.
- Hosts are typed by side (`ServerHost`, `ClientHost`); events carry the moment's data.
- `horizon-mod.toml` is the only source of the mod's id and version; the `[native]` table pins the exact Horizon
  build the launcher compiles against.

## Next

- [Lesson 4: Build the same mod for WebAssembly](04-wasm-mod.md) — one source, two targets.
- [Lesson 5: Hooks, events and hosts](05-hooks.md) — write your own hook.
- [Hooks and the Host](../concepts/hooks-and-the-host.md) and [Parts](../concepts/parts.md) — how a mod reaches
  the game.
- [Native mods: building and shipping](../how-to/native-mods.md) — what the launcher does, trust, multiplayer.
