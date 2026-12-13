# Shared state dump

One canonical JSONL format that vanilla (through the test agent
`mods/horizon/src/test/java/dev/horizonlab/parity/StateDumpAgent.java`) and a
`state-digest` Horizon server (`HORIZON_STATE_DUMP=<file>`, see
[`crates/horizon-client/src/game/world/state_digest.rs`](../crates/horizon-client/src/game/world/state_digest.rs))
both write, one line per level tick. `tools/state_dump.py` runs the same small
scene on both engines and diffs the dumps; `tools/state_dump.py diff A B`
diffs two existing dumps. This is the cross-engine companion to the
Horizon-only hashed [state digest](parity-workflow.md#state-digest): the
digest compares a build against itself, the dump compares against vanilla.

## Format, version 1

Each line is one JSON object; object keys are sorted. The line is the state
at the end of the level tick named `tick` (the level's game time), written
every tick call, frozen ones included: when a dimension's game time does not
move, several lines carry the same `tick` and the last one is the state
between ticks. Numbers are JSON numbers; a non-finite float is written as
`null` (JSON cannot hold it, and the engines need not agree on NaN bits).

| field | meaning |
| --- | --- |
| `version` | `1` |
| `tick` | the level's game time at the end of the tick |
| `dimension` | registry id, e.g. `minecraft:overworld` |
| `level_random` | the level's `RandomSource` state (below) |
| `rand_value` | `Level.randValue`, the LCG behind random-tick positions |
| `counters.next_entity` | the process entity-id counter's next value (vanilla writes its counter + 1; Horizon's field holds the last assigned id, so its writer writes it + 1) |
| `entities` | every entity the level holds, in each engine's own list order |
| `block_entities` | every block entity, sorted by position |
| `scheduled_ticks.block` / `.fluid` | pending scheduled ticks, sorted by `(trigger_tick, type, pos, priority, sub_tick_order)` |

An entity is `{uuid, type, id, pos, motion, rotation, health, random}`:
identity is `uuid` + `type` (a registry id); `id` is the numeric entity id;
`pos`, `motion` and `rotation` `[yaw, pitch]` are as the engine holds them;
`health` is a living entity's health, else `null`; `random` is the entity's
own `RandomSource` state where the engine keeps one, else `null` (in Horizon,
for example, an armor stand, a falling block and primed TNT keep no own
random, while vanilla dumps their `Entity.random` object). These per-tick states are also what
the [RNG tape](rng-tape.md) is derived from: consecutive states of one source give its primitive
draw count for the tick.

A block entity is `{type, pos, data}`: `type` is its registry id and `data`
its saved NBT payload without the `id`/`x`/`y`/`z` bookkeeping (vanilla's
`saveWithoutMetadata`; Horizon strips `id`, `x`, `y`, `z` and `keepPacked`
from its chunk encode, `keepPacked` being chunk-save bookkeeping, not block
entity state, and overlays the transient fields its save prep adds — a
hopper's `TransferCooldown`, a comparator's `OutputSignal` — which its chunk
encode does not carry).

A scheduled tick is `{trigger_tick, type, pos, priority, sub_tick_order}`:
`type` is the block or fluid registry id, `priority` the `TickPriority`
value, `sub_tick_order` the engine's scheduling counter for the tick.

### Random states

A legacy random is `{"state": <48-bit state>, "cached_gaussian_bits":
<bits|null>}`: the scrambled seed `LegacyRandomSource`/`LegacyRandom` holds,
and the pending `nextGaussian` value's bits when one is cached. A random of
any other vanilla implementation is `{"impl": "<simple class name>"}`: vanilla
exposes no portable state for it. Both engines seed sync the same way the
command harness does (docs/parity-workflow.md, "Randoms that repeat"):
`tools/state_dump.py` gives vanilla the seed agent plus the dump agent's
first-tick sync, and Horizon `digest-sync` under `HORIZON_TEST_SEEDS=1`.

### NBT in JSON

`data` encodes tags so the numeric type survives JSON:
`{"$b":1}` byte, `{"$s":1}` short, `{"$i":1}` int, `{"$l":1}` long,
`{"$f":1.5}` float, `{"$d":1.5}` double, `{"$str":"x"}` string,
`{"$list":[...]}` list, `{"$c":{...}}` compound (keys sorted),
`{"$ba":[...]}` byte array, `{"$ia":[...]}` int array, `{"$la":[...]}` long
array.

## The diff tool

`python3 tools/state_dump.py diff A.jsonl B.jsonl [--strict] [--dimension D] [--base-a N] [--base-b N]`
aligns lines by `(dimension, tick)` (last line wins), matches entities by
`uuid` + `type` (falling back to `type` + `pos` when a dump has no UUID),
block entities by `pos` + `type`, and prints the first differing tick and
field path with both values, then a count of differences grouped by field
path. It exits non-zero on any difference. By default it compares only the
overworld, the dimension the scene syncs (pass `--dimension` per dimension
to compare more, or `--dimension` with a dimension absent from one side to
see it reported). `--strict` also compares the volatile fields below.
`--base-a`/`--base-b` rebase one side's ticks (and its scheduled ticks'
absolute `trigger_tick`s) by a constant: the two engines do not freeze at the
same game time when a scene starts, so absolute game times are not comparable
across engines until each side is rebased to its setup's end tick, which is
what `run` records and passes. Ticks in the output are then relative to those
bases.

Volatile fields, ignored unless `--strict`, each with its reason:

- `entities[].id` and `counters.next_entity`: numeric entity ids come from
  a process-wide counter whose count at startup differs per engine
  (parity-workflow, "Randoms that repeat"); identity is `uuid` + `type`.
- `rand_value`: vanilla seeds `Level.randValue` from a thread-local random
  at level construction and no seed sync covers it (parity-workflow:
  "`Level.randValue` and other `ThreadLocalRandom` draws" are not covered).

## Running the comparison scene

```sh
python3 tools/state_dump.py run --binary <state-digest horizon-client> --out OUT
```

`--binary` must be built with `--features state-digest`. The scene (fixed
world seed, flat world, frozen before setup, a few summoned entities with
fixed UUIDs, a chest, a hopper, a dispenser, falling sand and flowing water,
then 20 stepped ticks) runs on vanilla's dedicated server with
`-javaagent` SeedAgent and StateDumpAgent and on the Horizon dedicated
server, both from fresh scratch worlds under `--out` (an `--out` whose server
directories already hold a saved `world` is rejected rather than reused), and
prints the diff. The runner freezes each server only after its `Done (` line
and fails unless the frozen/stepping replies arrive.
A clean diff needs the randoms synced before the setup on both sides, which
the runner does (`digest-sync` on Horizon's console; the dump agent's
first-tick sync on vanilla's server thread, where the seed agent's
uniquifier lives).

## Sessions on both servers

`tools/state_sessions.py` generalises the scene above into a session matrix:
each session is defined once — a name and ordered steps of console commands
interleaved with stepped ticks — and run on both dedicated servers from fresh
scratch worlds, then diffed as above. Commands between steps run while both
servers stay frozen, so a session can summon, move or remove things
mid-flight and the diff still names the first differing tick and field.

```sh
python3 tools/state_sessions.py list
python3 tools/state_sessions.py run --binary <state-digest horizon-client> --out OUT
    [--session NAME ...] [--session-file FILE ...] [--strict]
```

Built-in sessions are `scene` (the comparison scene above, unchanged),
`falling-and-flow` and `summon-move-remove`. `--session-file` adds sessions
in JSON without code changes — one session object, or a list of them:

```json
{"name": "mine", "steps": [{"commands": ["..."], "ticks": 5}, {"ticks": 10}]}
```

A step is `commands` (single console lines, run between ticks) and `ticks`
(stepped after them); at least one step must step ticks. Duplicate names and
unknown `--session` names are rejected, so a session name means one
definition everywhere. The matrix writes `report.txt` under `--out` with each
session's verdict and exits 0 when every session is identical, 1 when some
session differs, and 2 when a capture failed (the remaining sessions still
run). It reuses `state_dump.py`'s launcher, agents and diff, and syncs the
randoms the same way before the first step. With the current sync points —
vanilla's agent syncs its level random on the first tick, Horizon's
`digest-sync` runs at the freeze — the two engines draw differently between
vanilla's sync and the freeze, so `level_random` is expected to differ from
tick 0 (the single-scene runner above shows the same first difference); the
report still names every later field difference per session.
