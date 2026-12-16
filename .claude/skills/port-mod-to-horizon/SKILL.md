---
name: port-mod-to-horizon
description: Ports Minecraft Java mods and libraries (Fabric, NeoForge, Forge, Quilt) to Horizon, Minecraft rewritten in Rust, as a tested and documented .hmod, working from observed behaviour instead of the original's code. Use when someone wants to port, convert, rewrite or bring a Java mod, jar or library mod to Horizon or Rust, resume or audit an unfinished port, or asks whether a mod can be ported ("port this mod to Horizon", "make this jar work in Horizon", "portá este mod", "pasar un mod de Java a Rust"), even if they don't say .hmod. Not for writing a new mod from an idea, moving a mod between Java loaders or versions, or translating Java programs that aren't Minecraft mods.
---

# Port a Java mod to Horizon

Horizon doesn't run Java, so a port is a new Rust mod that behaves like the original. Two things ruin ports: API
names remembered from another build, and behaviour the porter made up and reported as faithful. This workflow guards
against both: look the API up in the pinned build, and write down the evidence for each behaviour.

Answer in the user's language. Write code, comments and `PORT.md` in English unless the project uses another one.

## Ground rules

- **Don't read the original's code.** No decompiling, no opening its `.java` or `.kt` files, no quoting them from the
  web, whatever the licence. Horizon's own porting pipeline works this way, and it keeps the port a clean piece of
  work. Use the mod's public page and docs, its data and asset files, its config files, and how it behaves in the game.
- **The pinned build is the authority.** Horizon changes daily; guides, older mods and this skill go stale. Before
  using a hook or type, find it with `cargo horizon-mod hooks <words>` (`--all` for every item) or in `.horizon/sdk/`.
  If a doc and the SDK disagree, believe the SDK.
- **Unknown stays unknown.** A range, chance, duration or order you couldn't find out is recorded as `assumed`, never
  presented as the original's. Players and reviewers can live with a known difference, not with a hidden one.
- **Ask the person before** accepting an EULA, downloading jars, building with `--trust-native-code` (native mods run
  with their full rights), contacting an author, or publishing anything.

## Workflow

Copy this list and keep it current. Don't pass a gate that fails.

```
- [ ] 1 Intake      licence allows it, nobody ported it already
- [ ] 2 Behaviour   PORT.md lists every behaviour with its evidence
- [ ] 3 Map         each behaviour has a Horizon home; libraries resolved
- [ ] 4 Build       one slice at a time, rules tested without the game
- [ ] 5 Verify      SDK checks pass, independent review done
- [ ] 6 Deliver     differences, credits and compatibility written down
```

If a `PORT.md` already exists, run `python <skill>/scripts/check_port.py <project>` and continue from what it reports.

### 1. Intake

Run `python <skill>/scripts/inventory.py <mod.jar>`. It reads metadata and counts files, never code. Without a jar, use
the mod's page. Then settle, in this order, because each can end the job:

1. **Already done?** Search [the registry](https://github.com/horizon-rust/horizon-mods/tree/main/mods) and GitHub for
   a port, and check whether the game has the feature. Improving an existing port beats a second one: say so and ask.
2. **May it be ported?** Read `references/licences-and-publishing.md` and give the verdict: publishable, private use
   only, or permission needed. Code and assets often have different licences.
3. **How big is it?** Content only, a few rules, machines and menus, or deep (dimensions, custom rendering, many
   mixins). For a deep mod, propose a first version that is useful alone instead of promising the whole.

**Gate:** tell the person the verdict and the proposed scope. Wait for their answer only when the licence, an existing
port or the size gives them a real choice.

### 2. Behaviour

Create the project first, because the next step looks things up in its SDK and `new` refuses an existing folder:
`cargo horizon-mod new <path> --template wasm`, or `native` if the scope already calls for it. WebAssembly is the better
default, because it is sandboxed, and the same API source builds both ways. Leave `--template` out when the port is
clearly data files only; such a project has no Rust and no SDK.

Copy `assets/PORT.md` into the project and fill the behaviour table, reading `references/behaviour.md` for what to look
for and how to observe it. One row is one thing a player could notice and a test could check.

**Gate:** every row has evidence. Show the `assumed` rows to the person: they may know the answer, or be able to try it
in the Java game in two minutes.

### 3. Map

Read `references/mapping.md`. Give each row the least powerful home that can express it:

**data files → hook or Part → capability or attachment → another mod's API → native route**

Each step right costs compatibility: a mod on the API alone can keep working on later builds, while a native-route mod
fits exactly one. If the original needs a library, or is one, read `references/libraries.md`.

**Gate:** every row names an item you found in the pinned SDK, or is `blocked` with the missing call written down.

### 4. Build

Work in slices: one row, or a few that only make sense together, from rule to passing test and an updated row, before the next.

- Keep the rules in plain Rust with no game types (`rules.rs`), and let hooks only translate. Rules are then testable
  in milliseconds, and an API change touches only the thin layer.
- The server decides gameplay; the client only shows it.
- A hook on a hot path (tick, render, movement) does the cheapest check first and allocates nothing when there is
  nothing to do.
- Values from configs, packets and saved data are untrusted: bound them and fall back with a log line. A player's typo
  must not crash the world.
- Use the original's mod id when its data files or other mods depend on it.

### 5. Verify

Read `references/verify.md`. In short:

```sh
cargo test                                  # these two only if the project has a Cargo.toml
cargo clippy --all-targets -- -D warnings
cargo horizon-mod check --uses
cargo horizon-mod build
cargo horizon-mod check target/horizon-mod/<id>.hmod
python <skill>/scripts/check_port.py .
```

`check` compiles for WebAssembly too: if it can't find `std`, run `rustup target add wasm32-unknown-unknown`.

Then do the review passes from that file, with a separate agent if the person agreed to spend on one. Passing tests show
the rules are right; only playing shows the hooks fire. A row proven by a rule test alone is `coded`, not `done`.

### 6. Deliver

Write the README with a **Differences from the original** section covering every row that isn't `done`, add `NOTICE` and
the original's licence, set `ported_from`, and run `python <skill>/scripts/check_port.py . --release`.

Close with: what was seen working in the game, what is `done` by test but never played, what is only `coded`, what
differs, which build it was made for, and the API gaps worth reporting upstream. For publishing, follow
`references/licences-and-publishing.md`; the person submits, or explicitly tells you to.

## When stuck

- **A hook is missing.** Search by what the player sees, then by the NeoForge and Fabric names. If nothing fits, mark the
  row `blocked` and draft a `mod API: ...` request. Don't reach for the native route to avoid a small gap.
- **A method doesn't exist.** Don't try another guess: read the definition. `cargo horizon-mod hooks` doesn't list every
  conversion between handles, so also search `.horizon/sdk/api/crates/` by return type (`-> Option<LivingRef>`). Cut
  long lines and limit matches; generated files there have lines of thousands of characters.
- **The build and the docs disagree after an update.** `cargo horizon-mod update` lists what broke and the closest
  replacement. Move the pin in its own commit.
- **`missing SDK assets` on a native build.** The pin's SDK has no files for this Rust host. Compare the asset names of its
  `sdk-<commit>` release with `rustc -vV`: on Windows they may be for `windows-gnu` while Rust is `windows-msvc`. Build
  WebAssembly, use that toolchain, or pick a pin that has the files. The `.hmod` is still packed, but nothing compiled
  it against the game, so say so.
- **From native to WebAssembly.** Remove `[native]` from `horizon-mod.toml`, put the pin in `Cargo.toml` as
  `[package.metadata.horizon] sdk`, and run `cargo horizon-mod build --wasm`. It may install a Rust toolchain: tell the
  person first.
- **Scope keeps growing.** Finish and check the current slice, then ask.
