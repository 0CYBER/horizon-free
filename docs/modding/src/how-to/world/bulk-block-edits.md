# Typed bulk block edits

Use complete `BlockState` values in `BlockEdit.palette`. Construct them with
`BlockState::of(&host.block_states(), block, constraints)` (or change an existing state
with `with`). `filters` contains owned `StatePredicate` values. `StatePredicate::block`
validates property names and values strictly; `StatePredicate::tag` retains arbitrary
property requirements, including for an empty tag, and rejects duplicate properties.

A predicate requires block identity or tag membership and every supplied property.
Omitted properties are wildcards, never default-state requirements. An unknown or
missing property on a tag member never matches. Sparse, non-Cartesian state tables
are supported: a partial predicate does not need to form a complete state with defaults.

All palette entries, predicates and run indices are prepared before any mutation.
NBT is not representable. At most 65,536 filters are allowed. Unloaded chunks and
out-of-height portions of runs are skipped. Edits preserve strict block-entity behavior,
notify no neighbors and send whole changed chunks.

## Exchange two loaded regions

A server mod can exchange two equal boxes in **different** levels from `server_tick`
or a global `scheduled_task` from `host.schedule_task`. Both calls below work when either or both levels are parked.
They never open a level, request a chunk or activate a parked level.

```rust
use mod_api::{LevelRef, RegionExchangeError, ServerHost};

fn deposit(
    host: &mut dyn ServerHost,
    here: LevelRef,
    storage: LevelRef,
) -> Result<(), RegionExchangeError> {
    let source = [10, 70, 10];
    let slot = [32, 32, 32];
    let size = [4, 6, 4];
    // This mod requires a vacant slot. The exchange itself allows travellers
    // on either side and checks both boxes again before moving anything.
    if storage.region_occupied(host, slot, size)? {
        return Err(RegionExchangeError::Occupied);
    }
    here.exchange_region(host, source, storage, slot, size)
}
```

Each origin is included and `origin + size` is excluded. The query checks physical
overlap, including spectators and unsupported occupants. Only `Ok(false)` means empty.
The answer reserves nothing. An exchange checks both levels in the same server call,
outside any mod transaction. `Err` leaves both regions as they were. A missing column,
unresolved entity load or unregistered tick queue can be retried after it loads.
Wait for a later tick on `Busy`. Reacquire stale handles with `host.level`.

The move includes the block states, supported block entities and their inventories,
pending block and fluid ticks, and eligible entities in both directions. Each tick
keeps its deadline on the shared game clock, its priority and its order among the
moved ticks. Suppressed ticks remain deferred. The exchange issues no neighbour
updates, placements or drops. It preserves live entity IDs and passenger links.
Block entities have new holder identities at their destinations. Look them up again.

- Each box can contain at most 32,768 blocks, span 64 chunk columns and move 1,024
  block entities and 128 entities. The server also bounds work inspecting nearby
  entities, saved data and pending ticks. A crowded level can return `BudgetExceeded`
  even for a small box.
- Eligible travellers include loose items, ordinary boats without chests and healthy
  pigs, cows, sheep and chickens. Every passenger and vehicle must fit completely.
  Players, leads, open containers, moving pistons and unsupported occupants prevent
  the move. A mod listening for dimension travel also prevents moving entities,
  since a veto callback can change the very group under inspection. Inventory blocks such as chests must have a live holder and both halves
  of a double chest must be included. Unsupported block entities refuse the exchange.
- Levels with aliased chunks, parallel region ownership or active inventory provenance
  tracking cannot exchange regions. A pending save, level closure or an in-flight
  tick pass can also prevent the move.

Success changes the live server and marks both regions for saving. The server saves
levels separately. Keep a recovery journal if you need to survive a crash between
writes to different files.

## Read column palettes

`ColumnBlocks.palette` also contains complete `BlockState` values. States of the
same block with different properties have distinct entries. Only distinct numeric
states are converted to API values, not each block in the returned columns.

#### Upgrading saved block entities and entities

Data a mod reads from an older source (a schematic, a structure file, an old world's region) carries the
`DataVersion` it was saved at. `host.upgrade_block_entity_nbt(data_version, nbt)` and
`host.upgrade_entity_nbt(data_version, nbt)` run the game's own datafixes on one such value, the ones the chunk
loader runs on a block entity of a chunk of that version and the entity chunk loader on an entity (its passengers
included), up to the game's `DataVersion`. Both are server-side and pure: they read nothing from the level and change
nothing in it. A block state's saved entry is `host.block_state_nbt(state)`, and back `host.block_state_from_nbt(&nbt)`:
the `{Name, Properties}` compound `upgrade_block_state_nbt` upgrades, and the `{id, properties}` one a chunk palette
holds.

- Data at exactly the game's version comes back unchanged, and so does a block entity whose `id` its version
  doesn't know (as a chunk keeps one) and data the fixes can't read. Version 0 is a valid source.
- The fixes that need a whole chunk don't run: those that look at the blocks around a block entity, and the one that
  removes bed block entities.
- `Err` is an `NbtUpgradeError`, the same on native and wasm mods. Depth counts as the data is encoded: the root
  compound is at 0, and the compound the NBT writer puts around each element of a mixed list is a level of its
  own, so that element sits two levels below its list.
  - Refused before any fix runs, on the data you gave: `NegativeVersion`; `FutureVersion`, a version newer than the
    game's (the fixes only go forward); `TooDeep`, a list or compound 512 levels deep or more, the depth cap of
    every NBT read.
  - Refused after the fixes, on the upgraded data: `UpgradedTooDeep`. The data you gave was within the cap, but a
    fix made it deeper (1.9's `Riding` to `Passengers` doubles a chain's depth) past what any NBT read, the game's
    own included, could take back. Nothing is returned, so split or trim the data at its source.
- There is no size limit and no node cap, as saved data has none: nothing a world the game accepts could carry is
  refused for its size.

## Place a vanilla tree or mushroom

`LevelRef::generate_tree` places a configured feature by its id at a position, with the level's random, as `/place feature`
does: `minecraft:oak`, `minecraft:birch`, `minecraft:huge_red_mushroom` and the other vanilla or data-pack features. It returns
`Ok(false)` when the feature placed nothing, and a `FeatureRefusal` (`Stale`, `Client`, `NotInPlace`, `UnknownFeature`) otherwise.
Server only.

## Place a registry structure

`LevelRef::generate_structure` places a registry structure by its id (`minecraft:village_plains`, `minecraft:shipwreck`) with its
start in the chunk of a position, as `/place structure` does: its pieces, their block entities and loot, and the entities they
carry. It returns `Ok(false)` when the structure found no start there, a chunk of its box is not loaded, or a piece failed, and a
`StructureRefusal` (`Stale`, `Client`, `NotInPlace`, `UnknownStructure`) otherwise. Server only.

## Use an item on a block with no player

`LevelRef::use_item_on_block(host, pos, item, face)` uses any item on a block as a player's right click does (reach, protection,
the block's use, the item's `useOn`, the mods' hooks), by a connectionless actor that exists for the call. It returns
`InteractionResult::Success` when the click was consumed, `Pass` when nothing took the item and `Fail` when it was refused or
the position is unloaded or locked, and a `UseRefusal` (`Stale`, `Client`, `NotInPlace`, `UnknownItem`) otherwise. Nothing is
taken from a stack: the mod that holds the item decides what the use costs. Server only.
