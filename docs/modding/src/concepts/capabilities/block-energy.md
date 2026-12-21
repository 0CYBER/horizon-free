# Block energy

Use `level.capability(host, &ENERGY, pos, side)` to look up a block's
`EnergyHandler`. Transfer energy inside a transaction with
`move_energy(host, &from, &to, max, tx)`. It returns the amount moved or
[`Overanswered`](answer-limits.md). A partially accepted move is rolled back and
retried with the accepted amount.

`ENERGY` corresponds to NeoForge's `Capabilities.Energy.BLOCK`. An `EnergyHandler`
reports an amount and a capacity, without a resource identity. Its `insert` and
`extract` methods receive a `Transaction` and return the amount transferred.

## Block providers

Register a provider with `r.block_entity_capability(&ENERGY, &battery, …)`, using a
declared or looked-up block entity type key. Alternatively, declare the game's
buffer with `r.block_energy(&block, buffer)`, where `buffer` is a `ModEnergyBuffer`:

- Insertion respects the input sides, remaining capacity and per-insert limit.
- Extraction respects the output sides, stored amount and per-extract limit.
- A side that permits neither operation returns no handler.

## Reusable handlers

| Handler | Behaviour |
| --- | --- |
| `EmptyEnergyHandler` | Holds 0 of 0 and refuses insertion and extraction. |
| `InfiniteEnergyHandler` | Supplies every requested extraction and accepts no insertion. |
| `VoidingEnergyHandler` | Accepts every insertion and stores nothing. |
| `LimitingEnergyHandler::new(inner, max_insert, max_extract)` | Clamps each request before forwarding it in the same transaction. |

To delegate, implement `EnergyHandler` on a struct that holds another handler and
forward its methods. Journal any additional state you change in a transfer so
an aborted transaction restores it.

Energy handlers, including those reached through `Capability`, provide `is_full`
and `comparator_signal`. The signal is 0 for an empty or zero-capacity handler;
otherwise it is `1 + floor(14 * min(amount, capacity) / capacity)`.

## Item energy and component storage

Look up `ITEM_ENERGY` with `place.capability(host, &ITEM_ENERGY)` and register a
provider with `r.item_capability(&ITEM_ENERGY, "mymod:cell", …)`. Vanilla items
have no energy provider. Use `move_energy` for transfers between item and block
handlers.

`ItemComponentEnergy::new(place, component, capacity, max_insert, max_extract)`
stores energy in an integer item component; an absent component reads as 0.
Changes exchange one item at its `ItemPlace`, splitting the changed item from a
larger stack.

For fluids, `ItemComponentFluidTank::new(place, component, capacity)` stores a
single tank in a compound component, such as
`{id: "minecraft:water", amount: 1000, components: {…}}`. It removes the component
when the tank empties. Register it under `ITEM_FLUIDS`.

Both handlers use `ItemComponentHandler` to read a component at a place and
rewrite it through an exchange. You can reuse that component access for your own
resource storage.

## 64-bit energy

`ENERGY_LONG`, `ITEM_ENERGY_LONG` and `ENTITY_ENERGY_LONG` answer a
`LongEnergyHandler`: an `EnergyHandler` whose amount, capacity and transfers are
`u64`, as NeoForge's `getAmountAsLong` and `getCapacityAsLong` read them and Team
Reborn Energy moves them. Register and look them up as you do their 32-bit keys:

```rust,ignore
r.block_entity_capability(&ENERGY_LONG, &battery, |_, _, _, offer| {
    offer.offer(|_, at| Box::new(BigBattery(at)));
});
let found = level.capability(host, &ENERGY_LONG, pos, side);
```

Each 32-bit key and its 64-bit twin answer for each other, so a mod that answers
either key is reached through both:

- A key's own providers and its game provider answer first, in the order of
  [Capabilities](../capabilities.md). Only when none answers does the lookup ask
  the twin's providers and game provider, never the twin's own fallback.
- Through a 64-bit key, a 32-bit handler is wrapped in `WideningEnergyHandler`: it
  reads exactly and moves at most `u32::MAX` per call.
- Through a 32-bit key, a 64-bit handler is wrapped in `ClampingEnergyHandler`: its
  amount and capacity saturate at `u32::MAX`, and each insert and extract is exact for
  an honest handler. A handler that answers more than a `u32::MAX` request has that
  call rolled back and reads as 0; any other over-answer reaches the caller's
  `Overanswered` check.
- The wrapped answer keeps its owning mod, so an `Overanswered` still names it.
- Where neither key answers, both lookups return `None`.

`move_energy` therefore moves out of a 64-bit source into a 32-bit sink, at most
`u32::MAX` per call. Between 64-bit handlers, `move_long_energy(host, &from, &to,
max, tx)` moves more in one call, with the same transaction and
`Overanswered` rules. Registration queries count the twin too:
`r.is_block_capability_registered(&ENERGY, &block)` is true where only
`ENERGY_LONG` is registered, and the reverse.

| Handler | Behaviour |
| --- | --- |
| `InfiniteLongEnergyHandler` | Supplies every requested extraction and accepts no insertion. |
| `VoidingLongEnergyHandler` | Accepts every insertion and stores nothing. |
| `LimitingLongEnergyHandler::new(inner, max_insert, max_extract)` | Clamps each request before forwarding it in the same transaction. |
| `WideningEnergyHandler::new(inner)` | A 32-bit handler as a 64-bit one. |
| `ClampingEnergyHandler::new(inner)` | A 64-bit handler as a 32-bit one. |

A 64-bit handler also provides `is_full` and `comparator_signal`, computed as for
a 32-bit one without overflowing at `u64::MAX`.

The game's `ModEnergyBuffer` stays 32-bit. `ENERGY_LONG` has no game provider of
its own and reaches the buffer widened through `ENERGY`'s answer, so a provider
that overrides the buffer on `ENERGY` ahead of the game is seen through both keys.
The buffer saves its int `energy` as before. A machine that holds more than 2^31
implements `LongEnergyHandler`, registers it on `ENERGY_LONG`, and saves its own
amount (a long), as a `SimpleEnergyHandler`-style handler does.
