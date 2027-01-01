# Host a server

`horizon-server` hosts a Minecraft Java Edition 26.4.1 server with Horizon's own game as the engine: one native
program, no Java, one settings file, a command line, and a web panel. Vanilla 26.4.1 clients and Horizon clients
can join it. This page covers what works on `main` today and says plainly what doesn't yet. The design and the
plan are in [server.md](server.md). For a home server on Proxmox VE, see the
[unprivileged LXC setup](proxmox.md).

## Before you start

- **Online mode checks accounts** (release v2026.10.17.07 and newer). With `online_mode = true`, the
  default, every player joins with their own account, as on a vanilla server: vanilla players signed in with
  the official Minecraft launcher, Horizon players with the Microsoft account they signed in with in Horizon's
  launcher ([microsoft-account.md](microsoft-account.md)).
- **Names you add are accounts** (release v2026.10.17.14 and newer). `init --player`, `horizon-server
  whitelist add` and `op`, and the console's `whitelist add`, `op` and `ban` look a name up the way vanilla
  does: players already seen (kept in `usercache.json`), then Mojang's profile service. In online mode a name
  with no account is refused. So you can whitelist friends before they first join. On an offline server,
  `horizon-server whitelist add` always writes the offline UUID, the one the player joins with, also while
  the server runs (it writes the entry and the game reloads the list), and so does the control API's
  `whitelist/add`: the console's own `whitelist add`
  takes the account's UUID when someone owns that name, as vanilla does, and that player is then refused.
- **An offline server** (`online_mode = false`) never checks accounts: anyone who reaches it can join under
  any name. Keep it on your LAN or a tailnet (Tailscale, ZeroTier), or share it only with friends you trust.
  A Horizon game started without a session (no network at Play) can join only such a server.
- **Secure chat** works as on vanilla's server: in online mode, vanilla clients and Horizon's (Nightly
  2026-11-01 and newer) sign their chat, and with `enforce-secure-profile=true` (the default) unsigned chat is
  refused. On an offline server, or for a player without a chat session, chat stays unsigned and shows as not
  secure.
- **Nether and End:** each player travels on their own through portals, and operators with `execute in
  <dimension> run tp`. The players in the level they leave stop seeing them, and the ones in the level they
  arrive in start to, as on vanilla (checked against vanilla with two players, by command and through an End
  portal: `tools/test_server_dimension_players_parity.py`). The console can't send another player to a
  dimension yet (`execute in ... run tp NAME`).
- **Movement checks and chunk pacing** (release v2026.10.17.16 and newer). The server pulls back players who
  move too fast ("moved too quickly"), as vanilla does, and sends chunks as fast as each client acknowledges
  them.
- **No Docker image is published.** You build it yourself from the repository (below). The [official image proposal](https://github.com/horizon-rust/horizon/issues/19271)
  needs council approval.
- Nothing of Mojang's is downloaded or shipped. The server reads the game files you prepare from your own copy
  of Minecraft 26.4.1.

## 1. Install

Linux (x86-64) and macOS (Apple Silicon or Intel):

```sh
curl -fsSL https://dl.playhorizon.dev/install/install.sh | sh
```

Windows (x64 or ARM64), in PowerShell:

```powershell
irm https://dl.playhorizon.dev/install/install.ps1 | iex
```

The script picks the machine's x64 or ARM64 archive, including when PowerShell runs under x64 emulation. It installs
the newest Horizon Nightly that Horizon's signed releases list offers (`--version` picks another listed build),
downloaded from dl.playhorizon.dev and checked against the SHA-256 the list pins. It needs OpenSSL 3 to check the
list's signature (on Windows, Git for Windows includes it; on macOS, `brew install openssl@3`) and installs nothing
without it. It never asks for sudo or administrator rights. It installs:

- the release in `~/.local/share/horizon/releases/<version>` (Windows: `%LOCALAPPDATA%\Horizon`), with
  `current` pointing at the one in use;
- `horizon-server` and `horizon-prepare` in `~/.local/bin` (Windows: added to your PATH);
- a `game-files` folder for the files you prepare, kept across updates.

Options: `--version vX.Y.Z`, `--dir FOLDER`, `--bin FOLDER` (Windows: `-Version`, `-Dir`).

On a Linux host without a release archive (for example, ARM64), build from a Git checkout.
Run these commands at the repository root with Rust installed. The headless engine skips audio
and controller support, so you don't need the ALSA or udev development packages.

```sh
cargo build --release --locked -p horizon-server -p horizon-prepare
cargo build --release --locked -p horizon-game --no-default-features --bin horizon-client
mkdir -p server-bin
cp target/release/horizon-server target/release/horizon-prepare server-bin/
cp target/release/horizon-client server-bin/horizon-engine
./server-bin/horizon-server version
./server-bin/horizon-engine --help
```

Keep these three programs together. If you unpacked a source archive without Git metadata,
set `HORIZON_GAME_BUILD_ID` to the full commit hash of that archive before building.
You still need the prepared game files in step 2.

**On a board with 8 GB or less** (a Raspberry Pi, for example), the second command can run out of memory. The release
profile builds `horizon-client-lib` and `horizon-client` with thin LTO, and one `rustc` for them took up to
about 7 GB. With several jobs and the default 2 GB of swap, the kernel kills it (`signal: 9`,
`Out of memory: Killed process ... (rustc)` in `dmesg`). Build the engine with one job and a temporary swap file:

```sh
swap=$(sudo mktemp /var/tmp/build.XXXXXX.swap)
export RUSTFLAGS="-C target-cpu=cortex-a76"   # the Pi 5's cores; replaces .cargo/config.toml's -Zthreads=8
sudo fallocate -l 8G "$swap" && sudo mkswap "$swap" && sudo swapon "$swap" &&
  cargo build --release --locked -j3 -p horizon-server -p horizon-prepare &&
  cargo build --release --locked -j1 -p horizon-game --no-default-features --bin horizon-client &&
  mkdir -p server-bin &&
  cp target/release/horizon-server target/release/horizon-prepare server-bin/ &&
  cp target/release/horizon-client server-bin/horizon-engine
sudo swapoff "$swap"; sudo rm "$swap"   # run this even if a step above failed
```

The copy only happens if both builds succeed; then run the two `./server-bin` checks above.

Setting `RUSTFLAGS` replaces the repository's `-Zthreads=8`, whose eight front-end threads also cost memory; use
`-C target-cpu=native` or leave it empty on other boards. On a Raspberry Pi 5 (8 GB, Raspberry Pi OS 64-bit, Debian
13) at commit `4c15bb324a`, the first command took 10 minutes and the engine about 66 minutes.

On Nix and NixOS, the repository's flake builds `horizon-server` from source and has a
`services.horizon-server` module: [nix.md](nix.md).

The Horizon launcher also installs releases. Every release folder holds `horizon-server`, so you can run it
from there too.

## 2. Prepare the game files

Horizon reads Minecraft's data from your own copy of the game. You need Minecraft Java Edition 26.4.1, played
once from the official launcher on this computer, a Java 25 runtime, and the 26.4.1 `server.jar`: it's the
`downloads.server.url` in your launcher's `versions/26.4.1/26.4.1.json`. Then:

```sh
horizon-prepare --prepare --server-jar /path/to/server.jar
```

Add `--minecraft-dir PATH` if your launcher keeps the game elsewhere. The prepared files go to
`game-files`, which updates keep.

**On a headless machine** (a VPS, a home server), `horizon-launcher` can do the whole job on the host itself —
no official-launcher install played once, and no `server.jar` to fetch by hand. Section 1's installer puts only
`horizon-server` and `horizon-prepare` on the host, so download the launcher for this OS and architecture from
[playhorizon.dev/download](https://playhorizon.dev/download) first (Linux: the `.tar.gz` or the AppImage; macOS
and Windows: the zip, Windows also `horizon-launcher-setup.exe`), put `horizon-launcher` on the PATH, and then:

```sh
horizon-launcher install latest
horizon-launcher account sign-in
horizon-launcher prepare --download
horizon-launcher servers set-up
horizon-launcher servers create --name "My server" --player Alex --accept-eula
horizon-launcher servers run "My server" -- start
```

`account sign-in` prints a link and a code to enter in a browser (a device-code flow), so the host needs no
display; use a Microsoft account that owns Minecraft: Java Edition. `prepare --download` checks that ownership
again and, for an owner, downloads the pinned 26.4.1 files from Mojang itself — the version file, client jar,
libraries and assets, each checked against Mojang's size and SHA-1. It downloads the server jar too (the
`downloads.server` entry of that same version file, SHA-1 checked), and it runs on a Java 25 it finds on the
host or on Mojang's own runtime, which it downloads when none is installed; on Linux x86-64 that Java download
needs the glibc loader (`/lib64/ld-linux-x86-64.so.2`), so without it prepare needs a Java 25 already
installed — and the Linux launcher itself needs glibc 2.35 or newer (Ubuntu 22.04, Debian 12, Fedora 36 and
newer), so a host without that is better off with the copy route below. `servers set-up` copies
the installed, prepared version's programs and game files into the launcher's server runtime, `servers create`
writes the server folder (a new survival world, normal difficulty, 10 players, whitelist on, `--player` the
first player and operator — say a name of your own for `Alex`), and `servers run … -- start` starts it in the
background, as `horizon-server start` does in section 3.

If you would rather prepare on your own computer instead, copy the prepared `26.4.1` folder to the server with
`horizon-server import-resources DIR` (it checks the folder and its version first), or by hand: into
`~/.local/share/horizon/game-files/horizon-client/26.4.1`, or into `resources/` in the server folder, or anywhere
`[engine] resources` in `server.toml` names. A folder copied this way needs release v2026.10.17.07 or
newer: older ones don't keep `registries.json` and `commands.json` with the prepared files, and the
server then stops with "registries.json not found next to the resources". Prepare again with a newer release.

## 3. First run

```sh
mkdir my-server && cd my-server
horizon-server init
```

`init` asks five things and writes `server.toml`:

1. whether you agree to the [Minecraft EULA](https://aka.ms/MinecraftEULA): only a yes writes `eula=true`;
2. the world's name and an optional seed (an existing world or vanilla server folder is kept and its
   `server.properties` imported);
3. the port, 25565 by default;
4. whether to use a whitelist (yes by default, as in vanilla) and who to add;
5. whether to make the first player an operator.

It then tells you where it found the game and its files. Every question has a flag, so it also runs from a
script:

```sh
horizon-server init --eula --world survival --seed 12345 --port 25565 --whitelist --player Alex --op Alex --yes
```

`--no-whitelist` turns the whitelist off, and `--offline` turns online mode off (see "Before you start").
The players you add are looked up as Minecraft accounts in online mode, and get offline UUIDs on an offline
server, as vanilla does. A lookup Mojang's services don't answer (they rate-limit busy addresses, often a host's,
with HTTP 429) is tried three times, 750 ms apart, as vanilla's bulk lookup does; if it still fails, `init` says
so ("Couldn't look up Alex: Mojang's services are rate-limiting this address...") rather than that the player
doesn't exist. The same goes for `op`, `whitelist add` and `ban` while the server is stopped.

Start the server in the foreground, with the console on your terminal (Ctrl-C stops it cleanly):

```sh
horizon-server run
```

or in the background:

```sh
horizon-server start
horizon-server status
```

```text
Running, up 29 s
TPS 20.0, MSPT 1.0 ms average, 3.1 ms P95
0 of 20 players, 377 chunks loaded
RAM 1.42 GB, CPU 2 % of a core
```

Players join at your computer's address and the port (`192.168.1.20:25565`, or a tailnet name). Every
command takes `--dir FOLDER` to work on a server folder from elsewhere; `--backups-path FOLDER` (or
`HORIZON_BACKUPS_PATH`) overrides `[backups] path` for that run.

## 4. Settings: `server.toml`

You edit one file. The server writes vanilla's `server.properties` from it before every start, so the game
reads exactly what a vanilla server reads, and a vanilla server folder works as it is.

Unlike vanilla's `Settings.loadFromFile`, the dedicated game treats `server.properties` as empty only
when it is missing. If the file cannot be read for another reason, the game stops startup (including
`--initSettings`) or skips saving a runtime setting instead of replacing the file with defaults. The
error names the path so you can check the file and its permissions.

```toml
[server]
motd = "A Minecraft Server"
port = 25565
bind = ""                    # listen on every address, or only on this one (server-ip)
max_players = 20
online_mode = true           # check accounts with Mojang (see "Before you start")
whitelist = true
enforce_whitelist = false
view_distance = 10
simulation_distance = 10
max_view_distance = 0        # past view_distance, saved chunks only, up to this (0: off)
max_viewed_loaded_chunks = 2048             # see "Other levels a mod shows a player" below
max_viewed_ticking_chunks = 441
max_viewed_loaded_chunks_per_level = 16384
max_viewed_ticking_chunks_per_level = 3528
admin_feedback_to_ops = true # operators see each other's commands ([name: ...]); false: only the log
accept_older_clients = false # true: older clients can join (see below; work in progress)

[world]
name = "world"
seed = ""                    # empty: a random seed on the first start
game_mode = "survival"
difficulty = "easy"
hardcore = false
level_type = "minecraft:normal"  # a new world's preset: minecraft:flat, large_biomes, amplified, single_biome_surface
generator_settings = "{}"    # a JSON object; minecraft:flat reads its layers and biome from it
generate_structures = true

# Any other server.properties key, spelled as vanilla spells it:
[properties]
# spawn-protection = 16
# resource-pack = "https://example.com/pack.zip"   # offered to players as they join; with
# resource-pack-sha1, require-resource-pack and resource-pack-prompt, as on vanilla

[engine]
path = ""                    # the game program; empty: the one beside horizon-server
resources = ""               # the prepared game files; empty: resources/ here, else the usual places
restart_on_crash = true
low_memory = false           # true: less memory, slightly slower ticks (see below)
parallel_tick = false        # true: the tick shares its work among helper threads; "auto": it decides (see below)

[launch]                     # your own commands around the game (see "Your own start commands" below)
before = ""
wrapper = ""
after = ""
env = ""

[backups]
path = "backups"             # backup folder: relative to the server folder, or an absolute path on another drive
every = "6h"                 # 30m, 6h, 1d...; "0" turns automatic backups off
keep = 12                    # automatic backups kept; backups made by hand are never deleted
replaced_keep = 0            # replaced worlds kept in the backups folder (0: keep all)

[updates]
keep = 1                     # other releases kept by updates, besides the one in use and the one rollback goes to

[panel]
bind = "127.0.0.1:8130"      # this computer only, or a tailnet address (100.x); "" turns it off
allow_public = false         # legacy, ignored (plain HTTP: bind stays loopback/tailnet)

[api]
bind = ""                    # the control API: a free port on 127.0.0.1, or a fixed one like 127.0.0.1:8131 (any address with tls = true)
token = ""                   # 16 characters or more; "" a new random one at every start
tls = false                  # true: serve HTTPS (PKCS12 keystore below, or a self-signed certificate in .horizon/)
tls_keystore = ""            # PKCS12 keystore file, relative to the server folder; "" generates a self-signed one
tls_keystore_password = ""   # its password (HORIZON_API_TLS_KEYSTORE_PASSWORD overrides it)
allow_public = false         # legacy, ignored (plain HTTP keeps bind on loopback/tailnet)
```

The defaults are vanilla 26.4.1's. Unknown keys and values vanilla would refuse are errors, so a typo stops the
start instead of being ignored. When the game changes a setting itself (`/whitelist on`), the change is copied
back into `server.toml` when it stops, and your comments are kept. Changes to the file apply at the next
restart: there is no live reload yet.

For a new world, put a data pack in `<world>/datapacks/` and set `level-type = "example:skylands"` under
`[properties]` to select its `data/example/worldgen/world_preset/skylands.json`. Use `initial-enabled-packs`
to set pack order (later packs win) and `initial-disabled-packs` to leave packs out, unless the world
already has a `datapacks.json` selection. A missing preset falls back to `minecraft:normal` when vanilla
is enabled. Changing `level-type` does not change an existing world's generator.

### Operators' commands: `admin_feedback_to_ops`

On by default, as vanilla: when an operator runs a command that reports to admins (`/gamemode`, `/give`, `/tp`...),
the other operators read `[name: ...]` in gray, and the console logs it. Players who aren't operators never see it
either way. `false` keeps it to the console's log (`logs/latest.log`): nobody in game sees an operator's commands,
while each operator still reads their own command's answer.

### Older clients: `accept_older_clients`

By default, the server accepts only 26.4.1 clients. Set `accept_older_clients = true` to let clients from
1.20.5 through 26.4 join a dedicated server. The server list then shows a compatible version to each of those
clients. Horizon translates packet layouts and registry IDs for each connection.

Compatibility is still in progress (#10404). Older clients may show a substitute for content their version
lacks, or omit it altogether. Test your world's content with the client versions you plan to support.

26.4's winter content reaches them as the closest older thing: snow bricks as snow and quartz, calcite as
diorite and quartz, packed ice bricks as prismarine bricks, icicles as pointed dripstone, ice crystals as
amethyst clusters and frostbites as husks. A stand-in item keeps its real English name, and stays the real
item when a creative player moves it.

### Seeing further: `max_view_distance`

Off by default (0), a Horizon setting with no vanilla equivalent. Past `view_distance`, up to
`max_view_distance` (no upper bound: the server owner decides), each player is also sent the chunks the world has already saved, as far
as their own render distance goes. Those chunks are only read and sent: the server never generates them,
keeps them loaded or ticks them, so what lies out there stands still (no mobs, no growing crops, no
redstone) until a player comes within `view_distance`. A chunk the world hasn't saved yet stays empty on
the player's screen. To fill the ring, generate the world ahead of the players with `/pregen`
(`horizon-pregen = true` under `[properties]`, then `horizon-server cmd pregen start 2500`,
[pregeneration](pregeneration.md)).

The far ring goes after everything else: its chunks wait behind the ones inside `view_distance`, are paced
by how fast each player's game takes them, and aren't read while the world's saves are behind. When the
average tick goes over 50 ms, the ring pulls in by two chunks a second, never inside `view_distance`; after
30 s of ticks under 45 ms, it grows back by one chunk every 5 s.

No fixed number of chunks a second limits it. The server reads ahead what each player's next batches
need, the players taking turns, on up to one thread for every two CPU cores (16 at most), shared by every
region. While ticks run long or no CPU is idle, those threads are halved each second, down to two, and they
come back one at a time after 30 calm seconds. A vanilla client is sent at most 64 chunks a tick, as in
vanilla; with `max_view_distance` on, a Horizon client is sent as many as it asks for, up to 512, while the
server has that time to spare. What was read is kept in memory for up to 5 minutes, so a
player walking back isn't sent the save again: 256 MB at most for the whole server.

### Other levels a mod shows a player: `max_viewed_*`

A server mod (a portal mod, for example) can ask for areas of chunks in other levels for one player
(`PlayerRef::set_chunk_areas`). The server keeps them loaded and sends them to a Horizon client that can
keep other levels; a vanilla client is sent nothing. An area either only keeps its chunks loaded (nothing
ticks there because of it) or ticks them as a player standing there would. An area counts as no player:
no mobs spawn around it, it doesn't count for sleeping, raids or spawners. Terrain generated for it is
saved like any other.

The four caps limit what mods can ask for, counted per level:

| Setting | Default | Range | What it counts |
|---|---|---|---|
| `max_viewed_loaded_chunks` | 2048 | 0 to 65536 | Chunks kept loaded for one player in one level, the loading ring around each area included. A client keeps at most 4489 columns of a viewed level: a higher value is lowered to 4489 at startup, with a warning in the log. A client of an older Horizon (before revision 4 of viewed levels) gets at most 2048 |
| `max_viewed_ticking_chunks` | 441 | 0 to 65536 | Of them, the ticking ones: 441 is one player's simulation area at distance 10 |
| `max_viewed_loaded_chunks_per_level` | 16384 | 0 to 1048576 | Loaded chunks of every player together in one level |
| `max_viewed_ticking_chunks_per_level` | 3528 | 0 to 1048576 | Ticking chunks of every player together in one level |

0 refuses every area of that kind. A request over a cap is refused whole, and the mod is told which cap and
its value. Areas end when the player leaves.

### Levels a mod opens: `horizon-max-runtime-levels`

A mod can open levels of its own while the server runs ([runtime levels](modding/src/how-to/world/runtime-levels.md)).
The server keeps at most 64 of them open at once, for all mods together; the 65th request is refused
with `CapReached`. Set another number under `[properties]` in `server.toml`:

```toml
[properties]
horizon-max-runtime-levels = 128
```

A level frees its place when its mod unloads or deletes it (a delete also removes its folder from `dimensions/`). After 300 ticks with nobody in it, it leaves memory, as any level does, but keeps its place: it opens again when someone enters it.

Already have a vanilla server? Run `horizon-server init` in its folder, or `horizon-server import
server.properties` to write `server.toml` from it. The world, `ops.json`, `whitelist.json` and the ban lists
keep vanilla's names and formats, so going back to vanilla works too.

### Item dupes: `[antidupe]`

Off by default. `enabled = true` under `[antidupe]` gives the items the server tracks an identity, follows them,
and tells operators when one is copied, with `/antidupe` to look them up. Its settings, commands and files, and what
to know before going back to an older engine: [antidupe.md](antidupe.md).

## Native server export

A native-mods build exports a standalone engine
(`horizon-launcher native-build FOLDER --server-output DIR --version TAG --trust-native-code`;
see [Native mods](modding/src/how-to/native-mods/12-standalone-server-export.md)). Point the server at it:

    horizon-server --dir SERVER config set engine.path=/absolute/export/horizon-engine
    horizon-server --dir SERVER restart

Use the absolute engine path printed by the build. Build on the same OS and architecture as the server
(no cross compilation), using a prepared installed launcher release. Updates do not rebuild a pinned `engine.path`: build a new
export folder, set `engine.path` to it, restart, and keep the old folder for manual rollback. The supervisor does
not auto-update or rebuild a pinned engine path, and there is no compatibility handshake yet (follow-up #6304).
Native mods run unsandboxed: only build code you have read and trust.

On Linux, the host's C library (glibc) must be at least as new as the one the engine was built against: an engine
built on a newer distribution than the host's stops at once with `GLIBC_2.xx not found`. Build on the host's
distribution release or an older one.

### Server mods

[horizon-mods](https://github.com/horizon-rust/horizon-mods) has these server mods under `native/`. Each README
lists its commands, permission nodes and files; settings go in `config/` beside `server.properties`, data in
`horizon-mod-data/<mod>/` (smp's in the world, `world/horizon-smp/`).

| Mod | Does |
|---|---|
| `smp` | economy, market, auction house, trades, casino, spawn, homes, warps, teleport requests, claims ([smp.md](smp.md)) |
| `staff_tools` | vanish, invsee, reports, freeze, staff chat, social spy, staff mode and a staff log |
| `chat_guard` | filters chat, messages, signs, books and names: slurs, spam, advertising ([mutes.md](mutes.md)) |
| `punishments` | bans, temporary bans, mutes, warnings and kicks with IDs, history and templates ([mutes.md](mutes.md)) |
| `permissions` | roles, tracks, wildcards, temporary grants and prefixes (`/perm`) |
| `anti_xray` | hides enclosed ores in the terrain the server sends |
| `anti_bot` | turns bot floods away: throttles, join checks, chat limits |
| `alts` | IP history and alt detection (`/alts`, `/iphistory`) |
| `blocklog` | who placed, broke and took what, with lookups and rollbacks (`/co`) |

Two need a step after installing:

- **`permissions`** answers permission checks only once `server.toml` selects it:

  ```toml
  [properties]
  permission-handler = "permissions"
  ```

  Until then the server's own handler answers from operator levels. With it, operator levels still grant what they
  did; roles add to them. The first start writes the default roles (admin, mod, helper) to
  `horizon-mod-data/permissions/permissions.toml`; nobody has one until you give it with `/perm`.
- **`anti_bot`** does nothing until `config/anti_bot.toml` says `enabled = true`; copy the mod's
  `examples/anti_bot.toml.example` there.

`alts` and `anti_bot` go by players' addresses. Behind a proxy that doesn't forward them, every player has the
proxy's: see each README.

### Behind a Velocity proxy

A network can put one Velocity proxy in front of several servers: the proxy signs the players in with their
Microsoft accounts, and the servers behind it trust what it forwards. To run Horizon as one of them:

1. Set `online_mode = false` in `server.toml` and keep the server's port reachable only from the proxy (bind it
   to `127.0.0.1` or put it on a private network).
2. Put the proxy's forwarding secret, the one in Velocity's `forwarding.secret`, into a file `forwarding.secret`
   in the server folder, and set `player-info-forwarding-mode = "modern"` in `velocity.toml`.
3. Restart the server. The log says `Velocity player information forwarding is on`.

Players then join with the UUID, name, skin and address the proxy forwards. Anyone who connects without going
through the proxy is refused, and so is a login signed with another secret. With the file in place but
`online_mode = true` the file is ignored (with a warning), and an empty file stops the start, because an empty
secret could be signed by anyone. How the exchange works: [velocity-forwarding.md](velocity-forwarding.md).

Bedrock players that join through Geyser and Floodgate arrive with a Floodgate UUID (`00000000-0000-0000-0009-` and
the Xbox id), which is never on `whitelist.json`. With `white-list=true`, list that prefix in a file
`whitelist-bypass.txt` beside server.properties (one UUID prefix per line, `#` comments, at least 8 characters) and
everyone whose UUID starts with it passes the whitelist. Bans and the player limit still apply. The log says
`whitelist-bypass.txt: 1 UUID prefix(es) skip the whitelist`.

## 5. Commands

```text
horizon-server init                      first run
horizon-server run                       in the foreground, with the console; Ctrl-C stops it
horizon-server start | stop | restart    in the background (its output goes to logs/supervisor.log)
horizon-server status [--json]           up or not, TPS, MSPT, players, chunks, RAM, CPU
horizon-server cmd COMMAND...            one console command, and what it answers
horizon-server logs [-f] [-n N]          the log; -f follows it
horizon-server console                   attach: the live log, TPS/players at the top, type commands; Ctrl-D detaches
horizon-server mcp                       an MCP server on stdio, so an AI agent can run and moderate the server
horizon-server report [SECONDS]          record a performance report (below)
horizon-server op|deop NAME
horizon-server whitelist on|off|list
horizon-server whitelist add|remove NAME
horizon-server players [--json]          who is online, the operators, the whitelist and the bans
horizon-server kick|ban NAME [REASON]    on the running server
horizon-server pardon NAME
horizon-server ban-ip ADDRESS|NAME [REASON]
horizon-server pardon-ip ADDRESS
horizon-server backup [NAME]             back up now
horizon-server backups [--json]          list the backups
horizon-server restore BACKUP [--dimension ID] [--yes]
horizon-server service install|uninstall|print [--system]
horizon-server panel                     a one-time login link for the web panel
horizon-server import FILE               server.toml from a vanilla server.properties
horizon-server import-resources DIR      copy prepared game files into place (step 2)
horizon-server config [--json]           the settings in server.toml
horizon-server config set KEY=VALUE... [--json]
                                         change settings, checked first (below)
horizon-server update [--check [--json]] [--version TAG] [--timeout SECONDS]
                                         install the newest release and restart on it (below);
                                         --archive FILE --version NAME installs an archive you have
horizon-server rollback [--timeout SECONDS]
                                         back to the release used before
```

While the server runs, `op`, `whitelist` and `cmd` go to the game's console, so they act exactly as vanilla's
console commands do. While it's stopped, they edit vanilla's files directly. `kick` runs the vanilla command
on the running server, through its control API; `ban`, `pardon`, `ban-ip` and `pardon-ip` do the same while it
is running and edit the vanilla files directly while it is stopped. `players` reads the
lists from the files when the server is stopped. Any console command works through
`cmd`: `horizon-server cmd ban Griefer`, `horizon-server cmd say Restarting in 5 minutes`.
#### Mutes and temporary bans

Vanilla's `ban` is permanent and vanilla has no mutes; Horizon adds neither. Install the `punishments` server
mod for them, and `chat_guard` to refuse slurs and spam ([mutes and temporary bans](mutes.md)).

To generate the world around spawn ahead of the players, Horizon has its own `pregen` command, off until
`server.toml` has `horizon-pregen = true` under `[properties]`: `horizon-server cmd pregen start 2500`
([pregeneration](pregeneration.md)).
To let only the Horizon client join, set `horizon-clients-only = true` under `[properties]` (off by default).
Other clients are turned away while they connect with "This server is for the Horizon client:
playhorizon.dev", and the console says which client it was. The check reads the brand a client names itself
by (`minecraft:brand`), which any client can fake: it keeps out players who didn't install Horizon, not
cheaters. The server's own checks (reach, movement) are what protect it.

Horizon clients can get their far terrain (Video Settings → LOD Distance) from the server: set
`horizon-lod-distance` under `[properties]` to how far, in chunks (1024 at most), and the server samples the
tiles each player's client asks for out to there. It is off (0) by default: far tiles show the world's terrain
far past the view distance, which helps players find the seed. A player's own LOD Distance applies when it is
shorter. Each player may have 16 tiles waiting and ask for 256 a second on average (a client reads these limits from the server's offer, so an older server's 8 and 64 hold for it), and background threads
(the logical CPUs less two, at least one and at most 64; `HORIZON_FAR_WORKERS=n` sets the number, clamped to 1–64) sample them for everyone in turn, behind the
ticks. Far terrain gives way to the ticks like the far ring does (`[properties] max_view_distance`): once a
second the average tick sets how many of the threads may take a tile. Over 50 ms (under 20 TPS) the number halves
each second down to one thread, and past 100 ms none works; after 30 seconds of ticks under 45 ms one more thread
works every 5 seconds, back to all of them. Between 45 and 50 ms it stays as it is. With many players filling at
once the ticks run a little longer, and the threads settle at the number the ticks can bear. A request is checked as it arrives and a tile
leaves the moment it is sampled, neither waiting for a tick; a tile past the
distance or over a player's limits is refused, and a client that keeps breaking the limits is disconnected.
A player's waiting tiles are sampled nearest to where the player is now first, and one the player has left behind
(a /tp, a new level) before a thread comes to it is refused without a sample.
A tile is the same for every player in its level, so the server keeps the tiles it sampled in memory (up to
32 MiB, about 2,500 tiles; the least recently asked for go first) and answers the next player who asks for one
with it: players looking at the same land cost one sample, even when they ask while it is being sampled.
`horizon-lod-memory-mb` under `[properties]` sets the 32. A full pass of one player's 256 chunks is about 3,500
tiles and 46 MB, so a player who joins after another has finished finds the memory holding only the far end of it;
a server that wants the next player served from memory raises it past that (64 holds a pass: the CPU it
saves is about a second a player, since a tile the memory has dropped is cheap, below). A chunk saved again drops the tiles made from it, so a build shows in far terrain once its chunk is saved: a
changed chunk that stays loaded is saved about 10 seconds after its last save (vanilla's eager chunk saving), so
far terrain lags the world by about that much; it reads saves, not the live chunks the ticks are changing.
Most of what a tile costs is the world generator, whose samples the server keeps on disk in each level's
folder (`dimensions/<namespace>/<level>/horizon_lod/`, the folder single player keeps its far terrain in too): a
restarted server answers from there, and so does a tile the memory has dropped, at a seventh of the CPU of a new
sample, and one tile takes about 3 KB (10 MB for a pass of 256 chunks). The folder is emptied when the world's seed, its
generator settings or data packs, or this build of Horizon change, and held to 512 MiB a level: past it the file
written longest ago goes first (`horizon-lod-disk-mb` under `[properties]` sets the 512; 0 keeps nothing). Saved chunks are not in it: they are laid over a
sample as the tile is made, so builds show as before, and a damaged file only costs a new sample. The first time far terrain reads
a saved chunk for a tile coarser than a block a column, it also writes the chunk's far summary in
`data/horizon_far_summaries/` of the level's folder (vanilla never reads it): the chunk's columns as the tiles of
2, 4, 8 and 16 blocks a column draw them, so the next read is one small record instead of a whole chunk to
decode. A summary is written again when its chunk was saved since, and ignored when the game's version or the
world's block states (its mods) changed. Summaries take about 4.3 MB on disk per 1,000 chunks, half of what the
chunks themselves take (about 9 MB); deleting the folder only makes them be written again, and frees the space
older summaries kept (a world that had them from an earlier Horizon keeps their files' size until then). Vanilla clients never hear of it. Start the server with
`HORIZON_FAR_TIMING=1` and it logs a `[far]` line every 10 seconds while tiles are served: tiles sent, how long
they waited in the queue, took to sample, and waited to be sent (a player's connection with a backlog waits, as does one
that just changed level), how busy each thread was and how many may work now. The console also says when that number changes.

`horizon-server report` records the running server for 60 seconds (`report 300` for five minutes, up to 600) into
`reports/profile-<time>Z.hzperf`, a capture the performance tools read ([perf-platform.md](perf-platform.md)), and
prints a short summary (TPS, MSPT, CPU, memory, players and the heaviest tick phases) and where it went. On the console it is `horizon-report [SECONDS]`; `horizon-report stop` ends it now and
`horizon-report status` says how far it is. Nothing restarts: the report runs beside the game.

The capture holds the settings, the machine, the Horizon switches and the few game rules that change what a tick
costs, the health history from before it (TPS and MSPT over the last 10 minutes to 7 days), a sample each second,
the counters and the slow ticks with their steps. It says where the ticks' time went, phase by phase (mobs, block
ticks, block entities, the network and the chunks it sends, saving...), in blocks of five seconds and as totals,
with each dimension's share of the tick (`level_*`) and the 16 slowest ticks with their whole step tree. It counts
the chunks, entities and block entities of each dimension at the start and at the end, and gives what each mob type
costs per dimension (one tick in four times every mob: ms a tick, mobs, µs a mob), the chunk workers' CPU by job
(load, generate, decorate, finish, light), the bytes each player sends and receives in each block, and what recording
cost the tick (measured, usually well under 1 % of MSPT). It holds no UUIDs, addresses, seed or world name. It does
hold the names of the connected players (`horizon-perf query net`), so remove them or ask before you attach it in public. Past 30
files or 1 GiB the oldest `profile-*.hzperf` is deleted; a file you renamed is never touched. On Linux the tick thread is also sampled 250 times a second (about 0.05 % of the tick thread), and the capture
holds where the CPU time went, by function and by what the server was doing (step, entity type, block, dimension,
chunk); `--no-samples` leaves that out. Finishing the file after the window can take a few seconds and does not stall
ticks. The old `perf-<time>.json` and `.txt` files are no
longer written; the ones already in `reports/` stay.

`python3 tools/server_bench.py --profile` records each Horizon run's measure window this way (`--profile=--no-samples`
passes flags to `horizon-report`) and adds the run's record, MSPT, RSS, CPU and chunk figures, to the capture with
`horizon-perf attach FILE --name NAME --body JSONFILE`, which keeps whatever else the file holds. Build
`-p horizon-perf` beside the server first; the capture's path is the run's `profile` in the report.

To see a slow stretch tick by tick, `horizon-trace [SECONDS]` (30 by default, up to 600) writes a capture with every
thread's timed steps to `reports/profile-<time>Z.hzperf`, one row per thread. `horizon-trace stop` ends it early, and
`horizon-report --timeline` adds the same steps to a report. The steps are recorded for the first 60 seconds of a
capture, or until they pass 256 MiB; the capture then says when they stopped. `HORIZON_TRACE=FILE` in the server's
environment writes such a capture to FILE from the first tick. It holds step names and times only.

To profile your server from a game, join it as an operator of level 4 and run `horizon-ctl profile server start` (or `profile start`, which captures your game and the server in one file). Another operator level is refused and nothing is written. One server capture runs at a time. The server writes its copy to its own `reports/`, logs who started it and when, and sends the file to your game in the background, at most 256 KiB a second and after gameplay packets; the game says where it saved it. Open a capture with `horizon-perf` ([perf-platform.md](perf-platform.md)), which you build from this repository (`cargo build --release -p horizon-perf`).

Between reports, the server keeps its last 256 slow ticks in memory, each with its eight largest steps. A tick
counts as slow from 250 ms (`HORIZON_SPIKES=MS` in the engine's environment sets another threshold), and every
capture carries the ring as it stood at its start and adds the slow ticks of its own window. The log no longer has a
line for them: `horizon-perf query spans --slow` says which steps they spent their time in, and `query ticks --worst 5`
lists the five worst with their step trees (the newest capture, or name a file last). When a slow tick spent 10 ms or more on one player's packets or one event, the log says so in a `Horizon: … ms tick was busy with:` line with the player's name; the capture's slow ticks hold none. A server more than two seconds behind still says `Can't keep up!` as
vanilla's does, at most every 15 seconds.

`config set` changes `server.toml` without opening it: `horizon-server config set world.difficulty=hard
server.max_players=10`. Each key is a section and a name from the file (`properties.spawn-protection=0` for any
other vanilla key). The values are checked as the server checks them, and nothing is written if one is wrong.
A running server takes the difficulty, the default game mode, the whitelist, the message of the day, the
player limit, the view distance, the simulation distance and the backup settings at once; the rest applies at
its next start, and `config set` says which. `--json` prints that as `saved`, `applied` and `restart`.

**`/restart [reason]`** starts a one-minute countdown. An optional reason appears in the first
warning only, e.g. `/restart to fix mob targeting`. Players get chat and action bar warnings at 60, 30 and 10
seconds, then a title and sound each second for the last five seconds. Repeating the command keeps the
original deadline. The server saves and restarts the game when the countdown ends. With nobody to warn (no
player online or logging in, and none a proxy announced with `[transfer]`), it restarts at once, and so does a
countdown whose last player leaves.

Players online at the handoff who return within the first minute of the new session get 15 seconds of
damage protection. Their first movement or action starts a final one-second grace period. Reconnecting
shares the original timer. The server consumes the world’s `horizon-restart-players` file once on startup
and ignores entries older than three minutes.

Owners (the permission `/stop` needs) can use `/restart` in game, on the console, through RCON or via
`horizon-server cmd restart`. The command exists only on a
server `horizon-server` runs, so vanilla's command tree is unchanged elsewhere; a game started by hand answers on its
console that nothing would start it again, and does nothing. The game program is looked up again at every start, so a
new engine put in place beforehand (`engine.path`, or the release `current` points at) runs after the restart. Put it
there with `mv` or `install`, which swap the file: copying over the running program fails or corrupts it.
With `[proxy]` on (below), the players stay connected through it.

### Behind the server's own proxy: `[proxy]`

    [proxy]
    enabled = true

Off by default. With it on, `horizon-server` listens on `server.port` itself and runs the game on 127.0.0.1, on
`game_port` (0: a free port), with Velocity forwarding and a secret it makes (`forwarding.secret`, kept in
`.horizon/`; a `forwarding.secret` you wrote for a Velocity of your own stops the start). It logs each player in
itself, with `online_mode` as set (the account check and the encryption), then logs into the game as that player
and passes the packets along as they are. The game sees the player's real UUID, name, skin and address, and its own
whitelist, bans and player limit apply as always. The server list is the game's own, or says "restarting" while the
game is down. It is read when `horizon-server` starts, not when the game does.

    [proxy]
    enabled = true
    hold_seconds = 60       # how long a held player waits for the game, 1 to 3600

**What players see during a restart.** Whatever stops the game for a restart (`/restart`, `horizon-server restart`,
the API, the panel, an update, a backup restore) or ends it (a crash), the proxy sends each player a request to
set the world up again, and the player's game shows its loading screen. The player stays on the same connection:
no disconnect, no login, no auto-reconnect. The proxy keeps them alive while the game is down. When the game is
back, the proxy logs into it again as the same player, passes its configuration (registries, tags, packs) to the
client and replays what the client said at its first login (its settings, brand, plugin channels and chat
session); then play goes on from the game's own join, so the player is placed where the saved player data says,
with their inventory. A player who connects while the game is down is logged in the same way and waits in the
loading screen. The server list says "restarting" meanwhile.

If the game is not back after `hold_seconds`, the held players are disconnected with a message that says so. A
stop for good (`horizon-server stop`, Ctrl-C, the service stopping) is not held: players get the game's own
"server closed", and a `stop` typed in game disconnects them with "the server was stopped" once the game has ended.
A player who is in the middle of joining when the game stops is held in the configuration they were in: the
game's registries reach them a second time, which is not tried against every client version.

The proxy relays a stopping game's own kick as a hold. To keep a plugin or a restart script from being mistaken
for a kick, only the reason `multiplayer.disconnect.server_shutdown` is held; bans, kicks and timeouts reach the
player as they are.

It is not a general proxy: one game, the one this server runs, and no routing (for several servers, see
[#7484](https://github.com/horizon-rust/horizon/issues/7484)). With `accept_older_clients` on, the proxy translates
for clients of an older release and tells the game which release each one is on. The game's own port is private: a
login that doesn't come from the proxy is refused.

The server restarts the game by itself if it crashes: after 5 s, then waiting longer each time, up to 5
minutes. It keeps the crash report and gives up after 5 crashes in 10 minutes, and `status` says why.

**Updates** (a server installed with the install script). The server checks for a newer release a minute
after it starts and every 6 hours after, and says so in its log, in `status` and in the panel; it never
updates by itself. `horizon-server update --check` (add `--json` for machine output) asks once. `horizon-server update`:

1. downloads the newest Nightly Horizon's signed releases list offers and checks it against the SHA-256 the list pins;
2. stops the game, backs up the world (`<backups>/<time>-before-<release>.zip`) and switches to the new
   release;
3. starts the game on it and waits up to 5 minutes (`--timeout SECONDS`) for it to come up.

If the new game crashes or doesn't come up in time, the server goes back to the release it was on by itself
and puts the world back as it was just before the switch (the world the new game left is kept in the
backups folder), also when that folder is on another filesystem. `horizon-server rollback` goes back to the
release before by hand, keeping the world as it is
(it backs it up first). `--version vX.Y.Z` installs a given release, and `--archive FILE --version NAME` an
archive you have, such as your own build. A server still on a release from before the last dated one doesn't know
that 0.2 comes after the dated releases and says it is up to date: run `horizon-server update --version v0.2.0`
once ([versioning](versioning.md)). A stopped server is switched and starts on the new release next
time. Set `HORIZON_NO_UPDATE_CHECK=1` in the server's environment to turn the check off.

## 6. Web panel

The panel runs inside `horizon-server` while the server runs. It shows live TPS, MSPT, RAM and CPU graphs for
the last 10 minutes, the players with their ping (and a kick button), the console with a command line, and the
backups (back up now, restore with a confirmation), with Restart and Stop. When a newer release is out it says
so, with an Update button that runs `horizon-server update` (section 5), and shows how it went.

```sh
horizon-server panel
```

prints a login link that works once, for 10 minutes. A sign-in lasts for its browser tab, until it goes 12
hours unused or for 7 days at most; then make a new link. The panel listens on `127.0.0.1:8130`, this computer
only. To reach it from your other devices:

- put your tailnet address in `[panel] bind` (for example `bind = "100.101.102.103:8130"`), or
- forward the port over SSH: `ssh -L 8130:127.0.0.1:8130 your-server`, then open the link on your computer.

Any other address, such as `0.0.0.0`, a LAN address or a public IP, is refused, and no setting opens it:
`allow_public` is kept only so older files still parse. The panel is plain HTTP, so a public bind would
carry sign-in over a public interface in cleartext. To reach it from elsewhere, use your tailnet or SSH
forwarding (above), or put a TLS reverse proxy in front of a loopback or tailnet bind. Such a proxy must
send the backend its `Host` as the listener's address and port (`127.0.0.1:8130` here): the panel refuses
any other `Host` (`403 wrong Host`), so keep hostname validation at the proxy and rewrite the forwarded
`Host` to the upstream's. It has no passwords to leak: whoever can read the server folder can make a
login link, and no one else can. Never put it on the open internet.

### A bot or a tool of your own

Everything the panel does goes through the control API ([api/server.md](api/server.md)), which a moderation bot
(a Discord `!ban`), a monitoring tool or a script can call too. It listens on a free port of `127.0.0.1` and
writes the address and a fresh token to `.horizon/api.json` at every start. For a program that runs elsewhere
or keeps its settings, fix both in `server.toml`:

```toml
[api]
bind = "127.0.0.1:8131"      # or your tailnet address, 100.x.y.z:8131
token = "<generate-a-unique-random-token>"   # 16 characters or more, no spaces; keep it secret
```

The same rules as the panel's hold when TLS is off: only a tailnet or loopback address, because the token
would otherwise travel over plain HTTP (`allow_public` is legacy and ignored); use Tailscale, SSH
forwarding, or a TLS reverse proxy in front of a loopback/tailnet bind. A proxy there must likewise forward
the backend `Host` as the listener's address and port (`127.0.0.1:8131` here), or the API answers
`403 wrong Host` even with a valid token; validate the public hostname at the proxy and rewrite `Host` to
the upstream's.

To let a container host or panel backend reach the API without a reverse proxy, turn on TLS:

```toml
[api]
bind = "0.0.0.0:8131"
# Generate a unique random secret before exposing the listener.
token = "<generate-a-unique-random-token>"
tls = true
# Optional PKCS12 keystore (relative to the server folder). Leave empty to generate
# and reuse a self-signed certificate in .horizon/api-keystore.p12.
tls_keystore = ""
tls_keystore_password = ""   # HORIZON_API_TLS_KEYSTORE_PASSWORD overrides this
```

With `tls = true`, `api.bind` accepts any address (`0.0.0.0` included), the SHA-256 certificate fingerprint
is logged and written to `.horizon/api.json` beside `address` and `token` (with `"tls": true`) so clients
can pin it, and plain HTTP requests receive no HTTP reply. When calling the API with TLS enabled, use
`https://` instead of `http://` and verify the server certificate against your CA or pin the SHA-256
`fingerprint` from `.horizon/api.json` (`horizon-server` CLI commands do this automatically). `api.bind`
takes an IP address and port, not a hostname. A wildcard bind such as `0.0.0.0:8131` is not a certificate
name: locally, dial `127.0.0.1:8131` instead; for a remote call, bind the reachable IP so the generated
certificate includes it and use that IP in the URL. The certificate is generated once on the first start:
changing `api.bind` later keeps the old certificate, so delete `.horizon/api-keystore.p12` and
`.horizon/api-keystore-password` to regenerate it, or configure `api.tls_keystore`. The
token and `Host` rules stay the same, except that a token of your own must be 32 characters or more on an address
that isn't loopback or tailnet, and after 10 wrong tokens in a minute further wrong ones get `429`; a
`0.0.0.0` bind already accepts any `IP:port` `Host` matching the bind's port. The API can't change
`[engine]`, `[panel]`, `[api]` or `[discord]`, nor turn on RCON or another remote console.

### Chat in a Discord channel

`[discord]` posts the server's chat, joins, leaves and deaths to a Discord channel. In the channel's settings,
Integrations → Webhooks → New Webhook → Copy Webhook URL, then:

```toml
[discord]
webhook = "https://discord.com/api/webhooks/..."   # a secret: whoever has it can post in the channel
events = ["chat", "join", "leave", "death"]        # and "kick", "announce" (lines native mods post)
enabled = true                                     # false pauses it and keeps the webhook
```

The lines of each 2 seconds are drawn as one picture of the in-game chat (transparent, shadowed letters, colours
included), and a channel gets at most one post every 2 seconds (more when Discord asks for it: a burst beyond 20
lines is counted, not drawn). Only `chat` is forwarded, never a message a mute or a server mod held back. Posts
never ping: they allow no mention, and an `@everyone` typed in game reaches Discord defused. Every post comes
from the webhook's own name and avatar (set them in Discord), never a player's; players' addresses are never sent,
and a player is always named by their account's name (a nickname only next to it). The server only makes outgoing HTTPS calls to Discord;
the API and the panel show the webhook as `(set)`. The letters are Pixelify Sans (SIL Open Font License,
`crates/horizon-theme/fonts`), not Minecraft's font.

### Tools written for vanilla's management protocol

Vanilla 26.4.1 has its own management protocol, JSON-RPC over a WebSocket, and Horizon's server speaks it too, so a
tool written for a vanilla server manages a Horizon one. It's off by default; turn it on in `server.toml`:

```toml
[properties]
management-server-enabled = true
management-server-port = 8132          # 0: a free port, logged at the start
# management-server-secret: 40 letters and digits; left out, the server makes one and writes it here
# management-server-tls-keystore = "management.p12"   # your certificate (PKCS12); left out, see below
# management-server-tls-keystore-password = "..."     # or MINECRAFT_MANAGEMENT_TLS_KEYSTORE_PASSWORD
```

It listens on `localhost` (`management-server-host`). A client sends the secret as `Authorization: Bearer <secret>`,
or, from a browser, in the WebSocket subprotocol (`minecraft-v1,<secret>`) from an origin listed in
`management-server-allowed-origins`. `rpc.discover` lists the methods; Horizon answers more of them with each release
([api/server.md](api/server.md#not-there-yet)).

TLS is on, as in vanilla (`wss://`). The certificate and its key come from a PKCS12 keystore, as vanilla's do:

- `keytool -genkeypair -storetype PKCS12 ...` makes one, or `openssl pkcs12 -export` turns a PEM certificate and
  key into one.
- Its password comes from the `MINECRAFT_MANAGEMENT_TLS_KEYSTORE_PASSWORD` variable, else from
  `management-server-tls-keystore-password`.

Where vanilla refuses to start without a keystore, Horizon makes one:

- a self-signed certificate for `localhost`, `127.0.0.1` and `management-server-host`, saved in
  `.horizon/management-keystore.p12`, which only the server's user can read;
- its path and password are written to `[properties]`;
- each start logs the certificate's SHA-256 fingerprint, which a client pins or adds to its trusted certificates.

Keep the protocol on `localhost` or your tailnet even so. `management-server-tls-enabled = false` turns TLS off.
As in vanilla, a wrong secret or keystore stops the server from starting.

### Tools that speak RCON

Hosting panels, Discord bridges and scripts often run commands through RCON, vanilla's remote console, and Horizon's
server serves it. It's off by default and needs a password of 16 characters or more (as for `[api] token`: RCON is
clear text, so a short one could be guessed despite the login throttling); turn it on in `server.toml` (the dotted keys are
quoted in TOML):

```toml
[properties]
enable-rcon = true
"rcon.port" = 25575
"rcon.password" = "a long random string"
```

It listens on the address `[server] bind` names (`server-ip`; every address when it's empty), as vanilla's does.

A client logs in with the password and each command runs as one typed in the server's console, with the same
output (`horizon-server cmd` does the same from the shell). RCON isn't encrypted: the password and every command
travel in clear text, and it gives full control of the server. Keep its port closed to the internet: a firewall, a
tailnet or an SSH tunnel. As in vanilla, an empty password or a port outside 1 to 65535 leaves RCON off with a
warning in the log, and a port already in use is a warning too, not a server that doesn't start. A password
shorter than 16 characters does the same, with a warning saying so and where to set a longer one: an existing
short password therefore loses only RCON on the next start (the server and game still run); lengthen
`"rcon.password"` in `server.toml` (or `rcon.password` in `server.properties`) to 16 characters or more and
restart the `horizon-server` process to get RCON back — a game restart (`horizon-server restart`, the API
or the panel) does not recreate the RCON listener, which only a new supervisor process starts. The
settings are read when the server starts. To turn it off again, set `enable-rcon = false`: taking the lines out of
`server.toml` leaves what `server.properties` already holds, as for any other key.

Where it differs from vanilla: a password under 16 characters is refused, a connection that hasn't logged in
within 30 seconds is closed, at most 16 are open at once, and a command a client's TCP splits in two still works.

A command runs from a source named `Rcon`: operators in game see what it did as `[Rcon: ...]` (gray, italic) unless
`broadcast-rcon-to-ops` is `false`, and a `say` shows as `[Rcon] ...`.

### Tools that read the query

Server lists, status pages and monitoring tools (`mcstatus`, Prometheus exporters, hosting panels) often read the
MOTD, the version and who is online through vanilla's GS4 query, a UDP port, and Horizon's server serves it. It's off
by default; turn it on in `server.toml`:

```toml
[properties]
enable-query = true
"query.port" = 25565
```

It listens on UDP on the address `[server] bind` names (every address when it's empty), as vanilla's does: the same
number as the game's TCP port is fine, they are different ports. The query tells anyone who can reach the port the
player names and the version, and has no password: open the port only if you want that. As in vanilla, a port
outside 1 to 65535 leaves it off with a warning in the log, and a port already in use is a warning too. The
settings are read when the server starts. To turn it off again, set `enable-query = false`.

Where it differs from vanilla: while the game isn't running (starting, restarting) nothing answers, and who is
online is read from the game at most once a second.

## 7. Backups

```sh
horizon-server backup before-the-update
horizon-server backups
horizon-server restore before-the-update
```

A backup zips the world, vanilla's files and `server.toml` into the backups folder (`backups/` by default;
`[backups] path` sets another folder, relative to the server folder or absolute, for example on a second
drive). A running server saves first and stays up: players don't notice. Automatic backups run on the
`[backups] every` schedule while the server runs, and the oldest automatic ones beyond `keep` (1 to 1000) are
deleted. Backups you make by hand are never deleted. Changing `[backups] path` doesn't move existing backups:
they stay in the old folder. `--backups-path DIR` or `HORIZON_BACKUPS_PATH` overrides the path for one run.

`restore` takes a backup's file name, a unique start of it, or the name you gave it. It moves the current
world aside to `<backups>/replaced-<time>/`, puts the backup in place, and restarts the server if it was
running. Add `--dimension ID` (like `minecraft:the_nether`) to bring back only that dimension and leave the
rest of the world as it is. The panel does the same with one click. Restore, dimension restore and update
rollback also work when the backups folder is on another drive: the replaced world is copied there after the
restore. If that drive is full, it stays in `.horizon/replaced-<time>/` and the server's log says so. A restore
that a crash cuts short is undone at the next start. Give each server its own backups folder. `backups.replaced_keep` (0 to 1000; 0, the default, keeps all)
deletes older `replaced-<time>/` folders after a restore or rollback so they don't fill the drive.

### A smaller world: `[prune_chunks]`

Players who travel far leave a trail of chunks nobody comes back to. This deletes the chunks players spent
less than a minute near (vanilla's `InhabitedTime`, 1200 ticks), so they generate again from the seed, as they
were, if someone returns. Back up first. Add to `server.toml`, then restart:

```toml
[prune_chunks]
mode = "dry-run"             # "dry-run": only the report, the game starts at once; "delete": before the game starts
min_inhabited_ticks = 1200   # chunks players spent less than this near go
spawn_radius = 32            # chunks this close to the spawn stay (0 0 in the Nether and the End)
ring = 1                     # chunks this close to a kept chunk stay, so no seam opens beside a build
keep_files = ["horizon-smp/claims.json", "horizon-smp/places.json"]   # in the world folder: claims, homes
```

After the run, `mode` is set back to `"off"` and `logs/prune-chunks-<time>.txt` says, per dimension, how many
chunks went (or would go) and how much disk was freed. The chunk's entities and points of interest go with it;
region files are rewritten compacted (vanilla still reads them) and a file left empty is deleted. Chunks that
can't be read, files in `keep_files` (keys or text like `minecraft:overworld 12 -3`, objects with `dimension`,
`x` and `z`), level.dat and player data are never touched; a `keep_files` file that exists but can't be read
stops the prune before anything is deleted.

Deletion stages each region's terrain, entities and POI together, keeping originals in the dimension's
`.horizon-prune` folder until it commits. An interrupted region is rolled back before the next server
start, even though `mode` is now `"off"`; committed earlier regions stay pruned. A failed prune or failed
recovery stops startup and reports an error instead of reporting planned deletions as successful. Keep
the recovery folder if recovery fails; do not delete it to force the server to start. Staging retains
hard links to the originals and needs room for the compacted files of one region group. The three
folders must support hard links on the same filesystem. Unix flushes files and directories; Windows
flushes files and uses write-through renames. This does not replace a backup or promise recovery from
filesystem corruption or storage hardware that ignores flushes.

### 1.8 combat: `[combat]`

Fights follow 26.4.1's rules. For 1.8.9's (no attack cooldown or sweep, 1.8 weapon damage, Strength and
Sharpness; the list is in [pvp.md](pvp.md#18-combat-in-worlds-you-host-combatrules-default-off)), add to
`server.toml`, then restart:

```toml
[combat]
legacy = true
```

Players join with any vanilla 26.4.1 client: only the server decides the damage.

### Mods' biome regions: `[biome_regions]`

A world made with a mod that adds a [biome region](modding/src/how-to/content-mods/biome-regions.md) saves that region with the
world. If the mod is later removed, the server refuses to start and names the mod and region. To start anyway with
vanilla's biomes where that region was (chunks that already exist stay as they are), add to `server.toml`, then
restart:

```toml
[biome_regions]
missing = "vanilla"      # "refuse", the default: don't start
adopt_installed = false  # true explicitly adopts installed regions for new generation
```

The choice for a missing mod is saved in the world, so it holds even if the setting is removed later.
Substitution keeps the missing region's slot and weight; a returning mod does not undo it.
Adoption keeps saved weights for returning regions, takes declared weights for new regions and
drops absent regions. Completed chunks keep their saved biomes and blocks. New generation may
differ in surface material, carving, features and structures. The
[design note](design/mod-api/mod-biome-regions.md) lists record limits and fixture coverage.

### Worlds saved with mods that are gone: `[missing_mods]`

A world records the mods it was saved with: code mods and content mods, and the namespaces of the mods' blocks.
If one of them is no longer loaded, opening the world turns that mod's blocks into air and removes what they hold,
and the next save makes it permanent. So the server refuses to start that world: it logs one line per missing mod
and a last line naming the switch, and changes nothing in the world. To open it anyway, back the world up, then add
to `server.toml` and restart:

```toml
[missing_mods]
allow = true   # false, the default: don't start
```

Started as `horizon-client --dedicated` directly, `--allowMissingMods` does the same for one start. With either one,
the server logs the same list as a warning and opens the world. A mod whose `mod_mismatch` listener marks a missing
mod resolved (a migration) takes it off the list.

## 8. Start it with the computer

```sh
horizon-server service install
```

- **Linux:** a systemd user unit (`--system` for a system unit, with sudo from your own account: the unit runs
  the server as that account, never as root). To keep a user unit running while
  you're logged out: `loginctl enable-linger $USER`.
- **macOS:** a launchd agent in `~/Library/LaunchAgents`.
- **Windows:** a task that starts at logon (a real Windows service comes later).

The service runs `horizon-server run` through the installed `current` release, so an update applies at the
next restart. `service print` shows what it would install, `service uninstall` removes it and leaves the server
folder alone.

## Hosting panels (Pterodactyl, AMP)

The egg installs the server build of the current Nightly (nothing of Mojang's) and runs `horizon-server`
through `packaging/server/panel-start.sh`: the first start writes `server.toml` from the panel's settings, and the
port always follows the panel's allocation. Prepare the game files on your own computer (section 2) and upload the
prepared `26.4.1` folder's contents to `resources/` in the server's files. Set the EULA setting to true before the
first start: until then the server stops and says why. The settings (world, seed, whitelist, players, operator,
online mode) are read on the first start; afterwards edit `server.toml`. The panel's Stop sends `stop`, which saves
the world first.

Import `packaging/server/pterodactyl-egg.json` under Nests. Its Docker image is
`ghcr.io/ptero-eggs/yolks:debian`. The `HORIZON_VERSION` variable picks the release to install (`nightly`, or a tag);
it is read at install and reinstall. The install fetches `install.sh` from Horizon's download host (or GitHub) and runs it, so
it installs only what Horizon's signed releases list pins; it installs OpenSSL in the installer container when the
image lacks it. Its temporary files go in the server's folder, not in `/tmp`, which Wings limits to 100 MB by default.

**AMP** (CubeCoders): `packaging/server/amp/` is a template for AMP's generic module, the same setup with AMP's
words. Its update runs the egg's install script (the release named by "Horizon release", through `install.sh`) and the start runs the same `horizon-start.sh`, with the port from AMP's "Server Port". AMP reads templates
from the root of a configuration repository: put the five files at the root of a repository of yours (a fork of
CubeCoders/AMPTemplates, for example), add it under Configuration → Instance Deployment → Configuration Repositories,
then Fetch latest, and "Horizon" is in the list of applications for a new instance. Linux only, x86-64.

## 9. Docker (build it yourself)

No image is published: build one from the repository. The image holds none of Minecraft's files; you mount the
folder you prepared (step 2) read-only.

```sh
git clone https://github.com/horizon-rust/horizon && cd horizon
docker build -f packaging/server/Dockerfile -t horizon-server .

docker run -d --name horizon -p 25565:25565 --stop-timeout 180 \
  -v horizon-data:/data \
  -v /path/to/26.4.1:/opt/horizon/.local/horizon-client/26.4.1:ro \
  -e HORIZON_EULA=true -e HORIZON_WHITELIST=true -e HORIZON_PLAYERS=Alex,Steve -e HORIZON_OP=Alex \
  horizon-server
```

- `HORIZON_EULA=true` accepts the [Minecraft EULA](https://aka.ms/MinecraftEULA) for this server. Without it
  the container stops and says why.
- The first start writes `/data/server.toml` from `HORIZON_EULA`, `HORIZON_WORLD`, `HORIZON_SEED`,
  `HORIZON_LEVEL_TYPE`, `HORIZON_GENERATOR_SETTINGS`, `HORIZON_PORT`, `HORIZON_WHITELIST`, `HORIZON_PLAYERS`, `HORIZON_OP` and `HORIZON_ONLINE`. Later starts use
  the file.
- The mounted folder must come from release v2026.10.17.07 or newer (see step 2).
- Manage it with `docker exec horizon horizon-server status` (and `cmd`, `backup`, `logs`, ...).
  `docker stop` saves and stops cleanly; `--stop-timeout 180` gives it the time.
- The panel stays on 127.0.0.1 inside the container.
- The image builds the headless engine without audio or controller support. Reuse the `horizon-data`
  volume and the read-only game files when replacing the container.

## 10. How fast is it

The latest bot benchmark compares Horizon with vanilla 26.4.1, Paper, Fabric + Lithium and Pumpkin:
[performance/server-benchmarks.md](performance/server-benchmarks.md). It ran main on 2026-12-07 on 4 cores of
a Ryzen 5 5600X, with 0 to 100 players walking, exploring and standing around spawn. In short:

- **Memory:** 0.35 GB idle, 0.8 GB with 10 players and 1.25 GB with 100, against 3.7 to 4.8 GB for the Java
  servers (each with a 4 GB heap). Pumpkin uses less up to 50 players (80 MB idle).
- **Start:** ready in 1.6 s, against 6 s for vanilla, 7 s for Fabric and 8 s for Paper (Pumpkin: 0.1 s).
- **CPU:** the least of the five at every load (1.8 cores with 100 players, against Pumpkin's 2.4 and the
  Java servers' 3.4 to 3.8).
- **Average tick:** 34 to 44 % shorter than vanilla's. Pumpkin's is 5 to 15 % shorter than Horizon's, and
  Paper's slightly shorter with 10 and 25 players; Horizon's is shorter than Paper's from 50 up.
- **Slow ticks:** from 50 players up, Horizon's 99th percentile is the shortest of the five (61 ms with 100).
- **100 players:** Horizon and Pumpkin keep 20 TPS; Paper, Fabric + Lithium and vanilla drop to 13 to 15.
- **New terrain:** with players flying outwards, Horizon generates 1.9 times Pumpkin's chunks a second and
  4 to 14 times the Java servers', at the cost of its tick (17.7 TPS with 25 explorers).

For more than 100 active players, give it more cores.

### Your own start commands: `[launch]`

```toml
[launch]
before = "./sync-config.sh"      # a shell command (cmd on Windows) before every start
wrapper = "nice -n 5"            # a program the game runs through
after = "./upload-backup.sh"     # a shell command each time the game has ended
env = "RUST_BACKTRACE=1 NOTE='two words'"
```

`horizon-server` runs them itself, in the server folder, so they also run when it starts the game again after a
crash and when it starts at login. In the launcher they are on the server's **Settings** tab. Their output goes to
the server's log, and they get `HORIZON_SERVER_DIR` and the variables in `env`.

- **`before`**: the game starts only if it succeeds. If it fails, `horizon-server` ends with an error. It runs before
  `server.toml` is read for that start, so it can change the file. Stopping the server ends it.
- **`wrapper`**: the game's command line goes after its words. It must stay until the game ends, and pass on its
  input and output. A path such as `./wrap.sh` is in the server folder. RAM and CPU in the status are the wrapper's,
  unless it becomes the game as `nice` does. A Windows script must not end with `pause`: the server
  would wait 2 minutes for it at every stop. It can't be used with `[mod_http]`.
- **`after`**: `HORIZON_SERVER_EXIT` is `stopped`, `restarted` or `crashed`. The next start waits for it. Stopping the
  server lets it finish; a second stop ends it, and a forced stop skips it. A service manager ends the server 3 minutes
  after it asked it to stop, this command included.

Backups hold `server.toml` as it is, so anyone who can download one from the panel can read these settings: keep
passwords in a file the command reads, not here.

Whoever can edit `server.toml` can run programs as the server's account, so check it in a server folder you got
from someone else. The control API and the web panel can't change these settings, and show them as `(set)`.

### Less memory: `low_memory`

Off by default. On Linux, the game's allocator (mimalloc) backs its memory with transparent huge pages
(2 MB each) where the system allows them. Many of those pages are only partly used, so the server holds
more memory than it needs, but the tick runs a little faster. Under `[engine]`, `low_memory = true` starts
the game with huge pages off. Measured on a 4-core EPYC VPS with 20 bots playing (2026-11-01):

| | Default | `low_memory = true` |
|---|---|---|
| Memory, idle after start | ~300 MB | ~245 MB (−60 MB) |
| Memory, 20 players | ~1180 MB | ~980 MB (−190 MB) |
| Average tick, 20 players | 27.1 ms | 27.5 ms (+1.2 %) |
| Start | 2.1 s | 2.2 s |

Turn it on when memory is what you're short of, for example on a small VPS. It applies at the next start.
A game started without `horizon-server` (`horizon-client --dedicated`, a container of your own) gets the same
effect from the environment variable `MIMALLOC_ALLOW_THP=0`. On macOS and Windows it changes nothing.

### Parallel tick: `parallel_tick`

Off by default, and the server ticks on one thread as vanilla does until you turn it on. Under `[engine]`,
`parallel_tick = true` starts the game with its parallel tick on: the
phases of the server tick that give the same result in any order share their work among helper threads (at
most 8, as many as the machine has cores). It applies at the next start. It is the same switch as the
environment variable `HORIZON_PARALLEL_TICK=1`, for a host that gives you no way to set one (a game panel
with a fixed startup command). With the setting off, a `HORIZON_PARALLEL_TICK` already in the server's
environment still applies.

`parallel_tick = "auto"` lets the server decide between ticks: the tick stays on one thread until it is heavy,
then shares only the ticks that need it, and goes back to one thread when they are light again. `true` keeps
sharing every tick and `false` never shares, as before; with `false` a `HORIZON_PARALLEL_TICK` already in the
server's environment still applies, as above, while `true` and `"auto"` set that variable for the game
themselves. `HORIZON_PARALLEL_TICK=auto` is the same as the setting, for a host without a `server.toml` to
edit. The log says which way it went, which is the proof it works: `Horizon: the tick takes 31.4 ms, sharing
it among threads` when it starts sharing, `Horizon: the tick takes 8.2 ms, back on one thread` when it stops.
A server whose ticks stay light never shares them, and the status says `watching`. The thresholds Auto watches
and when it tries again: [graphics.md](graphics.md).

Natural mob spawning is one of those phases: the spawn attempts of the chunks around your players run on the helper
threads, and the server thread then takes what they found, in order, if the mob caps still allow it. It has vanilla's odds
and caps but not the random draws of one vanilla level, so a world does not spawn the same mobs with the setting on as off.
It stays on one thread while a native mod listens to spawns, with fewer than 512 chunks to try (about two players' worth) and
on a machine with one core ([how it works](parallel-natural-spawning.md)).

One thing differs from the serial tick while it is on: the rolls a mob makes on the level's random (a fish
leaving its school, a parrot imitating, a brain's durations) come from a random of the mob's own, so that mobs
on different threads do not wait for each other. The odds are vanilla's; the values are not the ones the level's
random would have given ([mob-islands.md](mob-islands.md#every-turn-draws-its-own-random)).

### Region ticking: `[regions]`

Off by default. `[regions] enabled = true` ticks the world by regions: with players in two or more separate areas of a
level, each area's chunks, entities and players are ticked on a thread of their own (a resident region), so a busy
corner does not slow the rest. The server thread keeps a global tick for what no region owns (the clock, the
player list, the scoreboard, admitting joins; see "What changes with regions on" below). It applies at the next start. It turns the parallel tick on too, since regions share its helper
threads. With it off (the default), the tick is vanilla's serial one, or the older parallel tick if `[engine] parallel_tick`
is on: that setting alone never splits the world into regions.

```toml
[regions]
enabled = true
```

Each region ticks on its own schedule, with its own tick count and a budget of 50 ms a tick: the server thread
never waits for one. A region whose ticks take longer falls behind alone, as a whole vanilla server does when it
can't keep up (more than two seconds behind, it skips the ticks it missed), and the other regions and the server
thread keep their 20 ticks a second. `/tps` shows each region's own ticks a second. `deadline_ms`, how long a tick
waited for its regions, is gone: a `server.toml` that still sets it loads and ignores it.

For a CPU investigation, start the server with `HORIZON_REGION_PROFILE=1`. The 200-tick region log then
includes elapsed time alongside worker CPU, missed deadlines, start lag and topology counters.
See [Profiling region ticks](performance/server-benchmarks.md#profiling-region-ticks) for the measurements
and how to compare runs with the same players.

A watchdog looks after each region alone. A region whose tick panics, or runs for longer than a minute
(`HORIZON_REGION_WATCHDOG_MS`), is let go: its players are disconnected (their files stay as the last save left
them), its part of the level is freed, and its chunks and entities are read again from disk by the next region or
the server thread that needs them, so what changed there since the last save is lost. The other regions tick on,
and the log tells which region it was and why. "Last save" for a player means exactly that: their player file
and every chunk of the region as last written by an autosave, a `/save-all`, the exit save or the region's own
periodic save, whichever wrote last; anything done after it (broken blocks, picked-up items, a thrown pearl
still in flight or waiting for its chunk in the dead region's shell) is gone or, for a pearl still held by a
game that could hand it back, filed away as on a normal leave. Maps are the exception that proves the rule: a
map a player of the let-go region made is in the server's shared map table at once and its id is already spent
in the shared counter, so the map and the counter come back with the region's ids synced even though its
chunks do not. A raid the region held is recovered into the server's game and stays there until a region owns
the ground at its centre again, when that region takes it over; the End's dragon fight comes back from its
last recovered state (the state the server game last took in for the level, as saved), so fight progress
since that state, like the blocks around it, is as the last save left it.

A region stays on its thread. It owns the part of the level its players are in, and it splits and merges by itself:
when its players walk apart, it hands the far ones' chunks, entities and players to a region of its own at the end of
its tick; when two regions come within a few chunks of each other, they pause at the next tick boundary and one
absorbs the other. Nothing brings a region home on a timer (`resident_ticks`, which did, is gone: a `server.toml`
that still sets it loads and ignores it).

`/tps` (TPS and tick times, and each region's last tick) and `/mspt` are Horizon's own commands. A dedicated server
always has them (operators only), whether or not `horizon-pregen` is on.

The environment variables still override it: `HORIZON_PARALLEL_TICK=0` keeps every tick serial, `HORIZON_REGIONS=0` or
`HORIZON_REGION_THREADS=0` keep the older parallel tick without regions (`HORIZON_REGIONS=1` is what `enabled = true` sets).
On Linux, `HORIZON_SERVER_QUOTA_CPUS=1` constrains dedicated region workers to the process's available parallelism,
picking distinct allowed cores before SMT siblings to reduce the risk that busy workers exhaust a CPU quota ahead of the coordinator.
If this would pin all region workers to one CPU, Horizon ignores the option and logs why.

#### What changes with regions on

Region ticking trades some of vanilla's behaviour for speed, the way other region-threaded servers do. This is what
a player, an operator or a mod sees differently with it on; with it off, nothing here applies.

**Who owns what.** A region owns, for as long as it lives, the part of a level its players are in: every section
(4 by 4 chunks) within their view and around every chunk where blocks tick, plus a ring of one section around those,
with the chunks, block entities, entities and players in them. It ticks them on its own thread and its own schedule,
loads, generates, lights and saves them itself, and splits and merges by itself (when its players walk apart, the
far ones' part becomes a region of its own at the end of its tick; two regions whose sections come within two
sections of each other merge at the next tick boundary). A region splits only once its parts are two sections further
apart than a merge needs, so a player who walks to and fro at the merge distance doesn't split and merge their region
at every step, and the sections a region no longer needs (until it gives them up) draw no other region into it. The server thread keeps a small **global tick** that owns
no chunks: the clock, the weather, the world border, the game rules and the level data, the player list and Tab
list, the scoreboard, teams, custom boss bars and command storage, chat sessions and the chat filter, ops, bans and
the whitelist, the level-wide spawners, `/datapack`, `/reload` and `/forceload`, and the ground no region owns
([server-levels.md](server-levels.md#the-global-tick)). A region reads a snapshot of the global tick's state at the
start of its tick and sends it its changes at the end, so it sees a change made elsewhere a tick late. No region
waits for the global tick, and it waits for no region. Work for another region (a command's targets, a teleport, an
entity crossing over, a mod's task) is sent there as a task and runs at that region's next tick, a tick or two later
than without regions.

**What brings a region back to the server thread.** Nothing in play: no timer, command, chat line, join, leave,
death, respawn, save or native mod. A trip between levels (a portal, the End's exit), a vehicle with players on it
going through a portal, and an End gateway's jump to ground outside the region are the hand-off of the players and
the arrival of the vehicle to where they land, not a landing. An entity arriving through a portal whose exit search
waits more than 10 seconds for ground the region does not hold lands in the region's own ground. Only closing the
world (a dedicated server's `stop` brings none back) and the save on exit land the regions: every region comes back
and the whole level is saved once the ticks have ended.

**Order and randomness.** Regions tick at the same time, so what happens in one region and in another in the same
tick has no order between them. Each region has a random of its own (the level's, and the one block ticks use),
seeded from the level's random when the region is made, so a seed does not replay the same mobs, crops and weather
ticks as a vanilla server or as with regions off.

**Players.**

- **Joins and leaves.** A player who logs in goes straight to the region that owns their saved place, in whichever
  level it is; ground no region owns gets a region of its own. A player who leaves is saved by their region, and the
  others see them go. A duplicate login is kicked by the region that holds the player. A region whose last player
  left keeps ticking until it has unloaded and saved its chunks, then ends; one with force-loaded chunks stays.
- **Teleports, portals and respawns hand the player to the region that owns the place.** A teleported player (a
  command, a portal, a respawn in another level, a spectator picking a player, a mod, another region's task) goes
  to the region that owns where they arrive, in their level or another; a place no region owns gets a region of its
  own. `/tp <targets> <player>` for a player in another region or level uses the place their region last reported,
  at most a tick old. A Nether or End portal in a region hands the player to the server thread for the trip, and the
  level they arrive in hands them on. A pearl that lands in another region takes its thrower there, with its damage
  and endermite chance.
- **Entity identity across a handoff.** An entity that crosses a region border in play (walked, pushed or carried
  over a section line) moves as the same live object and keeps its runtime entity id. An entity that arrives
  through a portal from another region travels as saved NBT and is spawned again where it lands: its **UUID is
  the stable identity across that arrival, its runtime id is not** (a fresh one is handed out, as on a fresh
  chunk load). Mods and internal code must therefore never carry a runtime id across a portal hand-off expecting
  the same entity afterwards; re-resolve by UUID on arrival, as the rider/mount bookkeeping already does with a
  mount's UUID. (With regions off, a portal trip inside the one server process moves the live vehicle object
  between levels and keeps its id, as vanilla does in-process.)
- **Chat, the Tab list and names.** A line is relayed by the speaker's region to its own players and carried by the
  server thread to everyone else; the word list behind `text_allowed` is shared. Every region shows every player in the Tab list,
  with their skin parts, team prefix and colour, and a mod's nickname, Tab name or hide.
- **Ops, bans, the whitelist and the difficulty** are one set for the server: a change made anywhere reaches every
  region at its next tick, and a player a ban or the enforced whitelist now refuses is sent away by their region.
- **The anticheat** checks each region's players on that region's thread, with the same settings, log and strikes;
  a player's violation levels and timer balance move with them. Its chat alerts reach the operators in the same
  region; the console and the log get every one.

- **Commands.** A player's command runs in their region, on what that region holds: its chunks, its
  entities and its players. What it works on decides where else it goes, and no region comes home for any of it:
  - **Blocks and areas run where they are.** `/setblock`, `/fill`, `/fillbiome`, `/clone`, `/summon`, `/particle`,
    `/place`, and `/data` or `/item` on a block are given whole to the game that owns their blocks in the source's
    level: a region, or the server thread's game for ground no region owns (and every level without regions). It
    runs there at its next tick **as the same sender** (name, permission, position, the level `execute in` named).
    An area that two games share (two regions, or a region and the ground beyond it) is refused with vanilla's "That
    position is not loaded", and nothing of it is placed: no one game holds all of it. Split it at the border, or
    run it when the players are nearer, so one region holds it.
  - **The scoreboard and storage run where they are typed.** `/scoreboard`, `/team`, `/trigger`, `/bossbar` and
    storage (`/data … storage`, `execute if score`, `if data storage`) work on the region's copy, which the global
    tick takes in (see "The scoreboard, teams, custom boss bars and command storage" below). `@a` as a score holder
    finds the players of every region (from the shared player list), so `scoreboard players add @a points 1`
    counts everyone; `@e` finds the region's own entities.
  - **What only the server keeps runs on the server thread's game:** `/datapack`, `/reload`, `/forceload`,
    `/worldborder`, `/schedule`, stopwatches, the lists of operators and bans, `/stop`, `/save-all`.
  - **Targets in other regions.** A name, `@a` or `@e` that may find targets elsewhere is also sent to the regions
    that may hold them: the one region that holds a named player (from the shared player list), every other region
    and the server thread's game for `@a` and `@e`, or the owners of the ground `distance=..`, `dx`/`dy`/`dz` covers.
    Each runs it for the targets it holds. This covers `/give`, `/kill`, `/effect`, `/clear`, `/gamemode`, `/xp`,
    `/tell` and `/msg`, `/tellraw`, `/title`, `/tp`, `/tag`, `/attribute`, `/enchant`, `/advancement`, `/recipe`,
    `/damage`, `/rotate`, `/swing`, `/playsound`, `/stopsound`, `/kick`, `/data … entity`, `/item … entity`;
  - **Picks look in every region.** `@p`, `@r` and a players' selector with `limit=` or `sort=` pick among every
    region's and level's players at once, from where each stood at the end of their region's last tick (at most a
    tick old), as vanilla picks among the server's: `execute positioned 4800 64 0 run give @p diamond` gives it to
    the player nearest that place, wherever their region. Any other pick (`@n`, `@e` with `limit=` or `sort=`, or a
    players' pick with a filter the shared player list cannot answer: `tag=`, `scores=`, `team=`, `gamemode=`...)
    asks every region for the entities that pass it and runs the command once they have answered, a tick or two
    later, with the pick sorted and cut once among all of them. So do the selectors of the tests an `execute` chain
    begins with: `execute if entity @e[type=villager]` counts the villagers of every region, and `execute if score`
    reads a holder any region holds. A command held so runs as its sender with no entity of their own (`@s` finds
    nobody), and in a function after the lines that follow it;
  - **Results add up.** `execute store` and the count a command reports add up what every region did:
    `execute store result score #players n run give @a stick` stores how many players got one in all regions. The
    total is stored on the server thread's game, the global tick's, once every region has answered (a tick or two
    later), for a score, a boss bar or storage; a store into an entity's or a block's data keeps the sender's
    region's own count. A
    `store` under a fork (`execute as @a store …`) stores each executor's own result in their region, as vanilla
    does for each source;
  - **Tests run where they read.** An `execute if` or `unless` that tests another region's blocks (`block`,
    `blocks`, `biome`, `loaded`, `data block`) or a stopwatch, which the server keeps, gives
    the rest of the chain, from the test on, to the game that holds it, with the source as it is at the test; the
    command after it then goes on to wherever it works. After such a test the chain has no executing entity (`@s`
    finds nothing) and the `store`s before it are not called;
  - each game answers with whether the command did anything, what it told, and its result. The sender is told the
    lines of the games where it did something, and, where it did nothing anywhere, the failure of their own region
    ("No entity was found"). The answers come a tick or two later than without regions; a game that does not answer
    in two seconds is not waited for. A command another game sent on runs for what that game holds and is never
    sent on again; one given whole (a block) may go on once more, to the targets or the ground it names;
  - when two regions merge, a command one has run and the other still has queued waits for the merge: the merged
    region never runs it twice.

  **`/execute as … at …`.** `execute` forks on entities in the region of the sender, and also in every other region
  for `as @a`, `as @e`, `as <name>`, `as @p`, `at @a`, `at @e` and `at <name>` that is the first entity fork of the
  chain (before any `if` or `unless`): each region runs the rest of the chain, once for each executor it holds, with
  that executor and, after `at`, their place. So `execute as @a at @s run give @s minecraft:apple` and `execute as
  @a run effect give @s minecraft:glowing` work for every player in every region and level, each in their own
  region, and `execute as @a at @s run setblock ~ ~-1 ~ stone` places each block in the region of the player above
  it. An `execute` with no fork on entities leaves the choice to its command, with the source its modifiers gave
  (`execute in the_end run setblock …` runs where that block is in the End).

  **Functions, tick functions and command blocks.** Datapack functions run where they are called, with no region
  brought home, and each line is a command of its own that goes where it works, as above: a `/tp` to a player in
  another region, a block on another region's ground and a score all work from one function. A `#minecraft:tick`,
  `#minecraft:load` or scheduled function runs on the server thread's game, the global tick's: as the server, at
  the world spawn, its lines sent on to the regions like a console line's, with their feedback dropped. A function a
  player runs (or `execute … run function`) runs in the region of the one who ran it. Nothing joins what two lines
  did: `return` or a score a line reads sees its own game's copy of the scoreboard, which is the global tick's as it
  stood at the start of that game's tick plus what the game changed since (see "The scoreboard, teams, custom boss
  bars and command storage" below). A command block runs in the region that owns its chunk, as any block entity
  does, and its lines go on in the same way; its output goes to the block. A command block in a chunk no region owns
  (nobody is near) does not tick, as in vanilla.

  **The console, RCON and the control socket** run their lines on the server thread's game, which sends them on as
  a player's region does; the output is the lines of the games where it did something, answered a tick or two
  later. The management API's kicks and permission changes, and a proxy's `player-export` and `player-release` of a
  player a region holds, are run by that region at its next tick and answered from there.
**Entities and blocks at borders.**

- **Entities cross borders by themselves.** A mob, an item, an experience orb, a projectile or a pearl, a boat or
  minecart with its riders, an armor stand, primed TNT or a falling block that moves into ground another region owns
  is handed to that region at the end of the tick it moved in, with its UUID, saved data, portal cooldown and mod
  data. A vehicle goes with its passengers and a leashed mob with whoever holds its lead; one with a player in it
  goes when the player does. An entity in ground no region owns stays where it is, as in vanilla. A section a
  region gives up stays its own until its chunks are unloaded and saved, so a chunk and its entities are never in two
  games at once. A mob's attack target, a lead's holder and a projectile's owner left in another region become a
  UUID the new region asks about: a target out of follow range or in another level is let go, a lead past 12 blocks
  breaks and drops, and a holder within reach takes the mob to its own region.
- **Portals.** Mobs, items, minecarts and pearls go through portals in a region as without regions: the region sends
  them to the level they go to, and that level's region of the exit takes them. A boat, a minecart or a mount with
  players on it goes the same way, with its other passengers; the players go by their own trip, and ride it again
  once both have arrived, whichever came first. Out of the End, a rider's own respawn point and the vehicle's exit
  can be in different regions: then the rider arrives on foot.
- **Block updates stay inside a region.** Redstone, fluids, pistons, falling blocks and explosions never cross a
  region's border, and the border never changes what they do: everything a block does at once reaches less than the
  one-section ring (a wire line 15 blocks, a piston 13, an explosion 1.7 blocks a point of power), and what waits for
  a later tick runs only in a ticking chunk, so it starts again inside the region. For the one tick between a region
  reaching another's ground and the two merging, the sections next to that ground keep still. An explosion of power
  37 or more (only a command or a mod makes one) reaches past the ring, and what it would break beyond is not broken.

**Terrain and light.** Each region's streamer loads, generates, lights and unloads its own chunks on the workers
every streamer shares, so walking into new ground or teleporting to ground no region owns brings no region home. The
server thread's streamer keeps to the chunks no region owns. A region lights the block changes in its own chunks;
light that an edit at its edge sends toward another region's chunk is worked out again when the two merge, the one
tick before they do. A region lights the chunks at the edge of its ground with empty stand-in columns for neighbours
it doesn't own, and lights them again once that ground arrives. If the neighbouring ground stays another region's,
the edge keeps that approximate light: a known limitation, by design.

**Joins.** A player is placed once the ground round their place is loaded. The part a region holds is loaded by that
region, which the server thread asks between its ticks. A new player's spawn search reads the blocks itself: where it
reaches a region's ground, that region goes on with it at the same moment. No region comes home for a join.

**`/tick freeze`.** A frozen level ticks nothing, so its regions come home for a frozen tick and stay until it runs again;
`/tick step` ticks the whole level on the server thread.

**Level data.**

- **The scoreboard, teams, custom boss bars and command storage** are the global tick's. A region changes its own
  copy freely and sends what changed at the end of its tick. A score is sent as how far it moved, so two regions that
  change one score in the same tick both count; storage merges one top-level key at a time and a bar one player at a
  time; for anything else the last change wins, and a removal wins over a change made elsewhere in the same tick.
  Every player is sent the board by the server thread, so a score changed in one region reaches the others' players
  a tick or two later.
- **Raids and the dragon fight** run in the region that holds them. A raid is the region's that holds its village
  centre, which keeps the 128 blocks around it whole (a region that comes near merges with it); the End's fight is
  the region's that holds the island's centre, which keeps 192 blocks whole while the dragon lives or a respawn
  runs. One whose ground a region gives up goes to the next owner. Raid ids come from one counter per level, and
  `raids.dat` holds every region's raids.
- **Maps** are one table for the level, each map behind its own lock, saved by the server thread. Structure lookups
  (`/locate structure`, explorer maps) read the generator every region shares, and an explorer map's search holds a
  lock, so two regions never point two maps at one start. Points of interest, villages and lightning rods are read
  from the region's own chunks: a villager's job site, bed and meeting point are always its region's, but a lightning
  rod's 128 blocks and `/locate poi`'s 256 see only that region's chunks.
- **Level-wide spawners and mob caps.** The wandering trader, patrols, cats, phantoms and zombie sieges count down
  once, on the global tick, and a region picked in proportion to its players runs each attempt, so the odds are
  vanilla's however many regions there are. A region spawns against the level's mob caps (its own count plus the
  others' as last summed, a tick old), so a level at its cap may go over by one pack for a tick.

**Saves and stops.** The autosave and `save-all` bring no region home: the server thread writes what no region holds
and the level's own files (`level.dat`, the border, forced chunks, maps, scores), and each region writes its own
chunks, entities, players' files and raids on its thread at the end of its next tick, through each region file's
lock. Periodic autosaves return immediately while the regions finish in the background; `save-all` and `save-all flush`
wait until every active resident region has finished writing and flushing that save round, so backups taken once the
command succeeds see every region's state on disk. They wait for about three quarters of
`HORIZON_REGION_WATCHDOG_MS`, counted from when the tick was due. If a region did not finish by then, or failed, the
command fails, the log names the region, and it is saved with the next save. A save that fails is logged (`the autosave failed`) and tried again; it never stops the server.
`stop` brings no region home either: each region stops between two ticks, its players leave, are saved and sent away
there, and it writes its own part with its chunks on disk, while the server thread does the same for what it holds. The
tasks the last ticks queued for a region or for the server run first, and what those queue, for up to five rounds; one
queued for an entity does not. A save that drops any expected entities logs `regions: save lost entities` with
per-entity diagnostics: please report it.

**Entities on their way.** An entity that went through a portal is in neither level until the other side has loaded.
From then until a save has it in its new level it is in one list for the whole server, whichever region has it, and
every save and the stop write that list to `data/horizon_portal_arrivals.dat`; a save that cannot write it fails. An
entity for a level that is not there now, of a mod or a data pack that was removed, stays in that file until the level
is back. The list and the chunks are not written at one moment yet
([#25473](https://github.com/horizon-rust/horizon/issues/25473)): a server killed in the middle of a save can lose an
entity that left after the list was written, or have one twice. An entity that has landed stays in the file until a save
that has it is complete, on the disk and with every region's part. If its new chunk is written before that, because it
unloads for example, a killed server has the entity twice: until the next autosave as a rule (five minutes), and longer
when that save fails or a region comes home before it has written its part. An entity that walks into another region is
handed over in memory. It joins that region a tick or two later, or, while a save runs, once that region has written its
part of it. It is lost if the region it left writes its old chunk in that time and the server is killed before the new
region has saved. That gap is accepted: closing it would mean writing every crossing entity out as data. All this is
about a killed server (`kill -9`, a crash); a power cut with `sync-chunk-writes=false` can lose more.

**Entities with items.** A chest minecart, a llama with a pack, a dropped stack or anything else that has items on it
is followed from chunk to chunk. When it has moved since it was last written, the entity records of its old and its new
chunk are changed by one job, before either chunk is written again or unloads. An entity that walked into another
region is written by the region it is in now, a tick or two after it joined; if the region it left writes its old chunk
before that, there is a gap as above. What this guarantees: when both records are in one region file, they reach the
disk with one write of its header, and if one record cannot be written neither is. The exception is a record too large
for the region file, which has a file of its own (`c.<chunk x>.<chunk z>.mcc`) that is replaced just before the header:
with such a chunk the move can be left half done, as with two files. Records in two region files are written one after
the other, so a server killed or a disk failing in between can leave the move half done, and what was moving can be
lost. A record that cannot be read and must not be replaced (see below) stays as it is. The log says so when a write
fails, and it is tried again; without automatic saves (`save-off`) the next `save-all` does it. The guarantee is for
that one job: while the disk refuses writes, a later save of either chunk is written on its own, as before. A power cut
with `sync-chunk-writes=false` can lose more. Entities that go through a portal are not part of this yet.

**Damaged entity records.** When a chunk's record in `entities/r.X.Z.mca` is damaged (cut off, does not unpack, or has no
list of entities), the chunk loads without the entities it had, and the next save that has an entity there replaces the
record. (Vanilla does so for a record that is cut off, and never saves the chunk's entities again when the data does not
unpack.) Before that, what is left of it is copied to `entities/c.<chunk x>.<chunk z>.corrupt` (`.corrupt.1`
and so on when there is one already), and the log names the chunk and that file. The copy is the record as the region
file has it: four bytes of length, one for the compression type, then the data. A record with no bytes left is replaced
without a copy. If the copy cannot be written, the damaged record stays and the save fails with the reason. A record the
disk could not read, one of an unknown compression type, or one of a newer version without a list of entities may be
fine: it is not replaced, and entities in that chunk are not saved while the server runs. The same goes for a damaged
record of a chunk that also has a `c.<chunk x>.<chunk z>.mcc` file, when it is not clear which of the two has the data;
if that file is only a leftover, moving it away while the server is stopped ends this. This is about entities in Anvil
worlds only.

**Native mods** are called on the region that owns the player or chunk a hook is about: a player's packets,
commands, menus, Input and Sneak events and payloads, their region's block and entity hooks, and `level_tick_pre`
and `level_tick_post`, which run once for the server thread's part of a level and once for each of its regions.
`server_tick` runs on the global tick. A mod that keeps state of its own across players must expect calls from
several threads at once. Every region sees every player: `server_players`, a lookup by name or UUID, and the name,
level, position, rotation, health, game mode and permission level of a player another region holds answer from the
shared roster, at most a tick old, and messages, the action bar, the Tab list's header and footer, a sidebar, a
payload, a nickname and a hide reach them. Any other change to such a player is their region's: schedule it there
with `schedule_entity_task` (it follows the player), work for a place with `schedule_chunk_task`, and the server's
own with `schedule_task` ([delayed tasks](modding/src/how-to/world/delayed-tasks.md#tasks-with-regions-on)). A mod
that reads or writes another region's player directly (the `smp` mod's `/invsee`, for one) finds no saved player
until it does so.

**When a region fails.** A watchdog looks after each region alone. A region whose tick panics, or runs for longer
than a minute (`HORIZON_REGION_WATCHDOG_MS`), is let go: its players are disconnected unsaved (their files stay as
the last save left them), its part of the level is freed, and its chunks and entities are read again from disk by
whoever needs them next, so what changed there since the last save is lost. An entity that left the region through a
portal since that save still arrives, so it can be there twice: where the save had it and where it went. One that arrived
in the region since is lost with the rest. A raid it held goes on in the server
thread's game as the region last told it at the end of a tick (and in the region that owns its centre when one
does); the End's fight it held is read again from its file, so its progress since the last save is lost. The other regions tick on, and the log names the region and why.

### Mob AI far from players: `[entities] dab`

Off by default, because it is not vanilla's behaviour: mobs far from every player react more slowly. It is
Pufferfish's "dynamic activation of brain", with the same names and defaults. Add the section to `server.toml`:

```toml
[entities]
dab = true                    # false (the default): every mob thinks every tick, as in vanilla
dab_start_distance = 12       # blocks; a mob this close to the nearest player is never slowed
dab_max_tick_freq = 20        # ticks; the longest wait between two AI ticks
dab_activation_dist_mod = 8   # raise it to slow far mobs less, lower it to slow them more
```

A mob farther than `dab_start_distance` from the nearest player (squared distance `d²`) runs its AI on the ticks where
`age % interval == 0`, with `interval = clamp(d² >> dab_activation_dist_mod, 1, dab_max_tick_freq)`: 14 ticks at
60 blocks with the defaults, 20 from about 71 blocks. Only the decisions wait: goals and targets, the brains of villagers,
piglins, axolotls and the like, and each species' `customServerAiStep`. A far mob still moves (its navigation, move,
look and jump controls run), falls, floats, is pushed, takes damage and effects, and its despawn check runs.

Never slowed: withers and wardens; a mob with a target or anger, or hurt in the last two seconds; raiders in a raid; a
mob that is ridden, riding, carrying a passenger or on a lead; a tamed mob that is not sitting.

Unlike Pufferfish, it applies to every mob (Pufferfish limits the brain part to villagers, axolotls, hoglins,
zombified piglins and goats and has an entity blacklist), and a level with no player counts as far away. It applies at
the next start, and is the same switch as the environment variables `HORIZON_DAB=1`, `HORIZON_DAB_START_DISTANCE`,
`HORIZON_DAB_MAX_TICK_FREQ` and `HORIZON_DAB_ACTIVATION_DIST_MOD`.

## When something goes wrong

- **"no prepared game files"**: `init` and `run` list the folders they looked in. Prepare (step 2), or set
  `[engine] resources`.
- **"registries.json not found next to the resources"**: the prepared folder is from an older release. Prepare
  again with a newer one.
- **Nobody can join**: the whitelist is on by default (`horizon-server whitelist add NAME`), and the port must be
  open in your firewall. On a tailnet, use the server's tailnet address.
- **It keeps restarting**: `horizon-server status` shows the last crash and `horizon-server logs -n 200` the log
  before it. Crash reports are in `crash-reports/`.
- Report problems at <https://github.com/horizon-rust/horizon/issues>, with the end of the log.
