# The dedicated server's anticheat

Horizon's dedicated server checks player packets and movement beyond vanilla's built-in checks. It is **on** by default, **never auto-bans**, and **auto-kick is disabled by default** (`[anticheat.punishment] allow_auto_kick = false`). Permanent punishments are always issued manually by moderators.

## Check Modes

Each check runs in one of five modes (`mode`):
- `disabled`: skipped completely on the hot path.
- `log_only`: records structured `FlagContext` lines to `logs/anticheat.log` (default for `timer`, `prediction`, `blatant`, `reach`, `rotation`, `autoclicker`, `criticals`, `world_interaction`, `inventory`, `packets`).
- `alert_only`: logs and notifies online moderators / console without escalating into tracked review cases or restrictions.
- `flag_only`: logs, notifies moderators, and records review cases (`CaseStore`) without restricting actions.
- `flag_and_temporary_restriction`: logs, notifies moderators, records review cases, and temporarily restricts only the targeted invalid action (e.g., drops invalid `combat` attacks or false `ground` claims; default for `combat` and `ground`).

## Configuration (`server.toml`)

```toml
[anticheat]
enabled = true             # false: vanilla's checks only
alerts = true              # tell online moderators (alert_level, default 2) in their chat
alert_level = 2
log = "logs/anticheat.log" # structured flag log; "" writes none
lenient_floating = false   # true: spare floating near collidable entities
observation_window_ms = 5000.0

[anticheat.punishment]
allow_auto_kick = false    # master switch (default OFF); auto-ban is intentionally absent
kick_reason = "Unusual movement or combat activity detected"

[anticheat.budget]
max_replay_ticks_per_server_tick = 256
max_tick_budget_us = 2000

[anticheat.jitter]
unstable_jitter_ms = 80
skip_jitter_ms = 150

[anticheat.circuit_breaker]
enabled = true
window_ms = 30000.0
max_distinct_players = 5
max_flags_in_window = 30
cooldown_ms = 300000.0
downgrade_to = "log_only"

[anticheat.export]
enabled = false
path = "logs/anticheat-events.jsonl"
max_mb = 50
retention_days = 14

[anticheat.timer]          # each check has a table like this one; every key is optional
enabled = true             # false turns this check off
mode = "log_only"          # disabled | log_only | alert_only | flag_only | flag_and_temporary_restriction
restrict = 2.0             # violation level from which the action is restricted
alert = 5.0                # violation level from which moderators are told
decay = 0.05               # level lost each second
restrict_duration_ms = 0   # how long a restriction stays; 0: only the one action
min_samples = 2            # flags within the observation window before it alerts or restricts
auto_kick = false          # needs [anticheat.punishment] allow_auto_kick = true as well
kick_vl = 0.0              # violation level of the kick; 0 never kicks
kick_min_confidence = 0.9
kick_min_signals = 2
tolerance_ms = 300.0       # the check's own keys, listed below
max_lag_ms = 1000.0
```

### Each check's own keys

The keys a check has besides the common ones above, with their defaults:

| Check | Keys |
|---|---|
| `combat` | `swing_grace_ticks = 1`: ticks a swing may come late when packets arrive together |
| `ground` | `grace_ticks = 10`: server ticks after leaving the ground in which a claim is excused; `ping_grace_scale = 1.0`: how much of the ping is added to them |
| `timer` | `tolerance_ms = 300.0`: how far ahead of the clock a client may get; `max_lag_ms = 1000.0`: the most time a quiet connection banks; `jitter_factor = 1.5`: how much of the jitter is added to `tolerance_ms`; `tick_spike_tolerance_ms = 100.0`: extra for server ticks over 50 ms |
| `prediction` | `tolerance = 0.03`: blocks a move may land from where the replay puts it; `jitter_tolerance_blocks = 0.0005`: extra blocks per 100 ms of jitter; `log_only_unanswered = false`: [below](#reviewing-prediction-corrections) |
| `blatant` | `speed = 0.25`: blocks a tick above the replay that count as gross; the shadow score, which only logs: `shadow_kick = 28.0`, `shadow_decay = 0.3`, `shadow_ticks = 40`, `shadow_window_s = 600` |
| `reach` | `survival_reach = 3.0`, `creative_reach = 5.0`: blocks; `base_margin = 0.35`: extra for every hit; `latency_margin_per_100ms = 0.25`, at most `max_latency_margin = 0.75` |
| `rotation` | `snap_deg = 75.0`: degrees of turn that count as a snap |
| `autoclicker` | `min_clicks_per_second = 8.0`: slower clicking is not judged; `max_drift_clicks = 1.1`: how far the count of ten seconds may stray from one steady rate and still be a machine's |
| `criticals` | `max_hop = 0.2`: a rise of at least this many blocks is a real jump (its first tick rises 0.42) |
| `world_interaction` | `fast_break_factor = 0.55`: share of a dig's ticks that is enough; `max_breaks_per_tick = 2`; `max_places_per_second = 30`: a held use key places five, fast clicking one for each click |
| `inventory` | `max_clicks_per_second = 20` |
| `packets` | none |

### Migration from Legacy `strikes` Configuration
- Legacy `anticheat.strikes` and automatic bans have been removed.
- Use per-check `mode = "flag_and_temporary_restriction"` for targeted action drops, and `[anticheat.punishment] allow_auto_kick = true` + per-check `auto_kick = true` + `kick_vl` only if your SMP explicitly opts in to auto-kick.

## Checks Overview

| Check | Default Mode | Thresholds (`restrict`, `alert`, `decay`, `min_samples`) | Catches |
|---|---|---|---|
| `combat` | `flag_and_temporary_restriction` | `3.0`, `6.0`, `0.5`, `2` (1000 ms) | Missing swing (`NoSwing`), multi-target same-tick (`TwoTargets`) |
| `ground` | `flag_and_temporary_restriction` | `4.0`, `8.0`, `2.0`, `2` (500 ms) | False ground claims (no-fall, jesus); drops claim only; not judged while a mod says it holds the player up (`player.hold_up`) |
| `timer` | `log_only` | `2.0`, `5.0`, `0.05`, `2` | Client clock speed-up with jitter/TPS-spike tolerance |
| `prediction` | `log_only` | `5.0`, `15.0`, `2.0`, `2` | Vanilla movement replay deviation (speed, step, fly, jesus) |
| `blatant` | `log_only` | `20.0`, `20.0`, `1.0`, `2` (500 ms) | Gross speed / air hover + shadow score |
| `reach` | `log_only` | `5.0`, `8.0`, `0.5`, `3` | Lag-compensated PvP reach + hitbox ray deviation |
| `rotation` | `log_only` | `8.0`, `10.0`, `0.4`, `2` | Snap-and-return spikes and constant-velocity aimbot sweeps |
| `autoclicker` | `log_only` | `8.0`, `10.0`, `0.4`, `2` | Ten seconds of clicks at one steady rate, counted in client ticks (a click in every tick is not judged: drag clicking looks the same) |
| `criticals` | `log_only` | `6.0`, `8.0`, `0.5`, `3` | A hit claimed in the air after a hop too low for a jump, made up to have it counted as critical |
| `world_interaction` | `log_only` | `8.0`, `10.0`, `0.5`, `2` | Fast-break, more than two blocks broken in one client tick, fast-place/scaffold bursts |
| `inventory` | `log_only` | `6.0`, `8.0`, `0.5`, `2` | Sprinting on between two container clicks, or clicking at burst rates; both by the client's own ticks |
| `packets` | `log_only` | `1.0`, `1.0`, `0.05`, `1` | Packets an unmodified client cannot send ([below](#packets-check-details)); flags only, whatever its mode |

### Intentionally Omitted Checks
- **Duplication:** Handled by the dedicated `horizon-antidupe` system (WAL, provenance ledger, quarantine, `/antidupe`), not duplicated here.
- **Anti-Xray / Chunk Obfuscation:** Requires server-side chunk packet block masking and reveal-on-exposure in the chunk streaming/meshing pipeline.

## False-Positive Protection & Moderator Review
- **Grace / Mute Windows (`[anticheat.grace]`):** Mutes the relevant checks after a join, a respawn and a teleport. The other windows have settings, but nothing opens them yet.
- **Independent-Signal Rule:** Single isolated signals are capped at `0.65` confidence and `medium` severity; `high`/`critical` requires multiple independent signals corroborating within the sliding observation window.
- **FP Circuit Breaker:** If a check flags abnormally across multiple players in a short window, it automatically downgrades to `log_only` and alerts moderators of a calibration issue.
- **Moderator Commands (`/anticheat`):** `status`, `alerts on|off`, `top`, `cases [check]`, `case <id>`, `history <player>`, `spectate <id>`, and `label <id> <cheat|legit|unsure> [note]`. See [docs/anticheat-moderator-guide.md](anticheat-moderator-guide.md).
- **Hash-chained JSONL Export (`schema_version: 1`):** Each record carries `seq`, `prev_hash`, and chained SHA-256 `integrity_hash`. The hashes have no key, so this is not a signature: `verify_chain` finds an accidental or careless edit, but not a chain someone recomputed after editing it, nor records cut from the end. A restart continues the file and its chain; it moves to a numbered backup (five are kept) at `max_mb`, after a fifth of `retention_days`, or when its last record was cut off. When a record can't be written the console says why once, `/anticheat status` shows the export as failing, and the next record tries again. External wrappers (Discord, web panels) can implement `AnticheatHook` or tail the JSONL file; external routing is intentionally out of scope.

### `packets` check details
- **Values, Repeats, Tick order, Answers** (31 rules read from the vanilla 26.4.1 client; see `crates/horizon-anticheat/src/packets.rs`). It only flags and never drops a packet or sends the player back, regardless of mode. After a Login or Respawn, rules comparing with earlier packets forget prior state and stay quiet for 10 client ticks.

## Cases

`/anticheat cases [check]` lists the cases, most serious first; `/anticheat case <id>` shows one, with what its check
measured, and `/anticheat case <id> samples` the moves before its flag (at most 16). `/anticheat history <player>`,
`/anticheat spectate <id>` and `/anticheat label <id> <cheat|legit|unsure> [note]` follow them up. The numbers go on
over a restart, with a gap: `anticheat-last-case.txt` in the server's folder holds the last one that may be in use, with
or without the export. So a number in a log, an alert or the export is always the same case. Without the file they start
at the seconds since 2026.

`[anticheat.export]` writes every flag, label and breaker trip to a JSONL file. An event it can't take (its queue is
full, or the file can't be written) is counted in `/anticheat status`, and an `events_lost` record with the count
follows once writing goes on.

## What is stored about players

Nothing here is sent anywhere: it is in the server's memory and folder. The files can be read by whoever can read that
folder, the commands and chat alerts by operators of `alert_level` and up, and the console by whoever sees it.

| Where | What | How long |
|---|---|---|
| memory (`/anticheat cases`, `case`, `history`, `top`) | name, UUID, each case's check, reason, ping, place and last moves, the moderators' labels and notes | until the server stops: at most 256 cases, 512 players and an hour of `top`. Cases and labels are not read back after a restart; the export keeps the flags and labels |
| `log` (`logs/anticheat.log`) | a line for each flag: name, reason, ping, client brand and build, and for `prediction` the place and keys | no time limit: at 50 MB it becomes `anticheat.log.1`, replacing the one before |
| `[anticheat.export]` (off by default) | name and UUID, check, ping, reason and measurements of each flag; each label with the moderator's name and note | `retention_days` (14) at most, to the hour, while the server runs with the export on: a file is moved to a backup after a fifth of that and deleted when its first record is that old. Five backups are kept, fewer days with a small `max_mb`; 0 days is no time limit |
| `[anticheat.recorder]` (off by default) | name, UUID and all movement around a flag, no address and no chat ([Flag windows](#flag-windows)) | its own `retention_days` (14) |

Turning the export off leaves its files: delete them by hand.

## Elytra glides

The movement replay plays plain glides, so `prediction` and `blatant` judge them, but only into the log: a glide's turn
that lands off writes `<name> gliding, would fail <check>: ...; log only`. It raises no level, case, alert or shadow
score and never restricts, sends back or kicks, whatever the check's mode, and the turns after it are judged as after an
excused one. A player in a grace window writes nothing. Some cases are not judged.

Each check writes at most one line in two seconds a player. Its next line adds how many turns wrote none and the
farthest any of them landed off (none if the player leaves first). `tools/anticheat_review.py` counts glide lines and
those turns apart.

With the recorder on, the flag is `glide_prediction` or `glide_blatant` in the player's window; with
`alerts_only = true` it opens no window, and is kept only in one already open. Otherwise glide windows, and the windows
they open for recent combatants, share `max_mb_per_day` and `max_total_mb` with other flags' windows: they can use up
the day's quota or evict older windows. Raise the quotas, or set `alerts_only = true`, where that matters.

## Reviewing prediction corrections

Set `log_only_unanswered = true` in `[anticheat.prediction]` to log delayed
ping replies without adding violation points. Replay history stays bounded.
Set `alerts_only = true` in `[anticheat.recorder]` to open windows on alerts
(at most one new window per minute per player, across regions). Clean samples still apply.
Both default to false.

Run `python3 tools/anticheat_review.py logs/anticheat.log --split YYYY-MM-DD`
with logs oldest first. Supply `--since` to restrict the reference period to
the same correction settings. Use `--details` privately to see names and
client labels. Brand and build are self-reported. Old logs share an unknown group.

The report groups flags separated by at most ten seconds, excludes ping incidents
and uses the first logged movement discrepancy per group. It measures horizontal
distance minus replay distance and signed height difference. For each measure it
ranks the observation against earlier account medians for that client, ground/air,
sprint and jump state, excluding the subject. It reports the median rank over at
least three matched incidents with at least ten peers each. These are ranks among
flagged players. Logs select the worst tick, omit clean turns and cannot establish
intent, actual gain, independence or the probability of cheating.

## Flag windows

`prediction` logs only by default because real players can hit edge cases that synthetic fuzzers do not model. The recorder keeps bounded movement windows around flags (off by default).
Window format 12 includes nearby solid mod boxes for each turn so replay can reproduce wall escape
and movement even after the entities move or disappear, and the item use the client was told of. The
reader also accepts formats 7 through 11.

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
max_total_mb = 0            # cap on all windows together; 0 (default) is none
retention_days = 14         # older windows are deleted
record_pvp_deaths = true    # also persist involved participants' windows on PvP deaths
```
