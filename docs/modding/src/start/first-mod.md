# Your first native mod

Make a mod that greets each player in chat when they join. You can try it in a launcher instance
or let `cargo horizon-mod` start a scratch game. Both routes build straight from your mod folder.

[Install and check the mod tool](../tutorials/01-setup.md#1-install-the-tool).
Use the source instructions unless a separate tool release has a prebuilt archive for your platform.

Make the mod outside the Horizon checkout. Choose a build with
[client SDK files for your platform](../reference/sdk/06-hosts.md). The compiler must match that SDK.
If the tool reports a Rust version mismatch, run `rustup toolchain install VERSION` with the version it requests.

## 1. Make the project

You can also start from the official [mod template](https://github.com/horizon-rust/horizon-mod-template),
which includes a native and WebAssembly example. To scaffold this lesson with the tool:

```sh
cargo horizon-mod new greeter --template native
cd greeter
```

By default `new` pins the current Nightly. If it reports that Nightly has no SDK, choose a
[signed SDK release](../reference/sdk/01-release.md) with client files for your platform.
Run `cargo horizon-mod new greeter --template native --horizon BUILD` instead, replacing `BUILD`
with the full commit after `sdk-` in the release tag.

The tool fills in `game`, `horizon` and `mixins` from the same build and fetches its SDK.

```text
greeter/
├── horizon-mod.toml     # the manifest; [native] pins the exact Horizon build
├── Cargo.toml           # depends on horizon-mod-api in .horizon/sdk/, never on the game
├── src/lib.rs           # the hooks
├── assets/greeter/lang/en_us.json   # the greeting in English
├── data/
└── .horizon/sdk/        # the pinned SDK: fetched by the tool, never committed or packed
```

If you cloned a mod, run `cargo horizon-mod check` once to restore `.horizon/sdk/` for your editor.

## 2. Read the hook

`src/lib.rs` implements one method of `mod_api::Hooks`.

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

Try your first edit in `assets/greeter/lang/en_us.json`. Set `message.greeter.greeting` to
`"Welcome, %s!"`. The client fills in `%s` with the player's name. When the client lacks that
key, it can use the template the server sent with the message.

## 3. Build and play

Run `cargo horizon-mod check` in `greeter/` to check the package and compile for your computer and
wasm32. The tool may install the wasm32 target through rustup. Then choose one way to play.

**With the launcher.** Use a test instance on the build you chose. Replace `NAME` with its name.
Native code runs with your rights. Only approve sources and dependencies you trust.

```sh
horizon-launcher native-build . --instance NAME --trust-native-code
```

The dot selects your project as the native mod set for this build. Leave it out to rebuild the
instance’s enabled native mods. Leave out `--instance NAME` to target the selected instance.
The launcher selects the new build for that instance. Press **Play**. You can repeat the command
after edits without copying an archive or editing `horizon-mods.txt`. Use the launcher for
[mixins](../concepts/native-route.md#building) too.

**Without the launcher.** For the starter, use your own prepared Minecraft: Java Edition resources.
[Run `horizon-prepare` from a matching checkout](https://github.com/horizon-rust/horizon/blob/main/docs/native-client.md#run-from-a-checkout)
if needed. From `greeter/`, give the absolute path to the folder containing `horizon-resources.json`.

```sh
cargo horizon-mod run -- --resources /path/to/resources
```

This compiles the mod and starts the SDK client in a scratch game folder. Repeat after edits.
On either route, join a world to see the greeting.

## 4. Share or update the mod

```sh
cargo horizon-mod build
cargo horizon-mod check target/horizon-mod/greeter.hmod
```

`build` packs the source and assets, leaves out `target/` and `.horizon/`, then compiles a local
library. The second command runs the registry's package checks. Share `greeter.hmod`. The
[player's launcher](../how-to/native-mods/04-what-the-launcher-does.md) compiles it for their instance.
The mod tool writes compiler output to `target/horizon-mod/native/<commit>/build.log` for both
`build` and `run`, using the first 12 characters of the pinned commit.

Before a new Nightly, run `cargo horizon-mod fits --build BUILD` for the target build. To move your
source to that build, follow [Rebuild native mods](../how-to/native-mods/06-rebuilds.md#when-a-pinned-sdk-no-longer-builds).

## Pick the installation side

`side` in `horizon-mod.toml` selects where to install the mod. A single-player world runs its own
server inside the client. Each [hook](writing-hooks.md) still runs on its declared side.

| `side` | Try next |
|---|---|
| `"client"` | [Register a key binding](../how-to/native-mods/13-runtime-packages-and-identity.md) and [draw on the HUD](../how-to/client/hud-drawing.md). |
| `"server"` | Add a dedicated server [command with a permission check](../how-to/entities/server-commands.md). |
| `"both"` | Keep the starter on both installations. Add [settings](../how-to/mod-settings.md#settings) or [spawn an entity on a server tick](../how-to/world/spawning.md#spawning-from-a-level). |

For a command that creates or removes a [fake player](../how-to/entities/fake-players.md), queue the
request and handle it once in `server_tick`. During another player's turn `fake_player` can return
`None` and `remove_fake` can return `false`. Check the result before reporting success.

## Next

- [Writing hooks](writing-hooks.md): the crate root, the hook factory, events and hosts.
- [Hooks and the Host](../concepts/hooks-and-the-host.md) and [Parts](../concepts/parts.md): how a mod reaches
  the game.
- [Your first WebAssembly mod](first-wasm-mod.md): the same code, sandboxed.
- [Native mods: building and shipping](../how-to/native-mods.md): what the launcher does, trust, multiplayer and
  servers.
