# The launcher's mod browser

Search Horizon's registry and Modrinth for available packs; see how well each one runs before installing it, and install it with its checksum checked. See issue #577. The code is in
`launcher/src/browser.rs` and `launcher/src/browser/`.

## What it offers

Horizon [cannot run Fabric or NeoForge jars](modding/src/start/installing.md#installing-a-mod). It ports what a Java mod
carries as data (blocks, items, recipes, loot tables, tags, worldgen, textures, names) with `horizon-port-pack`, and
says before install which of the mod's features that leaves out. Horizon's own mods (content mods, `.hmod`, and native
mods, `.hmod`) aren't on Modrinth or CurseForge (Modrinth has no `horizon` loader).

| Kind | Goes to | How well it runs |
|---|---|---|
| Java mods (Fabric, NeoForge, Forge, Quilt) | ported into `horizon-mods/<mod id>/` and turned on | Checked from its jar before install: **Works**, **Partly** or **Doesn't run** ([below](#java-mods)) |
| Resource packs | `resourcepacks/` beside `options.txt` | **Works** when made for 26.4.1 ([resource-packs.md](resource-packs.md) lists what Horizon reads). Older packs are **Partly**: they load with vanilla's compatibility warning |
| Modpacks (`.mrpack`, CurseForge zip) | the Modpacks page's import | **Partly**: Horizon runs the mods it can port, from the player's own downloads ([modpacks.md](modpacks.md)) |
| Shader packs (`.hshader` and `shaders/`-format zips) | `shaderpacks/` beside `options.txt` | **Works** for compatible registry builds targeting 26.4.1, 26.4 or 26.3. The launcher checks the registry index before install (a `.hshader` by the game's own check, [shaders.md](shaders.md)). Modrinth shader packs are also available for Horizon; CurseForge is not a search source |
| Data packs (Horizon's registry, Modrinth) | `datapacks/` of the world picked on the **Data packs** tab (`mods install <pack> --world <world>`); not in the Installed list: each world's list on Home has them | **Partly**: Horizon runs a data pack's functions, function tags, predicates and item modifiers, not yet its recipes, loot tables, advancements, other tags or worldgen. The install reads the zip and says what of it runs; a pack with none of those (worldgen only, such as Tectonic) is refused |

Mods, resource packs and shader packs go into the game folder of the instance selected in the sidebar, and the
Installed list, updates and Remove are that instance's: picking another instance reads its list. The page says which
instance it installs into when there is more than one. The CLI's `mods list|install|update|remove|enable|disable` take
`--instance <name>` (default: the selected one). A modpack becomes an instance of its own.

By default a search shows only what runs: Java mods made for 26.4.1, resource packs made for 26.4.1, and every modpack. **Show everything** lists the rest of the kind too, each marked with how well it runs; what doesn't run is
never offered for install.

## Java mods

Before a mod is offered for install, the launcher reads its jar. For each result it picks the version it would
install (the newest for 26.4.1; with **Show everything**, else the newest for 1.21 or later, the versions port-pack
upgrades from), downloads that file with the checks below, and runs `horizon-port-pack check` on it
([modpacks.md](modpacks.md#the-pipeline-horizon-port-pack)): the jar is carried over into a folder content mod and its
class files are read, not run, for what the carry can't take. Two checks run at once; the row says **Checking** until
its answer comes.

- **Works**: content only. Its blocks, items, recipes, loot, tags and worldgen port, and its code only registers
  them. Blocks take the closest vanilla block's shape, hardness and sounds (a block's numbers live in Java code; the
  NeoForge oracle that reads them for modpacks is a developer tool).
- **Partly**: the content ports; the row lists what doesn't: blocks with no vanilla block to copy, recipes of the
  mod's own types, block entities (machines, containers), menus, mobs and entities, blocks and items with behaviour
  of their own, worldgen written in Java, Mixins, the game events it reacts to.
- **Doesn't run**: nothing to port (performance mods, libraries, everything in code), a jar made for 1.20 or older,
  or a mod id with characters Horizon mods can't use (`fabric-api`). Never offered for install.

The answer is kept in `mod-browser/checks-1/<checksum>/` under the game folder, with the carry when something
ports; the jar itself isn't kept. A file is checked once. On ten 26.3 jars a check took 0.2 to 3 s (24 s for an
18 MB jar with 9,360 recipes).

**Install** copies the carry into `horizon-mods/<mod id>/`, turns it on in `horizon-mods.txt` (the game's Options >
Mods lists it) and records it in `mod-browser.json` with its verdict and what didn't port, which the Installed list
shows. Its required mods that port are installed with it; one with nothing to port (a library such as Cloth Config
or GeckoLib) is listed as not ported. A mod that shares its id or a namespace with an installed one is refused. The
game reads mod content when it starts: start it again after installing. **Remove** deletes the folder and turns it
off.

### End-to-end check

`tools/mod_browser_harness.py [--mod SLUG] [--query TEXT] [--keep]` runs the whole path a player takes, in a scratch
game folder: the launcher's `mods search --kind mod`, `mods check` and `mods install` (Modrinth), then the game
opens a survival world with the mod offscreen (horizon-ctl), places one of its blocks, and crafts one of its recipes
from vanilla ingredients on a crafting table and takes the result. It times the world's load with and without the
mod and prints a JSON summary; it exits 1 when a step fails. It needs the launcher, the game and horizon-ctl built
and the prepared 26.4.1 resources in `.local`.

On the Mac mini (M4 Pro, offscreen) with Macaw's Fences and Walls (the default): check 4.0 s, install 3.1 s, world
load 5.4 s without mods and 7.3 s with it (resources 1.1 s and 2.6 s: the mod content folder is built on the first
start); the hedge places and its recipe crafts 4.

## Checks on every download

- The file must come, over HTTPS, from Modrinth's or CurseForge's file servers (`cdn.modrinth.com`,
  `edge.forgecdn.net`, `mediafilez.forgecdn.net`) or, for Horizon's registry, from its release assets
  (`horizon_mods::index::FILE_HOST`; the same files at the address they had before the move to the horizon-rust
  organisation; and the release assets of the repository a registry entry names:
  `browser::download::github_release_asset`).
- Its name must be one plain file name (no folders, `..`, hidden names or reserved characters).
- It is written as `.<name>.part`, hashed as it arrives, and renamed into place only when its size and checksum match
  what the source lists: SHA-512 on Modrinth, SHA-1 on CurseForge (the strongest hash CurseForge publishes). Anything
  else removes the part file and installs nothing.
- A file whose source lists no checksum is refused.

## The Mods page

The launcher's **Mods** page has the five kinds as tabs: **Mods**, **Modpacks**, **Resource packs**, **Shader packs**
and **Data packs**, each with a search field (Enter searches). The sources for a Horizon instance are:

| Tab | Search sources |
|---|---|
| Mods, Modpacks | Horizon registry |
| Resource packs, Data packs | Modrinth (default) or Horizon registry |
| Shader packs | Horizon registry (default) or Modrinth |

A Java instance searches Modrinth for kinds it accepts and Horizon for the others; no source switch is shown. Data packs install into the world picked under the search. On Horizon's registry, **Filters** lists the kind's categories (`horizon_mod_package::index::page::categories`,
named and ordered as on playhorizon.dev) and the tags its projects carry (the 30 most used, `#tag`): a result has
every category and tag picked, and the search words, which also match a project's tags, narrow them further. While
the panel is closed, what is picked stays in view as chips under **Filters**, each with a cross that removes it, and
**Clear filters**. A project's page shows its categories. A Java instance searches Modrinth for mods and resource packs for its version and loader. For a Horizon instance, CLI `mods search --kind mod` labels installable Modrinth results **Not checked** in its text output; it does not inspect their jars. Run `mods check <project>` to check compatibility.

**A project by its name.** Searching Modrinth for `#slug` or `#id` (`#pvc-plus`, `#oKsOeGEg`) asks for that one
project (`GET /project/{id|slug}`), as Prism Launcher does: Modrinth's search leaves unlisted projects out. It is
listed when it is of the tab's kind, whatever the filters and **Show everything** say, with how well it runs;
which of its files is installed follows the usual rules. Only its listed versions are offered: Modrinth's
version list leaves unlisted ones out, and archived ones were withdrawn. A name Modrinth doesn't have finds nothing. The CLI
(`mods search '#pvc-plus'`), MCP and the game's own **Select Resource Packs** → **Add** browser
(`crates/horizon-client-render/src/pack_browser.rs`) read `#` the same way.

Each result is an index row: its summary, author,
downloads, source and licence, how well it runs (and why), **Page** (the project's page on its source) and
**Install** (**Import** for a modpack). A registry result says **from Horizon** only when Horizon made it (author
Horizon, source under github.com/horizon-rust: the site's "Official"); a contributor's reads **by <author>** alone. The Modpacks tab lists the imported packs first, with their coverage
report, **Port** and **Play** ([modpacks.md](modpacks.md)). Installed packs are listed above the results with their version, source,
file and the checksum they were checked against, with **Update to …** when a newer version runs and **Remove**
(asked twice). **Update all (N)** above the list updates every pack a newer version was found for, of every kind,
one after the other; one that fails is named and doesn't stop the others.

**Automatic updates** run at launcher start and before Play for eligible content packages from Horizon's registry, when enabled in Settings. Play waits for them only when the folder is due one — no batch is running and the last run through it was over ten minutes ago: an instance with no registry package installed fetches no index, one updated in the last ten minutes isn't updated again, and the launcher start's updates still running are stopped between two packages and run again once the game exits (so a session can start a few minutes behind the registry). The index comes from the verified registry list: its pinned copy is read before any fetch, as at every browse, install and start (see [Sources](#sources)). They never update a modpack's pinned files or native and wasm code packages. A newer code mod the game loads is announced; when the installed version is the newest one it loads, nothing is said, and other failures are shown. An announcement looks for updates again, so the mod's row in the selected instance offers the version it names, and a launcher left open looks again every ten minutes. Updates that remove content used by worlds wait for an explicit update on the Mods page. Native and wasm updates are explicit too: Play never rebuilds code mods or repins their game revision. The replaced file is retained for recovery if an update is interrupted; recovery runs before checking the automatic-update setting or fetching the registry, even when updates are disabled or the registry is offline. Failed recovery keeps the backup for retry.

### Project pages, filters and icons

A result's title opens its page inside the launcher, not in a web browser: its icon, authors, downloads, followers,
last update, licence and source, how well it runs (for a Java mod, what ports and what doesn't, from its check) with
**Install** or **Import**, the project's links (its page on the source, source code, issues, wiki, Discord,
donations; `https://` only, opened in the system browser), then three tabs: **Description** (the project's Markdown,
drawn by the launcher's renderer), **Gallery** (one image large, a click shows the next; the arrows and the strip of
thumbnails under it pick another; Modrinth's gallery, or the screenshots a registry project lists, which the registry
mirrors beside its icons; no tab when there are none) and **Versions** (each version's date, loaders, game versions,
file and size, and the verdict of any version already checked). The data is `browser::details` (`Source::details`; on
Modrinth `GET /project/{id}` and `/project/{id}/members`, then `/project/{id}/version`).

**Filters** sit above the results: the order (best match, relevance, downloads, follows, newest, updated) and, under
**Filters**, the loader, game version, environment (client, server) and categories, with the values the source lists
for the kind (Modrinth's `/tag/category`, `/tag/loader`, `/tag/game_version`, asked once per run). A loader or version
picked replaces the default (Java mod loaders and 26.4.1 for mods); a version other than 26.4.1 checks and installs the
newest file for 1.21 or later, as **Show everything** does. Changing tabs clears the filters.

**Icons and gallery images** are the projects' own, fetched at run time from the source's image server
(`browser::images`): HTTPS from the hosts listed there only (`cdn.modrinth.com`, CurseForge's `media.forgecdn.net` and
`edge.forgecdn.net`, Fabric's and Forge's own icons, and the registry's GitHub Pages), at most 8 MB each, decoded
(PNG, JPEG, WebP, GIF, at most 8192 pixels a side), scaled (icons 128 px, list rows 80 px,
gallery 960 px) and kept as PNGs in `mod-browser/images/` under the launcher's data folder, which is kept under 128 MB
by dropping the oldest files. After a week an image is asked for again with its server's `ETag` and `Last-Modified`:
an unchanged one costs a 304 and is kept; offline, the cached one stays. A plate with the project's initial stands in
until the icon arrives. Nothing of a project's art is in the launcher or the repository.

**Installed mods' icons** (Home's Mods tab, the Mods page's installed list): Modrinth's project icon for what the
browser installed from it, the URLs asked for in one request (`GET /projects?ids=[…]`) and kept in
`mod-browser/project-icons.json` so they show offline; else the icon a jar names for itself
(`fabric.mod.json`/`quilt.mod.json` `icon`, `mods.toml` `logoFile`), read from the jar off the UI thread and scaled to
the row; else a generic glyph. The tab builds only the rows near the view, so a pack of hundreds costs what a few do.

**Vanilla Minecraft** is marked with Horizon's own grass block (`launcher/assets/logos/grass-block.png`, drawn by
`tools/launcher_grass_block.py` from our palette, not from Mojang's textures): the game-version filter, the Java Edition
tab and plain Minecraft instances show it. No Mojang file or logo is in the launcher or the repository.

**Source logos.** Modrinth's logo is not shown: Modrinth's own repository says its branding is all rights reserved and
"the use of Modrinth branding elements, including but not limited to the wrench-in-labyrinth logo, ... is strictly
prohibited without explicit written permission from Rinth, Inc." (`packages/assets/COPYING.md` in
[modrinth/code](https://github.com/modrinth/code/blob/main/packages/assets/COPYING.md)), and its
[terms](https://modrinth.com/legal/terms) ask for prior written permission to use its marks. Results name their source
in text ("from Modrinth") until Rinth, Inc. agrees.

## Installing, updating, removing

`mod-browser.json` beside `options.txt` lists every file the browser installed: its source, project, version, file
and the checksum it was checked against. The browser replaces or removes only the files it lists; a file of the
same name the player put there is never overwritten.

- **Install** picks the newest version that runs, then its required dependencies, checked before any download: a
  dependency that isn't a pack Horizon loads (a Java mod) stops the install. Dependencies go in first. A resource
  pack still has to be turned on in the game's Resource Packs screen, as in vanilla, and a shader pack picked in
  the game's Shader Packs page.
- **Update** installs the newer version and removes the old file. A native mod is offered the newest version that
  fits the game, never one that doesn't; when none is known to fit, the newest one that only a build can tell about
  ("Not tested with this game"). When the game refuses the installed build of a registry mod and an older
  version fits, its row offers **Install (version) for this Horizon version**, which asks first: going back can lose
  what the newer version added to worlds. A version that can't be checked (offline, say) isn't installed. A file
  changed by hand or a modpack's own mod is left alone.
- **A new game build** can leave installed mods behind. Before an instance that follows the newest build moves to a new
  one, its mods are checked against it (the checks an install goes by). When all load, it moves. When some don't, the
  window asks: it lists the mods with a newer version that fits, which are updated along with the game, and those that are left
  out. **Stay** keeps the build the instance plays, and Home then shows a line with **Update to …** for later; a newer
  build asks again. **Update anyway** leaves mods without a fitting version installed but not loaded. When a listed version can't be
  installed, nothing changes, and the window offers to try again or to go on without that mod. The list includes the libraries
  those versions need. It is checked once more when you confirm: if a mod, a version or an affected world changed
  since, nothing is installed and the question is shown again. Worlds saved with a mod
  that is left out are backed up first; when one can't be, nothing changes either. An update cut short by a crash is
  finished or taken back at the next start. Changing the instance's version during the download stops the update. The instance also
  stays when its mods can't be checked, offline for example, and the check is made again later. Without a window
  (`horizon-launcher update`, `play`) nothing is asked: the instance stays and the command says why.
  `horizon-launcher instance version NAME latest` updates it anyway once its mods can be checked, and with `--without-failed` also without a mod
  whose fitting version can't be installed.
- **Update all**, `horizon-launcher mods update` and automatic updates only go forward, never to an older version.
  `horizon-launcher mods install` stops there too and prints the command that goes back, with `--go-back`.
- **Remove** deletes the file and its entry. Packs installed as dependencies stay.
- **A modpack** is downloaded (checked the same way) into `ports/downloads/`, imported, and ported straight away
  for the selected version when it is prepared (`modpacks::import_and_port`): the jars of the mods Horizon can carry
  over come from the pack's links or Modrinth, and the message says how many of its files play. **Play** on the
  Modpacks tab starts it with every ported mod on together. A ported mod that owns a namespace an earlier one owns
  (the game would refuse it) is left off before the game starts and listed under the pack ("Left off: ..."); the
  coverage list says why each mod that didn't port didn't. A port that fails leaves the pack imported, with **Port**
  to try again. Measured on three packs in [modpacks.md](modpacks.md#three-packs-through-the-mod-browser-measured).

From a terminal (or an agent):

```sh
horizon-launcher mods search faithful                 # --kind mod|modpack|resource|shader|datapack, --everything, --source
horizon-launcher mods check macaws-fences-and-walls   # a Java mod's verdict, what ports and what doesn't (--json)
horizon-launcher mods install faithful-32x            # id or slug; a Java mod is ported, a modpack imported and ported
horizon-launcher mods list                            # --json
horizon-launcher mods update [faithful-32x] [--check]
horizon-launcher mods remove faithful-32x
```

## Sources

**Horizon's registry.** Content mods (`.hmod`), native mods (`.hmod`), modpacks (`.hpack`), resource packs and shader packs (`.hshader`) made for Horizon, reviewed as pull requests in
[horizon-rust/horizon-mods](https://github.com/horizon-rust/horizon-mods) ([modding/src/reference/registry-index.md](modding/src/reference/registry-index.md)). The
launcher reads its `index.json` as Horizon's signed registry list (`dist/registry.json`) pins it by SHA-256 and
size: the list is refreshed from the network at most every ten minutes and read from the verified local copy at
every browse, install and start. The index is fetched as `objects/<sha256>` from the list's bases and kept in
`mod-browser/v2/index-<sha256>.json`, which `mod-browser/v2/record.json` names for the game (`browser/horizon/list.rs`).
With no verified list it lists nothing. It still writes `mod-browser/horizon-index.json` for older games and never
reads it. `HORIZON_MOD_INDEX=<file or https address>` reads a test registry instead, whose files may then be on
disk. Before a result is installed it shows whether its files are signed and, for a mod,
what it may do, in the words of the game's Options > Mods. A download goes to `mod-browser/downloads/` and is moved
into place only after `horizon_mod_package::index::check_file` passes (size, SHA-256, the author's signature when the project
has a key, the file's own manifest against the index). A content mod becomes `horizon-mods/<id>.hmod`, turned on; a native mod becomes
`horizon-native-mods/<id>.hmod`, and the launcher builds it into the game ([modding/src/how-to/native-mods.md](modding/src/how-to/native-mods.md));
`mods disable` and `mods enable` switch it in `horizon-mods.txt`. When the index takes a file down, the launcher turns
it off the next time it reads the index or starts the game, says why, and refuses to install it or turn it back on.

The registry project page shows the libraries for the release offered to your build. **Versions** shows each
release's own requirements. Open a listed library by name to see its project. **Required** libraries install
automatically within the declared version range; **Optional** libraries don't. A missing, withdrawn or
incompatible required library blocks that release. Turn off **Works with my build** to inspect the reason.

A Horizon modpack (`.hpack`) installs as its own profile (`browser/horizon/pack.rs`): `horizon-packs/<id>/` holds the
checked pack, `pack.json` and `home/`, the profile's game folder, where each of the pack's mods is downloaded and checked
like any registry mod and turned on or off as the pack says. Installs and updates add missing config and mod data
files and keep existing ones. Other overrides apply only on first install. A pack whose mod was taken
down installs nothing. It is listed on the Modpacks tab with **Play** and **Remove**, and plays like an imported pack
(`modpacks::apply_profile`). A shader pack goes to `shaderpacks/<file>` once `check_file` has run the game's own
check on it (`horizon_shader_api::check`); a taken-down one is named, for the player to remove.
A modpack can install only if its pinned mods work with this game and include the libraries they require
at matching versions. A different version available elsewhere in the registry can't replace a pack's pin.

```sh
horizon-launcher mods search --source horizon --kind mod <words>   # with whether it is signed and what it may do
horizon-launcher mods install --source horizon <id>
horizon-launcher mods disable <id>
horizon-launcher mods install --source horizon cozy               # a modpack: its own profile
horizon-launcher modpack play cozy
```


**Modrinth.** The public API (`api.modrinth.com/v2`) needs no key. The launcher names itself in its user agent, as
Modrinth asks.

### CurseForge

CurseForge search and downloads through the mod browser are unavailable. The Mods page does not offer CurseForge;
`browser::sources()` registers Modrinth and Horizon's registry, and `--source curseforge` reports it unavailable.
The launcher still recognizes installed CurseForge entries by their source ID and validates their listing links. A mod manifest can still pin a CurseForge file address; when needed, the launcher fetches that jar from the pinned address during installation or launch, checking its hash.

A local CurseForge modpack zip or installed instance can still be imported. Jars come from the player's
installed instance or, when the same file is available by hash, Modrinth. A jar only CurseForge serves
is listed as "CurseForge downloads unavailable".
