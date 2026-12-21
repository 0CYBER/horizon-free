# The `fluids.tick` loop

`fluids.tick` is a [published loop](3-loops.md) for the server's scheduled fluid ticks (`ServerLevel.tick`, fluid
phase). It runs only where a world is simulated: a dedicated server, a LAN host, and in single player the game's
built-in server. A client connected to a server never runs it.

Use it when a fluid mod needs to own the full step for a position — reading neighbours, moving volume, writing blocks
and scheduling follow-up ticks — rather than only vetoing vanilla's tick with `fluid_tick` or `allow_fluid_level_change`.

With no `[[native.loop]]` slot installed, the loop runs its default `()` slot, which calls the exact same
`Behaviours::scheduled_step(level, ticks, true)` path as the unmodified game.

## Example

This slot replaces vanilla's fluid tick for water with custom logic and returns `LoopFlow::Skip` so vanilla's
infinite-source and spreading rules do not run for that position. Add the row to your native mod's manifest beside
`[native]`:

```toml
[[native.loop]]
id = "finite_water"
loop = "fluids.tick"
helper = "src/loops/finite_water.rs"
with = "FiniteWater"
priority = 20
```

`src/loops/finite_water.rs`:

```rust,ignore
#[derive(Default)]
pub struct FiniteWater {
    visited: u64,
}

impl FluidTickSlot for FiniteWater {
    fn before(&mut self, tick: &mut FluidTick<'_, '_, '_, '_>) -> LoopFlow {
        if !matches!(
            tick.fluid.kind(),
            horizon_world::fluid::FluidKind::Water
                | horizon_world::fluid::FluidKind::FlowingWater
        ) {
            return LoopFlow::Continue;
        }
        self.visited += 1;
        // Read neighbours and write blocks through `tick.level` (`LevelAccess` / `tick.level.world`),
        // schedule follow-up fluid ticks through `tick.ticks`, or delegate to vanilla with
        // `tick.behaviours.run_fluid_tick(tick.level, tick.ticks, tick.pos)`.
        LoopFlow::Skip
    }
}
```

The helper file sits inside `horizon_client::game::fluid_ticks`, so it sees `FluidTickSlot`, `FluidTick`, `LoopFlow`,
`Game`, `GameLevel`, `Behaviours`, `Ticks`, `BlockPos`, `FluidState`, `LevelAccess` and the rest with no `use` lines.

## The `fluids.tick` slot

The slot trait `FluidTickSlot` has two methods, and both do nothing by default:

- `fn before(&mut self, tick: &mut FluidTick<'_, '_, '_, '_>) -> LoopFlow` runs just before each due fluid tick whose
  block still holds the scheduled fluid;
- `fn after(&mut self, tick: &mut FluidTick<'_, '_, '_, '_>)` runs just after vanilla's fluid tick ran.

The cursor `tick` has:

| Member | What it is |
| --- | --- |
| `behaviours` | `&Behaviours`: the world behaviour table, e.g. `behaviours.run_fluid_tick(level, ticks, pos)` or `behaviours.fluid(state)`. |
| `level` | `&mut GameLevel`: the level being ticked. Implements `LevelAccess`, `LevelHost` and `AttachmentHost`, and exposes `world` (blocks, chunks, block entities and mod attachments). |
| `ticks` | `&mut Ticks`: the level's scheduled block and fluid tick queues, e.g. `ticks.schedule_fluid(...)`. |
| `pos` | `BlockPos`: the position of the due fluid tick. |
| `fluid` | `FluidState`: the fluid state read at `pos` when the tick was dequeued (`kind()`, `amount()`, `falling()`, `is_source()`). |

| `before` returns | Effect |
| --- | --- |
| `LoopFlow::Continue` | Vanilla's fluid tick runs once every other slot also continues and the block at `pos` still holds the same fluid kind. |
| `LoopFlow::Skip` | Vanilla's fluid tick does not run for this tick, it is not deferred, and no `after` runs for it. |
| `LoopFlow::Stop` | This fluid tick and its `after` do not run, and no further due one runs this game tick: the ones left run next tick. If a slot scheduled the same fluid again at the position of one left, only the one left stays. |

## What you can rely on

- Slots are asked in priority order (lower priority first). The first answer other than `LoopFlow::Continue` wins, and
  later slots are not asked about that entry. When vanilla's fluid tick runs and is not deferred by an off mod, `after`
  runs for every slot.
- After `LoopFlow::Continue` from every slot, the loop reads the block at `pos` again (`RECHECK`). If its fluid kind
  changed (for example, water replaced by air or lava), vanilla's fluid tick does not run and no slot's `after` runs.
- Each `Game` owns its slot instance, created with `Default` on the first run and kept between ticks.
- A slot runs on the server, so guests need nothing installed. **Block-state limit:** vanilla block states only carry
  water levels 0 to 8, so finite-volume levels above 8 or per-block volumes have to live in your mod's own block or
  chunk data (for example, attachments on `tick.level.world`).
- A panic in a slot is reported naming your mod and the loop: `in native mod <id>, hook loop fluids.tick, part
  <id>::<Type>`. Subsequent calls on that `Game` run the loop without any mod's slots, starting with the due
  ticks the slot's pass did not reach.

## Mixins on the loop

The loop's entry is `horizon_client::game::fluid_ticks::Game<'_>::tick_scheduled_fluids`. A `HEAD` or `RETURN` mixin
on it runs around the scheduled fluid tick pass. To change a place inside the loop, target its body,
`…::tick_scheduled_fluids_with`. Such a mixin does not apply when the loop runs without slots or after a panic.
