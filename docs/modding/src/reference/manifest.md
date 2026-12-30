# The manifest and the package

A `.hmod` is one mod: content, native code, or both. `horizon_mod_package::Package` reads the shared manifest and
validates the package; `horizon_mod_package::Content` reads its resources, and `horizon_mod_package::index::native::Bundle`
reads its code.

## The zip

- A zip archive. Entries are stored or deflate-compressed, the only methods the readers support.
- A path is relative and `/`-separated: no `\`, no `:`, no empty, `.` or `..` part, and it doesn't start with `/`.
  Files must be regular files, not symlinks, devices or executables. Executable payloads are refused even under
  resource paths.
- Each path appears once. Directory entries carry no payload.

## Project and archive layout

```text
my_mod.hmod
├── horizon-mod.toml
├── icon.png                # optional
├── assets/my_mod/
├── data/my_mod/
├── Cargo.toml              # code mods only
├── src/lib.rs              # code mods only
└── mod.wasm                # wasm mods only
```

- **Content only:** no `Cargo.toml` or `[native]`. Nothing compiles.
- **Native code:** root `Cargo.toml` and `src/`, with `[native]` in the same manifest. The launcher builds it
  against the pinned prebuilt game; mixins compile into a separate function-replacement patch library. The game itself does not compile. Its resources load through the same content reader as a content mod's.
- **Wasm code:** `mod.wasm` at the top, declared by `[wasm]`, with the `Cargo.toml` and `src/` it was built from
  (a converted mod records `built_with` instead and carries no source). The game runs it with no rebuild.
- Inconsistent code declarations and files refuse the package. `mod.wasm` anywhere else, undeclared, or
  declared but missing, refuses it; so does any other executable file.

There is no mod-id directory level inside the archive. `horizon-mod.toml` is the only manifest and the only
source of the mod's id and version; Cargo's package name and version are not mod identity. IDs are plain
`[a-z0-9_]{1,64}` names, also used as resource namespaces. The launcher writes `horizon-mixin.toml` in its
staging area when needed. Hand-written tool manifests, `horizon-native.json`, and input `native/` or `rust/`
folders are unsupported.

## `horizon-mod.toml`

The shared [manifest fields](../how-to/content-mods.md#the-manifest) include `id`, `name`, `version`, `api = "0.2"`
and `capabilities = ["registries"]`. The content API is checked for exact equality. The `api` value names the line,
not the reader build: keys and templates added to `0.2` later (for example hostile mob templates, `baby` and
`experience_multiplier`, added 2026-12-22) need a Horizon build from that addition or later; an older `0.2` reader
refuses the package's content. Unknown fields refuse the manifest. Native mods may declare top-level `internals`, an array of tables with
`path`, optional `hash`, and `kind` when a path names several member kinds. Without `hash`, the build uses the fingerprint from the pinned game’s catalog. An explicitly empty `hash` is refused. Native code adds `[native]`:

| Field | Type | Rule |
| --- | --- | --- |
| `game` | string | not empty, the Minecraft version (`"26.4.1"`) |
| `horizon` | string | the exact Horizon commit, 40 lowercase hex characters |
| `mixins` | string | the exact horizon-mixins commit, 40 lowercase hex characters |
| `module` | array of tables | optional support modules, written as `[[native.module]]` |

Unknown fields are refused by the schema. Top-level `[[inject]]` was removed (#19576): a manifest that declares it
is refused with `[[inject]] was removed`. Listen through a typed hook, or change the function with
`[[native.mixin]]`. See [Named hook points](../how-to/entities/named-hook-points.md) for the named hook contracts.

A module has a unique, nonempty `id` (one id space with the other native rows), a `file` naming the game source
file that receives it, a `name` that is a Rust module identifier, and a `source` payload file under
`src/`, holding the module's items without an outer wrapper. An optional `visibility` is exactly
`"pub"` or `"pub(crate)"`, the default. See [Support modules](../concepts/native-route/5-support-modules.md).

Native source edits use `[[native.mixin]]` with `id`, `target`, uppercase `kind`, `helper` and the other
horizon-mixins options ([Mixins](../concepts/native-route/2-mixins.md)). `[[native.loop]]`, `[[native.bridge]]` and `[[native.module]]` complete the route; `[[native.state]]` is refused. See [The native route](../concepts/native-route.md) for every table, its fields and its refusals.

Set `world_control` in the `[native]` section (default off) to let the mod ask to open one of its player's worlds from
the title screen:

```toml
[native]
world_control = true
```

With it, the host method `request_world(folder)` queues `saves/<folder>`, and the title's next frame shows a question that
names the mod and the save, with Yes and No. Yes opens the world through the Play button's own checks (a locked world, links in
the save, the session lock, recovery, an incompatible version, the backup before an upgrade or downgrade); No or Escape
changes nothing. Only an existing save opens: a folder that is not one plain name, or that is empty or not a world, is
refused with `InvalidRequest`, and nothing is created. The call answers a code (`NativeWorldResult`), not a message. Only
the calling mod's own declaration grants it, and the question names that mod; a request whose caller is unidentified is
refused with `NotPermitted`. Creating a world, and level create, unload or delete, are not part of it.

The same declaration lets a mod that draws its own title main page join a server from it: `request_title(Connect(address))`
joins as Direct Connection's Join does. The page's other requests (`WorldList`, `CreateWorld`, `ServerList`, `Options`,
`Mods`, `Quit`, `MainPage`) are what any player can click on the title and need no permission. The call answers `NativeTitleResult`.

Set `level_reset` in the `[native]` section (default off) to let the mod regenerate the Overworld, the Nether and the End
with `RuntimeLevels::reset_vanilla`:

```toml
[native]
level_reset = true
```

Without it, `reset_vanilla` is refused with `NotPermitted`, whatever other mods declare.

Set `level_unload` in the `[native]` section (default off) to let the mod save and close a vanilla or startup level
with `RuntimeLevels::unload_world`, keeping its files:

```toml
[native]
level_unload = true
```

Without it, `unload_world` is refused with `NotPermitted`, whatever other mods declare.

Set `http` in the `[native]` section (default off) to let the mod fetch URLs with `host.http_get`. On a server it is
half of the permission: the server admin's `[mod_http.<mod id>] hosts` in `server.toml` must also list each host, and
by default none does. On a client it reaches public hosts only, and `host.http_get_with_limit` can ask for a larger
body. See
[HTTP requests](../how-to/world/http-requests.md) and [WebSockets](../how-to/world/websockets.md).

```toml
[native]
http = true
websocket = true
```

`websocket` (default off) allows `host.websocket_open` on a client; it reaches public `ws`/`wss` hosts only.

`session_join` (default off) allows `host.session_join` on a client, after a question to the player that names the
mod. See [Confirm a player's account](../how-to/client/networking.md#confirm-a-players-account).

```toml
[native]
session_join = true
```

Set `saved_servers` in the `[native]` section (default off) to let the mod read the names and addresses on the player's
Multiplayer list with `host.saved_servers()`, and change the list with `add_saved_server` and `remove_saved_server`:

```toml
[native]
saved_servers = true
```

Without it, the three calls are refused with `NotPermitted`, whatever other mods declare. See
[Reading and changing the saved servers](../how-to/client/screens.md#reading-and-changing-the-saved-servers).

A wasm mod adds `[wasm]` instead, written by `cargo horizon-mod build --wasm`
([Building to `mod.wasm`](../how-to/wasm-mods.md)):

| Field | Type | Rule |
| --- | --- | --- |
| `sha512` | string | `mod.wasm`'s SHA-512, 128 lowercase hex characters |
| `toolchain` | string | not empty, the Rust toolchain it was built with |
| `linked` | table | optional, dependency id → the SHA-512 of the `mod.wasm` it was linked against |
| `built_with` | string | optional, not empty: the converter that made it, for a package with no source |

At load `mod.wasm` must start with `\0asm`, be at most 64 MiB and match `sha512`; each failure refuses the
package with its reason.

A wasm mod or library may declare the memory it expects its dependency group to have, as top-level
`wasm_memory_mib`: an integer from 1 to 4096 (wasm32's 4 GiB), in MiB. The group gets the largest value any
member declares; with none declared it gets 1024 (1 GiB). The instance's cap (`wasm.memory_cap_mib` in
`horizon-mods.txt`, 4096 unless the player lowers it) bounds it: a declaration above the cap refuses the whole
group at load, naming the group and both numbers. Native mods are not wasm groups: they share the game's memory,
and the key means nothing to them. See [Memory](../how-to/wasm-mods.md#memory).

Top-level `[dependencies]` declares other mods by ID: a semver requirement string, or a table:

```toml
[dependencies]
base = { version = "^1", optional = false, side = "both", order = "after", reason = "Provides the shared API", url = "https://example.org/base" }
```

Versions refer to `horizon-mod.toml`, not Cargo metadata. `optional` defaults to false;
`side` defaults to `"both"`; `order` is `"after"` (default), `"before"` or `"none"`.
After means the dependency's listeners/content precede the owner's; before reverses that
**dispatch** edge; none removes it. URL must start with
`https://`. Unknown fields, positional arrays, and malformed values refuse the manifest; there is no `kind`
key or alternate optional spelling.

Side is the **installation**, not the logical side executing a hook: an integrated server
belongs to the client installation, a dedicated server to the server installation.
Inactive declarations are excluded before missing/version/order checks and code dependency
selection. A missing required dependency, incompatible installed version or dispatch cycle
refuses loading; an absent optional dependency is ignored. Content, native and wasm manifests
share the installed-set rule resolver, including mixed content/code relationships.

**Horizon addition: physical linking is separate from dispatch policy.** A code package's
`[dependencies]` also declares real API library requirements. `before`, `none`, and instance
overrides do not remove Cargo/wasm imports, reverse compiler staging, bypass ABI/hash/toolchain
checks, or manufacture a missing library. Physical libraries still resolve dependency-first
or refuse by name. Content constraints do not require an API package.
See [Dependencies between mods](../concepts/dependencies.md).

Native mods can request Cargo features from native API libraries in the detailed dependency
form. The library defines them in its own Cargo.toml.

```toml
[dependencies]
physics = { version = "^1", features = ["dim3", "f32"], default-features = false }
```

Cargo combines feature requests from the active dependents. Each dependency enables the
library's defaults unless it sets `default-features = false`. One dependent can still enable
defaults when another opts out. Feature selections affect the native build's identity.
SDK and game crates keep their pinned feature sets.

Top-level `[properties]` holds free-form values other mods read: strings, integers, floats and booleans only;
a table or an array refuses the package. A mod reads any loaded package's manifest through
`context.mods().get(id)`: `PackageInfo` gives `name`, `description`, `authors`, `license`, `homepage`,
`issues`, `icon_path`, `runtime` (`Native`, `Wasm`, or `None` for content), `dependencies` and
`property(key)`. Each readonly `PackageDependency` exposes `id()`, `version()`, `kind()`,
`order()`, `side()`, `reason()` and `url()`. `DependencyKind` is `Required`, `Optional`,
`Incompatible`, `Discouraged` or `LoadBefore`; `DependencyOrder` is `After`, `Before` or `None`.
These are all original declarations, including inactive sides, not the effective override-rewritten
graph. `LoadBefore` is ordering-only: its version `*` is a marker, order is `Before` and side
is `Both`, not an API library declaration. The metadata is the same on client and server (NeoForge's
`ModContainer.getModInfo`, `IModInfo` and `getModProperties`).

A port of a Java mod records the mod it came from as top-level `ported_from`, so its licence travels with the port
([Porting Java modpacks](https://github.com/horizon-rust/horizon/blob/main/docs/modpacks.md#licences)):

```toml
ported_from = { id = "totemcounter", version = "1.14.0+mc26.3-fabric", license = "MIT", url = "https://modrinth.com/mod/totemcounter" }
```

`id` is the original's mod id (`fabric.mod.json` `id`, `mods.toml` `modId`), `license` an SPDX id or the original's
own licence string; `id`, `version` and `license` are not empty and at most 256 bytes each. `url` is the original's
page, an `http://` or `https://` link of at most 2048 characters. All four are required, and an unknown key inside
the table refuses the manifest. Launchers older than this key refuse a manifest that carries it.

Load rules name other mods without linking against them (NeoForge's `INCOMPATIBLE`, `DISCOURAGED` and
`ordering = "BEFORE"`). The game checks them alongside ordinary dependencies for the selected content and loaded code:

```toml
load_before = ["minimap"]            # their hooks run after ours when they are loaded

[incompatible]
old_lib = "<2"                       # refuse to start beside old_lib below 2.0

[discouraged]
shaders = { version = "*", reason = "Flickers with the water shader", url = "https://example.org/w", side = "client" }
```

An `[incompatible]` or `[discouraged]` entry is a semver requirement on the other mod's version, or a
table with `version` (every version when left out), `reason`, `url` (`https://`
only) and `side` (`"both"`, the default, `"client"` or `"server"`, the dedicated server). A rule
about a mod that isn't loaded holds nothing. A matching incompatible mod refuses startup with the
owner's reason and link; a matching discouraged mod loads with a warning in the log and on
both affected installed rows in the Mods page. Every notice remains visible in the scrollable
panel, even when a row is off or failed; registration notices are retained too.

A player can override a rule in `horizon-mods/dependency-overrides.toml`: a table per mod that owns
the rule, mapping the other mod's ID to `"drop"` (remove its logical validation/dispatch edge)
or `"discourage"` (warn instead of refusing). This also applies to ordinary required/optional
manifest dependencies; the physical code-library requirements above remain enforced. Every
applied override is logged and shown on both affected installed Mods rows. Missing files mean
no overrides; malformed files refuse loading with their path in the diagnostic. Owner and target
IDs use the same validated ID syntax as manifests.

The game reads this file from its game directory. Native builds read the policy and selected
content from `horizon-mods` beside the source folder (the normal source folder is
`horizon-native-mods`), and apply the target installation side. A standalone server export
has a separate runtime instance: its operator supplies that instance's policy if overrides
are needed at runtime; source-instance policy is not an implicit global setting.

```toml
[my_mod]
old_lib = "discourage"
```

## Original Java jar layers

Content and code mods can list ordered `[[jar]]` references. Use
[`cargo horizon-mod use-jar`](../how-to/content-mods.md#java-jars-as-external-assets) to record the
original `id`, `version` and exact file's `sha512`, without copying it into the mod.

**Pack order.** From bottom to top, assets use vanilla, then each mod's jars in
`[[jar]]` order, then that mod's own files, with later mods above earlier ones and
player resource packs above all mods. The mod's own files win over its jars for
the same path (the log lists each duplicate asset path once at load). Files every
resource pack stacks (atlases, lang, sounds, blockstates) merge in that same order
through the normal pack merger.

Data uses vanilla, then each mod's jars in `[[jar]]` order and that mod's own
`data/`, then the world's enabled datapacks. Later mods override earlier ones,
tags merge with their normal replacement rules, and a later recipe replaces an
earlier recipe at the same id. A jar may use any namespace. Only its passive
`assets/` and `data/` participate: Java classes and the jar's own pack metadata are
not loaded.

**Taking part of a jar.** A `[[jar]]` table may add `take`, a list of path prefixes, to layer only those
files of the jar:

```toml
[[jar]]
id = "original_mod"
version = "6.0.10"
sha512 = "…"
take = ["assets/original_mod", "assets/minecraft/atlases"]
```

Without `take` the whole jar is layered. With it, only files at or under one of its entries reach the
asset pack and the data pack; the rest of the jar (another version's `data/`, foreign namespaces) never
loads. Entries are compared case-sensitively and whole segment by whole segment, so `assets/create` keeps
`assets/create/lang/en_us.json` but not `assets/create_extra/`. Each entry starts with `assets/` or `data/`,
names at least a namespace, and may go deeper, down to a single file. The manifest is refused for an empty
list, a leading, trailing or doubled `/`, a `.` or `..` segment, `\`, a glob character (`*`, `?`, `[`, `]`,
`{`, `}`), a repeated entry or one another entry already covers. There are no globs and no excludes.
`use-jar --take` also refuses an entry that matches no file in the jar; the game, which trusts the hash,
only logs one. Two mods listing the same file each layer their own `take`.

**Client-only jars.** A jar whose `take` names no `data/` prefix is needed on clients only. Dedicated
servers, `--headless` runs (headless game tests among them) and the launcher's `server`, the server export
and their `--allow-jar-downloads` paths leave it out: they never fetch, open or name it in an error. A
client still refuses to load without it. A jar without `take`, or with any `data/` entry, is needed on both
sides. A file shared by several mods is client-only only when every owner's `take` leaves out `data/`. There
is no separate side key.

**A file Modrinth does not carry.** The launcher looks a jar up on Modrinth by its SHA-512; a file Modrinth
does not index (a CurseForge jar, whose lookup needs an API key but whose CDN address a pack manifest already
states) names that address instead:

```toml
[[jar]]
id = "original_mod"
version = "6.0.10"
sha512 = "…"
url = "https://edge.forgecdn.net/files/1234/567/original_mod-6.0.10.jar"
```

The scheme must be `https`, with no port and no user info; the manifest is refused otherwise. This keeps the
address a plain file on a web server, not a request into whatever runs on the player's machine — it does not
restrict which host, so a manifest may name any host it likes; the SHA-512 is what decides which bytes are kept. The address is not part of the file's identity: two mods listing the
same `sha512` need not agree on it, and the first owner that names one supplies it for every owner.
`cargo horizon-mod use-jar --url <https://…>` records it.

Original jars stay in `<game home>/jars/<sha512>.jar`; no bytes are copied into a
mod. The launcher checks and supplies exact files, and the existing ZIP readers
write only the decoded resource cache. The complete ordered reference list,
including version and `take`, contributes to the composed root's stamp, so changing it
rebuilds on the next resource load. Server `/reload` uses the accepted inputs of
that composed root, not another package scan.

**Unavailable originals.** Launcher preparation refuses before a native build or
game launch and names all requiring mods, the original jar and its expected
cache path. Direct game resource or world loading with a missing native
requirement fails as a whole; it never publishes code without the matching data.
A missing input during `/reload` reports the typed failure to the command source
and keeps the previous data and composed root. Content-only mods have no code to
strand: each whole mod can instead be refused, with the reason in its Mods screen panel, including
every owner of a shared missing file.

**When the launcher fetches.** The launcher fetches every jar the cache does not hold: one whose table names a
`url` from that address, the rest from Modrinth by SHA-512. The player is asked before the first download, so a
fetch never happens behind their back. Each file is written beside its destination and renamed only once its
SHA-512 matches, nothing larger than 512 MiB is kept, and a transfer that takes longer than 15 minutes is
abandoned. A pinned address allows its own host and no other: a redirect to a different host, to plain `http`
or to a port is refused before it is contacted. The game itself never downloads, so a jar
that cannot be fetched stays missing: the refusal above names it, the content mod owning it is refused, and the
game goes on without it with the reason in its Mods screen panel.

## Source paths

A code package contains root `Cargo.toml`, optional `Cargo.lock` and `build.rs`, `.rs` and `.toml` files under `src/`,
and root text files named `README*`, `LICENSE*`, `LICENCE*`, `COPYING*` or `NOTICE*`.
Your root `impl Hooks` uses `#[mod_api::horizon_mod]`; the attribute generates the factory
([Writing hooks](../start/writing-hooks.md)).

Folder packaging selects source and resource files, excluding `.git/` and `target/`. It validates selected
files before copying them. Whole archives are checked, not treated as source folders with ignored extra entries.

## Content paths and icon

`assets/` or `data/`, then at least two parts of `[a-z0-9_.-]` (vanilla's resource-location characters).
Code and content use the same top-level resource trees; there is no separate native data folder.

`icon.png` is optional for both kinds. It has no manifest key. The package reader fully validates it once:
a PNG, nonzero square dimensions, at most 512 × 512 pixels and 256 KiB encoded. The launcher shows it in
the mod list, the game on the Mods screen. The scaffold does not create a default icon.

## Limits

| What | Limit |
| --- | --- |
| A registry file, as downloaded | 64 MiB |
| Selected native source files, excluding the manifest, icon and resources | 262,144 files, 64 MiB unpacked in total |
| Content files | 262,144 files (override with `HORIZON_MAX_CONTENT_FILES`; an invalid or zero value falls back to 262,144), 16 MiB each, 512 MiB in total |
| `horizon-mod.toml` | 32 MiB |
| `icon.png` | 256 KiB encoded, 512 × 512 pixels |
