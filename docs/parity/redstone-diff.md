# Redstone machines, one tick at a time

`tools/redstone_diff.py` runs whole redstone machines through the real tick loop in vanilla 26.3 and in
Horizon and compares every block (with its properties) after every tick. The component harnesses
(`test_block_update_parity.py` and the others) call one block's code in a synthetic level; this finds what
only shows in the order things happen across blocks: shape updates against neighbour notices, scheduled
ticks against block events, pistons against the blocks they move.

```
python tools/redstone_diff.py --machines 48 --seed 1 --ticks 40     # hand-built circuits, then random soups
python tools/redstone_diff.py --only soup-s1-7 --keep scratch/rd     # one machine, keep the timelines
python tools/redstone_diff.py --only soup-s1-7 --near 6 1 2 3        # narrow a difference down to a box (DX DY DZ R)
```

## Your own build

`--build FILE` runs one build instead of the built-in machines and prints the first tick and the blocks (world
position and offset in the build) where vanilla and Horizon differ. FILE is a structure (`.nbt` as a structure
block saves it, or a Sponge `.schem`, read by `tools/lra_schem.py`) or a manifest in the shape the real-builds
suite of [#4187](https://github.com/horizon-rust/horizon/issues/4187) proposes:

```json
{
  "build": "and-gate",
  "structure": "and-gate.schem",
  "inputs": [ { "tick": 2, "action": "lever", "pos": [0, 1, 0], "state": "on" },
              { "tick": 9, "action": "button", "pos": [0, 1, 2] },
              { "tick": 20, "action": "command", "command": "setblock 3 0 1 redstone_block" } ],
  "measure_ticks": 60
}
```

```
python tools/redstone_diff.py --build builds/and-gate.json
python tools/redstone_diff.py --build some.schem --floor stone --ticks 100
```

- `structure` is relative to the manifest. Positions are offsets from the structure's minimum corner. An input at
  tick T runs after tick T's snapshot, before tick T+1 is stepped.
  An input at or after the last tick never runs, and the tool says so.
- `lever` and `button` are a player's right-click on that block, with an empty hand, on both sides. The player
  stands in the nearest open spot within reach, with a clear line to the block if there is one, then goes back to
  the camera spot. Vanilla's bench mod runs the click on the server thread (`ServerPlayerGameMode.useItemOn`,
  what the server runs for a click packet once its reach and line-of-sight checks pass; it skips those checks),
  Horizon's is `horizon-ctl interact`. Both wait for the click before the tick is stepped; a vanilla click that
  waits over 10 s stops the run with what it waited on. A click on a button that is still pressed changes
  nothing, on both sides.
- An input's `state` (`on` or `off`) is checked, not applied: a click toggles a lever, so the tool follows each
  lever from its saved state through the clicks before the input and stops, before either game starts, if the
  click would do the opposite. A `command` input can change a lever, so after one the tool no longer predicts:
  each game reports the block its click left, and the run stops if that isn't the `state`.
  A button input can only be `on`. Other fields of an input are reported as not applied.
- `command` runs a command, with `setblock`/`fill`/`clone` coordinates as offsets. Other commands can't hold
  coordinates, relative ones (`~ ~ ~`, `^ ^ ^1`) included (`execute positioned`, `data merge block`,
  `summon`...): the tool refuses them, since they would be world positions or the player's, not the build's.
- The structure is placed with `/setblock`, bottom layer first, with block entities (container contents, a
  comparator's output) as SNBT; air and structure voids are skipped, entities are not placed (the tool says how
  many there were). After the setup the tool checks that vanilla has every block it placed, and stops with the
  ones it doesn't: a setblock that fails would fail on both sides and look identical. A build saved at another
  DataVersion than 26.3's gets a warning; blocks renamed since then are what that check catches. A build too tall
  for y 250 is placed lower.
- `--near` on a build keeps its commands and the clicks on switches that are still placed.
- The rest of #4187's manifest (`environment`, `warmup_ticks`, `outputs`, `compare`) is not applied yet; the tool
  says so. Comparison is every block state in the build's box (plus two blocks), every tick.
- `--floor BLOCK` lays a floor one below the build, for a structure saved without its ground.
- #4187 asks for manifests to be mapped by people who know the build, not by agents: the inputs are what makes a
  run mean something.

Needs what `tools/perf_bench.py` needs: your own client jar, a built `horizon-client` and `horizon-ctl`,
prepared resources. No server and no EULA: vanilla is the client, driven by the bench mod.

## How it works

- A machine is a list of `/setblock` commands plus commands that change it at set ticks. The hand-built ones
  (`DEFAULT`) are an observer line, a slime train, a torch ring, a repeater pulse, a comparator clock, a
  piston bud and single pistons; the diagnostics (`FIXED`) are smaller variants of the same. A *soup* is a
  random cell of redstone components from `--seed` (each soup has its own generator, so `--machines` and
  `--only` do not change what a soup is).
- The world is frozen (`tick freeze`) and stepped one tick at a time (`tick step 1`). Vanilla: the bench mod
  (`RedstoneDiff`, with a mixin on `ServerLevel.tick`) snapshots the box before the first stepped tick and
  after each. Horizon: `horizon-ctl command` and the new `simulation blocks X1 Y1 Z1 X2 Y2 Z2`, which reads
  the **server** world, not the client's replica (the replica lags the server by design, and reading it gave
  false piston differences).
- Eight machines share a game session, 24 blocks apart. The first tick where the two differ is printed with
  the blocks that differ.

## What it found

`/setblock` notified neighbours before the shape updates, vanilla notifies after
([#12235](https://gitlab.com/horizon-rust/horizon/-/merge_requests/12235)). Two of 48 random soups differed; after the
fix 144 soups (seeds 1-3, 40 ticks) are identical.

## Limits

- **Only blocks are compared**, each with its properties and, for a comparator, its output strength
  (`OutputSignal`: the bench mod reads `ComparatorBlockEntity.getOutputSignal`, `simulation blocks` lists
  `signals`), so a comparator left on an old strength shows even where its `powered` state agrees. Both sides record the entities near the machine in the timelines (`--keep`),
  but nothing diffs them: vanilla's come from the server level, Horizon's from `entities`, which is this
  window's view. Items, TNT and falling blocks need a server-side `entities` before they can be compared.
- Random soups mostly find ordering at placement time; long-running clocks need `--ticks` of a few hundred.
- Both games run one machine set at a time, so a run of 48 machines takes about 15 minutes.
