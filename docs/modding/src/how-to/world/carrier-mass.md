# Find the balance point of a moving structure

A server mod can preview a frame's mass, center of mass and inertia before lifting
any blocks. For example, use the center to show a builder where to mount a hoist.
The preview reads the selected cells in one host call on both native and Wasm.
It leaves the blocks in place and makes no promise that they can be assembled.

## Weigh two blocks

Pass the `BlockKey` values for stone and a gold block to this example. The mod
chooses the masses, here 3 kg and 9 kg per cell.

```rust
{{#include ../../../examples/src/carrier_mass.rs:weigh_frame}}
```

Try stone at `[2, 67, 4]` and a gold block at `[6, 65, 7]`. Select those two
positions in either order. The gap between them contributes nothing.

| Field | Result |
| --- | --- |
| `origin` | `[2, 65, 4]`, the minimum corner on each axis |
| `mass` | 12 kg |
| `center` | `[3.5, 1.0, 2.75]` blocks from the origin |
| `inertia` | `[[31.25, 18, -27], [18, 58.25, 13.5], [-27, 13.5, 47]]` kg·block² |

Add the origin to the local center to find the world balance point
`[5.5, 66.0, 6.75]`. The inertia tensor is about the center, with rows and
columns ordered X, Y, Z. Each cell contributes as a uniform unit cube.
The mass follows the block type regardless of shape, properties, waterlogging
or inventory. A selected fluid block needs its own mass entry.

## Handle a refusal

Select 1 to 4,096 distinct non-air positions in at most 64 loaded chunks.
Each position must lie within 127 blocks of the minimum corner on every axis.
Give at most 4,096 block types one finite positive mass each. You can reuse
the selection. Every read checks the current blocks, so if a builder swaps a
block for an unlisted type, the next call returns `CarrierMassError::MissingMass`.

The query works on active and parked server levels. A missing chunk gives
`CarrierMassError::NotLoaded` without loading the chunk. A stale level or a
call without server access gives `CarrierMassError::Unavailable`. Any refusal
discards the whole preview.
