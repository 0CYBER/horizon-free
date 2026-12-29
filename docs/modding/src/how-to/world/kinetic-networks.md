# Connect machines with a shaft

Use the `KINETIC` [capability](../../concepts/capabilities.md) to connect a motor, a shaft
and a machine, even when different mods supply the blocks. Each block provides one node.
The server resolves the signed speed at a node and the stress on its connected network.

## Register the three blocks

Call `register_machines(r)` from `Hooks::register`. This example turns **every** gold block
into a motor, iron block into a shaft and copper block into a load. Use a test world to
try it out and register your own block IDs in a real mod.

```rust
{{#include ../../../examples/src/kinetic.rs:shaft_line}}
```

## Check the load

Place gold, iron and copper in that order going east. In a server hook, call
`mod_api::kinetic_info_at(host, level, pos)` with a `LevelRef` and the copper block's
position. Read `signed_speed_rpm`, `stress_impact` and `stress_capacity` from the result.
Try the changes below in order.

| Change | RPM at the first copper block | Stress used / available |
| --- | ---: | ---: |
| Gold, iron, copper | 16 | 6 / 10 |
| Add another copper block to the east | 0 | 12 / 10 |
| Remove that second load | 16 | 6 / 10 |
| Break the iron shaft | 0 | 6 / 0 |
| Replace the shaft | 16 | 6 / 10 |

A stopped machine returns `Some`. Check `powered`, `over_stressed` and `conflicted`
to tell why it stopped. A position without a provider returns `None`. For a variable
source, implement `KineticHandler::kinetic` to read the speed and capacity.
For a belt, have each end report the other through `kinetic_links` with reciprocal ratios.

## Tick and draw the machine

Each call walks the network. For frequent reads, keep a `KineticGraph` from
`kinetic_graph_at` per network and level. Refresh it when providers change, blocks change
(`block_changed_by`) or chunks [load or unload](machine-menu-data.md#when-its-chunk-unloads).
Use `resolve_at(pos)` to read the graph. Advance your
[machine recipes](../../crafting-recipe-kinds.md) in `BlockEntityPart::block_entity_tick`.

To show the speed on the client, include it in `block_entity_update_tag` and call
`host.block_entity_sync(pos)` when the speed changes. At 16 RPM the shaft turns
4.8 degrees per tick. In `block_entity_submit`, call `mod_api::advance_angle` with the
angle at the start of the tick, the signed RPM and the partial tick.
For many copies of one model, a world render hook can submit
[model instances](../client/model-drawing.md#persistent-groups).
