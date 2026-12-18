# Lesson 9: Capabilities, item storage and transactions

Capability providers expose a block's storage to pipes, machines and hoppers. In this lesson you register an
item storage for one block entity type, move items between two storages, and group the writes in a transaction
that can roll back.

## Register a provider

During registration, obtain the block entity type's key and supply a handler:

```rust,ignore
// In Hooks::register:
let pipe = r.block_entity_type_key("mymod:pipe");
r.block_entity_capability(&ITEMS, &pipe, |_, at| {
    Some(Box::new(PipeItems(at)))
});
```

`PipeItems` is your implementation of `ResourceHandler<ItemResource>`. Its `BlockSide` context holds the level,
the position and the requested side. Return `None` to let another provider answer. This registration is the
counterpart of NeoForge's `RegisterCapabilitiesEvent`. You can register a provider for a vanilla block entity
type too, and for a plain block with `r.block_capability`.

Lookup order: providers registered with `_before_game`, then the game's provider (for `ITEMS`, container slots
exposed by the rules hoppers follow), then the other registered providers. Within each mod-provider group, the
first `Some` wins; handlers are not merged.

## Look a handler up and move items

```rust,ignore
use mod_api::{HostTransaction, ITEMS, ItemResource, LevelRef, ServerHost, move_resources};

fn fill(host: &mut dyn ServerHost, level: LevelRef, from: [i32; 3], to: [i32; 3]) -> Result<(), ()> {
    let Some(source) = level.capability(host, &ITEMS, from, None) else {
        return Ok(());
    };
    let Some(target) = level.capability(host, &ITEMS, to, None) else {
        return Ok(());
    };
    host.transaction(|host, tx| {
        move_resources(host, &source, &target, |_: &ItemResource| true, 8, tx).map_err(|_| ())?;
        Ok(())
    })
}
```

- `level.capability(host, &ITEMS, pos, side)` returns `Option<Capability<dyn ResourceHandler<ItemResource>>>`.
  `side` is `Option<Direction>`; `None` means no particular side.
- `move_resources(host, &from, &to, filter, max, tx)` moves up to `max` matching items, source indices in order,
  each transfer in a nested transaction. Rejected items stay in the source; partial acceptance is retried with
  the accepted amount.
- A handler's `insert` and `extract` take the `&Transaction` and return the amount moved. `capacity` is the
  physical limit for a resource, `is_valid` its acceptance rule.

## Transactions commit or abort

`host.transaction` groups the writes: the closure's `Ok` commits, `Err` aborts.

- Writes apply immediately, so later steps in the transaction see them.
- The game snapshots each storage before its first write; an abort restores what was recorded.
- Only the outermost commit makes the changes final and publishes deferred game-held effects (vanilla
  containers' implicit notifications, drops, block updates).
- A panic unwinding out of the closure aborts its transaction.
- There is no `simulate` parameter: to try an operation without keeping its changes, run it in a transaction and
  return `Err`.

Keep handler state in transaction-managed storage (block entity slots, saved compounds, attachments): a handler
that keeps its own state outside the journal can lose an extracted item on abort.

The complete rules are in [Capabilities](../concepts/capabilities.md) and
[Transactions](../concepts/transactions.md); storage you declare for your own blocks, with rollback built in,
is `r.block_container(&block, ModContainer)` ([Capabilities](../concepts/capabilities.md)).

## Key ideas

- A capability is storage or behaviour another part of the game can ask for; `ITEMS` is the item one.
- Providers answer for a type; the first `Some` wins.
- `host.transaction` makes a group of writes commit or roll back together; handlers journal through it.

## Next

- [Lesson 10: Settings and config files](10-settings.md) — let the player tune the mod.
- [Capabilities](../concepts/capabilities.md) — every capability and provider rule.
- [Transactions](../concepts/transactions.md) — commit, rollback and entity spawns.
