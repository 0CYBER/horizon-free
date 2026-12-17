# A server's levels: one per dimension

Vanilla's `MinecraftServer` holds a `ServerLevel` per dimension, and each player is in one of them.
Horizon's server does the same. That covers the dedicated server and single player's server thread
(`Game::serving`, the default since #1114). So a LAN world's host and each guest can be in different
dimensions at the same time.

## Contents

- [How the single-level `Game` maps onto vanilla's levels](#how-the-single-level-game-maps-onto-vanillas-levels)
- [One code path for both](#one-code-path-for-both)
- [Cost of an extra level](#cost-of-an-extra-level)
- [Saving](#saving)
- [What's checked](#whats-checked)
- [A data pack's levels](#a-data-packs-levels)
- [Viewed levels](#viewed-levels)
- [The global tick](#the-global-tick)
- [Not done yet](#not-done-yet)

## How the single-level `Game` maps onto vanilla's levels

The game's tick code reads one level: the one held in `Game`'s own fields (the world, its streaming
and save, block ticks, entities, block entities and their per-level queues). `game/world/levels.rs` keeps
the other dimensions' levels as `Parked` values and swaps one into place (`enter_level`). The swap is
`mem::swap` of each per-level field, so the tick code runs unchanged, one level at a time.

| Vanilla | Horizon |
| --- | --- |
| `MinecraftServer.levels` | the level in place plus `Levels::parked` |
| `MinecraftServer.tickChildren`, every level | `tick_server`: each level with a player in it, in Overworld, Nether, End order. The first pass reads the network and runs the shared parts (clock, weather, functions, autosave). |
| `ServerLevel.players` | `Hub::here`: the guests whose `dimension` is the level in place |
| `ServerPlayer.teleport` into another level | `server_travel.rs`: a Respawn packet, then the teleport once the destination has loaded (portals and `execute in … tp`). An End gateway teleports within the End. |
| `PlayerList.respawn` | `guest_respawn`: into the respawn point's level, the Overworld unless the player has an anchor or a `spawnpoint` elsewhere (`Guest::respawn_elsewhere`), resolved through its block once that level has loaded |
| `ServerLevel.tick`, `ChunkMap.tick` | The Overworld, Nether and End stay open after first use. `drain_idle_levels` streams out unticketed chunks even on paused passes. Only extra levels are saved and closed after 300 idle passes. |
| `CommandSourceStack.getLevel` | `with_source` puts the source's level in place for a command (`execute in`, `execute at` a player in another level) |
| the levels' shared `LevelData` | not swapped: game time, day time, weather, game rules, scoreboard, maps, entity ids (`next_entity`, unique across levels) |

The packets of a guest are read in its own level's pass (`Hub::tick_level`), so its actions and
commands run with its level in place.

For scheduled block and fluid work, `LevelTicks::begin_tick` keeps each due
chunk's current priority, sub-tick order and deadline in its collection heap.
It refreshes the head after polling the chunk, and clears the heap before
dispatch. Callbacks can still schedule work for the next collection.

An active potent sulfur geyser caps the fall distance of a slowly descending player in its own
level's column. The client still simulates the launch; the server limits its own fall-damage
counter using the player's last accepted vertical movement, without adding a second launch.

## One code path for both

The dedicated server and the server thread are the same code. Each `Game` has an explicit
`ExecutionRole`: `Client`, `IntegratedServer` or `DedicatedServer`, selected before construction in
`Options.execution_role`. Startup, world loading and opening other dimensions use that role. Only
clients mesh chunks and show loading progress; a client never runs a simulation of its own.
Connecting or disconnecting changes `remote`, independently of the execution role: a disconnected
client's tick runs its window lead only, never the authoritative ticks.

The server thread has a hub without a host player. The window joins it through memory as one
more player. The server loads the chunks held by saved tickets before opening the owner's memory
connection, so this work does not run down the login timeout. The server thread still sets
`options.dedicated` for gameplay checks outside the role migration's startup/world-loading scope.
Everything above serves both servers, and `server_dimension_players`
(vanilla clients on Horizon's dedicated server) and `lan_e2e` (Horizon clients on the
server thread) check it from the two sides.

## Cost of an extra level

Historical measurements, before built-in levels stayed open: Mac mini (M4 Pro), render distance 12,
2026-10-22. The host and a guest each
played a fresh world on the server thread. RSS is the host's whole process, window included. Tick time
is `/tick query`'s average over 100 ticks.

| Where the players are | Average tick | P95 | Host RSS |
| --- | --- | --- | --- |
| both in the Overworld | 1.0 ms | 1.3 ms | 1194 MB |
| guest in the Nether (two levels tick) | 2.2 ms | 2.9 ms | 1238 MB |
| guest in the End (the Nether still parked) | 0.9 ms | 1.1 ms | 1324 MB |
| both back, the Nether and End closed after 300 idle ticks | 0.8 ms | 0.9 ms | 1335 MB |

- An opened built-in level keeps its region files, streamer and level state (such as its border
  and random stream). It does not keep a departed player's view. With no tickets or viewers, the
  server collects outstanding generation and releases chunks, entities and streaming buffers
  without ticking the level. Freed memory can stay with the allocator rather than reduce RSS.
- Returning streams the player's chunks again, without a second `level_load`. The matching
  `level_unload` comes at shutdown, not when the last player leaves. An explicit mod reset still
  replaces built-in levels.

## Saving

`save_game` saves the level in place, then every parked level (`save_parked_levels`). Each level has
its own region folder, as in vanilla (`DIM-1`, `DIM1`). With `save-off`, parked built-in levels
keep their pending work and the server skips the automatic save on entering pause. `save-on`
lets the drain resume. An explicit `save-all` and the final save still write parked levels.
Each player's saved data holds its dimension (`Dimension`). A guest who leaves in
the Nether, or whose host saves and quits, joins again in the Nether where it was.

The server refuses to save while its own entity pass or an unfinished transaction holds state
outside resident storage. Passes on the independent integrated client's render thread do not
block the save.

## What's checked

`python3 tools/lan_e2e.py --check portals --check levels --check boat_end_portal`:

- `portals`: the guest goes to the Nether through a portal while the host stays. The host then goes
  to the End while the guest is in the Nether, so three levels run at once, and both come back.
- `boat_end_portal`: the host and then the guest paddle a boat off a ledge. The boat crosses the
  thin End portal between its two movement endpoints, and each rider arrives still in its boat.
- `levels`, with the host and the guest each in a level of its own:
  - `execute in the_nether run tp` moves the guest alone. From the Nether, `execute in overworld` and
    `execute at` the host change and test blocks in the host's level.
  - Mobs and armour stands fall in two levels at once, and every entity id is unique across the
    levels.
  - The guest leaves in the Nether and joins again there.
  - The guest dies in the Nether and respawns in the Overworld. With a `spawnpoint` and then a
    respawn anchor set in the Nether, it respawns there, and the anchor loses a charge.
  - The host takes a Nether portal alone.
  - The guest takes an End portal, an End gateway and then the exit portal alone.
  - The host saves, quits and opens the world again with the guest in the Nether, and the guest
    joins again there.

## A data pack's levels

A world's enabled data pack adds a level with `data/<ns>/dimension/<path>.json` and, unless its
stem names a vanilla type, `data/<ns>/dimension_type/<path>.json`. `world_loading::level_shapes`
reads them into `LevelShapes::extra`, and `Dim::Extra` names them. These and mod-added levels
keep their idle close: after 300 unused passes the server queues a save and drops the level when
the writes finish. A player saved in one comes back there, in `dimensions/<ns>/<path>/`.
`execute in` reaches them; the pack's dimension type goes to clients in the registry, so a
client takes the level's build height from it. The generator reads the stem as it does a vanilla
level's, so only `minecraft:noise` generators and those a native mod registered work. The sky and
the fog are the Overworld's.

## Viewed levels

A viewed level is a level besides its own that a player's client keeps, so that the server can send it
that level's chunks and updates: what Immersive Portals needs to show other dimensions through its
portals. The spec is arismoko/horizon#3716. Built so far: the channel, the client's capability answer, the client's worlds, the server's areas and their entities, the travel into a viewed level, and the levels' sounds (arismoko/horizon#3983).

| Side | Where | What it does |
|---|---|---|
| Both | `horizon-protocol/src/viewed_levels.rs` | The codec of `horizon:levels`, an engine channel mods cannot register (`is_reserved_channel`). Configuration: the query and the answer. Play, clientbound only: `open`, `run` (packets of one level, each of a level-scoped kind, or from revision 3 a sound) and `close`; below revision 3 a sound is a protocol error. Each names its level (`viewed_levels::Level`): before revision 4 by its index in the Login packet's `levels`, so a level opened after Login (a runtime level) is never sent; from revision 4 by a slot below the client's level count and an epoch, two nonnegative VarInts. An `open` binds the slot to the level its `SpawnInfo` names until a `close` of that binding; the epoch is one counter per connection, one more for each `open` and each `swap`, never wrapping. From revision 4 `open` also carries the server's column cap for that client, and a fourth message, `swap` (kind 3: slot, epoch), follows a travel's Respawn. A negative slot, epoch or cap is a codec error. |
| Server | `lan/viewed_levels/capability.rs`, called from `lan/conn.rs` | Asks a client whose brand is Horizon's, in configuration, how many other levels it can view, and keeps the answer, its revision and level count, in `PlayerSender::viewed_levels`. The server asks with revision 4 and serves revisions 1 to 4; no answer, or another revision, is 0 levels. Revision 2 adds the travel into a viewed level (`switch.rs`), revision 3 the levels' sounds (`sounds.rs`), which a client of revision 1 or 2 is not sent, and revision 4 the bindings, the column cap in `open` and `swap` (arismoko/horizon#4152, arismoko/horizon#3894). For a client older than revision 4 the server keeps the levels it was told at Login (`Viewed::logged_in_with`) and sends nothing of a level not among them. A second answer, or one it did not ask for, closes the connection. |
| Client | `viewed_levels_net.rs`, called from `net.rs` | Answers the query before acknowledging `FinishConfiguration`, with revision 4: 2 levels, the other two of vanilla's three dimensions. |
| Client | `game/network/viewed_worlds/` | On `open`, a world for the level, built from the dimension type the server synced for it. A `run`'s packets change that world: its chunks, light, biomes, blocks, time (an update with no clocks moves its clock on by the game time since, at its rate), weather and entities (`entities.rs`, apart from the player's own). `close` drops it and frees the slot. The client keeps each slot's world with the epoch that bound it (`worlds.rs`): a `run` or `close` at that epoch goes to it, one at an epoch no newer than the latest it was sent but not the slot's is dropped (a late packet of a level the slot no longer holds), and one at a newer epoch closes the connection. Each of these closes the connection with a fixed reason that shows none of the server's text: an `open` whose dimension is not a level id, of a dimension type the server did not sync (never an Overworld fallback), of a level viewed already in another slot, of the player's own level, of a slot past the client's 2, with a column cap past `viewed_levels::MAX_COLUMNS` (4489, the client's ceiling) or with an epoch not newer than the last; a new column past the cap the `open` said; a new entity past 8192 (`viewed_levels::MAX_ENTITIES`) or an entity's effect or attribute past 256; a `swap` the client did not make. A travel's Respawn (keep 3) into one of them swaps it with the player's world (`switch.rs`): its columns, light and block entities become the player's, the player's world becomes the viewed world of the level left, held until the server's `swap` binds it to the slot of the level entered, and no loading screen starts. A Login, any other Respawn (a death's, an End exit's) or a new configuration drops them all. The player's own level (`host.level`) is never one of them, and nothing is drawn yet. |
| Server | `lan/viewed_levels/{areas,view,send}.rs` | A mod's areas for one player (`Hub::set_viewed_areas`), each `Loaded` or `Ticking`, within the caps (`max_viewed_*`, [hosting](hosting.md)), with centres at most 1,875,000 chunks (the world border's limit) from (0, 0). A client that can view the level is sent `open`, its chunks in runs inside a plain batch, its block, light and block-entity changes, block and level events, its time every 20 ticks, its clocks when they jump or change rate (`time set`, `time add`, `advance_time`) and its weather; chunks no area covers are forgotten 52 ticks later, then `close`. A view holds at most the client's column cap: from revision 4 the per-player `Loaded` cap, sent in `open` and at most 4489 (`viewed_levels::MAX_COLUMNS`, the setting is clamped to it); before revision 4 at most 2048 (`viewed_levels::LEGACY_COLUMNS`), which that client's areas are checked against too (`ViewedCaps::for_client`). A slot is the first free one below the client's level count, with the next epoch (`Viewed::name_new`). |
| Server | `game/modding/native_chunk_areas.rs` | The mod API, `PlayerRef::set_chunk_areas` ([book](modding/src/how-to/entities/chunk-areas.md)): each mod's areas, kept apart by its id, through `Hub::set_viewed_areas`, whose refusals come back typed with their values. The same on native and wasm mods. |

| Server | `ticket_levels.rs` (`Sources::viewed`), `game/network/lan/viewed_areas.rs` | The areas' own tickets and `Streaming.extra` squares, never forced chunks or mod chunk tickets. A `Ticking` area puts its level in the tick list, for its chunks only. |
| Server | `game/world/view_pass.rs` | A level that only `Loaded` areas name is not ticked: after the ticked levels a view pass streams it and sends it, and nothing in it ticks. |
| Server | `lan/viewed_levels/entities.rs` | A viewing client is one more viewer of the level's tracking pass, with its view's own tracker: it tracks an entity whose chunk it was sent while an area holds it within the entity's tracking range (Immersive Portals' `distance * 16 + 8 <= range`, from the area's centre), at most 8192, and gets its packets wrapped, the entity events too. Bundle delimiters, minecart track steps and projectile power are not level-scoped and are not sent. A `Loaded` area's entities are sent and stand still. No mod hears of them. |
| Server | `lan/viewed_levels/switch.rs`, called from `Hub::change_level` | A travel into a level the player's client views swaps the two, for a client that answered revision 2: that view's sent chunks are the player's own, and its own sent chunks become the view of the level left, lingering 52 ticks unless an area covers them. Nothing is sent again but both levels' entities. Both sides decide from the views they share. From revision 4 the server sends `swap` right after the Respawn: the slot of the level entered and the next epoch, which the level left is bound to on both sides; a client that did not swap refuses it, so a disagreement closes the connection instead of shifting the bindings in silence. With the epochs spent, the view of the level entered is closed before the Respawn (`Hub::before_travel`), so nothing swaps. Before revision 4 the level left keeps its Login index, and a travel out of a level opened after Login, which that client cannot name, drops every view. A revision-1 client's travel, any other travel, and `Hub::respawn` drop every view; the areas open them again. |
| Server | `lan/viewed_levels/sounds.rs`, called from `Hub::sound`, `Hub::captured_sound` and the mods' level sounds | A sound at a position goes wrapped, besides its plain broadcast, to each client of revision 3 that views its level, holds its chunk and has an area there whose centre chunk is within the sound's broadcast distance plus 16 blocks of it (the Chebyshev distance between the chunks, times 16). With no such client nothing is built. A sound bound to an entity goes, by the same rule, only to a view that tracks the entity. `/playsound` keeps its own path. |
| Client | `game/network/viewed_worlds/sounds.rs` | A wrapped sound asks the client-only `viewed_level_sound` hook, which says where in the player's level it plays (`play_at`) and with which volume and pitch; with no listener it is dropped after one check. |

An area is not a player: it stays out of `Guest::placed_in` and `Guest::watches_level`, so spawning,
sleeping, raids, spawners and the dragon fight count real players only. A vanilla client is never asked,
and an older Horizon client ignores the query, so both view none and are sent nothing.

## The global tick

With `[regions]` on, a level's chunks, entities and players live in regions that tick on their own threads
([hosting](hosting.md#region-ticking-regions)). What belongs to the whole level and to no chunk is the **global
tick**'s: `game/runtime/global_tick.rs`. Today the server thread's own `Game` runs it (it ticks nothing a region
owns); the state it owns is listed here so that the step that gives it a thread of its own moves only the
holder, not the fields.

A region **reads a snapshot** of it at the start of its tick (`LevelState`, one `Arc` per level, published by the
global tick, read under a lock held for one pointer swap) and **sends it messages** for what it changes
(`Message`, appended to one inbox the global tick empties at its tick). No region waits for the global tick, and it
never waits for a region: a message is an append, a snapshot a pointer read, and nothing replies.

| Moves to the global tick | Where it is today | How regions meet it |
| --- | --- | --- |
| Game time, day time, the clocks (`/time`: total, paused, rate), tick count | `Game::clock`, `Game::ticks`, `World::game_time`, `World::day_time` | snapshot |
| Weather: raining, thundering, the clear, rain and thunder timers, the rain and thunder levels | `World::weather` | snapshot; `/weather` sends `Change::Weather` |
| Lightning scheduling: the weather timers above (a strike is rolled per chunk, by the region that owns the chunk) | `tick_weather_effects` | snapshot |
| The world border | `Game::border` | snapshot |
| Game rules, the difficulty and its lock | `Game::ui.rules`, `ui.difficulty`, `level.difficulty_locked` | snapshot; `/gamerule` sends `Change::Rule` |
| Level data (level.dat: spawn point, seed, flags) | `Game::level` | snapshot, refreshed once a second |
| The wandering trader's clock and chance (and `wandering_trader.dat`) | `Creatures::trader` | a region is *granted* an attempt |
| The patrol spawner's countdown | `Raiding::patrol` | a region is granted an attempt |
| The phantom spawner's countdown | `Stats::phantom_tick` | every region with a player is granted a pass |
| The cat spawner's countdown | `Creatures::cat` | a region is granted an attempt |
| The village siege's night and who runs it | `Raiding::siege` | one region claims the night |
| Mob caps: the level's spawnable chunk count and its mobs per category | counted from the game's own chunks | regions report a census, and read the sum of the others' |
| The scoreboard, teams, custom boss bars and command storage (the server's, not a level's) | `Game::score.board`, `score.storage`, `bosses.bars` | snapshot; a region sends a diff of its copy each tick (`global_scores.rs`) |
| Ops, bans and the whitelist | `Game::server_lists` (one set every game shares) | a revision every game checks at its next tick (`region_players.rs`) |

What stays with the regions, and why: the level's random (one stream per region), the chunks and everything in
them, block ticks, `tick_thunder`'s per-chunk strikes, the world border's *effects* on the players of a region,
and the `Hub` that sends each region's players their clock, weather and border packets from the snapshot. The
player list and tab list are one roster every region's hub shares, and chat goes through the server's thread.

**The scoreboard, boss bars and storage are diffed, not journalled.** A region's commands, criteria and functions
change its copy as they would with regions off (`score.board`, `score.storage`, `bosses.bars`: that is the whole API
for code that changes them). At the end of its tick the region diffs its copy against the snapshot it read plus what
it sent since, and sends the operations (`BoardOp`, `StorageOp`, `BarOp`): a score as how far it moved, so changes
from two regions add up; a storage key by key; a bar's players one by one; the rest last-writer-wins, with removals
winning. The global tick applies them in arrival order and publishes a new snapshot, one `Arc` per part so an
unchanged part is not copied. Until the snapshot says it took a region's message in, the region applies its own
operations on top of what it reads, so its players never see a value go back. The scoreboard's packets to every
player come from the global tick's board, through the shared roster; a region sends its own players its copy's bars.

**A level-wide spawner counts once, on the global tick.** Vanilla's spawners count down once a level tick and then
pick one player (the trader, the cats, the patrols) or each player (the phantoms) at random. With regions each
region used to run its own copy, so 200 regions attempted 200 times as often. Now the global tick counts, rolls
the chance, and sends the attempt to one region as a *grant*: the region is picked with odds in proportion to
its living players, and the region picks one of its own players, so a player's odds are vanilla's. A grant is a
ticket the region claims once; one that is not claimed in 40 ticks (its region merged or ended) is given to
another. The region does the rest of vanilla's function (the spawn position, the village and biome checks, the
mobs) and tells the global tick whether it spawned, for the trader's chance. The village siege is decided on the
global tick (one night in ten at midnight); the first region with a player standing in a village claims it and
runs its zombies.

**Mob caps** are vanilla's `limit × spawnable chunks ÷ 289` against the level's count. A region counts its own
chunks and mobs, sends them as a census each tick, and spawns against its own numbers plus the global tick's
sum of every other region's last census. The census lags a tick, so a level exactly at its cap may be one pack
over it for a tick.

**`/time`, `/weather` and `/gamerule` take effect in every region at its next tick, with no landing.** The region of
the player who typed one runs the command (as for `/tps`), changes its own copy at once, and sends the change.
The global tick applies it, publishes the snapshot, and the region that sent it reapplies what the snapshot does
not hold yet, so its own players never see the old value come back for a tick.

## Not done yet

- **Entities through portals between levels.** Mobs, items and minecarts that enter a portal on a
  server, and portal tickets (`TeleportTransition.PLACE_PORTAL_TICKET`), are not handled.
