# Capabilities

Use capability providers to expose a block's storage to pipes, machines and hoppers. Register a
provider for a block entity type, including a vanilla type, or for a block with or without a block entity.
For example, during registration, obtain `pipe` from your declaration builder or
`r.block_entity_type_key("mymod:pipe")`, then supply your handler:

```rust,ignore
r.block_entity_capability(&ITEMS, &pipe, |_, at| {
    Some(Box::new(PipeItems(at)))
});
```

Here, `PipeItems` is your implementation of `ResourceHandler<ItemResource>`. Its `BlockSide` context
contains the level, position and requested side. Return `None` to let another provider answer.
This registration corresponds to NeoForge's `RegisterCapabilitiesEvent`.
For blocks that transmit rotation, see [Connect machines with a shaft](../how-to/world/kinetic-networks.md).

## Register and look up providers

| Operation | Behaviour |
|---|---|
| `r.block_entity_capability(&ITEMS, &kind, provider)` | The provider receives `&mut dyn ServerHost` and `BlockSide`. |
| `r.block_capability(&ITEMS, &block, provider)` | The provider also receives the `BlockState` and `Option<BlockEntityRef>` at the position. Obtain `block` with `r.block_key("mymod:void_bin")`. |
| `r.block_entity_capability_before_game(...)` / `r.block_capability_before_game(...)` | Register a provider ahead of the game's provider. |
| `r.block_entity_capability_offer(...)` / `r.block_capability_offer(...)`, each also with `_before_game` | The provider looks at a read-only `LevelHost` and answers with `offer.offer(...)`. Only these also count for `LevelHost::has_item_capability`, which can't ask a provider that needs the `ServerHost`. |
| `level.capability(host, &ITEMS, pos, side)` | Look up a handler on a `LevelRef`; `side` is `Option<Direction>`, with `None` meaning no particular side. The result is `Option<Capability<dyn ResourceHandler<ItemResource>>>`. |
| `r.is_block_capability_registered(&KEY, &block)` | Whether any game or mod provider registered so far covers this block type. |
| `r.is_entity_capability_registered(&KEY, &entity_type)` | The same type-coverage query for an `EntityTypeKey`, obtained with `r.entity_type_key("minecraft:pig")`. |
| `r.is_item_capability_registered(&KEY, &item)` | The same query for an `ItemKey`, obtained with `r.item_key("minecraft:stick")`. |
| `ITEM_ENERGY.covers(host, item)` | After startup, on either side and with a read-only `Host`: whether an enabled mod's provider, or the game's own by item type, answers the item capability for this item type. A menu slot rule (`menu_slot_rules`) uses it on the client, where no place or transaction exists; a provider may still give nothing for one stack. An item energy key counts its 32-bit or 64-bit twin's providers too. |

A block provider can expose a trash can that voids items or forward a multiblock port to its controller.
A block with a block entity can have both kinds of provider.

Lookup uses this order:

1. Providers registered with `_before_game`.
2. The game's provider: for `ITEMS`, container slots exposed by side using the rules hoppers follow,
   including slots declared with `r.block_container(&block, container)` (`ModContainer`),
   a decorated pot's saved one-slot stack, and a composter's state-backed ports.
   An ender chest block has no slots: its items belong to the player who opens it.
3. Other registered providers.
4. For an energy key only, its 32-bit or 64-bit twin's providers and game provider, adapted
   ([64-bit energy](capabilities/block-energy.md#64-bit-energy)).

Within each mod-provider group, block and block entity type providers form one list in registration
order. The first `Some` wins; handlers are not merged. Use `_before_game` when you need priority over
the game's handler, but do not assume precedence over another mod at the same priority.
Disabled mods' providers are skipped. A stale level handle or a level that is not in place returns
`None` without asking providers.

Registration queries see the game's coverage, earlier mods in registration order, and providers already
added by the current mod; they do not see later registrations. For example, `ITEMS` covers
`minecraft:chest` without a mod provider. Use these queries to add a fallback only when no provider
covers the type. This is type coverage, not a promise that a lookup at a particular position, side,
entity or item place will return a handler. An energy key's coverage includes its 32-bit or 64-bit
twin's, which its lookup falls back to.
Declarations made in a later phase, such as `register_cauldron_fluid_content` after registry resolution,
are not visible yet; these queries never run future registration callbacks.
The same registrar owns default storage declarations: `block_container(&block, ModContainer)`,
`block_fluids(&block, ModFluidTanks)`, `block_energy(&block, ModEnergyBuffer)` and
`item_container(&item, provider)`. Their declarations supply both the game's runtime handlers and
registration-time coverage; the item provider's dynamic slot callback is never invoked by a coverage query.
The three block-storage declarations accept mod blocks only, not `minecraft` blocks; use
`block_capability` to expose storage on a vanilla block. The first enabled declaration for a block
type supplies its default storage. Item-container declarations may target vanilla items too, and
their callbacks run in registration order until one returns `Some`.
Each block-storage declaration's faces (`faces`, or energy's `insert_faces` and `extract_faces`) are
fixed to the world unless a direction-valued state property of the block is named for them:
`r.block_container_facing(&block, "facing")` for its item slots, `r.block_energy_facing(&block, "facing")` for its
energy and `facing` in `ModFluidTanks` for its tanks. Each storage has its own, so slots can turn while energy stays
fixed. Name it after the declaration; it counts only while that one supplies the block's storage. The property can be any (`facing`, `horizontal_facing`, a mod's own). Then the faces are written for the block facing north
and each state reads them turned as a blockstate turns a north-facing model: `east`, `south` and `west`
by `y` 90, 180 and 270, `up` by `x` 270 and `down` by `x` 90, as vanilla's observer. A machine whose
input is on its front and output on its back declares them on north and south once. A block whose
states don't all give a direction for that property keeps the declaration with its faces fixed to the
world, with a warning, so its stored contents are handled as any declared block's are.
A declared container's stacks scatter when its block entity goes, as a vanilla container's do
(`Containers.dropContents`). `block_container_keeps_contents(&block)` keeps them instead, as a Java
block entity that isn't a `Container` keeps its own (Mekanism's machines carry theirs in their item):
the mod puts them in its drop from the entity's saved `Items` in `block_drops`, and a removal that
drops nothing (a command, a replacing write) loses them, as in vanilla. It applies while its mod is on.
So does a block entity that removes or replaces its own block during its own `block_entity_tick`: it is
out of the level for that call, so a mod that wants the stacks kept takes them out in the tick itself.

One capability supports at most 65,535 providers per block or block entity type. The next registration
is refused at load with a message naming the mod, capability and target and stating that the target
already has the most providers it may have.

Declare your own capability with `CapabilityKey::new("mymod:chemicals")`. Only registered providers
answer it; it has no game-provided handler. A `Capability` wraps the handler and identifies its
provider through `owner()`.

## Proxy metadata

Block capabilities are non-proxyable by default, except the game's built-in transfer
capabilities. `horizon:items`, `horizon:fluids`, `horizon:energy`, `horizon:energy_long` and
`horizon:storage` arrive marked proxyable, matching NeoForge's default for its standard transfer
capabilities. The game's default `horizon:storage` handler is the by-kind adapter over
`horizon:items`, and `horizon:energy_long` adapts `horizon:energy` as a fallback when its own
providers do not answer, so both pairs are marked together. A mod can still provide `horizon:storage`
directly, including where no `horizon:items` provider exists, and each energy key can answer through
its own provider, so neither pair is guaranteed to reach the same access. `horizon:kinetic` stays unmarked: forwarding a kinetic query joins a
rotation network whose speed, stress and direction belong to the component the query lands on, so
that mark is left to the mod that defines the network. The defining mod of any other capability
can call `r.set_capability_proxyable(&KEY, true)` to declare that requests can safely be forwarded
to other blocks, or explicitly mark `false` when forwarding is unsafe. Repeating the same explicit
value, including from another mod, is allowed; an opposite explicit value refuses registration
rather than letting the last writer win. That includes a mod marking a built-in transfer
capability `false` after the game has seeded `true`: a mod that loaded before the seeding with a
single `set_capability_proxyable(&ITEMS, false)` now fails registration, and removing that explicit
`false` mark is the migration. Merely reading the default `false` does not explicitly mark it.

During registration, `r.block_capability_names()` and `r.block_capability_proxyable(name)` expose
the capabilities discovered so far. After publication, use `block_capability_names(host)`,
`block_capability_proxyable(host, name)` and `block_capability_proxyable_names(host)`; the last
returns precisely the known names whose proxyability reads `true`. These owned snapshots use the
same published metadata on native and wasm. Proxyability is metadata for forwarding mods, not a
change to provider lookup order or a guarantee that a provider will answer.

These rules follow NeoForge 26.3's
[`BlockCapability`](https://aldak0.ru/javadoc/26.3.x/net/neoforged/neoforge/capabilities/BlockCapability.html)
and [`RegisterCapabilitiesEvent`](https://aldak0.ru/javadoc/26.3.x/net/neoforged/neoforge/capabilities/RegisterCapabilitiesEvent.html).

## Read and move items

`ITEMS` handlers implement `ResourceHandler<ItemResource>`, corresponding to NeoForge 26.3's
`ResourceHandler<ItemResource>`. An `ItemResource` identifies an item and its components without a count.
Each method receives the host; the handler holds no borrow of the game.

| Method | Meaning |
|---|---|
| `size` | Number of indices, numbered from 0. |
| `resource` | Resource at an index, or `None`. |
| `amount` | Amount held at an index. |
| `capacity` | `u32` limit for a specified resource, independent of the index's current contents. This is neither free space nor permission to insert. |
| `is_valid` | Whether the resource is allowed at an index. The default checks for nonzero capacity; override it for separate acceptance rules and enforce those rules in `insert`. |
| `insert` / `extract` | Insert or extract up to the requested amount at an index, using a `&Transaction`; return the amount moved. Insertion can refuse even with nonzero capacity. |

Keep handler state in transaction-managed storage such as block entity slots, saved compounds or
attachments. Your handler can look up and call a neighbour's capability through the host.

Use `move_resources(host, &from, &to, filter, max, tx)` to transfer matching resources, up to `max`,
from source indices in order into any destination index that accepts them. Each transfer uses a nested
transaction: rejected items stay in the source, and partial acceptance is retried with the accepted
amount. The result is `Result<u32, Overanswered>`. If a handler reports more than requested, its transfer
is undone and `Overanswered` identifies the provider in `owner`. Propagate the error from your
`host.transaction` closure to abort the whole operation.

There is no `simulate` parameter. To try an operation without keeping its changes, run it in a
transaction and return `Err` to abort. See [Transactions](transactions.md).

### Hopper and dropper attempts

Vanilla containers, composter-provided containers and container entities keep their direct
automation paths even if a mod also exposes storage. Only blocks without a vanilla container
use the storage attempt path, identically for native and portable handlers.

- A pull skips only a fully stacked hopper. It visits every nonempty index of the source's
  bottom-face storage in order, extracts one in a fresh transaction, then chooses the first
  receptive hopper slot (empty or matching item and components with room). An empty lower
  index wins over a matching later stack. It commits success; otherwise it aborts and continues.
- A push skips only storage whose slots are all at capacity. One root transaction covers the
  hopper slots in order: snapshot and remove one, ask the destination's indexless insertion,
  restore a refused source slot by direct write, and continue. Commit the first success or
  abort all refusals. The destination face is opposite the hopper's facing.
- A dropper inserts one in one transaction and always commits the attempt, including refusal.
  An accepted item is removed from the source before root-commit callbacks run, so a writable
  destination callback cannot move the same source item a second time.
- Hopper ticks push before pulling; a push can make room for a pull in the same tick. A push
  makes no decrement/commit changed mark. A pull marks after writing its hopper slot, before
  commit. The single final mark and eight-tick cooldown happen only after an actual move.
- A failed block-hopper pull does not try item entities. A hopper minecart still tries item
  entities after failure and has no block-hopper transfer cooldown.

Notifications your extract/insert issues happen immediately and survive abort. Silent mod
storage writes/restores do not manufacture notifications; game-held vanilla containers alone
retain implicit root-commit coalescing. Keep storage in the transaction journal: a handler that
ignores it can lose an extracted item on abort. The hopper does not guard or repair that loss.

The ignored `horizon-client` library tests under
`game::machines::native_items::storage_attempt_tests::` exercise real ticks and Parts storage,
including literal attempt/commit/abort/restore/mark traces, cooldowns, comparator scheduling,
direct vanilla/saved-pot paths, writable notification callbacks and the minecart fallback. They require prepared `HORIZON_TEST_RESOURCES`
and scratch homes/cwd.
The comparator regression uses a supported comparator in a forced, lit chunk with its 3x3
neighbours loaded. It drives the real scheduler before each hopper tick, retaining literal
comparator executions on game ticks 3 and 5 rather than manually firing those ticks.

`game::machines::native_items::storage_attempt_wasm_tests::compiled_guest_storage_notifies_reentrantly_before_actual_hopper_abort`
loads the repository's compiled `wasm-fixture` package and matching shared standard library
(`HORIZON_WASM_FIXTURE`, `HORIZON_WASM_STD`). Its pull and push cases invoke real guest storage,
reenter that same active guest through `contents_changed`, and retain the callback observations
across actual Game transaction aborts.

Decorated pots need no block entity in generic discovery. Their `ITEMS` handler is one slot on
every side, including top and bottom, matching hopper insertion. A pot with pending loot
answers nothing until that loot is unpacked, the same gate hoppers and comparators use.
Inserts fill an empty pot up to one stack, merge matching items, and refuse a full or
mismatched pot with the remainder returned. Writes journal the saved stack, so an aborted
transaction restores the pot exactly. A pot replaced through `LevelRef::set_block` stays replaced
after an abort, and its old stack does not return. Pots refuse `set_max_stack_size`.

Composters need no block entity. Their top and unsided `ITEMS` ports each expose one empty input
slot: below level seven, each insertion consumes **one** compostable item, even when offered a
stack, and evaluates the same vanilla layers provider and random draw algorithm as hopper insertion.
Their bottom port exposes one bone meal only at level eight; extraction empties the composter.
Horizontal faces have no game-provided handler. Retained handlers recheck the current level.
State changes are visible inside the transaction, but fill feedback, game events, maturation
scheduling and outward block updates wait for the outermost commit. Aborting restores the
level without those effects. The capability also journals its composter-local random stream,
so an aborted transfer attempt and its retry have the same chance outcome, without rewinding
unrelated world randomness. This ownership follows NeoForge's public
[`TransactionalRandom` contract](https://aldak0.ru/javadoc/26.3.x/net/neoforged/neoforge/transfer/item/TransactionalRandom.html).
Horizon initializes each position's stream once by copying the current level random state;
capability composting then neither advances nor rewinds the ordinary level stream. This
initialization is Horizon's mapping, not a claim about NeoForge's unspecified initial seed.
Cached streams retire with their chunk or world epoch. Direct hand, villager and vanilla
container paths keep their existing level-random behavior.

Maturation still takes twenty server ticks after committing level seven. These ports have a
fixed one-item limit and refuse `set_max_stack_size`.

Look up a neighbour once per tick and reuse the `Capability` for that tick's moves. Look it up again
on the next tick because the block entity may have been removed. Reusing a lookup also avoids repeated
sandbox crossings for wasm mods.
