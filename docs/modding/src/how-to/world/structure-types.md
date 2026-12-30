# Structure types

Register a `StructureType` in `Hooks::register` to generate structures named by a data pack's
`"type"` field. For example, a structure JSON with `"type": "mymod:tower"` uses your registered
`mymod:tower` implementation:

```rust,ignore
{{#include ../../../examples/src/worldgen.rs:structure}}
```

Use an ID in your mod's namespace. A duplicate ID, an ID in another mod's namespace, or an empty
name stops startup with a message naming your mod.

## Generating a start

`StructureType::find_generation_point(&self, context: &mut dyn GenerationContext)` returns
`Some(FoundStructure { position, pieces })` for a start, or `None` to skip the chunk. Supply at
least one piece in total, either through the context or as an `Arc<dyn StructurePiece>`.

World generation has no `Host`. Starts run on worker threads, and pieces place per chunk. Your
`StructureType` must be `Send + Sync`, stateless and deterministic: the same seed produces the
same pieces, even when workers generate neighbouring chunks concurrently.

| `GenerationContext` access | Purpose |
|---|---|
| `seed`, `chunk`, `sea_level`, `min_y`, `max_y` | World and chunk coordinates and bounds |
| `random` | `StructureRandom` seeded with vanilla's `setLargeFeatureSeed` for the chunk |
| `base_height`, `base_columns`, `noise_column` | Height and base-column queries |
| `noise_biome`, `column_has_valid_biome` | Opaque biome identities and the structure's valid-biome test |
| `metadata` | Borrowed immutable block metadata |
| `config` | The structure JSON converted to a shared `Arc<Tag>` |

Config conversion runs when definitions load or reload, not per start. Nested JSON nulls are
refused at load. The engine handles structure-set spacing, `biomes` and `terrain_adaptation`.

Both contexts are traits. `StructureRandom` provides `next_int_bound`, `next_long`, `next_float`,
`next_double` and `next_boolean`. These interfaces also support structures in `mod.wasm`.
Wasm worker calls share the dependency group's store lock and use a per-call fuel or epoch
budget; a trap stops the group with a typed refusal.

## Generating from template pools

Use `GenerationContext::assemble_jigsaw` from `find_generation_point` to add a standard jigsaw
layout. It uses the current start random and checks the start biome **before** drawing children.
Return the position it gives you. The engine keeps the assembled pool pieces. List only
additional mod pieces in `FoundStructure::pieces` to place them after the pool pieces.
Returning `None` discards the whole start.

```rust,ignore
let chunk = context.chunk();
let mut settings = mod_api::JigsawSettings::new(
    "mymod:entrances",
    [chunk.x * 16, 0, chunk.z * 16],
    4,
);
settings.project_to = Some(mod_api::HeightmapType::WorldSurfaceWg);
let position = context.assemble_jigsaw(&settings)?;
Some(mod_api::FoundStructure { position, pieces: Vec::new() })
```

For manual layout, `context.template_pool("mymod:rooms")` returns the loaded pool's `fallback`
and its `elements` as `(PoolElement, weight)` pairs in file order. It consumes no random draws.
`context.add_pool_piece(element, position, rotation, waterlogging)` adds one element at an
absolute position with a `StructureRotation`. It returns its bounds or `None` for an invalid placement.
Use `PoolElement::feature("mymod:tree", false)` for a rigid placed feature.

Register a custom `element_type` with `registrar.register_pool_element_type("room", Room)`.
Implement `PoolElementType::decode` to validate the element's full `Compound` and return
the element it delegates to. For example, `PoolElement::wrap(delegate)` wraps a nested
element compound. The wrapped element supplies the connectors, projection, bounds and
placement. Reject invalid fields with `StructureError`. The engine saves the registered
ID and definition with the piece. It calls your decoder again on load, so keep the format
stable and make the result independent of worker order and mutable state. The original
NBT types, including typed arrays, survive saving and loading. You can drop the source
pool without losing saved pieces. Keep their decoder and referenced templates or features
available.

## Placing pieces

Implement `StructurePiece` (`Debug + Send + Sync`) with these methods:

| Method | Contract |
|---|---|
| `bounding_box` | Return the piece's world-space `BoundingBox`. |
| `post_process` | Place blocks and entities through `&mut dyn PieceContext`; return `Result<(), StructureError>`. |
| `add_additional_save_data` | Write your piece's fields into its saved `Compound`. |
| `beardifier` | Optional `Option<PieceBeardifier>`, default `None`: override the terrain box, adjustment and ground-level delta. |

After the start's pieces place, `StructureType::after_place` runs once per chunk with every
piece's current bounding box. Its default implementation does nothing.

Construct an override with `PieceBeardifier::new(bounds, TerrainAdjustment::BeardThin, 2)`.
The bounds are independent of the placement box; the ground is `bounds.min[1] + ground_level_delta`.
The rules are `None`, `Bury`, `BeardThin`, `BeardBox` and `Encapsulate`. An answer with
adjustment `None` disables only that piece. No answer inherits the structure's setting.
An override works even when the structure's `terrain_adaptation` is `"none"`.
Native and wasm pieces are queried once when generated or loaded, and the answer is cached
on the engine piece; terrain generation never calls the mod for it per chunk.

Use `PieceContext` to work within the chunk:

| Method | Behaviour |
|---|---|
| `chunk`, `chunk_box` | Identify the chunk and writable box. |
| `set_block` | Write a `BlockState`; silently skip positions outside the writable box. |
| `block`, `height` | Read blocks and heightmap heights. |
| `state`, `state_with` | Resolve a registered `BlockKey` to an API-owned `BlockState`. |
| `random` | Draw from the piece's `StructureRandom`. |
| `metadata` | Borrow block metadata; `metadata().name(state.block())` returns the canonical name. |
| `solid_render` | Check whether a state renders as a solid block. |
| `entity` | Queue saved entity NBT, including its `id`, `Pos` and other fields. |
| `block_entity` | Place block entity NBT at a position. |
| `place_feature` | Place a named placed feature using this piece's random. A missing feature or an origin outside `chunk_box` returns `Ok(false)`. |

Entities remain in the generating chunk until it joins the world. Keep the `"horizon:finalize"`
byte carried by structure-template entities to request `Mob.finalizeSpawn` with the `STRUCTURE`
reason when the game loads the entity.

Resolve block states once during piece construction or loading. Retain those states for
`post_process` rather than resolving names for every placed block.

## Saving and loading

The engine saves the structure type ID and the fields `BB`, `O` and `GD`, then calls
`add_additional_save_data`. On chunk load, your type's
`load_piece(metadata, tag) -> Result<Arc<dyn StructurePiece>, StructureError>` rebuilds the piece
from that data; the engine does not regenerate it from the seed. Return `StructureError` for
invalid saved block names, properties or piece data. The loader receives the same retained
metadata snapshot that worker contexts borrow.

- Pool pieces use the game's jigsaw loader. Every other mod piece saves with its structure
  type's ID. There is no separate `STRUCTURE_PIECE` registry.
  If your type uses several piece kinds, save a discriminator in `add_additional_save_data` and
  read it in `load_piece`.
- The engine writes `O` as `-1` and `GD` as `0`. Save your own orientation or depth fields if you
  need them; do not interpret these defaults as your piece's orientation or depth.
- Save canonical block names and properties, never process-local ordinals.

Mod pieces participate in start caching, cross-chunk placement, terrain blending through the
beardifier, and `/locate structure`. A data pack structure whose `"type"` has no registered
implementation places nothing.

## Picking a random-spread candidate

Use a `StructureCandidateSelector` when you want to move or omit a placement candidate,
without defining a new structure type. Register it once at startup with
`r.register_structure_candidate_selector("painted", PaintedSelector)`. Registration is native-only,
and does not affect any level until its generator names the selector. A data pack's level stem
opts in by mapping each **structure set** id to a selector id in its `generator`:

```json
{
  "type": "minecraft:overworld",
  "generator": {
    "type": "minecraft:noise",
    "settings": "minecraft:overworld",
    "biome_source": {"type": "minecraft:fixed", "biome": "minecraft:plains"},
    "horizon:structure_candidates": {"minecraft:villages": "mymod:painted"}
  }
}
```

The same field works with a registered generator running the vanilla structure stage. A saved
superflat overworld can set it on its generator too. Unlisted sets retain vanilla placement, as
do levels that omit the field. Unknown ids and non-random-spread sets are configuration errors.

Implement `candidate(&self, cell: &StructureCell<'_>) -> StructureCandidate`. The input includes
the logical side (`Server`), level and generator ids, the resolved set id, world seed, signed
`[cell_x, cell_z]` indices, spacing, separation, spread type and salt. Return:

- `StructureCandidate::Vanilla` to keep the vanilla draw;
- `StructureCandidate::Chunk(pos)` to try an **absolute chunk** instead. On each axis the offset
  from `cell * spacing` must be in `0..spacing - separation`; positions in another cell or in
  the separation margin fall back to the vanilla draw. Cell indices use floor division, not
  truncation toward zero;
- `StructureCandidate::Skip` to leave the cell empty, including for other sets' exclusion checks.

A selected chunk still has to pass the existing frequency, distance, exclusion and biome rules,
and the chosen structure still has to produce a valid start. Saved starts are not rewritten.
The selector has no `Host`. Generation workers, locate, and exclusion checks may ask about a cell
independently and concurrently. Return the same answer for the same inputs; use immutable map
data rather than the current player, UI, or a mutable global registry.
The binding is part of the level's generation snapshot. As with other generator settings,
reopen the world to apply changes to its level stem; `/reload` does not rebuild open generators.

## Naming the start chunks yourself

A structure set's `placement` can name a type of your own when neither `random_spread` nor
`concentric_rings` can say where its structures go, such as one start per dimension in a chosen
biome:

```rust,ignore
registrar.register_structure_placement_type("once", config, Once);
```

```json
{
  "structures": [{ "structure": "mymod:temple", "weight": 1 }],
  "placement": { "type": "mymod:once", "within": 64, "salt": 1234 }
}
```

Implement one of `StructurePlacementType`'s two methods:

- `chunks(&self, set, biomes)` lists every chunk the set may start in. The game asks once per
  dimension and keeps the answer, so it can search the biomes with `biomes.noise_biome(quart)`.
  `/locate` and maps find the structures of a set that lists its chunks. A list holds at most
  4095 chunks (vanilla's limit for concentric rings); a longer one crashes the game, naming the type.
- `is_placement_chunk(&self, set, chunk)` answers one chunk at a time, for a set too large to list
  (`chunks` answers `None`, the default). `/locate` does not find these sets.

`set` has the structure set's id, the world seed, the placement's `salt` and its decoded `config`.
The type only names chunks: `frequency`, `frequency_reduction_method`, `exclusion_zone` and
`locate_offset` work as they do for vanilla's types, and the structure's biome and height checks run
after them. Your code runs on worker threads, so keep no mutable state and give the same answer for
the same inputs. Registration is native-only.
