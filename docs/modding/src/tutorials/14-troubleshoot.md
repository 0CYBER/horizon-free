# Lesson 14: When a mod misbehaves

When a mod refuses to load, misbehaves or crashes, the game says why. This lesson maps the usual symptoms to
their causes and fixes.

## The mod does not load

The **Mods** screen shows each installed mod and its status. A mod that could not load shows the reason in red.
Common reasons and fixes:

| Symptom | Cause and fix |
| --- | --- |
| A manifest error naming a field | `horizon-mod.toml` has an unknown or malformed field. The game names it; fix that field. |
| A package error naming an entry | The zip layout is wrong: a path with `\` or `..`, an executable payload, a duplicate path. Rebuild with `cargo horizon-mod build`, which writes the layout correctly. |
| A missing required dependency, or a version that does not match | The manifest's `[dependencies]` names a mod that is absent or a version that does not satisfy the requirement. Install the dependency or fix the requirement. |
| Two mods claim one namespace | Two content mods own the same namespace. The mod whose file name sorts first loads; the log names the other. Rename your namespace to your own id. |
| A wasm refusal naming a size, hash or layout | `mod.wasm` does not match the manifest's `[wasm]` table. Never write `[wasm]` by hand; rebuild with `cargo horizon-mod build --wasm`. |
| `inconsistent code declaration` | Check the [package layout](../reference/manifest.md#project-and-archive-layout). A native mod needs `[native]` in `horizon-mod.toml`, a root `Cargo.toml` and Rust source under `src/`. |
| Nothing appears in `--benchmark` runs | Benchmarks never load mods. Run a normal game. |

## The mod loads, but its content does not

- The game reads content once, at start-up. After you edit a file, build again, copy the new `.hmod` and
  restart.
- A content mod that adds registry entries or changes world generation, or that carries Java jar layers, also
  waits for a restart: only assets and reloadable data apply at once.
- A mod installed by hand is off until `horizon-mods.txt` has `mod.<id>:true` (or the launcher's Mods page
  enables it).
- On someone else's server, all content waits: the server owns its data.

## The mod stops the game

A native hook panic stops the game. The crash report and server-thread log identify
`in native mod <id>, hook <hook>`, using the `horizon-mod.toml` id; a Part panic adds `, part <type>`. Read the
panic message: a forbidden call in the wrong load phase names the phase, and a call on the wrong host side does
not compile at all.

If your mod's bootstrap cannot complete, fail it cleanly from `Hooks::register`:

```rust,ignore
fn register(&self, _: &mut dyn Registrar, cx: &RegistrationContext) {
    if missing() {
        cx.refuse("needs mymod:base 2 or newer");
        return;
    }
}
```

`refuse` applies only to the calling mod: its declarations are discarded and the reason shows on the Mods
screen. A problem that should not stop the mod is a warning instead: `cx.warn("mymod.warn.no_jei", &["jei"])`
keeps the mod loading and shows the first warning under its row. See
[Registration and diagnostics](../concepts/registration-and-diagnostics.md).

## Compile problems

- `cannot find function hooks` — the `#[mod_api::horizon_mod]` impl is not at the crate root. Move it.
- A Rust version mismatch — the tool requests the version it needs: run `rustup toolchain install VERSION` with
  the version it reports.
- `E_SDK_SOURCE` — `Cargo.toml` does not use the required dependency form
  `horizon-mod-api = { path = ".horizon/sdk/api/crates/horizon-mod-api" }`. Write that line.
- `E_NATIVE_FEATURES` — a Cargo feature was asked for in `[dependencies]` or a `[features]` table. Native mods
  only take features through detailed `[dependencies]` rows in `horizon-mod.toml`.
- `E_NATIVE_HOST: no prebuilt game supports this computer` — build and play on a host the SDK covers
  ([Which computers have SDKs](../reference/sdk/06-hosts.md)).
- A `[[native.*]]` error with a code like `E_MIXIN_TARGET_MISSING` — the pinned game source changed. Run
  `cargo horizon-mod update` (or `internals add` again) and re-read the target; see
  [The native route](../concepts/native-route.md).

## Where the details are

- Compiler output: `target/horizon-mod/native/<commit>/build.log`, where `<commit>` is the first 12 characters
  of the pinned Horizon commit. For failures before compilation, read the terminal output.
- The game log and the crash report: the first lines after a panic name the mod and the hook.
- The exact signature of every hook, event and `Host` method: [the API reference](../reference/api.md).
- What a hook's return means in each case: [Hooks and the Host](../concepts/hooks-and-the-host.md).

## Key ideas

- The Mods screen and the log always name the mod and the reason; read them first.
- Content changes need a rebuild and a restart; native panics name the mod and hook in the crash report.
- `refuse` and `warn` are the clean ways to fail or complain while loading.

## Next

- [Lesson 15: Put it together: a blood moon](15-blood-moon.md) — a whole mod, piece by piece.
- [The whole book](../introduction.md) — every page from here.
