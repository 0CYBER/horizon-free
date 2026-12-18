# Lesson 13: Check and publish your mod

Horizon's registry lists mods, modpacks, resource packs and shader packs made for Horizon. Players find them at
[playhorizon.dev/mods](https://playhorizon.dev/mods) and in the launcher. Each file is checked before
installation.

## 1. Check the package

```sh
cargo horizon-mod check target/horizon-mod/<id>.hmod
```

`check` runs what the mod registry runs on a submission: the package rules, then `cargo check` for this
computer and for wasm32, then a summary of the API items the mod uses. Add `--uses` to list each item with its
source line.

## 2. Publish the source

Put the mod's source in a public repository under a suitable licence. Attach the `.hmod` file to a GitHub
release of that repository, and open a pull request on
[horizon-rust/horizon-mods](https://github.com/horizon-rust/horizon-mods) that adds your page and version
record, as its README's [Publishing without the form](https://github.com/horizon-rust/horizon-mods#publishing-without-the-form)
describes. A maintainer reviews it and stages the file. The form at
[playhorizon.dev/mods/submit](https://playhorizon.dev/mods/submit) does not take `.hmod` files made with this
SDK.

Publish each new version the same way, with a new `[[versions]]` record. Published versions are pinned and
never replaced: submit a new version instead.

## 3. Sign your releases

- **Integrity.** Every download is checked against the SHA-256 the index lists before the file reaches the game
  folder.
- **Signing.** Authors sign files with an Ed25519 key (minisign format: a `.minisig` beside the file). The index
  pins each project's public key, so an update signed by another key is refused. Unsigned local files stay
  allowed, with an "unsigned" mark.
- **Takedowns.** A file the registry takes down (`revoked.toml`) is refused by the launcher and turned off where
  installed.

The full rules are in [Publishing your mod](../how-to/publish.md) and
[The registry index and `.hpack`](../reference/registry-index.md).

## 4. Watch future builds

A native mod on the mod API alone can be compiled for a newer Horizon build when nothing it uses changed there.
Check this before players do:

```sh
cargo horizon-mod fits <file.hmod> --build <build>
```

`fits` answers one line per build: `made for`, `fits`, or `does not fit` with the changed items named. A mod
that does not fit stays installed but is left out of the build. The rule is in
[Fitting other builds](../reference/sdk/04-fit.md).

## Key ideas

- `check` is the registry's gate; run it before you publish.
- Publishing means a public repository, a GitHub release and a registry pull request.
- Sign releases with your project's pinned Ed25519 key; versions are never replaced.

## Next

- [Lesson 14: When a mod misbehaves](14-troubleshoot.md) — read the errors.
- [The registry index and `.hpack`](../reference/registry-index.md) — every index field and check.
