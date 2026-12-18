# Lesson 8: Registry keys

Mods address registered content — blocks, items, effects, fluids, entity types — through opaque typed keys
(`BlockKey`, `ItemKey`, `EffectKey`, `FluidKey`, …), not strings. In this lesson you learn to request keys at
load, resolve names at run time, and keep them for the hot paths.

## Request keys in `register`

Inside `Hooks::register`, ask for every entry your mod touches, and retain the keys:

```rust,ignore
#[mod_api::horizon_mod]
impl Hooks for MyMod {
    fn register(&self, r: &mut dyn Registrar, _: &RegistrationContext) {
        let stone = r.block_key("minecraft:stone");
        let speed = r.effect_key("minecraft:speed");
        let stick = r.item_key("minecraft:stick");
        // Retain them in your mod or Part and reuse them.
    }
}
```

- A bare registration ID uses `minecraft:`.
- Requests resolve after every mod's content is known, so another mod can supply an entry. Declaration order
  does not matter.
- An unknown request refuses the load with the requesting mod and the canonical ID, even if you never attach the
  key to a Part.
- Keys are opaque `u32` slots for the running mod load, on native and wasm alike. They are not engine numeric
  IDs and not persistent data: persist canonical names and property strings, never key slots.

## Resolve names at run time

A name that only arrives at run time — data, config, a command, a network message — turns into a key with the
host. The lookup reads the completed registry, does not allocate, and works on the client and the server, for
native and wasm mods:

```rust,ignore
fn resolve(host: &dyn mod_api::Host) {
    if let Some(block) = host.block_key("minecraft:stone") {
        let name = block.id(host); // "minecraft:stone"
    }
    if host.block_key("test:missing_block").is_none() {
        // The registry does not hold that name.
    }
}
```

`key.id(host)` gives the owned canonical name back, for diagnostics. It needs a game-backed host. Resolve once
and retain: an `EntityRef`'s type reads as `Option<EntityTypeKey>`, compared against a retained key instead of
a string built per tick.

## Hot paths use keys

`item_burn_time`, `give`, `Stack.item`, `level.block`, menu item models and the other per-tick and per-menu
calls take `ItemKey` or `BlockKey`. Retaining keys avoids formatting identifiers on hot paths. Build lookup
tables at load time with `host.block_keys()`, `host.item_keys()` and the other enumerations, which list every
entry in registration order (vanilla's entries first, then mods').

For a registered block's states, retain `let metadata = host.block_states()` and operate on owned `BlockState`
values: `state.property(&metadata, "facing")`, `state.with(&metadata, "facing", "east")`,
`host.block_state_default(key)`.

## Key ideas

- Keys are typed, opaque, per-load slots; names are for the edges.
- Request keys in `register` with `r.*_key(id)`; resolve run-time names with `host.*_key(name)`.
- Retain keys once and reuse them on the hot paths.

## Next

- [Lesson 9: Capabilities, item storage and transactions](09-storage.md) — keys in a working machine.
- [Registry keys](../concepts/registry-keys.md) — block states, tags, recipe lookup and every rule.
