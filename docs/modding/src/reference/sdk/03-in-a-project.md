# In a mod project

A code mod's project names the mod API by the path where `cargo horizon-mod` keeps the pinned build's SDK:

```toml
[dependencies]
horizon-mod-api = { path = ".horizon/sdk/api/crates/horizon-mod-api" }
```

`horizon-internals` is named the same way, by `.horizon/sdk/api/crates/<package>`. The
SDK carries no `horizon-internals` crate yet: a mod that names game internals builds through the launcher, which
puts the mod's own generated facade in its place, and not with a plain `cargo check`. Features
(`features = ["testing"]` on a dev-dependency) are kept.

`cargo horizon-mod new` writes that path, and it is the only form the launcher takes: when it builds a mod, it
refuses every other form under `E_SDK_SOURCE`, with the line to write instead:

| Written | Why it is refused |
|---|---|
| `{ git = "…", rev = "…" }` | The SDK is no longer named by git. |
| `"0.1"` or `{ version = "0.1" }` | A version names no source, so Cargo would take the crate from crates.io, where anyone can publish that name. |
| `registry`, `registry-index`, `branch`, `tag`, `rev` or `workspace` | It does not name the SDK. |
| `{ path = "…" }` anywhere else | The path must be the pinned SDK the tool fetches. |

## The pin

The build a mod is made for is its pin, always a full commit sha in the file:

- a native mod: `[native] horizon` in `horizon-mod.toml`;
- a wasm mod: `sdk` under `[package.metadata.horizon]` in `Cargo.toml`.

`cargo horizon-mod new` writes the current Nightly's build, or `--horizon`'s. `cargo horizon-mod update` moves either
pin. A native mod's `[native] game` and `mixins` belong to its build: both commands take them from that SDK's
checked `sdk.json`, so they fit the SDK whichever build the tool itself came from. An SDK with another `content_api`
than the tool's is refused, naming the `cargo horizon-mod` to install instead. Wherever a build is given, these forms are accepted:

| Written | Means |
|---|---|
| `nightly` | The current Nightly's build. |
| `nightly-YYYY-MM-DD` | That day's Nightly's build. |
| 40 hex digits | That build. |
| 7 to 39 hex digits | The one SDK whose build id starts with them, among the releases listed: this repository's 100 newest on GitHub, or a folder base's entries. Another URL base takes the full sha only. |

A Nightly name is read from `<base>/<name>/sdk.json`. A Nightly whose build has no SDK says so, and asks for a build
that has one.

## `.horizon/sdk/`

In a code mod, `new`, `build`, `build --wasm`, `check`, `hooks`, `fits` and `update` fetch the pinned build's SDK
into `.horizon/sdk/` when the folder is missing or holds another build, after the [checks](01-release.md#how-a-download-is-checked).
It holds `sdk.json`, `surface.json`, the unpacked API source under `api/`, and `build`, a file naming the build. That
file is written last, so a fetch that stopped partway is fetched again by the next command. A folder already there is
used only while it still checks under Horizon's signed lists as they are now: its `sdk.json` as a download's is, and
its `surface.json` against that `sdk.json`. Otherwise it is fetched again. Offline, a kept SDK works while the current
releases list pins it or a release key of the current roles signed it: the roles built into the tool, or newer ones
fetched since. Any other is fetched again once you are online.

`fits` and `update` fetch no SDK for a mod made for exactly one build: its manifest says so before one is needed. Any of these commands makes a fresh clone of a mod work, `check` included, since it fetches before Cargo
reads the path. An editor needs that first command too: until it runs, `horizon-mod-api`'s path does not exist.

`sdk diff`, `fits` and `update` read other builds' small files (`sdk.json` and `surface.json`) into
`.horizon/cache/<build id>/`, with the same checks. For skipped builds, `sdk diff` and `update` reuse those
files when available and keep any new downloads in `.horizon/cache/history/<build id>/` separately from build data.
To repeat a comparison offline after those files have been cached, use the full commit shas so no Nightly name
or short sha needs resolving. No compiled slices are needed for the report.

`.horizon/` is in the template's `.gitignore`, and the package walker skips it: it is never packed, copied by the
launcher or sent to a registry.

## Shared crates in standalone builds

When `cargo horizon-mod` stages a native registry build, it prefers the versions in the pinned prebuilt
SDK's game lock. A layout probe or a wasm group uses the versions shipped with the pinned API source
(or the game checkout for an in-tree project). This applies to crates.io dependencies on the same
Cargo-compatible version line: for example, a mod locked to `1.2.4` that asks for `1.2` can build with
the game's `1.2.3`. A requirement of `=1.2.4` instead stops the build and names the conflict. Other
lines, such as `2.x`, can coexist. This does not repin the project's existing lock or change the
[launcher's registry lock rules](../../how-to/native-mods/01-the-mods-crate.md).

## Mirrors and offline use

Leave `HORIZON_SDK_BASE` unset for normal use: the tool finds Horizon's download server and keeps its list of
releases current by itself. The variable is only for an offline copy or a mirror of your own. While it is set, the
stored list is not updated, so a newer SDK is refused, even when the variable names Horizon's own server.

`HORIZON_SDK_BASE` replaces the releases' base for the SDK fetches of the tool and the launcher alike:

- a URL: a mirror with the same layout, `<base>/sdk-<build id>/<file>`;
- anything else: a folder holding `sdk-<build id>/` folders, and `nightly/` or `nightly-<date>/` folders with their
  `sdk.json` for Nightly names. The launcher also reads game releases' folders there, for their build ids.

Every SDK base is checked the same way, against Horizon's signature. An override reads only the releases list
already stored, so a new download through it needs one: on a fresh machine, run one command without
`HORIZON_SDK_BASE` first, and the tool says so when that is what is missing. With the override set, that base is
the only host: when it answers that an old build's release or build data isn't there (a 404, or a folder without
it), `update` moves past that build without comparing, even when the base is a mistyped URL whose server
answers 404 for everything. The reason it prints names the base's answer. The launcher's own copies are
described in [Cache and disk](../../how-to/native-mods/10-cache-and-disk.md).

The internals commands (`internals add`, and `update` on a mod with an `internals` list) read `internals.json`
from the pinned build's signed SDK, through the
same fetch and `HORIZON_SDK_BASE`: its `build-data.tar.xz` is unpacked once into
`.horizon/cache/<build id>/build-data-<archive>/`, named by the archive's full SHA-256, so two archives never share
one. Inside it, `.archive.sha256` names that archive too: the folder is downloaded and unpacked under names of the
command's own, stamped, and then put in place whole. Build data from other archives stays until you delete it. A
new download needs a current releases list, as for any SDK file. It is used only while that is the archive the
build's checked `sdk.json` lists; otherwise it is unpacked again. Build data kept from before that stamp is
unpacked again too, and when its release can't be fetched any more, the command fails and names a newer build to
move to. A build with no SDK release is refused by name.
