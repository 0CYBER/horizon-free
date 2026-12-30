# Redirect gravity at a boundary

Use `entity_gravity` in a mod with `side = "both"` to change acceleration for
individual entities. The server and each matching client run the same rule.
A client playing on a server without matching mods keeps vanilla gravity.

This example turns a downward pull toward negative Z at X = 6. It also
fades gravity from full strength at Y = 212 to zero at Y = 220. Above
that, an entity coasts under its existing velocity and drag.

```rust,ignore
use mod_api::{EntityGravityEvent, Hooks, LoopContext};

#[derive(Default)]
struct Cube;

#[mod_api::horizon_mod]
impl Hooks for Cube {
    fn entity_gravity(&self, _: &dyn LoopContext, event: &mut EntityGravityEvent<'_>) {
        let [x, y, _] = event.position;
        let scale = ((220.0 - y) / 8.0).clamp(0.0, 1.0);
        let [gx, gy, gz] = (*event.gravity).map(|v| v * scale);
        *event.gravity = if x >= 6.0 { [gx, -gz, gy] } else { [gx, gy, gz] };
    }
}
```

`event.gravity` starts at `[0, -g, 0]` in blocks per tick squared. Each
listener receives the previous listener's answer. A nonfinite component or
one outside `-1.0..=1.0` in the final vector discards the whole change and
restores the original acceleration.

| `event.kind` | Initial `g` | When the entity reads `event.position` |
| --- | --- | --- |
| `minecraft:item` | 0.04 | Before moving, except when using water or lava buoyancy |
| `minecraft:falling_block` | 0.04 | Before moving |
| `minecraft:arrow` (including tipped arrows) and `minecraft:spectral_arrow` | 0.05 | After flying and applying drag, while still in flight with physics |
| `minecraft:player` and mobs using ordinary air travel | Effective `minecraft:gravity` after modifiers and Slow Falling | After the move, before friction and drag |

Use the typed `event.entity` handle to distinguish individual entities. Keep
the decision reproducible from the same inputs on both sides, including on
replayed player ticks. The handle's world epoch is local to each side and
can differ between them.

The change lasts one gravity step. Zero gravity, including `NoGravity`,
skips the hook. Living entities use it in ordinary air and ground movement.
Levitation, swimming, gliding, a player's creative flight, spectator and
passenger movement, and mobs' special travel rules keep their own physics.

Gravity changes velocity. Jumping, ground contact, collision axes, fall
distance, navigation, fluid spreading and the camera keep their usual
orientation. A mod that supports a player in midair must still account for
the server's floating check. See [`PlayerRef::hold_up`](server-services-and-players.md)
for server-side support.
