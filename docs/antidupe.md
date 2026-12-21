# The anti-dupe ledger

A dedicated server can give the items it tracks an identity and follow each one, so a copy shows up as a second
item with the same identity. It is off by default and only on a dedicated server (`[antidupe]` in `server.toml`); LAN
worlds and single player have none. The code is `crates/horizon-antidupe`.

```toml
[antidupe]
enabled = true
mode = "alert"
```

The start says `Horizon antidupe: on (mode=alert, track=unstackable), observing item provenance`. When the section turns it on
but it can't run (the file doesn't parse, a setting is out of range, the ledger can't open), the server doesn't
start and says why. Players install nothing and see nothing unless they are operators.

## What it notices

Each tracked stack gets an ID when it enters the world (mined, crafted, dropped, given by a command or a mod...),
and the ledger keeps where it is. An alert goes to the log, and to operators in game, when:

| Alert | Means |
|---|---|
| Location collision | the same ID is in two places: an item was copied |
| Resurrection | an ID the ledger saw used up or destroyed came back, or a place loaded holding an ID its last save didn't have |
| Count inflation | a tracked stack holds more than it could |
| Velocity | a player or a chunk made more of some items in a window than a rule allows (below) |
| Storage degraded | the ledger could not write; it keeps running and says so |

Copies the server makes itself are not dupes: creative players, commands and the server's own copies are allowed,
and so are server mods' unless `mod_copies = "alert"`.

## Settings

Every key is optional; these are the defaults.

```toml
[antidupe]
enabled = false
mode = "alert"          # "alert" logs and tells operators; "quarantine" also lets them hold an ID
track = "unstackable"   # "unstackable", "valuables" or "all"
mod_copies = "allow"    # "alert" flags copies a server mod makes too
alerts = true           # tell operators in game
alert_level = 2         # permission level (0 to 4) that sees alerts; /antidupe requires at least level 1
log = "logs/antidupe.log"   # inside the server folder
flush_ms = 1000         # how often the ledger's log reaches the disk
checkpoint_mb = 16      # log size that starts a checkpoint
history_mb = 512        # old logs kept for /antidupe trace...
history_days = 30       # ...and for how long
instance = 0            # 0 to 4095; fixed for a world
watched = ["minecraft:diamond", "minecraft:netherite_ingot", "..."]   # see below

[antidupe.velocity]
enabled = true
window_s = 600
max_windows = 16384
```

- **`track`.** `unstackable` (the default) follows every item that doesn't stack: tools, weapons, armour, shulker
  boxes, enchanted books. `valuables` adds the totals of the `watched` items (diamonds, netherite, ancient debris,
  beacons, nether stars, enchanted golden apples, shulker shells and their blocks by default) in each place. `all`
  follows every stack and costs the most.
- **`mode`.** `alert` only reports. `quarantine` also adds `/antidupe quarantine <id>` and `/antidupe release <id>`.
  `enforce` is not available yet, and the start refuses it.
- **`instance`** is written into the world's ledger when it is made: a start with another value refuses to open
  it, so set it before the first start and leave it.
- **Velocity rules.** By default, more than 256 diamonds, diamond ore and ancient debris from mining, mob drops and
  loot chests by one player in 10 minutes, or more than 512 rails broken in one chunk, raise an alert. Each
  `[[antidupe.velocity.rule]]` has `items`, `per` (`"player"` or `"chunk"`), `max` and `sources` (`block_break`,
  `mob_drop`, `loot_chest`, `craft`, `smelt`, `command`, `menu`...).

The web panel may change `alerts` while the server runs; `log` stays a file setting.

## Commands

`/antidupe` needs `alert_level` (2 by default):

| Command | Does |
|---|---|
| `/antidupe status` | the ledger's state |
| `/antidupe alerts [limit]` | the latest alerts |
| `/antidupe trace <id>` | an ID's history: where it was made, where it moved, by whom |
| `/antidupe quarantine <id>`, `/antidupe release <id>` | holds an ID, lets it go (`mode = "quarantine"` only) |

## Files

The ledger lives in the world, in `world/horizon-antidupe/`, so a world backup carries it:

| File | Holds |
|---|---|
| `snapshot.bin` | every live ID and where it is, as of the last checkpoint |
| `wal.log` | every change since that checkpoint, flushed every `flush_ms` |
| `history/` | older logs (`N.wal` and `N.idx`), kept up to `history_mb` and `history_days`, for `trace` |
| `id_state.bin`, `ledger.lock` | the next free IDs; the lock that keeps a second server off the ledger |

A checkpoint (when the log passes `checkpoint_mb`, and when the server stops) writes a new snapshot and starts a
new log. The server thread only copies the state, which takes milliseconds; a thread of its own encodes and writes
it. The log line `anti-dupe checkpoint: snapshot copied in N ms on the server thread, encoded and published in N ms
(N KiB)` says how long each step took.

A start after a crash, or after a player's file failed to save, finds the ledger not marked clean and checks the
world against it before players join, so that start takes longer.

## Updating and going back

The snapshot format changed with horizon-rust/horizon#22143 (format 2: one copy of every item name and total
instead of one per place, about a tenth of the size). A newer engine reads both formats and writes format 2 from
its first checkpoint. An engine from before that change can't read format 2 and doesn't start while
`[antidupe]` is on. To go back to such an engine, either set `enabled = false`, or put back the world's
`horizon-antidupe/` folder from a backup taken before the update (the ledger then misses what happened since).
