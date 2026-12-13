# RNG tape

A tape records one vanilla session's random draws source by source, so the same session can be
replayed into Horizon with Horizon's own streams replaced by vanilla's. With the tape replayed,
any remaining [state dump](shared-state-dump.md) difference is logic, not RNG drift, and the
first draw that cannot be served or diverges names the RNG divergence by source, tick and draw
index. `tools/rng_tape.py` derives the tape, replays it, and checks dumps against it offline.

## Format, version 1

JSONL, one object per line, keys sorted. One dimension per tape: ticks are relative to one base
(the dump tick at which the session's setup ended, the derive `--base`), and the replay rebases
by the single game time recorded at `rng-tape-load` in the tape's recorded dimension (the load
selects that level before recording the base, then puts the level it found back), so a second
dimension — whose levels tick through the same dump but are not the session being taped — would
need a base of its own. Derive therefore defaults to the overworld (the state dump diff's
default) and takes a single `--dimension` for another.

| line | fields |
| --- | --- |
| header | `version`, `type: "header"`, `dimension`, `base_tick`, `sources`, optional `unsupported` |
| segment | `version`, `type: "segment"`, `dimension`, `tick`, `source`, `entity_type` (entities only), `from`, `to`, `steps`, optional `reseeded` |

A source is `level` (the dimension's `Level.random`) or `entity:<uuid>`. `from`/`to` are dumped
legacy states (`{state, cached_gaussian_bits}`, docs/shared-state-dump.md) at the previous and
this tick's ends; `steps` is the number of primitive LCG steps between them. Each primitive step
is one `next(bits)` call, and its returned value is that step's 48-bit state shifted — so a
segment fixes every draw value in between, not just the endpoints. The first segment of a source
(the tick it first appears) has `from: null` and `steps: null`: there is no earlier state to
count from. A segment whose end state is unreachable from its start within the derive step cap
is a reseed: `steps: null` and `reseeded: true`. It still resyncs replay to its end state, but
its draw count is unknown, so cumulative draw indices after it are unknown until the source
reappears. Draw indices count primitive steps from the source's first taped state.

Only legacy randoms can be taped. A source dumped as `{"impl": ...}` (any non-legacy vanilla
implementation) aborts `derive` unless `--allow-unsupported` records it in the header and tapes
around it.

## Deriving and checking

```sh
python3 tools/rng_tape.py derive VANILLA.jsonl --base <setup-end tick> --out tape.jsonl
python3 tools/rng_tape.py check tape.jsonl HORIZON.jsonl --base <horizon setup-end tick>
```

`check` is the offline, no-resync comparison: it reports the first segment whose end state the
Horizon dump did not reach (mismatch), sources present on one side only (unavailable), and exits
non-zero unless clean. It is stricter than the replay, which resyncs at every tick boundary.

```sh
python3 tools/rng_tape.py run --binary <state-digest horizon-client> --out OUT
```

`run` records a vanilla dump of a small deterministic scene (tools/state_dump.py's setup plus a
redstone-powered dispenser, so the level random draws; the NoAI chicken still ticks its egg
logic), derives the tape from it, replays it into a Horizon dedicated server, then prints the
replay report and the shared-state diff. It exits non-zero unless the replay is clean and the
dumps diff clean.

## Replay semantics

The replay lives in the state-digest build (`crates/horizon-client/src/game/world/state_digest.rs`).
`rng-tape-load` on the dedicated console (with `HORIZON_RNG_TAPE=<tape>` and
`HORIZON_RNG_TAPE_REPORT=<report>`) takes the current game time as tick 0 and resyncs the level
random and every present entity's own random to their tick-0 taped states — issue it after the
setup while frozen, before stepping, so summoned entities exist. At the end of each later tick
it then, per source:

1. compares the source's state and cached gaussian against the segment's `to`;
2. on a mismatch, records the first divergent draw index (cumulative primitive steps: the first
   missing draw when Horizon drew too few steps this tick, the first extra draw when it drew too
   many; a gaussian-only difference names the cache, an unreachable state a reseed or an untaped
   stream);
3. resyncs the source to the taped `to`, so the next tick starts on vanilla's stream.

Segments for sources Horizon does not hold (absent, or a kind that keeps no own random, such as
a falling block), Horizon sources with no taped segment, and ticking past the tape's last tick
are reported as unavailable (once per source, at its first such tick). The report (rewritten each tick) ends with `result=clean` only when
there are no mismatches and nothing unavailable. Every mismatch is also logged to the console as
`RNG-TAPE-MISMATCH ...`.

Not covered, by construction: non-legacy streams (xoroshiro, worldgen positional, `Math.random`
and `ThreadLocalRandom` draws such as `Level.randValue`); randoms other than the level's and
entities' own (a raid's, a spawner's, …) — they have no taped source; gated `OrderedDraws` lanes,
whose first draw takes the lane's shared state over a restored one; and draws before `rng-tape-load`
or after a source's last taped tick. A source that first appears mid-session is checked by its
end state only (its creation draws are the seed sync's business, docs/parity-workflow.md
"Randoms that repeat").
