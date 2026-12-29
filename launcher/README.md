# Horizon launcher

A small desktop app that installs Horizon builds, prepares them from your own copy of
Minecraft, and starts the client or a dedicated server. Built with [GPUI Fast](https://github.com/longbridge/gpui-fast),
a fork of Zed's UI framework [GPUI](https://www.gpui.rs) that draws unchanged views from the last frame;
it has its own Cargo workspace and is not part of the game's builds.

![Play](docs/play.png)

The opening, then Play ([clip](docs/opening.webm)):

![Opening](docs/opening-1.png)

## What it does

- **Versions**: lists the published builds of horizon-rust/horizon (the current Nightly, the last
  week's, then the releases from before), installs the build for this platform into its own
  folder, and removes it again. **Import a game build…** takes a `horizon-client` you have (one
  built on your fork's Actions, or the zip holding it) and installs it as `imported-<date>-<sha>`:
  a copy of the selected release or Nightly's folder, game files included, with that program as the
  game. Nothing signed that program, so the launcher asks first and imports it only if you trust it
  (so does dropping one on the window). Imported builds are listed apart as unsigned, and no update
  replaces them.

  **Joining a 26.3 server?** The **Outdated · Unsupported** label in **Installation** refers to the
  old client build. Launch 26.4.1 and join from **Multiplayer**. Horizon has
  [built-in support for older servers](../docs/native-client.md#older-servers).
- **Move data to another drive**: Settings → About → Data folder → Move… copies the launcher's
  installations, downloads and account files, the game's worlds and instances, and managed native
  build data to an empty folder. Close games and servers and wait for active jobs first. The launcher
  exits while the copy is verified, switches its location only after success, then reopens. Old folders
  remain as recovery copies and still use disk space; verify your worlds and instances before removing
  them yourself. External Minecraft/server folders and paths embedded in custom launch commands stay
  unchanged. Links/junctions and overlapping roots are refused; on Windows, destinations may contain
  spaces or non-English characters and build tools automatically use a compatible ASCII directory when
  needed ([docs/launcher-data-location.md](../docs/launcher-data-location.md)). Copy or commit failure leaves the original location selected.
  The location pointer is independent of the moved folders, at the platform config directory's
  `horizon-launcher-location/location.json`. `HORIZON_LAUNCHER_LOCATION_FILE` selects an alternative
  absolute pointer file for portable installations. Nonempty `HORIZON_LAUNCHER_HOME` and `HORIZON_HOME`
  still override their respective roots; remove these overrides before using Move. A missing destination
  fails explicitly instead of silently creating empty data in the default location.
- **Play**: prepares resources as `PLAY.txt` describes (your launcher's Minecraft install, the
  server jar from that version's own json, and Java 25) and copies its sounds from your
  launcher's asset store (`horizon-prepare sounds`; a launcher install without them only
  leaves the game silent), then starts the client. Cancel or close the launcher to stop
  preparation, including its Java processes. A version with matching preparer sources uses
  the launcher's copy of `horizon-prepare`, else that version's own; versions released before it
  still prepare with their Python script and need Python 3.10+. Before importing,
  preparation reuses checksum-verified game jars and libraries from the current
  or another installed Horizon version, so the original Minecraft install is
  only required when no valid imported copy exists.
- **Download and prepare**: for a signed-in account that owns the game (asked again first),
  the launcher downloads the pinned version from Mojang itself (piston-meta, piston-data,
  libraries.minecraft.net, resources.download.minecraft.net; never a mirror) into `minecraft/`
  in its data folder, in the official launcher's layout: the version file, the client jar, this
  system's libraries, the asset index and the assets. Every file must have the size and sha1
  Mojang lists. The Play page shows how far it is and has Cancel; files already whole are kept,
  so the next try goes on from there. **From my install** prepares from the player's own launcher
  instead, and an install that lacks the version falls back to the download. **Play** on a version
  not prepared yet does it all for an owner, as the official launcher does: it prepares from the
  install when there is one, else downloads (with Mojang's Java when no Java 25 is installed), then
  starts the game. With no install on the computer the Play page offers the download alone and the
  Minecraft folder row says none is needed. Without an owner,
  the Play page asks to sign in first. `horizon-launcher prepare --download`.
- **Mods**: tabs for Mods, Modpacks, Resource packs, Shader packs and Data packs search Horizon's
  registry and Modrinth, depending on the tab and selected instance
  ([source matrix](../docs/mod-browser.md#the-mods-page)). Java instances search Modrinth for mods
  and resource packs for their version and loader. Install puts a file in
  the game folder only after its SHA-512 matches, and a
  modpack goes to the Modpacks page; installed packs show their source and checksum, with Update,
  **Update all** and Remove ([docs/mod-browser.md](../docs/mod-browser.md)).
- **Modpacks**: import a Java modpack (a Modrinth `.mrpack`, a CurseForge zip, or a Prism,
  MultiMC or CurseForge instance folder; the page lists the ones other launchers keep on this
  computer, each a click away) and see its coverage report: per mod, ported, partial,
  not yet or not needed, with the reason ([docs/modpacks.md](../docs/modpacks.md)). **Port**
  gets the jars of what this computer can port today (content mods with data and assets only)
  the player's own way: copied from a folder they have, or downloaded from the pack's own links
  or the same file on Modrinth's CDN, hash checked; files only CurseForge has come from your
  installed instance; downloads from CurseForge are unavailable. It carries them over for the selected version, and
  **Play** starts the game as the pack's own profile (`ports/<pack>/home/` in the game's home:
  its own saves and options) with those mods. Nothing is uploaded or shared: mod jars and ports
  stay on this computer.
- **Servers**: host a world for friends with buttons. **Create a server** asks for a name, a world
  (a new one, with an optional seed, or a copy of one of your single-player worlds), the game mode,
  difficulty, most players, who can join (friends only, the default, or anyone with the address)
  and your agreement to the Minecraft EULA; with the defaults (tick the EULA, press Create) you get
  a friends-only survival world with you as its operator. Each server then has **Start**, **Stop** and **Restart**, its state (also
  when it crashed and was restarted), players online with their heads, TPS, MSPT and RAM, the
  address friends on your network type with **Copy**, a console that takes commands, **Open the
  web panel**, and four tabs: **Overview**; **Players** (online players with Make operator, Kick
  and Ban; who may join, with Friends only, Let in and Remove; Unban); **Settings** (the message
  in the server list, game mode, difficulty, PvP, most players, view and simulation distance,
  port, account checks, **Run in the background and at login**); **Backups** (Back up now, the
  list with dates and sizes, Restore with a confirmation, Back up automatically, and **Updates**:
  Check for updates, Update now with its automatic rollback, and how many older versions to
  keep). Changes the running game can take apply at once, the others say "Restart to apply".
  Everything goes through `horizon-server` itself ([docs/hosting.md](../docs/hosting.md)):
  the launcher copies a prepared version's programs and game files into `server-runtime/` laid
  out as `install.sh` does, runs `horizon-server init`, `config`, `start`, `backup`, `restore`,
  `update` and `service` there, and talks to a running server through its control API. Problems
  are said in plain words, with a button when there's a fix (another port, the game files, the
  EULA).
  **Friends over the internet** (on Overview) uses Tailscale: it says whether Tailscale is
  installed and signed in (with Install, Sign in and Check again; signing in is always yours, in
  Tailscale's own app or page), shows this computer's Tailscale name and address with **Copy**,
  and invites a friend to this one computer: in the admin console, or here with an access token
  you make there. Horizon saves the token in its encrypted secrets file on macOS and uses the
  system keychain elsewhere. The panel also lists invitations with Withdraw /
  Stop sharing and offers **Limit them to Minecraft**: when your tailnet has Tailscale's default
  access controls, one click changes them so friends you share with reach only the server's
  port (Remove the limit undoes it); custom access controls are never rewritten, the page gives
  the rule to add instead. Horizon never turns on Funnel.
  **Open the router port by itself** (on Overview, off by default) asks the router to forward a
  running server's port to this computer, with the same code Play with Friends uses (PCP, then
  NAT-PMP, then UPnP; `crates/horizon-friends/src/portmap.rs`). The address it forwards to is that
  of this computer's connection to the internet, so behind a VPN that carries all traffic it can
  be the VPN's. The port is opened once the Servers page has seen the server
  running, renewed while the server runs, asked for again a minute after a failure, and
  removed when the server stops, the switch goes off or the launcher closes normally. Removal is
  best effort: closing waits up to 30 seconds for it, and a router that does not answer in that
  time keeps the mapping until its lease ends, as after a crash. Closing normally includes closing to update: the server keeps running through the update, and its port is opened
  again when the new launcher's Servers page sees it. Only the launcher window does this, so a
  server run from the command line, or in the background while the launcher is closed, has no
  mapping. After a crash the router's lease (an hour) ends the mapping; on a router that only
  gives permanent UPnP leases the port is not opened, since nothing would end it. The page says which method opened it and at which address and
  port, or why the router did not; what the router answered is not proof that friends can join.
  It is `router_port` in `settings.json`.
- **Instances**: separate game folders, each with its own worlds, options and packs. The game's
  folder stays the first one, "Horizon", exactly where it was; imported and registry modpacks are
  instances too, in their own folders as before; new ones go to `instances/<name>/` in the game's
  folder, empty but for the player's options and name, or a copy of another instance (never its
  sign-in sessions, logs or data collection state). Names, icons (a block or item texture from the
  player's prepared files, or a colour) and groups are kept in `instances.json` in the launcher's
  data folder, so renaming moves nothing. Every instance follows the launcher's data collection
  answer and No AI. In the window, **+** beside Instances makes one, the sidebar lists them by
  group (click one to play it), and Home's Instance row has Edit (name, group, icon), Copy and
  Open folder. The Instance row shows its play time and when it was last played: every run started
  from the window or `horizon-launcher play` adds to it (`instance list` shows it too). Once
  others were played too, Home and `instance list` add the time across all instances, which keeps
  that of deleted ones. A Horizon instance on **Latest** follows the newest installed Nightly.
  Pick a specific build in **Installation** to keep an instance and its worlds on that version.
  Choose **Latest** again to resume updates. `horizon-launcher instance list` shows which build
  each instance follows or keeps.
- **Export**: Home's Instance row has **Export…**: the selected instance (or a port) as a `.mrpack`
  (Modrinth's modpack format: resource packs the browser installed from Modrinth are listed by
  their download, the rest is in `overrides/`) or a `.zip` of the game folder's layout, with the
  worlds switched on. It is written to `exports/` in the launcher's data folder (**Show in
  folder**). Only settings (options.txt, horizon-*.txt, servers.dat), resource and shader packs,
  `horizon-mods/` and `config/` go in: never logs, screenshots, backups, caches or account files;
  a world goes without `playerdata/`, `stats/` and `advancements/`, and its level.dat without the
  player's UUID. `horizon-launcher instance export [<instance>] [--format mrpack|zip] [--world
  <w>]… [--out <file>]`.
- **Import by dropping a file**: a file dropped anywhere on the window is imported for what it is
  (`horizon_launcher::import`). A shared instance (a `.mrpack` that needs no mod loader, such as
  Export writes, or a game folder `.zip`) becomes a new instance, opened on Home. Its `.mrpack`
  downloads come from Modrinth with their SHA-512 checked, and only what an instance keeps is
  taken, inside its folder. A Java modpack goes to the Modpacks import, and a resource or shader
  pack into the selected instance. A data pack is pointed at the world rows, and the Packs section
  and the world rows keep taking their own drops. A note in the corner says what happened.
  `horizon-launcher instance import <file>`.
- **Maximum memory** (Java instances): set the Java heap limit (`-Xmx`) with the slider or
  a value such as `4096` or `4gb`. Leave the box empty to restore the default (4096 MB).
  Find it on Home in the classic layout, or in the instance’s Edit dialog in the glass layout.
- **Launch options**: Home's Instance row has **Launch…**: per instance, a shell command run in its
  folder before the game (the game starts only if it succeeds), a wrapper the game runs through
  (`nice -n 5`), and environment variables (`NAME=value OTHER="two words"`), kept in
  `instances.json` (`horizon_launcher::launch`). The game stays one process the launcher follows:
  on Unix `/bin/sh` runs the command and then `exec`s the wrapper and the game, whose words pass
  through `"$@"` untouched; on Windows `cmd /C` runs the command to its end, then the wrapper and
  the game start with their words as they are, never through cmd. While that command runs, Play's
  Stop (Cancel in the classic layout) ends it with what it started, and so does closing the
  launcher. On Windows a wrapper that is a shell (`cmd` or PowerShell) can't join
  a server or open a world: it would read their names as commands. Both the window's Play
  and `play` use them. `horizon-launcher instance launch <instance> [--pre-launch …]
  [--wrapper …] [--env …]` (an MCP agent needs `confirm: true`: it sets commands Play runs).
  On Linux the panel also has switches for what the computer has: **GameMode** (`gamemoderun`
  on the PATH), **MangoHud** (`mangohud`), and, with two graphics cards under
  `/sys/class/drm`, the **dedicated graphics card** (`DRI_PRIME=1`, or NVIDIA's
  `__NV_PRIME_RENDER_OFFLOAD`, `__VK_LAYER_NV_optimus` and `__GLX_VENDOR_LIBRARY_NAME` when its
  driver is loaded). A switch whose tool is gone does nothing. `instance launch --gamemode
  on|off --mangohud on|off --dedicated-gpu on|off`; `HORIZON_LAUNCHER_LINUX_TOOLS` makes any
  system show them, for tests.
- **Desktop shortcut**: Home's Instance row has **Shortcut**: a shortcut on the desktop that plays
  the selected instance without opening the launcher (`horizon-launcher play --instance <id>`).
  A `.desktop` file on Linux (also put in the applications menu, and marked trusted with `gio`
  where it exists), a small app with Horizon's icon on macOS, a `.lnk` on Windows
  (`horizon_launcher::shortcut`). **Remove shortcut** moves it to the trash; it is found by the
  instance id inside it, so a rename doesn't lose it. `horizon-launcher instance shortcut
  [instance] [--remove]`; `HORIZON_LAUNCHER_DESKTOP` points it at another folder.
- **Steam shortcuts on Linux**. Edit an instance and choose **Add to Steam** for that
  instance or for Horizon Launcher. In the blocky look, use the Instance row on Home.
  The shortcut uses the selected [Microsoft account](../docs/microsoft-account.md).
  On SteamOS with one Steam account, Horizon asks the running client to import new
  shortcuts through the same desktop action as Dolphin. Check the library to confirm.
  For other native Linux installations, multiple profiles, or any change to an existing
  shortcut, exit Steam in Desktop Mode first. Pick the Steam account number if asked.
  Open Steam again after editing. Leave compatibility tools off.
  **Add to Steam** again updates a renamed instance. **Remove from Steam** removes its
  entry. Remove shortcuts before deleting an instance. You can also remove them in Steam.
  A shortcut uses the exact instance folder ID. A new instance reusing that ID can take
  its place. Keep the launcher at the same path through updates.
  Offline edits preserve the Steam app ID, artwork references and other fields. They save
  a private `shortcuts.horizon-*.bak` beside each existing `shortcuts.vdf` before replacing
  it. Don't start Steam or run another shortcut editor during the change. To restore,
  exit Steam and copy the matching backup over `shortcuts.vdf`.
- **Accounts and quick switch**: the top bar's account chip opens a menu of everyone who can play:
  each signed-in Microsoft account, the offline names the player keeps, and the name the game
  made up (`horizon-player.txt`). Picking one plays as it from the next Play; a signed-in
  account that owns the game plays online, while offline names play without one
  ([Microsoft accounts](#microsoft-accounts)). Settings > Account adds offline names
  (3 to 16 letters, digits or `_`; the game gets `--name`) and forgets them, skin and cape
  files included, and rolls the game's made-up name for a new one; the Console's Share log
  takes the names out of the log too. `horizon-launcher account offline
  [NAME]`, `account select <name>` (an account or an offline name), `account forget-offline
  <name>`.
- **Appearance** in Settings lets you choose a theme and accent, adjust glass and blur, change
  motion and effects, and set a picture behind Home. Each theme has its own look. The launcher
  copies a custom background (PNG, JPEG or WebP) into its data folder. From the command line use
  `horizon-launcher settings accent NAME|#rrggbb|DEGREES` or
  `settings background PATH|default`.
- **Language**: 87 languages (English plus 86 translation tables in `launcher/lang/<code>.json`).
  The window follows the system's language unless the player picks one in Settings → Launcher
  (each named in itself); a string a table lacks shows in English. Translations are Horizon's own
  ([docs/translations.md](../docs/translations.md)); a test fails when
  the code asks `tr("…")` for a string a table lacks, or a table keeps one the code dropped.
  `horizon-launcher settings language system|<code>` (for example `en`, `fr`, `de`, `zh`, `pt-br`).
- **Skin and cape**: each offline name's, and the game's own name's, **Skin:** in Settings > Account
  (the pencil on its chip in the glass look, or Skin: in the top bar's list) shows the front of its
  skin and cape, takes a skin PNG (64×64, or the older 64×32) and a cape PNG (64×32), and picks
  classic or slim arms. The launcher keeps copies in its `skins/` folder and gives the game
  `HORIZON_OFFLINE_SKIN`, `HORIZON_OFFLINE_SKIN_MODEL` and `HORIZON_OFFLINE_CAPE` when that name
  plays, drawing them on the local player. The game's own name keeps its look under a reserved key
  (`skins::GAME_LOOK`), so **New name** doesn't lose it. A Microsoft account's skin and cape: coming
  soon, with sign-in. `horizon-launcher account skin <name> [FILE] [--model classic|slim]
  [--cape FILE] [--no-skin] [--no-cape]`.
- **Game folder**: Settings > Game's **Game folder** is where the game keeps its saves,
  `options.txt` and packs; the Horizon instance plays in it. **Change** picks a folder you already
  play in, or an empty one (nothing is moved), **Open** shows it and **Use the default** goes back
  to the data folder's. **Minecraft folder** beside it is the Java Edition install the launcher
  reads the game's files from, which the folder menu on Play picks too.
- **Console**: Choose **Game** for game output or **Launcher** for startup, installation, Play
  and data move diagnostics, even before a game has run. Both have search (every word, any
  case), Follow to keep the newest line in view, Copy and Open logs folder. Warnings and
  errors stand out. On **Game** only, **Share log…** uploads the log to [mclo.gs](https://mclo.gs), a paste
  service for Minecraft logs, only after the player confirms; the home folder, the user name and
  the account names are taken out first (`horizon_launcher::game_log`), and **Delete it** removes
  the paste. `horizon-launcher share-log [--instance]` and `unshare-log <id:token>`;
  `HORIZON_LAUNCHER_PASTE_URL` points it at a test server.
- **Worlds**: Home lists the selected instance's worlds (picture, mode, version, last played,
  size). **Back up** zips one into the instance's `backups/` as the game's Make Backup does
  (`<date>_<time>_<folder>.zip`); **Copy** puts "<name> (1)" beside it; **Delete** moves it to the
  system's trash after a confirmation; **Open folder**. The same from the command line:
  `horizon-launcher worlds [list|backup|copy|delete] [--instance <name>]`.
  **Play** on a world starts the game straight into it. **Data packs** opens the world's
  `datapacks/` under its row: what is there (and which the game has turned off), **Add data pack…**,
  and **Remove** (to the trash); a data pack `.zip` dropped on a world goes into it. The game turns
  a new one on when the world opens. From the command line: `horizon-launcher worlds
  datapack-list|datapack-add|datapack-remove <world> …`. The Mods page's **Data packs**
  tab finds them on Modrinth and installs one into the world picked there (`mods search --kind
  datapack`, `mods install <pack> --world <world>`), saying what of it runs in Horizon.
- **Packs**: Home lists the selected instance's resource packs and shader packs, each with a switch.
  The choice is the game's own: `resourcePacks` in options.txt (a pack turned on goes on top, as
  the game's Resource Packs screen does) and `pickedShaderPack` in `horizon-graphics.txt` (one shader
  pack at a time). **Add pack…** or a `.zip` / `.hshader` dropped on the section copies it into the
  right folder; **Remove** turns it off and moves it to the trash after a confirmation. From the
  command line: `horizon-launcher packs [list|add|on|off|remove] [--kind resource|shader]
  [--instance <name>]`.
- **Screenshots**: Home shows the selected instance's newest screenshots (what F2 saves in its
  `screenshots/` folder) and all of them on request. Clicking one opens it over the window (← and →
  step through) with **Copy** (the picture, to the clipboard), **Open**, **Show in folder** and
  **Delete** (to the trash, after a confirmation). From the command line:
  `horizon-launcher screenshots [list|delete] [--instance <name>]`.
- **Java** (for the Minecraft: Java Edition instances to come): the runtime a version's JSON asks for
  (`javaVersion`: its major exactly, Java 8 before that field), found among Mojang's runtimes Horizon
  downloaded (`minecraft/runtime/` in its data folder, the one preparing uses) and the Java homes installed
  on this computer, read from their `release` files without starting them; when none has that major,
  Mojang's runtime is downloaded; an instance may name its own Java home instead.
  `horizon-launcher java [list|install]`.
- **Multiplayer**: Home lists the selected instance's servers, the game's own Multiplayer list
  (`servers.dat`, each with the picture the game last saw). **Join** starts the game straight into
  one; **Add server** and **Remove** (after a confirmation) change the file the game reads,
  keeping every field the launcher doesn't show and the servers joined with Direct Connection. The
  same from the command line: `horizon-launcher multiplayer [list|add|remove] [--instance <name>]`
  and `horizon-launcher play --server <address or name>`.
- **Patch notes**: each release's notes, newest first, with a link to Horizon's Open Collective. Quiet "Sponsor", "Discord" and "Website" links sit in the sidebar footer.

Data lives in the platform's data directory (`~/.local/share/horizon-launcher` on Linux,
`~/Library/Application Support/horizon-launcher` on macOS, `%APPDATA%\horizon-launcher` on
Windows): `versions/<tag>/`, `server-jars/`, `server/`, `settings.json`, and for the Servers
page `servers.json` (the list), `servers/<name>/` (the servers created there) and
`server-runtime/` (the programs and game files they run).

- **Settings**: install new Horizon versions automatically (on unless you turn it off; the
  selected version only moves to the new one if you were on the newest),
  what the window does while you play (stays by default; Minimise, or Hide on macOS, puts it away
  when the game starts and brings it back to the front when the game closes; `settings
  while-playing stay|minimize|hide`), the game's extra command-line arguments, an HTTP proxy for
  downloads, and the launcher's own version and update state. On Windows ARM, **Game
  architecture** chooses Automatic, x64 or ARM64 independently from the launcher; automatic
  preserves the launcher's architecture, and a release without ARM64 uses the signed x64 build.
  A changed choice reinstalls the selected version when automatic updates are on, and the game
  won't launch an installed build that conflicts with a manual choice. `horizon-launcher settings
  game-architecture auto|x64|arm64`.
- **Updates**: Horizon ships only [Nightlies](../docs/release-flow.md#nightly-only). The launcher
  checks the signed release list and installs the current Nightly as `nightly-<date>-<commit>`.
  Existing pins and mod holds are kept. When upgrading from older instance settings or a single
  global selection, the launcher pins the build an instance played if **Latest** would change it.
  Cleanup protects pinned builds and leaves manually installed Nightlies alone. Worlds stay in
  the game's folder. The Versions page still offers older Nightlies, `vX.Y.Z` releases and Alpha
  pre-releases for manual installation.
- **Game arguments**: extra arguments added to the game's command line (for example
  `--render-distance 16`), one line where quotes group a word with spaces. They are appended after the
  launcher's own arguments, kept as `game_args` in `settings.json`, and apply the next time the
  game starts. `horizon-launcher game-args "<line>"` sets them too, and `play --arg <ARG>` passes
  one for a single run.
- **Wasm compile budget** (game runtime, not a launcher preference):
  `wasm.compile_timeout_secs:120` in the client's `options.txt` (the resolved
  `--player-dir` when supplied, otherwise the selected instance) allows 120 seconds
  per uncached module on the Unix child-compiler path. Remove the line for the
  `5 + 300 / available_threads` seconds default. Invalid values publish a refusal
  and exclude the wasm package's code and content rather than silently defaulting.
  An unavailable/untrusted Unix cache or failed compiler refuses compilation instead
  of dropping the deadline. Dedicated servers use
  `"wasm.compile_timeout_secs" = "120"` under `server.toml`'s `[properties]`.
  Restart the game/server after editing. Windows currently compiles in process
  without this child deadline; see the [runtime reference](../docs/modding/src/how-to/wasm-mods.md#compilation-time-setting).
- **Proxy**: when the internet here needs one (a school's, an office's, a country where a host is
  unreachable), Settings' Proxy takes the `http://host:port` or `socks5://host:port` address your
  proxy app listens on, and
  every download goes through it: Horizon's releases and the launcher's own update, Minecraft's
  files and Java from Mojang, Modrinth, CurseForge, Horizon's mod registry, pictures, Microsoft
  sign-in, and the jars a modpack import fetches. It is kept as `proxy` in `settings.json`, and
  `horizon-launcher settings proxy http://127.0.0.1:7890` sets it too ("default" removes it).
  Without one, `HTTPS_PROXY` and `HTTP_PROXY` are used when the launcher is started with them, and
  `NO_PROXY` names the hosts to reach directly, a modpack import's jars included. A server on this
  computer never goes through it.
- **Links**: the Discord invite, the Open Collective page and the website come from `launcher/links.json` on main
  (`{"discord": "...", "sponsor": "...", "website": "..."}`), so they change without a launcher release. Offline,
  the launcher uses the same values built in; an empty address hides its button. An optional `"min_launcher":
  "0.2.80"` names the oldest launcher that may stay in use, for a release known to be broken: an older one that
  updates itself installs the update it downloads and restarts at once, or when its window closes while a game
  it started runs. A failed update says why and the launcher goes on. Unset, nothing changes.

Long pages, dialogs, the server console and data previews have a visible scrollbar when
their content overflows. Drag the thumb or click the track to navigate without a mouse wheel.
When the top bar's page tabs overflow, an arrow on a fading edge shows each side with more tabs
(`src/nav_strip.rs`); the arrows go at the ends and when all tabs fit. They fade in and out over
150 ms, and a click scrolls three quarters of the strip over 240 ms; another click goes on from where
that one is headed, and the wheel stops it. Performance mode and reduced motion make both instant.

A mouse wheel's notch glides over 240 ms instead of jumping (`src/glide.rs`); trackpads scroll as
they are. Performance mode and reduced motion (`HORIZON_LAUNCHER_MOTION=off`) turn the glide off.

A controller drives the launcher while its window is in front, as a Steam Deck in Game Mode needs
(`src/gamepad.rs`, read with gilrs as the game reads pads): the D-pad or the left stick moves the
focus to the nearest control that way (`src/pad_nav.rs`), A presses it (the first press, with
nothing focused, goes to Play), B goes back as Escape does, LB and RB change the page and the right
stick scrolls. The pointer follows the focus, so a row shows its buttons. A on a text field opens
Steam's keyboard on a Steam Deck. A control is reachable when it goes through `keyboard()` (Tab
reaches it too) and a text field when its box carries `pad_nav::field`.

Pages and Home's landscape fill the window as it resizes. The title bar is transparent over the
launcher on every platform: Windows keeps native dragging, resizing, Snap, minimize,
maximize/restore and close; Linux keeps the same controls in its client-side title bar, while
macOS keeps its native traffic-light controls.

## Updates

The launcher checks for a newer Nightly at startup and every 30 minutes while open. Home offers
the update for Horizon instances on **Latest**.

Releases come from Horizon's signed releases list ([docs/security.md](../docs/security.md)). The launcher keeps
the verified roles and lists in `dist/` in the data folder and asks for newer ones at most every 5 minutes, from
`https://dl.playhorizon.dev` and the other hosts the list names (`HORIZON_DIST`, space-separated
`https://…/{tag}/{file}` templates, replaces the built-in host; an invalid value stops downloads rather than
falling back). Offline, the saved list is used. Every file, source and launcher update is checked against the
SHA-256 and size the list pins; a launcher update also needs its `SHA256SUMS` signed by the launcher key. A list
more than 14 days old shows "Horizon's update list is N days old". A saved list that no longer verifies stops
new downloads (installed versions still start) until `horizon-launcher dist-reset`, which fetches it again.

It also updates itself from GitHub releases tagged `launcher@X.Y.Z` (the game's are `nightly`, and
`vX.Y.Z` before 2026-10-28; neither is ever taken for the other). Before 0.2 they were `launcher-vX.Y.Z` and `vYYYY.MM.DD`:
every 0.2 tag counts as newer than all of those ([docs/versioning.md](../docs/versioning.md)). It downloads the new build, checks it
against the release's signed `SHA256SUMS`, and says "A new version is available" in the sidebar with
**Update**: the window closes, the launcher's own file runs again as the installer (`apply-update`,
`src/update_handoff.rs`), which waits for the window's process to exit, puts the new launcher in place (the
binary, the `.app` bundle or the AppImage) and starts it. Until then the sidebar says it installs when the
launcher closes: closing the window installs it the same way without the restart, so the next start is the new
launcher, and a game started from the window keeps running. Quitting for a data move drops it, and the next start
checks again. When the installer can't put it in place, the old launcher stays (after **Update** it starts again)
and says why at its next start. Each process stages in its own folder, and the installer checks the signed
SHA-256 again before anything goes in; when the launcher in place is already that version or newer, it changes
nothing. Servers keep running through **Update**. A copy that can't replace itself says so at once and offers
**Download again** (the website's install page): one in a read-only folder (the disk image, or the read-only copy
macOS runs a downloaded app from until it is moved to Applications), or on Windows one running from the temporary
folder, as a program opened inside a `.zip` does. `horizon-launcher update` replaces it at once. Development builds and
`HORIZON_LAUNCHER_NO_SELF_UPDATE=1` never replace themselves.

On Linux the release also comes as an AppImage, `horizon-launcher-linux-x86_64.AppImage`: one file
to download, make executable and run, with no installation and no `libfuse2` (its runtime mounts
the image where FUSE 2 is there and unpacks it where it is not). It is the same binary as the
`.tar.gz`, with the libraries GPUI needs beside it; glibc, the graphics drivers and the session's
D-Bus stay the machine's, so it needs glibc 2.35 or newer (Ubuntu 22.04, Debian 12, Fedora 36 and
newer). Subcommands run directly from the AppImage file without unpacking it, for example
`./horizon-launcher-linux-x86_64.AppImage native-lock <folder>`. A launcher running from one
replaces the AppImage itself when it updates (`$APPIMAGE`), and the menu entry it writes starts the
AppImage rather than the copy inside the image, which is gone when the launcher exits.

On Linux a release build that starts writes its applications-menu entry only when there is
none, or when the program the entry starts (its `TryExec`, else its `Exec`) no longer exists.
An entry pointing at another launcher that works is left alone, so a test or development build
never takes it over. Turning the Settings switch on, or `horizon-launcher desktop-entry`,
points the entry at this launcher whatever is there.

Linux packagers can set `HORIZON_LAUNCHER_DESKTOP_EXEC` to a wrapper's absolute path.
Menu entries the launcher writes then start that wrapper, which can
set `HORIZON_LAUNCHER_NO_SELF_UPDATE=1` to keep launcher updates with the package manager.

Launcher releases are automatic ([docs/release-flow.md](../docs/release-flow.md)): when main changes the
launcher, `horizon-prepare` or `horizon-theme`, the `launcher` workflow builds Linux, macOS, Windows x64 and
Windows ARM64 and publishes `launcher@X.Y.Z` (the next patch on the release line in `.github/release-line.txt`;
a `feature` label lists the change under "New" rather than bumping the minor version) with `horizon-launcher-linux-x86_64.tar.gz`,
`horizon-launcher-linux-x86_64.AppImage`, `horizon-launcher-macos-arm64.zip`,
`horizon-launcher-macos-x64.zip` (Intel Macs), `horizon-launcher-windows-x64.zip` and
`horizon-launcher-windows-arm64.zip`, never marked latest. The version is built in from the tag
(`HORIZON_LAUNCHER_VERSION`); `Cargo.toml`'s version is only what local builds report.

Windows also publishes `horizon-launcher-setup.exe` (x64) and `horizon-launcher-setup-arm64.exe`: the launcher's own
binary under another name, which opens
a per-user setup instead of the window (no administrator). By default it copies itself to
`%LOCALAPPDATA%\Programs\Horizon Launcher\horizon-launcher.exe`. Choose **Change** to install directly in
the folder you select. Setup makes the Start menu shortcut (and the desktop one if asked) and an entry in
*Apps & features*, then starts the copy. For scripts, `horizon-launcher-setup.exe setup --quiet
[--dir <folder>] [--desktop-shortcut]` uses the `Horizon Launcher` subfolder unless `--dir` already names it or is where
the launcher is installed. Without `--dir` it updates the install there is, or uses the default folder when that
install's `horizon-launcher.exe` is gone (name its folder with `--dir` to put it back there).
`horizon-launcher.exe uninstall` (or `... uninstall --quiet [--remove-data]`) removes the launcher's files,
shortcuts and registry entries. A folder with a custom name and any unrelated files stay. The game's folders are never touched, and the
launcher's data folder only with `--remove-data`. An installed launcher keeps updating itself, so the
uninstaller at that path is always the newest one.

## Command line

Generate shell completions without opening the window:

```sh
horizon-launcher completions bash > horizon-launcher.bash
horizon-launcher completions zsh > _horizon-launcher
horizon-launcher completions fish > horizon-launcher.fish
```

Elvish and PowerShell are also supported (`completions elvish` and
`completions powershell`). Source the generated script from your shell configuration,
or install it in your shell’s completion directory. Packagers can generate these
files at build time and install them in the corresponding system directories.

The same binary is a command-line tool; without a subcommand it opens the window. On
macOS, Horizon.app's first start links `horizon-launcher` into `~/.local/bin` and puts that folder
on your shell's PATH (one marked line in `~/.zshrc`, `~/.bash_profile`, fish's
`conf.d/horizon.fish` or else `~/.profile`), so Terminal finds it; `horizon-launcher cli-path
--remove`, or the switch in Settings › About, takes it away again. On Windows it
is a windowed program, so a desktop start opens no terminal; a subcommand writes to the terminal
it was typed in, or to the pipes and files it was given (MCP keeps its stdio). Interactive `cmd`
and PowerShell don't wait for a windowed program: they show the prompt again before its output
and don't set `%ERRORLEVEL%` / `$LASTEXITCODE`. Scripts that need the exit code use
`start /wait horizon-launcher …` or `Start-Process -Wait`, or read its output through a pipe.

    horizon-launcher versions [--installed]       releases on GitHub, or what is installed (* = selected)
    horizon-launcher install <tag|latest>
    horizon-launcher remove <tag>
    horizon-launcher import-build <path> [--version <tag>] --trust-unsigned   a game program you have, as its own version
    horizon-launcher prepare [--minecraft <dir> | --download] [--version <tag>]
    horizon-launcher play [--version <tag>] [--instance <name>] [--arg <ARG>]...   start the client; --arg passes an extra argument through (repeatable)
    horizon-launcher server [--dir <dir>] [--version <tag>] [--accept-eula]
    horizon-launcher notes [<tag>]                  patch notes as plain text
    horizon-launcher links                          the Discord, sponsor and website links
    horizon-launcher game-args [<line>]             show or set the extra arguments the game starts with
    horizon-launcher update [--check]               Horizon and the launcher
    horizon-launcher logs [--lines N] [--crash|--launcher]     the game's log, its newest crash report or the launcher log
    horizon-launcher account [list]                 the Microsoft accounts signed in (* = plays)
    horizon-launcher account sign-in                sign in in your browser with a code
    horizon-launcher account sign-out <name>
    horizon-launcher account select <name>          play as this account
    horizon-launcher account offline                play without an account
    horizon-launcher instance [list]                the instances and their game folders (* = Play starts it)
    horizon-launcher instance create <name> [--copy <instance>]   empty, or a copy of one's worlds, options and packs
    horizon-launcher instance create <name> --minecraft <1.21.4|latest|latest-snapshot>   a Minecraft: Java Edition instance
    horizon-launcher instance versions [--snapshots] [--old]   the Java Edition versions, from Mojang's list (kept for offline)
    horizon-launcher instance java <instance> [--home <dir>|--auto] [--memory <MiB>] [--args "<jvm args>"]
    horizon-launcher instance rename|icon|group <instance> <value>  icon: a block or item name, #rrggbb or none
    horizon-launcher instance select <instance>     make Play start it
    horizon-launcher instance version <instance> <tag|latest>   keep it on one installed version, or follow updates
    horizon-launcher worlds [list] [--instance <name>]        an instance's worlds
    horizon-launcher worlds backup|copy|delete <world> [--instance <name>]   delete moves it to the trash
    horizon-launcher packs [list] [--kind resource|shader] [--instance <name>]   resource and shader packs, on or off
    horizon-launcher packs add <file> | on|off|remove <pack> [--kind shader]
    horizon-launcher screenshots [list] [--instance <name>]   an instance's screenshots, the newest first
    horizon-launcher screenshots delete <name> [--instance <name>]   moves it to the trash
    horizon-launcher java [list]          Java runtimes: Mojang's (downloaded by Horizon) and installed ones
    horizon-launcher java install <21|java-runtime-delta>   downloads Mojang's runtime, each file sha1-checked
    horizon-launcher multiplayer [list] [--instance <name>]   the servers in an instance's Multiplayer list
    horizon-launcher multiplayer add <address> [--name <name>] | remove <server>
    horizon-launcher modpack [list]                 the imported packs and their coverage
    horizon-launcher modpack import <pack>          a .mrpack, CurseForge zip or instance folder
    horizon-launcher modpack port <pack> [--from <dir>] [--version <tag>]   get the jars and carry them over
    horizon-launcher modpack play <pack> [--version <tag>]                 play it as its own profile
    horizon-launcher modpack remove <pack>
    horizon-launcher mods [list]                    what the mod browser installed (docs/mod-browser.md)
    horizon-launcher mods search <text> [--kind resource|shader|modpack] [--everything] [--source modrinth]
    horizon-launcher mods install <id or slug>      checksum checked, with what it needs; a modpack is imported
    horizon-launcher mods update [<pack>] [--check]
    horizon-launcher mods remove <pack>
    horizon-launcher servers [list]                 the servers hosted from the launcher, and whether they run
    horizon-launcher servers create [--name N] [--seed S | --copy-world DIR] [--mode M] [--difficulty D]
                     [--max-players N] [--open] [--offline] [--player NAME]... --accept-eula
    horizon-launcher servers set-up [--version <tag>]   copy a prepared version's programs and game files for servers
    horizon-launcher servers run <server> -- <horizon-server command>   for example: servers run "My server" -- start
    horizon-launcher servers forget <server>        take it off the list (its folder stays)
    horizon-launcher benchmark [--repeats N]        measure the launcher (see Performance log)
    horizon-launcher data [status]                  what data collection is allowed, the install ID, what waits
    horizon-launcher data allow|deny <kinds|all>    performance, crashes, bugs, benchmarks
    horizon-launcher data show                      exactly what would be sent
    horizon-launcher data delete                    delete what was sent and what waits; new install ID
    horizon-launcher data bug "<text>" [--log]      a bug report, printed for you to confirm first
    horizon-launcher data benchmark <report.json>   upload a benchmark report, printed first

`--json` prints JSON where there is something to report (`versions`, `install`, `notes`,
`next`, `links`, `game-args`, `update --check`, `logs`, `account`, `benchmark`, `data`, `modpack`). Errors go to stderr with exit code 1. `server` runs in the terminal,
so lines you type reach its console. `HORIZON_LAUNCHER_HOME` replaces the data folder (for
scripts and tests). Test runs also set `HORIZON_LAUNCHER_TRASH=<folder>` and
`HORIZON_LAUNCHER_CLIPBOARD=<file>` inside their scratch folders: what Delete would move to the
system's trash goes into that folder, and what Copy would put on the clipboard is written to that
file, so a test never touches the real trash or clipboard.

Game-cache inventory, cleanup and direct game entry resolve aliases above configured roots
(including macOS's `/var` and `/tmp`) before entering the lease protocol. Direct entry checks
the discovered data root before resolving its ancestors and only opens an existing registry.
The data folder itself and managed descendants may not be symbolic links. A deleted selected
home remains a managed lease requirement, so a late game cannot start after cleanup. Unknown
game builds still block shared-cache deletion, and a running game's leases prevent deletion
until its final owner exits.

## AI agents (MCP)

`horizon-launcher mcp` is a Model Context Protocol server over stdio. `horizon-launcher
agent-config` prints the config for Claude Code, Codex, Cursor and any MCP client, and the
command that adds it; for Claude Code:

    claude mcp add --scope user horizon -- horizon-launcher mcp

(with the full path to the binary if it is not on your `PATH`). Every CLI command is a tool of the
same name and arguments, generated from the CLI's definition (`src/cli_tools.rs`): `versions`,
`install`, `remove`, `prepare`, `settings`, `mods_search`, `mods_install`, `modpack_import`,
`servers_create`, `data_status`... A call runs that command with `--json` and returns its
output. Tools that delete something (`remove`, `mods_remove`, `modpack_remove`,
`servers_forget`, `account_sign_out`, `data_delete`) need `confirm: true`. The session runs a few
itself, under the CLI's names: `play`, `server` with `server_command`, `server_log` and
`server_stop`, `account_list` and `account_sign_in` (returns the link and code for the player;
the sign-in finishes in the background). A server started through MCP stops (cleanly, with
`stop`) when the session ends. Starting one needs `accept_eula`, which an agent should only pass
with the player's consent.

The same server also plays the game: `play` starts it with a local control socket (`world`,
`creative`, `join` and `offscreen` are optional), and every `horizon-ctl` tool of the selected
version is offered as `game_<name>`: `game_state`, `game_ui` (every widget of the open screen),
`game_click`, `game_goto`, `game_break`, `game_inventory`, `game_screenshot` (an image) and the
rest of [horizon-ctl's commands](../docs/horizon-ctl-commands.md). The launcher runs that
version's `horizon-ctl mcp` and passes the calls through; while no game runs, they answer with an
error saying to call `play`.

`horizon-launcher no-ai on` (the Settings page's No AI switch) hides and turns off every AI
feature: `mcp` and `agent-config` refuse, the game opens no control socket and `horizon-ctl`
refuses. Every other command keeps working.

The window, the command line and the MCP server all call the same core, `src/backend.rs`.

## Microsoft accounts

The launcher starts the game only while a Microsoft account that owns Minecraft: Java Edition is
signed in, as other launchers do: without one, Play (Home, instances, `horizon-launcher play`, the
MCP's `play`) says "Sign in with a Microsoft account that owns Minecraft: Java Edition to play"
and starts nothing. In Settings → Accounts, enter the code at the link shown. **Open link** uses
your usual browser. For a different account, choose **Open in private window**. If that's unavailable
or doesn't work, copy or type the link in a private window, another browser or on another device
and enter the same code. You don't need to sign out of your browser.
The launcher checks that the account owns the game. It asks again at every
Play, with the token renewal; with no network the last answer stands, and a "doesn't own" blocks
at once. A signed-in account that owns the game plays online-mode servers under your own name
and skin; offline names play LAN and offline-mode servers, including without an owner. The game
binary started directly (`horizon-client`,
`horizon-ctl launch`), the harnesses and the servers don't go through this check. The launcher keeps tokens
out of logs, command lines and `accounts.json`. The game gets its session in a private file it
deletes as soon as it has read it.

- **Mac** - If your account used Keychain, choose **Sign in again** in Settings  Accounts once
  for each account. Enter your Tailscale token again if you use it. Later updates keep both in
  the encrypted `account-secrets.json` in the launcher data folder. It and `account-secrets.key`
  have mode 0600. Programs running as you and anyone with a backup of both files can read the
  credentials. Sign out removes the saved sign-in from the file. Horizon leaves old Keychain
  entries untouched, so older versions may still have access.
- **Windows** uses Credential Manager. **Linux and FreeBSD** use Secret Service. If it is
  unavailable, Microsoft sign-ins stay in the encrypted file until the wallet answers again.
  Without a keychain, Windows sign-ins and the Tailscale token on these systems last only
  until the launcher closes.
- **Linux** users can choose **Settings  Accounts  Save for Game Mode** to keep the selected
  sign-in in the encrypted file until sign-out or **Use keyring**. Other apps running as you can
  read it. See [Steam Deck Game Mode](../docs/microsoft-account.md#steam-deck-game-mode).

Sign-in needs Horizon's own Azure app registration: its client ID is built in from
`HORIZON_MSA_CLIENT_ID` (and `HORIZON_MSA_CLIENT_ID` at run time overrides it; empty = not
configured). How it works: [docs/microsoft-account.md](../docs/microsoft-account.md).

## Logs and crash reports

The launcher keeps `logs/launcher.log` in its data folder, with at most three older files
(`launcher.log.1` through `launcher.log.3`), each up to 1 MiB. `horizon-launcher logs --launcher`
prints the newest lines. The launcher scrubs entries before writing and records step names and
outcomes instead of arguments, paths or raw errors. This log stays separate from game log
sharing, crash reports and data collection.

The game writes its log to `logs/latest.log` in the game folder (`HORIZON_HOME`, else
`~/.local/share/horizon`, `~/Library/Application Support/horizon` or `%APPDATA%\horizon`), and
archives the previous one at start as `logs/<date>-<n>.log.gz`, as Minecraft does. When it
crashes it writes `crash-reports/crash-<date>_<time>-client.txt` beside them. When a game the
launcher started crashes, the Play page says so, with buttons to open or copy the report, open the
logs folder and report it on Discord; Settings has the logs folder too. A crash report leaves the
machine only if you turn on crash reports (below).

On Linux and macOS, `untrusted control socket directory` is a launch refusal
before the game starts, not a game crash. The error names the directory it
could not trust. Check that path and have the system administrator restore its
expected ownership or permissions. Do not make it writable to get past the
error. A normal Linux `/` is owned by root and is not group- or world-writable;
the sticky-bit `/tmp` directory is allowed.

## Data collection

The first time it opens, the launcher asks whether you want to send performance statistics,
crash reports, bug reports and benchmark uploads, each on its own switch and all off until you
turn one on ("Send nothing" is one click). Settings → Data collection changes them any time, shows
exactly what would be sent (the JSON), and deletes everything sent from your install. It asks
again only when what is collected changes. The game obeys the same answer, kept in
`telemetry/consent.json` in the game folder. What waits is sent when the launcher starts and
closes. Every field, the caps and the format: [docs/telemetry.md](../docs/telemetry.md).


## Performance log

Each session writes its own measurements to `benchmarks/launcher-<time>-session.json` in the
launcher's data folder, in the [benchmark report format](../docs/benchmark-report.md): start to the
first frame, the release list fetch, installs and updates (download and unpack), preparing, Play to
the game's first frame, memory, UI frame times and the binary's size, with the machine's CPU, RAM
and OS (read on a thread after the first frame: on Windows those queries take seconds). Attach it
to an issue about the launcher being slow. `horizon-launcher benchmark` measures on purpose: it starts the launcher `--repeats` times (5; the first start is the cold one, as far
as the OS's file cache allows), switches pages for a few seconds in each, rests 3 seconds to
measure idle CPU, fetches the release list 3 times, and writes one report there with means and
95% confidence intervals. Its window has to be on a screen that is awake. Session logs stay on
your machine; a `benchmark` report is uploaded, dated to the day, only if you allowed benchmark
uploads ([data collection](../docs/telemetry.md)).

Long lists on Mods (results, installed entries, coverage reports and project versions), Versions
and Patch notes build only nearby rows, including on their first frame. Variable row heights
are measured as they enter view; hidden ranges share spacers in the existing page scrollbar.
On Windows, `cargo test --bin horizon-launcher desktop_list_renders_the_viewport_after_scrollbar_jumps
-- --ignored` checks 10,000 rows of different heights in a real GPUI window (requires an awake desktop/GPU).

## Building

    cargo build --release

A debug build (`cargo build`) also supports Windows' default 1 MiB process-entry stack.
On Windows, the entry thread starts and joins a launcher thread with a 16 MiB stack before
any CLI dispatch or GUI initialization. That thread owns OLE initialization, GPUI's windows
and its message loop together; Linux and macOS still run on the original main thread.
CLI arguments, terminal pipes and command exit codes are unchanged.

The Windows daily subprocess tests use the debug binary. To exercise real CLI startup with
a deterministic 1 MiB entry stack, including persisted settings and failure exit codes:

    cargo test --locked --test startup cli_settings_work_with_one_mib_process_stack -- --ignored --exact

That test uses fresh homes and a private copy of the executable with only its PE stack reserve
changed; it needs no desktop. The ignored
`hardware_probes_run_hidden_after_the_first_frame` test additionally checks real GUI startup
on an interactive Windows desktop with a graphics adapter.

On NixOS, `nix-shell` in this folder provides the libraries GPUI links to (Wayland, X11,
xkbcommon, Vulkan, fontconfig) and the ALSA and libudev files a native mod build looks up, so
start the launcher from that shell to build native mods as well (#5248). macOS needs Xcode's
command line tools. The `launcher`
workflow builds all three platforms on every push to the `launcher` branch (or a
`launcher-*` one), then installs the latest Horizon into a temporary folder and checks that the
client starts (`--help`) and that the binaries import only system libraries (Windows).

    cargo test --lib    # tag separation, version order, update selection, notes as text,
                        # the auto-install default, the links fallback

Run the complete launcher checks through `python3 tools/pr_ready.py` from the repository root.
It and the launcher workflow give every Cargo test target fresh launcher/game homes, a private
location pointer, XDG data/config folders, trash, clipboard and desktop paths, and remove the
scratch home on exit. On Windows the scratch path must also be ASCII and contain no spaces,
or build tools can fall back outside it. Direct Cargo runs of binary or integration tests need
the same overrides: they link the library without `cfg(test)`, so its library-test fallback
alone does not keep them out of the player's profile.

Geist and Geist Mono (SIL Open Font License, `crates/horizon-theme/fonts/OFL-*.txt`, shared with the game's on-screen keyboard) are
bundled so the type is the same on every platform.


## Screenshots

![Servers](docs/servers.png)
![Friends over the internet](docs/servers-tailscale.png)
![Modpacks](docs/modpacks.png)
![Versions](docs/versions.png)
![Patch notes](docs/patch-notes.png)
![Settings](docs/settings.png)
