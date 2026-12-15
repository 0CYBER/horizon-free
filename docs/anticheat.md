# The dedicated server's anticheat

Horizon's dedicated server checks what players send beyond what vanilla checks. It is **on** by default,
every check with it, but only the checks a vanilla client can't trip act on their own: `combat` drops the
attacks of a kill aura, kicks it, and bans it when it comes back and does it again; `ground` drops the
false ground claims of a no-fall or a walk on water (never sending the player back), kicks one that keeps at
it and bans it the second time. `timer` and `prediction` only write `logs/anticheat.log` (their `setback`,
`alert` and `kick` are 0) until they have shown no false positive with real players; then they act by
default too. An owner changes it in `server.toml`:

```toml
[anticheat]
enabled = true             # false: vanilla's checks only ("moved too quickly", "moved wrongly"...)
alerts = true              # tell online operators (alert_level, default 2) in their chat
alert_level = 2
log = "logs/anticheat.log" # every flag, one line each; "" writes none
strikes = "anticheat-strikes.json" # each player's kicks by check, kept across restarts
lenient_floating = false   # true: also spare floating within wider reach of those entities (below)

[anticheat.timer]          # each check has a table like this one; every key is optional
enabled = true             # false turns this check off
setback = 2                # the thresholds once trusted (0, log only, by default)
alert = 5
kick = 20
decay = 0.02
ban_after = 0              # the kick (counting this check's earlier ones) that bans instead; 0: never
```

| Check | Acts by default | Thresholds once trusted (`setback`, `alert`, `kick`) |
|---|---|---|
| `combat` | yes: 2, 5, 20 (it kicks; it bans only with a `ban_after` set) | |
| `timer` | no, logs only | 2, 5, 20 |
| `ground` | yes: 10, 15, 30 (it kicks; it bans only with a `ban_after` set). On the official server's first two hours (67 players, log only), every player not flying or walking on water peaked at level 7; those who were, at 113 to 3749 | |
| `prediction` | no, logs only | 5, 15, 60 |

It lives in the server for now, in its own crate (`horizon-anticheat`) plus one file of the hub
(`lan/anticheat.rs`), because the native mod API ([modding/src/how-to/native-mods.md](modding/src/how-to/native-mods.md)) has no hooks yet for a
player's moves (the position, the on-ground claim, cancelling a move) or for packet timing. It moves into a
native mod once those hooks exist.

horizon-server checks the section before every start: with a wrong one, `horizon-server start` and `run` don't
start and print the error, which names the key. The game reads it from `server.toml` when it starts
(`horizon-client --dedicated` run by hand reads the same file from its folder, if there is one); a wrong section
there turns the anticheat off, with an error in the log.

Standing on an entity vanilla collides with is support, not floating, with or without this option: an
adult happy ghast held still by the player above it, a living shulker, and a boat or raft. A baby happy
ghast, a dead ghast or shulker, and every other entity are not (`canBeCollidedWith`).
`lenient_floating = true` spares more players than that vanilla floating kick ("Flying is not enabled on
this server"), as the Season 3 server did: a player whose feet are within wider reach of the top of one
of those entities, a rider whose mount flies or levitates, and a rider whose vehicle rests on a happy
ghast or a shulker. Its reach is wider than vanilla's collision with those entities, so it is off by
default. It needs the anticheat on.

## How a check acts

A check that fails **flags** the player: the check's violation level (VL) rises (by 1 for most flags) and
falls back by `decay` every second. From `setback` on, the move or action is cancelled and the player is
put back where the server last had them (`combat` drops the attacks instead, and `ground` only drops the
claim: `setback = 0` makes it log only); from `alert` on, the console, the log and the online operators
are told (at most once a second per player and check); from `kick` on, the player is disconnected with
"Kicked by the server's anticheat: <reason>." (and the remaining reconnect wait on repeat kicks). A threshold at 0 turns that action off.

A check's kicks are counted for each player, across sessions and restarts (`strikes`,
`anticheat-strikes.json`). The kick that reaches the check's `ban_after` bans instead: the player goes
into `banned-players.json` as `/ban` puts them, with "Horizon anticheat" as the source and "Horizon
anticheat: <check>" as the reason, and is sent away with vanilla's ban message. A ban starts the count
again, so a player an operator pardons (`/pardon`) is kicked once more before another ban. By default no
check bans (`ban_after = 0`); `ban_after = 2` on a check bans at its second kick.

The server replaces the strikes file only after writing and flushing a complete new copy in the
same directory, preserving symlink targets and file permissions. A missing file starts an empty
history; an unreadable or invalid file writes a warning to the server log and keeps counts in
memory without overwriting the file on disk. A failed save writes a warning and leaves the last
complete file in place. Set `strikes = ""` to keep counts only until the server stops.

A kick or a ban is always told, even below `alert`: a warning in the console, the log line (with what the check
saw) unless `log = ""`, and a line in the chat of the online operators (`alert_level`) unless `alerts = false`, so
an operator can pardon a ban that was wrong.

Every flag goes to `log`, with the time, the player, the check, its level, what it saw and what was done:

```
[2026-10-30 17:29:55] Steve failed timer (VL 5.9): 301 ms ahead, sent back
[2026-10-31 18:02:11] Alex failed combat (VL 20.0): attacked without swinging (1 more attacks than swings in a tick), kicked (1 of 2 before a ban)
[2026-10-31 18:09:40] Alex failed combat (VL 20.0): attacked entities 41 and 57 in one tick, banned
[2026-11-01 03:14:02] Steve failed prediction (VL 12.4): moved up to 0.173 blocks off what its keys allow (1 tick; off +0.000 +0.173 +0.000, moved 0.281, air sprinting, keys forward jump sprint, at 12.30 64.00 -5.50, velocity +0.000 +0.248 +0.000)
```

A `prediction` line ends with its worst tick as the replay played it: where the client said it went less
where the replay ended (x, y, z), how far the client said it moved, and what the replayed body was doing
(`ground` or `air`, then `water`, `gliding`, `sprinting`, `sneaking`, `swimming`, `flying`, `riding`), so a
lag, a glide or a ladder can be told from a cheat before the check acts. Then the tick's keys, where the
client said it ended (x, y, z) and the replay's velocity: enough to find the place again and play the tick
there. Last come the dimension and the item in use: `using none`, or the item and the server's ticks of its
use, or a Riptide trident the client raised that the server's copy didn't (`the client's, riptide <level>`),
which slows the replay as any item in use.

## Checks

| Check | Catches | How |
|---|---|---|
| `timer` | a sped-up game (more ticks a second than the server's clock) | vanilla's client ends each tick with ServerboundClientTickEndPacket, at the server's tick rate. Each one spends one tick of a balance that wall-clock time fills. A client more than `tolerance_ms` (300) ahead is flagged; a quiet connection banks at most `max_lag_ms` (1000), so a lag spike's backlog isn't flagged and a pause can't be saved for a burst. A slow server tick adds its own time before its backlog is counted, and none is flagged in a server tick over 250 ms or in the 40 ticks after one (a stall's backlog). |
| `ground` | no-fall (claiming the ground to skip fall damage) and walking on water | a move that says it ends on the ground is judged only when every block around the feet (0.6 below them, 1/16 wider than the body) is air or a fluid (a block beside the body with another on it doesn't count: a wall has nothing on it to stand on), nothing collides a tenth of a block down, and no boat, minecart, shulker or happy ghast is near. Anything else (powder snow, scaffolding, a waterlogged slab...) isn't judged. A false claim is dropped, so vanilla's fall damage follows (not while the check only logs); the player is never sent back, and a move whose claim was dropped never counts toward vanilla's floating kick (sent back into the air it claimed to stand in, an honest player on a block the server doesn't have claimed it again until that kick: only the anticheat's own kick, logged and told to the operators, ends a false claim); creative, spectators and gliders are skipped (no fall damage to dodge), and so is a claim standing still where the server has the player at rest, on the ground or not falling (no fall to skip; hovering is vanilla's floating kick); one without a new position while the server has the player falling is judged, and the same claim again at the spot where one was dropped is dropped without another flag. |
| `prediction` | speed, step, fly, jesus: any move vanilla's movement can't make from the player's own keys | each client tick (the packets between two ServerboundClientTickEndPackets: keys, sprinting, rotation, the move) is recorded, and every server tick ends with a ping so the server knows from which client tick on what it changed (a push, a teleport, an effect) was in effect. A client whose answers are more than 100 pings (5 seconds) behind is taken to have handled all but the last 100, and flagged once a second while they are, weighing a tick as far off as one can. Each tick is then played again with the client's own movement code, from where the last one ended (it starts at a teleport the client accepted), and compared with where the client said it went; the replay then goes on from the client's position. What the server sent the player that changes its movement (a velocity, an explosion's knockback, attributes, effects, the sprinting flag) is applied on the first client tick that had seen it, so a client that ignores a push (anti-knockback) is off too; attributes and effects are kept as each packet left them, since the server's own may have changed again before the client handles the first change. The keys and sprinting are the client's own (its sprint commands, not the server's player, whose sprint a hit stops), so they are never guessed; a sprint the server stopped that the client says goes on is played only if vanilla's client starts it again (the sprint key held, or forward pressed again); what the server can't know is tried (the ground on the first tick after a teleport, the item use on the tick the server's changed; the client's use and release packets mark the client tick they came in, so a use heard in a burst slows only its own ticks, up to its release, and as its own item does: what the server made of each use when it heard it), and of two guesses that land the same, the one with the ground the replay stood on up to the teleport is kept. Not played: riding, sleeping, dead, spectators. A move that lands farther than `tolerance` (0.03 blocks) from the replay flags, weighing its offset in tolerances (at most 5 a tick); the setback puts the player back where its moves last agreed. A tick the replay ended in water (or swimming) is allowed 0.125 blocks more up and down: the client's fluid contact, the sprint flag the water drag reads and the falling adjustment can't be replayed exactly from its packets, and the official server's honest water lines were 0.03 to 0.09 off; across, or past that (a water speed cheat, a teleport), it counts as any other. What the replay can't play yet excuses the tick, and the ticks after it until the moves agree again (2 seconds at most): another entity or player within 3 blocks (a push, a boat or shulker to stand on, a firework to fly with; not an item, an experience orb, a painting, an item frame, a marker, a display, an interaction or a leash knot, which move no one), an entity within 4 blocks that the server removed and the client hadn't heard of yet, a block change within 4 blocks the client hadn't seen or the server hasn't sent yet, abilities (a game mode, flight, a glider put on) the client hadn't seen, a moving piston, a chunk around the player the client doesn't have, a teleport that keeps the player's motion (an End gateway's). A Riptide launch is told from the client's packets, not from the server's copy of the player (which refuses launches a client makes in good faith): a use and a release of a Riptide trident at least 9 client ticks apart, raised wet and not one use from breaking, still in that hand when let go at a position wet by the server's blocks or rain (another slot, the hands swapped, the trident taken, a respawn or a level change ends the charge, and the slowing with it). The replay gives its body the trident's push along the look (1.5 blocks a tick, 0.75 more a level above I) and the lift from the ground, then plays the spin with the same movement code; each of its 20 ticks is judged alone, and the push's tick may be off only by a lift a ceiling cut short; a tick off by a change near it the client hadn't seen is excused, as any other, with the prediction check off too. A push stronger than the level's, in another direction, a second one or one after the spin flags `blatant`. The hub's own "moved too quickly" limit still sends a launch heard in a burst back, and flags it `blatant` unless it went the launch's way from where the release found the player: along the look as far as the level reaches on the ticks heard, the lift above, the fall below, and only within the spin's 20 ticks. A teleport ends that way. Around a fast player (an elytra) these distances grow by two ticks of its speed, as what the server has around it is a tick or so behind. Under an excuse the replay takes the client's velocity, so it agrees again within a few ticks (not where a block holds the player, a cobweb or powder snow: neither has a velocity there). When the server can no longer replay the ticks or changes it kept (it stalled for seconds), the replay starts again from the server's own position for the player and is excused until its moves agree with the client's again (40 ticks at most), so the check goes on without waiting for a teleport. A client tick heard 20 or more pings behind (a lag spike's backlog, played at once) is excused, and so are the ticks after it until the moves agree, while the player's credit lasts: 200 such ticks, each costing 68, earned back at 1 for each tick that agrees exactly and isn't itself behind, so a client that lags on purpose earns one excused tick per 68 that agree. The credit goes on through riding and sleeping as it is; a respawn, a level change and a reconnect within 10 minutes keep it too, topped up to 140 ticks at most once in 10 minutes (one honest lag burst where clients lag most), and a second login goes on with the lower of the two connections' credits. While the credit lasts, the hub's own "moved too quickly" limit still sends such a client back but doesn't flag `blatant`. It costs one ping and one replayed tick a tick per player. |
| `blatant` | gross speed and flight far beyond the replay | logs only by default. Beside its level it keeps a *shadow score* that only logs: each gross tick weighs how many times its limit it went over by (1 to 5; a refused move 5) against `shadow_kick` (28) with `shadow_decay` (0.3) a second, and `shadow_ticks` (40) gross ticks within `shadow_window_s` (600) seconds count too; either writes a "would be kicked" line and nothing else. `shadow_kick = 0` or `shadow_ticks = 0` turns that part off. |
| `combat` | a kill aura: attacks a vanilla client can't send | vanilla's client attacks from one place only (`Minecraft.startAttack`, once a client tick, with no screen open): the entity under the crosshair, picked once a tick, then it swings (ServerboundPunchPacket) at once. An attack with no swing before the next attack or the tick's end (a kill aura hiding its swing), or a second entity attacked in the same client tick (a multi-target aura), flags once. From `setback` (2) on the player's attacks are dropped until the level decays below it (`decay` 0.5 a second); `kick` is 20. It costs nothing until a player attacks. |

More checks (aim, world, anti-xray) come in their own pull requests; this table lists the
ones in this version.

## Flag windows

`prediction` logs only because real players trip it where the fuzz can't (a riptide at a water's
surface, play 200,000 blocks out, an elytra landing, a flying machine): the fuzz's honest player moves
with the same code the replay plays. The recorder keeps such moments so later builds can be played
against them. It is off by default:

```toml
[anticheat.recorder]
enabled = false
dir = "anticheat-windows"   # relative to the server's folder
before_seconds = 30         # kept before a flag
after_seconds = 10          # recorded after it; a flag in an open window extends it...
max_seconds = 120           # ...to at most this long
sample_rate = 0.01          # share of player-minutes of clean play written too
min_free_gb = 5             # no window written with less disk free
max_mb_per_day = 500        # nor once the day's windows reach this
retention_days = 14         # older windows are deleted
```

While it runs, each player's last turns of the replay are kept in memory (at most 8 MB a player, places and flags
included; the flags at most 1 MB of it, and any over that are counted as "flags not kept"), with a
keyframe every 5 seconds. Any flag of any check (logged only or not, a setback, a kick), and a random
`sample_rate` of clean player-minutes, writes a **window** (`<time>-<player>-<trigger>-<tick>.acw`, gzip):
the replay's state at a keyframe, then each server tick's turn as the replay took it in (the client's
ticks and pongs, what the server sent that changes its movement, what the replay read of the server's
copy of the player, what it made of the ticks), what the excuse rules read (entities, players, pistons and
unsent blocks near, loaded chunks, riptide, glide, fireworks), the flags with their levels, and the blocks
around the way the replay's body took and where its collisions looked, as they were at the start, by name, with each later change in its place (bulk edits and
a transaction's writes included; a chunk loaded or replaced whole after the path reached it marks its
blocks incomplete). It holds the
player's name and UUID, no address and no chat. The files are written by a thread of their own; when it
is behind, a window is dropped and counted; errors are logged once and never touch the game. Windows
due together are made one a server tick, over all levels; a window open when its player changes level
is made in the level it was recorded in. A stop makes the windows open in every level and takes at most
2 seconds, in all, to hear the levels' last blocks, make them and for the thread to write them; those it can't are counted. A window
never replaces a file: one of the same name is written as `<name>-1.acw` (a file system without
hard links writes none, and says so once). Free space that can't be read
counts as too little, and partial files a stopped write left are deleted with the old windows, hourly.

Play them through the current build: per window, the turns flagged live and the turns flagged now,
and apart from them the flag events the windows hold, by check (those aren't played again). The run
fails when no window was read, one was refused, or one plays differently now;
`ANTICHEAT_WINDOWS_STRICT=0` only reports them, to compare a build that changed the replay.

```sh
ANTICHEAT_WINDOWS=/path/to/anticheat-windows cargo test -p horizon-client-lib --no-default-features --lib \
  lan::prediction::tests::windows -- --nocapture
```

The game's excuse rules run again on what each window read around the player every turn (entities,
players, moving pistons and unsent block changes a few blocks farther than the rules look, the chunks
the client has, riptide, glide, fireworks, the loading screen), so a change to them shows on real play;
`ANTICHEAT_WINDOWS_VERDICT=recorded` takes the verdict they gave live instead. A turn whose lists were
cut (more near the player than a window keeps) keeps the verdict given live.
`ANTICHEAT_WINDOWS_CLEAN=name,name` (`*`: everyone) fails the run when a window of those players flags
now; `ANTICHEAT_WINDOWS_LIES=1` also tells lies on each window's ticks (speed, rise, boost, fly, a lighter
fall) and says how many the replay catches. A build reads only its own window format.

## Writing a check

- The rules are in `crates/horizon-anticheat` (no game state: unit-test them there); the hub runs them
  where it handles the packet (`crates/horizon-client/src/lan/`) and calls `Hub::flag`, which carries out
  setback, alert and kick (`lan/anticheat.rs`).
- A check is one entry in the `checks!` table of `horizon-anticheat/src/lib.rs`: its name in
  `server.toml`, its default thresholds and its own settings.
- Predict what vanilla allows (effects, ice, elytra, riptide, vehicles, knockback, levitation, slime,
  bubble columns, latency). A false positive is worse than a missed cheat: when unsure, don't flag.
- A clean player must cost nothing: no work per tick unless the check needs it, and none at all while the
  anticheat is off (`Hub::anticheat` is `None`).
- A new check that a vanilla client could trip ships logging only (thresholds at 0), until real players
  have shown it no false positive.
- Original code only (CONTRIBUTING.md): written from vanilla 26.3 and public descriptions of what cheats
  do. Never read, copy or paraphrase another anticheat's source (Grim, NoCheatPlus, Vulcan, Matrix,
  Spartan, Paper's anti-xray...), its decompiled jars or docs quoting its code.
- Test it both ways in `tools/anticheat_e2e.py`: a horizon-bots cheat is caught, legit bots are never
  flagged, and nothing happens with the anticheat off.

```sh
cargo build --profile fast -p horizon-game --bin horizon-client
cargo build --profile fast -p horizon-bots
python3 tools/anticheat_e2e.py --bin-dir target/fast
python3 tools/server_bench.py --servers horizon --bots 60 --behaviour walk --anticheat   # its cost
python3 tools/server_bench.py --servers horizon --bots 60 --behaviour walk --ground --anticheat   # survival, on the ground
```
