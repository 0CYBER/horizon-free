# Lesson 6: Parts: behaviour for one object

A moment that belongs to one block, item, block entity, menu or entity type is a method of a **Part**, not a
global hook: the game calls it only for the objects your mod attached the Part to. You attach Parts once, at
start-up, in `Hooks::register`.

## A Part for one block

This mod gives `minecraft:stone` a comparator output of 15:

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

Read it in three parts:

- `#[mod_api::horizon_part]` on `impl BlockPart for Gauge` subscribes the Part to exactly the methods you
  implement. `Gauge` is the Part type; the game makes a value per attached object.
- `Hooks::register` runs once while the game starts. `r.block_key("minecraft:stone")` asks for the block's key
  ([Lesson 8](08-keys.md)), and `r.block_part(stone, Gauge)` attaches the Part to it. Attach to your own blocks
  and to vanilla's.
- The two methods are the moments that belong to that one block. `has_analog_output` answers from the block
  state alone; `analog_output` must not change the world. The game clamps the comparator signal to 0–15.

## Part types

| Trait | Target |
| --- | --- |
| `BlockPart` | A block type, your own or vanilla's |
| `BlockEntityPart` | A block entity type, with block behaviour through `BlockPart` |
| `ItemPart` | An item type, your own or vanilla's |
| `MenuPart` | A mod menu type |
| `FluidPart` | A mod world fluid type |
| `EntityPart` | An entity type; registered through `Registrar::entity_part` on native builds |

- `BlockEntityPart` extends `BlockPart`: provide a separate `BlockPart` implementation and annotate both.
- Parts implement `Send + Sync + 'static`.
- The game calls a Part only for its own objects, in no order; a global hook for the same moment runs before
  Parts, and its cancellation skips them.
- `entity_inside` runs on the client for its own player, so the client can predict movement: use
  `host.is_client_side()` to skip code that needs server attachments or randomness. Block writes, damage, fire
  and status effects stay server-owned.

The full per-type coverage is in [Parts](../concepts/parts.md) and its pages: [block parts](../concepts/parts/block-parts.md),
[item and tag parts](../concepts/parts/item-and-tag-parts.md),
[block entity types](../concepts/parts/block-entity-types.md) and
[entity parts](../concepts/parts/entity-parts-and-mob-goals.md).

## Key ideas

- A Part gives one object behaviour; a global hook reacts to every object of a kind.
- Parts are attached once in `Hooks::register` with `r.<kind>_part(key, Part)`.
- Each Part trait is a set of per-object moments; you implement only the ones you need.

## Next

- [Lesson 7: The manifest: capabilities and dependencies](07-manifest.md) — declare what your mod is and needs.
- [Parts](../concepts/parts.md) — every Part type and rule.
