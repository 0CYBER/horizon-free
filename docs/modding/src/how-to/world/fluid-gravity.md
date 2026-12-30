# Redirecting fluid spread

Use `fluid_gravity` on the server to make water fall towards a wall or
ceiling. The example below lets water fall east from X=6 through X=9,
then north starting at X=10. Water at Y=240 or higher skips its tick.
Lava, registered fluids and water west of X=6 keep their usual direction.

```rust,ignore
use mod_api::{Direction, Flow, FluidGravityEvent, FluidTickEvent, Hooks, LevelHost};

#[derive(Default)]
struct Cube;

#[mod_api::horizon_mod]
impl Hooks for Cube {
    fn fluid_gravity(&self, _: &dyn LevelHost, event: &mut FluidGravityEvent<'_>) {
        if event.fluid == "water" && event.pos.x >= 6 {
            *event.down = if event.pos.x < 10 {
                Direction::East
            } else {
                Direction::North
            };
        }
    }

    fn fluid_tick(&self, _: &dyn LevelHost, event: &mut FluidTickEvent<'_>) -> Flow {
        if event.fluid == "water" && event.pos.y >= 240 {
            Flow::Cancel
        } else {
            Flow::Continue
        }
    }
}
```

The server asks once for each scheduled fluid tick that runs. `event.down`
starts at `Direction::Down`. Each listener can read the previous answer
and choose one of the six block faces. `event.fluid` is `"water"`,
`"lava"` or the registered id of a mod fluid. Check `event.dimension` to
limit the effect to one dimension.

The ticking cell uses this direction to update its level, count sources,
look for an opening and spread. The next cell gets its own decision when
it ticks. For example, a source at (9, 64, 7) with air all around it first
flows east into (10, 64, 7). When that water ticks, its source is beside
it and it flows north into (10, 64, 6). Other hooks, including
`block_spread`, still receive world positions.

Cancelling `fluid_tick` skips both the level update and spread, including
the call to `fluid_gravity`. It leaves the water in place and schedules
no new tick. A later neighbour update can schedule another tick.

This hook changes scheduled spreading only. It leaves the rendered
surface, currents, swimming, bucket placement and immediate block
reactions unchanged.
