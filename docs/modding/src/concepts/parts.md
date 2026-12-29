# Parts

Use a part to attach behavior to a specific registry type rather than listen to every event of that
kind. You attach parts once, at startup, in `Hooks::register`. For example, this `BlockPart` gives
`minecraft:stone` a comparator output of 15:

```rust,ignore
use mod_api::{
    AnalogOutputEvent, BlockPart, HasAnalogOutputEvent, Hooks, LevelHost, Registrar,
    RegistrationContext,
};

#[derive(Default)]
struct MyMod;
struct Gauge;

#[mod_api::horizon_part]
impl BlockPart for Gauge {
    fn has_analog_output(&self, _: &dyn LevelHost, event: &mut HasAnalogOutputEvent) {
        event.output = true;
    }
    fn analog_output(&self, _: &dyn LevelHost, event: &mut AnalogOutputEvent) {
        event.output = 15;
    }
}

#[mod_api::horizon_mod]
impl Hooks for MyMod {
    fn register(&self, r: &mut dyn Registrar, _: &RegistrationContext) {
        let stone = r.block_key("minecraft:stone");
        r.block_part(stone, Gauge);
    }
}
```

## Part types

| Trait | Target |
|---|---|
| `BlockPart` | A block type, your own or vanilla's |
| `BlockEntityPart` | A block entity type, with block behavior through `BlockPart` |
| `ItemPart` | An item type, your own or vanilla's |
| `MenuPart` | A mod menu type |
| `FluidPart` | A mod world fluid type |
| `EntityPart` | An entity type, your own or vanilla's; registered through `Registrar::entity_part` on native builds |

- Annotate each part trait implementation with `#[mod_api::horizon_part]`. For scoped hooks, the
  attribute subscribes the part only to the methods you implement.
- `BlockEntityPart` extends `BlockPart`: provide a separate `BlockPart` implementation and annotate
  both implementations.
- Parts implement `Send + Sync + 'static`.
- In `has_analog_output`, answer from the block state alone. In `analog_output`, do not change the
  world. The game clamps the comparator signal to the range 0 to 15.
- `entity_inside` runs on the client for its own player when the part is installed there, so the
  client can predict movement (including `StuckIn`). Use `host.is_client_side()` to skip code that
  requires server attachments or randomness. Block writes, damage, fire, and status effects remain
  server-owned.

## Library-defined Part kinds

A furnace library can ask several add-ons how long a fuel should burn. A capability would give
it the first handler that answers. A library Part kind lets it combine every adjustment, or stop
at any point. The library decides when to ask and what to do with the result.

The library and add-ons use the same trait, key and [Wire layouts](dependencies.md#native-and-wasm-mods-depending-on-each-other).
A native library can call a wasm implementation and a wasm library can call a native implementation.

```rust,ignore
use mod_api::{ItemKey, PartHolder, PartKind, PartScope, PartTarget, Registrar, ServerHost};
use std::ops::ControlFlow;

#[mod_api::extension]
pub trait FuelAdjustment: Send + Sync {
    fn burn_time(&self, host: &mut dyn ServerHost, ticks: u32) -> u32;
}

pub const FUEL: PartKind<dyn FuelAdjustment> =
    PartKind::new("kiln:fuel_adjustment", PartScope::Item);

// The kiln library calls this from Hooks::register.
fn register_kiln(r: &mut dyn Registrar) {
    r.declare_part_kind(&FUEL);
}

// An add-on that depends on kiln attaches a Part from its own Hooks::register.
struct Seasoned;
impl FuelAdjustment for Seasoned {
    fn burn_time(&self, _: &mut dyn ServerHost, ticks: u32) -> u32 {
        ticks.saturating_add(100)
    }
}
fn register_seasoning(r: &mut dyn Registrar) {
    r.attach_part(&FUEL, PartTarget::tag("minecraft:logs"), Seasoned);
}

// The library asks about one item when it starts burning in the kiln.
fn burn_time(host: &mut dyn ServerHost, item: ItemKey, mut ticks: u32) -> u32 {
    FUEL.visit(host, PartHolder::Item(item), |host, adjustment| {
        ticks = adjustment.burn_time(host, ticks);
        if ticks == 0 { ControlFlow::Break(()) } else { ControlFlow::Continue(()) }
    });
    ticks
}
```

Declare the kind once in a namespace your library owns. It must be declared before the add-on
attaches its first Part. The scope and the [extension trait](capabilities/own-capability.md#across-native-and-wasm-mods)
must agree. A different method or Wire layout is a load error. Keep mutable state on the holder.

Use `PartTarget::id` with a namespaced block, block entity type, item, entity type, fluid or menu
id. An unknown id fails world loading. Blocks and items also accept `PartTarget::tag`, without
`#`. The game resolves tags at world open and on data reload. Two explicit attachments of the
same concrete Part to one entry under one kind fail registration. If a tag causes an overlap,
the game warns and uses the same duplicate rules as built-in Parts.

`visit` borrows each enabled implementation for one callback, in mod dispatch order and then
registration order within the mod. It runs on the server. With the library turned off, or when
the holder belongs to a different registry, it visits no Parts.

A visit selects the Parts before the first callback. Reloading tags from a callback cannot
skip or repeat a Part that still applies. A removed Part stops answering calls immediately.
New attachments become visible on the next visit.
