# Lesson 11: Attachments: save data on the world

Use `AttachmentType<T>` to store mod data on a player, an entity, a block entity, a chunk or a level. Declare a
type once, then pass the hook's host and a `Holder` to read or update its value. In this lesson you keep a
counter on the level that survives a save.

## A counter on the level

```rust,ignore
use mod_api::{AttachmentCodec, AttachmentError, AttachmentType, Compound, Holder, Hooks,
    ServerHost, ServerTickEvent, Tag};

#[derive(Default)]
struct Mod;

/// A counter on the level, saved with the world.
static COUNTER: AttachmentType<i32> = AttachmentType {
    namespace: "example",
    name: "counter",
    default: || 0,
    codec: Some(AttachmentCodec {
        encode: |n| Ok([("count".into(), Tag::Int(*n))].into()),
        decode: |data: &Compound| match data.get(&"count".into()) {
            Some(Tag::Int(n)) => Ok(*n),
            _ => Err(AttachmentError::Decode),
        },
    }),
    copy_on_death: false,
    sync: false,
};

#[mod_api::horizon_mod]
impl Hooks for Mod {
    fn server_tick(&self, host: &mut dyn ServerHost, _: &mut ServerTickEvent<'_>) {
        let _ = count(host);
    }
}

fn count(host: &mut dyn ServerHost) -> Result<(), AttachmentError> {
    let old = COUNTER.get(&mut *host, Holder::Level)?;
    COUNTER.set(host, Holder::Level, old + 1)
}
```

Read it field by field:

- `namespace` and `name` form the attachment's key. A key already decoded as another Rust type is a
  `TypeMismatch` error.
- `default` is the value `get` inserts on first access.
- `codec` saves and loads the value. Without one, an unserialized value disappears on unload or restart.
  `encode` turns the value into an NBT compound; `decode` reads it back or returns `AttachmentError::Decode`.
  `set` runs the codec before changing the value.
- `copy_on_death` copies the value to the new body on player respawn (it needs a codec).
- `sync` sends the value to clients that track the holder (it needs a codec; the wire form is the codec's
  compound).

`COUNTER.get(host, Holder::Level)` returns a clone of the stored value, inserting the default on first access;
`set` stores a new one. `has` and `get_existing` read without inserting. Holders are `Holder::Level`,
`Holder::Chunk([x, z])`, `Holder::BlockEntity([x, y, z])`, `Holder::Entity(id)` and `Holder::Player(uuid)`.

Saved values live under `horizon:attachments` in the holder's NBT; level attachments use the dimension's
`data/horizon/attachments.dat` file, not `level.dat`.

## Find holders with a query

`AttachmentQueries` finds loaded holders of a type without scanning every entity: `host.query(&COUNTER)`
returns a snapshot batch whose `iter()` borrows each stored value, and on a server `host.query_mut(&COUNTER)`
rows carry explicit `set` and `remove`. Wrap an all-or-nothing loop in `host.transaction`.

The full rules are in [Attachments](../concepts/attachments.md) and
[Querying holders](../concepts/attachments/querying.md).

## Key ideas

- An attachment is your own typed data on a game object, with an optional codec to save it.
- `get` inserts the default; `set` encodes; `has` reads without inserting.
- `sync` and `copy_on_death` both need a codec.

## Next

- [Lesson 12: Test your mod with FakeHost](12-testing.md) — check this counter without the game.
- [Attachments](../concepts/attachments.md) — persistence, sync and respawn rules.
