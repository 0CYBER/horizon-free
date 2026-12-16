# Verifying a port

## Contents
- Three levels of proof
- Tests that mean something
- Playing it
- Playing it yourself, without a window
- Review passes
- Compatibility with other builds

## Three levels of proof

| Proof | Is | Shows | Doesn't show |
|---|---|---|---|
| `rule:test_name` | A test of plain Rust | The rule gives the expected answer | That the game ever calls it |
| `host:test_name` | A test that fires the hook on `FakeHost` | The hook reads and writes what it should | That the real game behaves like the fake |
| `played:BUILD ...` | Someone tried it | It works for a player on that build | Cases nobody tried |

A row with only `rule:` proof is `coded`, not `done`: a perfect rule behind a hook that never fires does nothing. Files
without code (a recipe, a model) are `coded` until someone has seen them in the game.

## Tests that mean something

- Take expected values from the row's evidence, never from running the port and copying the output.
- Test the edges: just inside and outside a range, zero, the maximum, an invalid config value, a full inventory.
- Name the test in the row. `check_port.py` looks for it in the source.
- See a new test fail once, by breaking the rule, so you know it can.
- `mod_api::testing::FakeHost` is described in the book's `concepts/testing.md`. It models some services only
  (no mob effects, for example) and panics on the rest. Leave those rows `coded` and put them on the list to play.

## Playing it

Needs the person: their copy of Minecraft, and their consent to run native code. Offer them exact steps, or drive the
game with Horizon's `horizon-ctl` if they agree. Use a throwaway world and game folder.

Always try: the main feature; the feature turned off; save, quit and reload; death and dimension change if state hangs
on the player; a second player or a dedicated server if the mod touches the server. Record it in the row as
`played:<build> <what was seen>`.

## Playing it yourself, without a window

A Horizon build ships `horizon-ctl`, which starts and plays the game from a terminal. Use it whenever the person has
Horizon installed and agrees: the first port made with this skill passed every rule test while the mod did nothing.

1. Use the installed version that matches the pin. Copy its folder to a scratch place and prepare resources there with
   `horizon-prepare --prepare --complete` from the person's own game files; `--help` lists the paths it takes.
2. Isolate the run: scratch folders in `HORIZON_HOME`, `HORIZON_LAUNCHER_HOME`, `XDG_DATA_HOME`, `XDG_CONFIG_HOME`, plus
   `HORIZON_NO_AUDIO=1` and `--game-dir`. Never touch the person's worlds.
3. Put the `.hmod` in `<game-dir>/horizon-mods/` and `mod.<id>:true` in `<game-dir>/horizon-mods.txt`.
4. `horizon-ctl --socket <path> launch --game <client> --offscreen --creative --world T --test-terrain --wait
   --resources <prepared> --game-dir <dir>`. `--offscreen` draws and takes screenshots. `--headless` is lighter, but
   leaves out `[[jar]]` files that only clients need.
5. Set up a bare arena with commands, act with `key`, `mouse` and `click-at`, and read results with `state` and
   `entities`. Targets with `NoAI` and known health turn damage into numbers.
6. Compare with the row's numbers, including the count of ticks between two `state` calls. Then save, quit, reopen.
   Look at a screenshot, and read the log for warnings about your mod's files, or vanilla's that they broke.

When nothing happens, log from the hook with `host.messages().console_log(...)`: `println!` goes nowhere in WebAssembly.

## Review passes

Four separate readings find more than one general one. A fresh agent that sees only `PORT.md` and the port, not your
reasoning, does the first one best.

1. **Fidelity.** For each finished row: does the code do this, and does its proof show that, or something easier? Then backwards: what does the
   code do that no row mentions?
2. **Safety.** Files, network or processes the README doesn't mention; `unsafe`; panics reachable from player input,
   config or data; unbounded loops or allocations; trusting the client on the server; cheat-like features left on by
   default.
3. **Cost.** What runs every tick or frame, and how it grows with players, entities and loaded chunks.
4. **Upkeep.** Native-route use and its reason; invented numbers without a name; duplicated logic; leftovers.

Report findings with file and line. Fix what is wrong. Put what you leave for later in the Debt table of `PORT.md` with
what would go wrong if nobody returns to it.

## Compatibility with other builds

`cargo horizon-mod fits --build <build>` says whether a mod that uses only the API still fits another build. It checks
declarations, not behaviour: after moving the pin, run the tests again and play the main feature. Write only builds you
checked in the Compatibility table. For a frozen base or a fork, that table is the promise to players, so give each base
its own row.
