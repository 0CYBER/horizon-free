# Content API

Where another launcher puts content in a Horizon game folder, how it turns content on and off, and what it checks
first. It is the install side of the [Launch API](launch.md). The registry's file it installs from is
[mod-index.md](mod-index.md). `horizon-launcher` is the reference implementation. Proposed in
horizon-rust/horizon#10562.

## Overview

| | |
| --- | --- |
| Level | experimental ([stability.md](stability.md)), with the Launch API |
| Covers | the folders and files of each kind under `--game-dir`, turning content on and off, when a change applies, what to check before installing, what a build loads (`content` in `horizon-client --launch-api`) |
| Not yet | an API for a running game (install while it plays); native mods for a launcher that cannot build them against the SDK |

## What a build loads

Ask before offering anything: `horizon-client --launch-api` has `content` ([launch-reference.md](launch-reference.md)).
Offer a version only when this build loads it:

| Kind | Loads when | From `content` |
| --- | --- | --- |
| Content mod (`.hmod`) | its manifest `api` is listed | `mod.api` |
| Native mod (`.hmod`) | it is built against the SDK for the selected game build | `native_mod.exact_build`, `native_mod.rebuild` |
| Horizon shader pack (`.hshader`) | its manifest's `schema` and `api` are listed | `shader.schema`, `shader.api` |
| Resource pack | always; outside `format` it is marked too old or too new, as vanilla marks it | `resourcepack.format` |
| Data pack | the same | `datapack.format` |
| Modpack (`.hpack`) | its `format` is this one | `modpack.format` |
| The index | its `schema` is at most this one | `index.schema` |

## Where content goes

Paths are under the game folder (`--game-dir`). Change these files while the game is stopped: it reads them when it
starts and writes them when the player changes a setting.

| Kind | File | Folder | On and off |
| --- | --- | --- | --- |
| Content mod | `<id>.hmod`, or a folder with `horizon-mod.toml` | `horizon-mods/` | `horizon-mods.txt`: a `mod.<id>:true` line turns it on. A mod without one is off |
| Native mod | `<id>.hmod` with `[native]` in `horizon-mod.toml` | `horizon-native-mods/` | `mod.<id>:true` chooses it for the next native build, `mod.<id>:false` turns a built one off |
| Shader pack | a `.hshader` or a folder with `horizon-shaders.toml`; a `shaders/`-format `.zip` or folder | `shaderpacks/` | `horizon-graphics.txt`: `pickedShaderPack:<file or folder name>`, empty for none. A pack's options are in `shaderpacks/<name>.txt` |
| Resource pack | a `.zip` or a folder with `pack.mcmeta` | `resourcepacks/` | `options.txt`: `resourcePacks:["vanilla","file/<name>"]`, lowest priority first, as vanilla's |
| Data pack | a `.zip` or a folder with `pack.mcmeta` and `data/` | `saves/<world>/datapacks/` | level.dat's `Data.DataPacks` (`Enabled`, `Disabled`), as vanilla keeps it, each `file/<name>` (or `vanilla`). A pack in neither list is on. A `saves/<world>/datapacks.json` from an older Horizon stands for it until the world is next saved |

- **When a change applies.** Every change above applies at the next start. While the game plays, its own
  screens switch packs, shader packs and assets-only content mods live; a content mod that adds blocks, items,
  entity types or world generation loads only at start ([mods.md](../mods.md)).
- **Loot tables** from enabled data packs are available to `/loot` by namespaced ID. Command completions
  use the server's current tables, including after `/reload` or a data pack selection change.
- **Native mods** are compiled locally against the signed SDK for the selected game build. The base executable
  stays unchanged; mixins can patch targeted functions in a separate library. A launcher needs to implement the
  [native build workflow](../modding/src/how-to/native-mods/04-what-the-launcher-does.md) to offer them. The
  existing `native_mod.rebuild` field describes the need to build mods, not to rebuild Horizon itself.
- **A modpack** isn't copied into the game folder. A launcher reads its `horizon-modpack.toml`, installs each mod
  it lists from the index with the checks below, writes `mod.<id>:true` for those with `on` (the default), and
  adds missing config and mod data files on install and update. Other overrides apply only on first install.
  `overrides/` may hold only what [registry-index.md](../modding/src/reference/registry-index.md#hpack)
  lists, within its size limits.

## Before installing a file

The checks `horizon_mod_package::index::check_file` makes, which [registry-index.md](../modding/src/reference/registry-index.md#before-a-file-is-installed)
specifies. A launcher that installs from the index makes the same ones:

1. **Where it comes from.** An `https://` address of the index's shape: a registry release
   (`https://github.com/horizon-rust/horizon-mods/releases/download/...`) or a release asset of the project's own
   GitHub repository. Anything else is refused.
2. **Size and SHA-256.** The size is at most 64 MiB and equals the entry's, and the SHA-256 is the entry's.
   Check both before the file reaches the game folder.
3. **Signature.** When the project has a minisign `key`, the version's `signature` verifies with it, and a
   version signed with another key is refused. With no key, say the project is unsigned.
4. **Revoked.** A file in `revoked[]` (by `sha256`, or every version of an `id` without one) isn't installed. An
   installed copy is turned off (`mod.<id>:false`, or out of `resourcePacks`), and the player is told the reason.
5. **What the file says.** Its manifest matches the entry (id, version, API), as mod-index.md lists for each kind.

## Stability

Experimental: the folders, the keys and `content` may still change before preview. From preview on, they change only
as [stability.md](stability.md) says.

## Changelog

- 0.1.0 (with Launch API 0.1.0): this page, and `content` in `horizon-client --launch-api`.
