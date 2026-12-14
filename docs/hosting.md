# Host a server

`horizon-server` hosts a Minecraft Java Edition 26.3 server with Horizon's own game as the engine: one native
program, no Java, one settings file, a command line, and a web panel. Vanilla 26.3 clients and Horizon clients
can join it. This page covers what works on `main` today and says plainly what doesn't yet. The design and the
plan are in [server.md](server.md).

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
  the server runs (it writes the entry and the game reloads the list): the console's own `whitelist add`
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
- **No Docker image is published.** You build it yourself from the repository (below). Publishing an image
  needs the project owner.
- Nothing of Mojang's is downloaded or shipped. The server reads the game files you prepare from your own copy
  of Minecraft 26.3.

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

Options: `--version vX.Y.Z`, `--dir FOLDER`, `--bin FOLDER` (Windows: `-Version`, `-Dir`). Other systems,
such as Linux on ARM, build from source: `cargo build --release -p horizon-game --bin horizon-client -p
horizon-server` and keep both programs in one folder.

On Nix and NixOS, the repository's flake builds `horizon-server` from source and has a
`services.horizon-server` module: [nix.md](nix.md).

The Horizon launcher also installs releases. Every release folder holds `horizon-server`, so you can run it
from there too.

## 2. Prepare the game files

Horizon reads Minecraft's data from your own copy of the game. You need Minecraft Java Edition 26.3, played
once from the official launcher on this computer, a Java 25 runtime, and the 26.3 `server.jar`: it's the
`downloads.server.url` in your launcher's `versions/26.3/26.3.json`. Then:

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
again and, for an owner, downloads the pinned 26.3 files from Mojang itself — the version file, client jar,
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

If you would rather prepare on your own computer instead, copy the prepared `26.3` folder to the server with
`horizon-server import-resources DIR` (it checks the folder and its version first), or by hand: into
`~/.local/share/horizon/game-files/horizon-client/26.3`, or into `resources/` in the server folder, or anywhere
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
command takes `--dir FOLDER` to work on a server folder from elsewhere.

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
accept_older_clients = false # true: 26.2 clients join too (see below; work in progress)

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

[backups]
every = "6h"                 # 30m, 6h, 1d...; "0" turns automatic backups off
keep = 12                    # automatic backups kept; backups made by hand are never deleted

[updates]
keep = 1                     # other releases kept by updates, besides the one in use and the one rollback goes to

[panel]
bind = "127.0.0.1:8130"      # this computer only, or a tailnet address (100.x); "" turns it off
allow_public = false         # legacy, ignored (plain HTTP: bind stays loopback/tailnet)

[api]
bind = ""                    # the control API: a free port on 127.0.0.1, or a fixed one like 127.0.0.1:8131
token = ""                   # 16 characters or more; "" a new random one at every start
allow_public = false         # legacy, ignored (plain HTTP: bind stays loopback/tailnet)
```

The defaults are vanilla 26.3's. Unknown keys and values vanilla would refuse are errors, so a typo stops the
start instead of being ignored. When the game changes a setting itself (`/whitelist on`), the change is copied
back into `server.toml` when it stops, and your comments are kept. Changes to the file apply at the next
restart: there is no live reload yet.

### Operators' commands: `admin_feedback_to_ops`

On by default, as vanilla: when an operator runs a command that reports to admins (`/gamemode`, `/give`, `/tp`...),
the other operators read `[name: ...]` in gray, and the console logs it. Players who aren't operators never see it
either way. `false` keeps it to the console's log (`logs/latest.log`): nobody in game sees an operator's commands,
while each operator still reads their own command's answer.

### Older clients: `accept_older_clients`

Off by default, a Horizon setting with no vanilla equivalent: a vanilla server, and Horizon's, turn away a client of
any other release. With `accept_older_clients = true` a 26.2 client may join too. Horizon renumbers its packets and
the blocks, items, entities, particles and sounds in them both ways, with no proxy in between; what 26.3 added and
26.2 lacks is shown as the nearest thing 26.2 has (a poplar log as a birch log, a wool slab as a stone slab), and
what has no such thing (a cushion) isn't shown. The server list shows the server as joinable for 26.2.

This is work in progress (#10404): the packets whose layout changed between 26.2 and 26.3 aren't translated yet,
so for now a 26.2 player gets through the login and is then told that 26.2 can't be translated yet, before the
server sends anything it would misread. 26.3 clients are served exactly as before, whatever the setting.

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
30 s of ticks under 45 ms, it grows back by one chunk every 5 s. What it sent is kept in memory for 5
minutes (96 MB at most), so a player walking back isn't sent the save again.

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
cost the tick (measured, usually well under 1 % of MSPT). It holds no names, UUIDs or addresses (players are
numbered in the order they joined), no seed and no world name, so you can attach it to an issue as it is. Past 30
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
lists the five worst with their step trees (the newest capture, or name a file last). When a slow tick spent 10 ms or more on one player's packets or one event, the log says so in a `Horizon: … ms tick was busy with:` line with the player's name; the capture never holds names. A server more than two seconds behind still says `Can't keep up!` as
vanilla's does, at most every 15 seconds.

`config set` changes `server.toml` without opening it: `horizon-server config set world.difficulty=hard
server.max_players=10`. Each key is a section and a name from the file (`properties.spawn-protection=0` for any
other vanilla key). The values are checked as the server checks them, and nothing is written if one is wrong.
A running server takes the difficulty, the default game mode, the whitelist, the message of the day, the
player limit and the backup settings at once; the rest applies at its next start, and `config set` says which. `--json` prints that as `saved`, `applied`
and `restart`.

**`/restart`** saves and stops the game as `/stop` does, and the server starts it again: from in game, the console,
RCON and `horizon-server cmd restart`, for owners (the permission `/stop` needs). The command exists only on a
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
[#7484](https://github.com/horizon-rust/horizon/issues/7484)). Clients of an older release (`accept_older_clients`)
can't join through it. The game's own port is private: a login that doesn't come from the proxy is refused.

The server restarts the game by itself if it crashes: after 5 s, then waiting longer each time, up to 5
minutes. It keeps the crash report and gives up after 5 crashes in 10 minutes, and `status` says why.

**Updates** (a server installed with the install script). The server checks for a newer release a minute
after it starts and every 6 hours after, and says so in its log, in `status` and in the panel; it never
updates by itself. `horizon-server update --check` (add `--json` for machine output) asks once. `horizon-server update`:

1. downloads the newest Nightly Horizon's signed releases list offers and checks it against the SHA-256 the list pins;
2. stops the game, backs up the world (`backups/<time>-before-<release>.zip`) and switches to the new
   release;
3. starts the game on it and waits up to 5 minutes (`--timeout SECONDS`) for it to come up.

If the new game crashes or doesn't come up in time, the server goes back to the release it was on by itself
and puts the world back as it was just before the switch (the world the new game left is kept in
`backups/`). `horizon-server rollback` goes back to the release before by hand, keeping the world as it is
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
token = "b0t-0nly-2f9c41a7d8e35b60"   # 16 characters or more, no spaces
```

The same rules as the panel's hold: only a tailnet or loopback address — the token travels over plain
HTTP, so no setting (`allow_public` is legacy and ignored) opens the API to a LAN or the internet; use
Tailscale, SSH forwarding, or a TLS reverse proxy in front of a loopback/tailnet bind. A proxy there
must likewise forward the backend `Host` as the listener's address and port (`127.0.0.1:8131` here), or
the API answers `403 wrong Host` even with a valid token; validate the public hostname at the proxy
and rewrite `Host` to the upstream's. The API can't change `[engine]`, `[panel]`, `[api]` or
`[discord]`, nor turn on RCON or another remote console.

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

Vanilla 26.3 has its own management protocol, JSON-RPC over a WebSocket, and Horizon's server speaks it too, so a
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

A backup zips the world, vanilla's files and `server.toml` into `backups/`. A running server saves first and
stays up: players don't notice. Automatic backups run on the `[backups] every` schedule while the server runs,
and the oldest automatic ones beyond `keep` (1 to 1000) are deleted. Backups you make by hand are never deleted.

`restore` takes a backup's file name, a unique start of it, or the name you gave it. It moves the current
world aside to `backups/replaced-<time>/` (never deleted), puts the backup in place, and restarts the server if
it was running. Add `--dimension ID` (like `minecraft:the_nether`) to bring back only that dimension and leave
the rest of the world as it is. The panel does the same with one click.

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

Fights follow 26.3's rules. For 1.8.9's (no attack cooldown or sweep, 1.8 weapon damage, Strength and
Sharpness; the list is in [pvp.md](pvp.md#18-combat-in-worlds-you-host-combatrules-default-off)), add to
`server.toml`, then restart:

```toml
[combat]
legacy = true
```

Players join with any vanilla 26.3 client: only the server decides the damage.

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
prepared `26.3` folder's contents to `resources/` in the server's files. Set the EULA setting to true before the
first start: until then the server stops and says why. The settings (world, seed, whitelist, players, operator,
online mode) are read on the first start; afterwards edit `server.toml`. The panel's Stop sends `stop`, which saves
the world first.

Import `packaging/server/pterodactyl-egg.json` under Nests. Its Docker image is
`ghcr.io/ptero-eggs/yolks:debian`. The `HORIZON_VERSION` variable picks the release to install (`nightly`, or a tag);
it is read at install and reinstall. The install fetches `install.sh` from GitHub and runs it, so it installs only
what Horizon's signed releases list pins; it installs OpenSSL in the installer container when the image lacks it.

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
  -v /path/to/26.3:/opt/horizon/.local/horizon-client/26.3:ro \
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
- The image still carries ALSA and udev libraries because the game links them, even though a server never plays
  a sound. A smaller engine without them is planned.

## 10. How fast is it

The latest bot benchmark compares Horizon with vanilla 26.3, Paper, Fabric + Lithium and Pumpkin:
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
