# Lesson 13: Check and publish your mod

Horizon's registry lists mods, modpacks, resource packs and shader packs made for Horizon. Players find them at
[playhorizon.dev/mods](https://playhorizon.dev/mods) and in the launcher. Each file is checked before
installation.

## 1. Check the package

```sh
cargo horizon-mod check target/horizon-mod/<id>.hmod
```

Use the checker for the engine revision pinned by the registry. See the registry's
[submission instructions](https://github.com/horizon-rust/horizon-mods#submit) for installing it. Registry checks
inspect submitted packages without compiling or executing their code.

### Build a package with GitHub Actions

Copy [build-mod.yml](https://github.com/horizon-rust/horizon/blob/main/docs/modding/build-mod.yml)
to `.github/workflows/build-mod.yml` in your mod repository. Keep `horizon-mod.toml` and `Cargo.toml`
at the repository root and use the [standalone SDK dependency](../reference/sdk/03-in-a-project.md).
Building against the game checkout can leave out [`uses.json`](../reference/sdk/04-fit.md#usesjson),
the record that lets Horizon check your mod against another build.

On each push or manual run, the workflow builds a WebAssembly or native API mod against your
pinned SDK on Linux x64. It compiles the native library with Cargo even when the pinned mod tool
only packs the source. It runs `check` and `fits` on the package and requires a nonempty `uses.json`
for that pin. Content mods and mods that change game code are outside its scope.

Download the **horizon-mod** artifact from the Actions run and extract the `.hmod` inside.
The workflow needs no secrets and publishes nothing.

## 2. Publish the source

Put the mod's source in a public repository under a suitable licence. Attach the `.hmod` file to a GitHub
release of that repository, and open a pull request on
[horizon-rust/horizon-mods](https://github.com/horizon-rust/horizon-mods) that adds your page and version
record, as its README's [Submit](https://github.com/horizon-rust/horizon-mods#submit) section describes. Include
the release asset URL in the PR description: eligible files are checked and staged automatically, with
[manual staging](https://github.com/horizon-rust/horizon-mods#staging-by-hand) for exceptions. A maintainer reviews
the submission. The legacy form at
[playhorizon.dev/mods/submit](https://playhorizon.dev/mods/submit) does not take `.hmod` files made with this
SDK.

Publish each new version the same way, with a new `[[versions]]` record. Published versions are pinned and
never replaced: submit a new version instead.

## 3. Sign your releases

- **Integrity.** Every download is checked against the SHA-256 the index lists before the file reaches the game
  folder.
- **Signing.** Signing is optional and recommended. If the project pins a minisign Ed25519 public key, every
  version must be signed with it; the launcher marks unsigned projects as unsigned.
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
- If you pin a signing key, sign every version with it; published versions are never replaced.

## Next

- [Lesson 14: When a mod misbehaves](14-troubleshoot.md) — read the errors.
- [The registry index and `.hpack`](../reference/registry-index.md) — every index field and check.
