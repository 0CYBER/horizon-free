# Block entity types

Declare a block entity type and its valid blocks during `Hooks::register`, then attach its part:

```rust,ignore
let press = r.block_entity_type("press")
    .blocks(&["press", "mymod:big_press"])
    .build();
r.block_entity_part(&press, Press).expect("native block entity type");
```

The builder qualifies the type ID and each bare block name with the registering mod's namespace, so
`"press"` above is `mymod:press`; the blocks may be declared later in `blocks`. It owns the save ID, wire type
and valid blocks; `block_entity` returns only initial `Compound` data (or none for an empty compound). It is fired
inside the write that creates the entity (`LevelChunk.setBlockState`) and receives the read-only level, a `LevelSide`,
on a server and on a client of one.
Unknown blocks, duplicate types, overlapping membership and attempts to own any `minecraft:` block
other than the opt-in water cauldron are refused at load. Refused native block, item or block entity declarations stop startup, as does unreadable
known-components input; the game does not fall back to vanilla content. An explicitly declared mod
template block uses its declared type; undeclared template blocks retain their vanilla behavior. Adding mod blocks to vanilla types is not supported by this builder.
The hooks about the entity (`block_entity_tick`, `block_entity_event`, `block_entity_update_tag`, `block_entity_collect_components`, `pre_remove_side_effects`,
`on_chunk_unloaded`, `menu_button`, `menu_quick_move`, `menu_quick_move_v2`) find it by that declared type; the others (`block_entity`, `screen`, the
block hooks) by block. The factory is a `BlockEntityPart` method, not a global `Hooks` method.

`r.block_entity_type_key("other:press")` looks up another mod's type, and
`r.block_entity_type_key("minecraft:chest")` looks up a vanilla type. Both return the same opaque
`BlockEntityTypeKey` as the declaration builder: equality and hashing use the shared load-owned
registration slot, not the type's blocks. Bare names use the `minecraft:` namespace. The final
registry resolves requests after all declarations and refuses unknown IDs, naming the requesting mod
and type. `key.id(host)` reads the canonical name for diagnostics; a key retains its identity until
restart. Use a type ID, not a block ID (`minecraft:shulker_box`, not `minecraft:red_shulker_box`). `BlockEntityRef::kind(host)` returns `Option<BlockEntityTypeKey>`.

Lookup keys may answer capabilities for vanilla and native types. `block_entity_part` accepts only
native types and returns `BlockEntityPartError::VanillaType { kind }` immediately for a vanilla key. Native
Parts are expanded after every mod has registered, so a Part can target a type declared later.
To run on a vanilla block entity that is already in the world (a furnace, a hopper, a spawner),
attach the Part to its block instead: `let hopper = r.block_key("minecraft:hopper");
r.block_entity_part_on_block(hopper, Watch);` reaches the block-scoped hooks, such as
`block_entity_tick_post`, once per tick of that block's block entity.

The same registration reaches the client render hooks for vanilla blocks.
See [Before and after a vanilla block entity draws](../../how-to/client/model-drawing.md#before-and-after-a-vanilla-block-entity-draws)
for a chest example and which parts of the model a mod can hide or replace.

To play an animation or sound for nearby players, queue a [block event](../../how-to/world/level-events.md#block-events)
on the server and handle `block_entity_event` on the part registered for the type.

## Part state

A Part that keeps a value on each block entity of its type (a machine's progress, the last
position of a moving head) declares it with `BlockEntityPartState` instead of keeping a side
table. The game owns the values: one per block entity, in its attachment map, saved with the
chunk through the attachment codec and kept by transactions.

```rust,ignore
static PROGRESS: AttachmentType<u32> = AttachmentType {
    namespace: "mymod", name: "press_progress", default: || 0,
    codec: Some(PROGRESS_CODEC), copy_on_death: false, sync: false,
};
impl BlockEntityPartState for Press {
    type Data = u32;
    const DATA: &'static AttachmentType<u32> = &PROGRESS;
}
r.block_entity_part_with_state(&press, Press)?;

// In its tick, where the block entity is out of the world and `block_entity` finds nothing:
let level = host.level(host.dimension()).unwrap();
let entity = host.block_entity_identity(level, event.pos).unwrap();
let done = Press::edit_state(host, entity, |_, progress| {
    *progress += 1;
    *progress >= 200
})?;
```

- `Press::state(host, entity)` and `state_existing` read a snapshot through `&dyn Host` and never
  insert the default. `edit_state` takes `&mut dyn ServerHost` and runs in a nested transaction
  of its own. The closure gets a copy and the host, and no store borrow is held while it runs. The
  result is stored when the closure returns.
- Every call checks the handle first. A handle from another level gives `PartStateError::OtherLevel`.
  A removed, replaced or unloaded block entity gives `Stale`. After a reload the saved value is read
  under the new handle.
- An edit stores nothing, and its transaction aborts with everything the closure wrote, in these
  cases:
  - the closure panics and the panic unwinds (a wasm trap counts the same). A panic that aborts
    the process cannot be rolled back;
  - the value was replaced while the closure ran (`Changed`);
  - the value does not encode.
- An edit of the same block entity and key started inside the closure is refused with `Reentrant`
  and stores nothing. Only that inner edit is refused: the outer edit goes on and commits. An edit
  of another key is allowed.
- An undecodable saved value refuses before the closure runs and keeps its bytes.
- A transaction that aborts puts back the values, the chunk's unsaved mark and any block entity it
  removed, with its attachment map still bound. Handles of block entities made inside it stay
  `Stale`. Removed block entities retire only when the outermost transaction commits. No save runs
  while a value may still be tentative, and a chunk unload waits until no transaction is open.
- A wasm closure that traps ends the call like a native panic that unwinds: nothing is stored and
  the transaction aborts. The runtime then stops calling that module's link group, since the trap
  may have left its own state half-written.
- No size or depth limit of its own applies to a value. A saved value follows the chunk's NBT rules:
  vanilla 26.3 reads region files with `NbtAccounter.unlimitedHeap`, an unbounded byte budget and
  depth 512. The 2 MiB quota of a chunk packet's block entity data is a network limit and does not
  cap saved state.
- Registration refuses a declaration that syncs, copies on death, lies outside the mod's namespaces
  or reuses a key with a different Wire layout. It refuses a type whose Wire form holds a resource
  handle (an erased handler such as `Arc<dyn BlockPart>`) on every target: such a value crosses
  only into one link group and cannot be saved. It also refuses a declaration without a codec from
  a mod the game loaded as wasm, whatever the module says of itself. The refusal names the Part,
  the key, the type and the reason.
- Values without a codec last for the session. Part state is server-side for now. A client reads the
  default, because nothing is sent to it yet.

## Saved data

`block_entity.replace_data(host, data)` replaces its saved payload, clearing omitted fields while retaining
identity and position. Like `merge_data`, it loads transactionally and synchronizes the change; it returns
`Err(BlockEntityError::Stale)` for an invalidated handle, or `Ok(false)` for data the entity cannot
load or an unchanged result.

### Fields the engine keeps

A mod block entity's own compound holds everything except the top-level fields the engine manages
around it (transient menu data slots from `ContainerData` are runtime-only and are never saved):

- `id`, `x`, `y`, `z`: type identity and world coordinates. Stripped from the mod's compound on load,
  ignored in `merge_data` and `replace_data`, omitted from `BlockEntityRef::data`, restored over
  `.transform(...)` output, and written by the engine on chunk save, `/data get block`, and item or
  structure copies.
- `Items`: when a saved `Items` list matches vanilla's byte-indexed slot format (up to 256 slots)
  and round-trips cleanly, the engine decodes it into the entity's item slots (used by a declared
  `ModContainer`) and strips it from the mod's compound; non-empty slots are re-encoded as `Items`
  on save and read, and omitted when all slots are empty. An `Items` field that does not match that
  item-list format stays in the mod's compound untouched.
- `horizon:attachments`: engine-owned attachment storage (including codec-backed
  `BlockEntityPartState`). A valid compound is loaded into the block entity's live attachment map
  on chunk load, and the live attachment map replaces or clears `horizon:attachments` on chunk save.
- `horizon:stack_limit`: per-container stack limit override kept in side metadata when set via
  `container_set_stack_limit` and written on chunk save.
- `CustomName`: plain-text custom name stored in side metadata on load and updated via
  `block_entity_set_name`, `/data`, `merge_data`, or `replace_data`.
- `lock`: container lock item predicate (`LockCode`) stored in side metadata and read or updated
  via `block_entity_lock`, `block_entity_set_lock`, `/data`, `merge_data`, or `replace_data`.
- `components`: explicit block entity data component map stored in side metadata when non-empty and
  carried across item copies. Unlike vanilla block entities, mod block entities do not synthesize an
  empty `components: {}` compound when none is present.
- `keepPacked`: chunk-only save flag omitted from `/data get block`, `BlockEntityRef::data`, and
  item copies.

Three current gaps apply to reads and clears when a loaded payload already contained one of the
side-stored fields:

- `horizon:attachments` is left in the mod's compound at load and live reads do not overlay the live
  attachment map, so `BlockEntityRef::data` and `/data get block` show the `horizon:attachments`
  compound as last loaded rather than live attachment values (chunk saves still write the live
  attachments).
- `CustomName` is left in the mod's compound at load while `block_entity_set_name` updates only the
  side name table. `/data get block` inserts `CustomName` only when absent, so a loaded `CustomName`
  wins over a name set later with `block_entity_set_name`; clearing the name with
  `block_entity_set_name(None)` also leaves a loaded `CustomName` visible in reads and chunk saves.
- `lock` is likewise left in the mod's compound at load while `block_entity_set_lock(None)` clears
  only the side lock metadata, so clearing a lock that was present at load does not remove it from
  the mod's compound (setting a new lock overwrites it in reads).

### State on a vanilla water cauldron

Opt in during `Hooks::register` with
`r.block_entity_type("cauldron_contents").blocks(&["minecraft:water_cauldron"]).build()`.
Attach a `BlockEntityPart` to that type as for a custom block. Only one type may claim that factory;
this does not allow replacing a chest's factory or claiming other vanilla blocks. The cauldron
keeps its vanilla block ID, states, level, and stock interactions. The holder stays across level
changes, is saved in the chunk and is discarded when the block stops being a water cauldron.
A pre-mod save starts with empty payloads; reloading a chunk gives the holders fresh handles.

In a [cauldron interaction](../../how-to/world/cauldron-interactions.md), take the holder with
`host.block_entity(level, input.pos)` and write with `replace_data` or `merge_data`. To keep all the
contents of a filled bottle and its last item type, store `input.held.to_nbt(host)` in a namespaced
compound field. `ItemStack::from_nbt(host, data)` restores the item and its complete component patch;
storing only the potion ID would lose custom effects, names and colors.

Publish just the fields clients should see from `BlockEntityPart::block_entity_update_tag`. Use a
single nested compound (including an explicit empty value when clearing the contents), so updating
it replaces the previous value. A matching client sees the result through
`block_entity_data_received`, `BlockEntityRef::data` or the entity's `nbt` in `block_entity_submit`
(for example, to draw a liquid color). The usual content registry and manifest-side checks still apply.
A vanilla peer permitted by those checks receives the vanilla block and level without the mod holder
or its tag. To implement your own mixes, bottling or rain rules, use the ordinary interaction hooks;
the registration grants storage, not new interaction slots or an override of vanilla dispatch entries.


### Components on the item a block entity drops

`BlockEntityPart::block_entity_collect_components` is vanilla's `BlockEntity.collectImplicitComponents`,
the counterpart of `ItemPart::on_block_placed_by` (placed stack to block entity). Return a compound of
component id to value, and those components go on the stack the block becomes: the drop of a loot
table that copies components from the block entity (`minecraft:copy_components` with
`source: block_entity`, rolled for a block a player breaks or an explosion destroys), and the stack a
creative player gets from Ctrl + pick-block. Your values join the components the entity collects
(`BlockEntity.collectComponents`), over any it stores, as vanilla's implicit components do: the loot
function's `include` and `exclude` lists still filter them, and a loot block predicate's `components`
sees them too. `copy_custom_data` and `copy_name` read the saved data, which they don't change. The block's loot
table must contain that `copy_components` function. Return `None` to add nothing; an entity whose type
has no listener changes nothing.

```rust,ignore
fn block_entity_collect_components(
    &self,
    event: &mut BlockEntityCollectComponentsEvent<'_>,
) -> Option<Compound> {
    let energy = event.entity.nbt.get(&"energy".into())?.clone();
    Some(Compound::from([("mymod:energy".into(), energy)]))
}
```

`/loot ... mine` does not ask yet.

## Transform saved data with a structure

Add an optional `.transform(...)` step to the declaration when the saved payload contains a facing
or relative positions that must turn with a structure. The same declaration works for native and
wasm mods:

```rust,ignore
use mod_api::{Compound, StructureMirror, StructureRotation, StructureTransform, Tag, TransformRefusal};

let press = r.block_entity_type("press")
    .blocks(&["mymod:press"])
    .transform(|data: &Compound, transform: StructureTransform| {
        let facing = match data.get(&"facing".into()) {
            Some(Tag::String(value)) => value.to_string()
                .map_err(|_| TransformRefusal::new("invalid facing text"))?,
            _ => return Err(TransformRefusal::new("missing facing")),
        };
        let mirrored = match (transform.mirror, facing.as_str()) {
            (StructureMirror::LeftRight, "north") => "south",
            (StructureMirror::LeftRight, "south") => "north",
            (StructureMirror::FrontBack, "east") => "west",
            (StructureMirror::FrontBack, "west") => "east",
            (_, facing) => facing,
        };
        let directions = ["north", "east", "south", "west"];
        let index = directions.iter().position(|facing| *facing == mirrored)
            .ok_or_else(|| TransformRefusal::new("unknown facing"))?;
        let turns = match transform.rotation {
            StructureRotation::None => 0,
            StructureRotation::Clockwise90 => 1,
            StructureRotation::Clockwise180 => 2,
            StructureRotation::Counterclockwise90 => 3,
            _ => return Err(TransformRefusal::new("unknown rotation")),
        };
        let mut result = data.clone();
        result.insert("facing".into(), Tag::String(directions[(index + turns) % 4].into()));
        Ok(result)
    })
    .build();
```

The step runs on the authoritative server during structure-template placement and worldgen,
possibly on worldgen worker threads. The block state has already been mirrored and rotated; the
step returns the saved data to store. Mirror applies before rotation. Its only inputs are the data,
rotation and mirror: it gets no `Host` or world access. Determinism is the mod's obligation, not
something the engine enforces; any matching `Send + Sync + 'static` closure is accepted. Avoid
randomness, clocks and mutable external state when calculating the result.

The engine restores the original `id` and any original `x`, `y`, `z` fields over the result, so a
payload transform cannot change the saved entity's identity or original coordinates. With no step,
data is unchanged. A `TransformRefusal` logs the type and position and keeps the original data;
placement succeeds. Invalid output exceeding standard NBT limits (64 MiB, one million nodes,
depth 512), native unwinding panics and wasm traps also keep the original data.

Callbacks are registered at startup and frozen with the block registry snapshot. A data-pack
`/reload` keeps that registry and its existing callbacks; it does not register replacement code.
A newly prepared registry receives its own callback snapshot.
