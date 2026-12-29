# Attachments

Use `AttachmentType<T>` to store mod data on a player, entity, block entity,
chunk or level. Declare a type once, then pass the hook's host and a `Holder`
to read or update its value.

```rust,ignore
use mod_api::{AttachmentCodec, AttachmentError, AttachmentType, Compound, Holder, Tag};

static COUNTER: AttachmentType<i32> = AttachmentType {
    namespace: "example", name: "counter", default: || 0,
    codec: Some(AttachmentCodec {
        encode: |n| Ok([("count".into(), Tag::Int(*n))].into()),
        decode: |data: &Compound| match data.get(&"count".into()) {
            Some(Tag::Int(n)) => Ok(*n), _ => Err(AttachmentError::Decode),
        },
    }),
    copy_on_death: false,
    sync: false,
};
// Inside a server hook, or mixin code, with `host: &mut dyn ServerHost`:
if !COUNTER.has(host, Holder::Chunk([0, 0]))? { /* no counter stored */ }
let old = COUNTER.get(host, Holder::Chunk([0, 0]))?;
COUNTER.set(host, Holder::Chunk([0, 0]), old + 1)?;
Ok::<(), AttachmentError>(())
```

## Reading and writing

Call `get`, `set`, `remove`, `has` and `get_existing` with the host and holder. `T` is
`Clone + Send + Sync + 'static`; `get` returns a clone and inserts the default on
first access. `has` and `get_existing` read without inserting (NeoForge's `hasData`
and `getExistingData`): `has` says whether a value is stored, saved or set, even
before it decodes, and `get_existing` returns `None` instead of the default. Neither
adds anything to the holder's saved data. `set` runs the optional codec before
changing the value, returning an `AttachmentError` if it cannot encode.
Keys are the pair `(namespace, name)`; a key already decoded as another Rust type is
an error. On a server, a missing holder is an error, not a new phantom holder; a client
keeps a copy for any holder it is asked about (see the sync paragraph below).
`AttachmentError` distinguishes `MissingHolder`, `TypeMismatch`, `Decode`, `Encode`,
`InvalidNamespace` (a malformed saved compound), `InvalidCopyPolicy` (death-copy
without a codec) and `InvalidSyncPolicy` (sync without a codec), `HolderBusy` (storage temporarily
unavailable; retry after the pass) and `UnsupportedHolder` (the holder family has
no attachment storage; retrying does not help).
Use the same typed methods in native and wasm mods. `host.attachments()` exposes
the host's `AttachmentStore`. Reading clones the value; copying a holder's data
shares its stored values without cloning them.

`AttachmentHolder` keeps an existing typed handle when a system needs to store a holder
identity: `Entity`, `Player`, `BlockEntity`, `Chunk` or `Level`. It is `Copy`, does not keep
anything loaded, and follows each handle's ordinary stale-world and unload rules. Unlike
the storage-relative `Holder`, it carries the handle's world scope.

## Querying holders

Import `AttachmentQueries` to use `host.query(&TYPE)` on either host side. The
returned batch is a **snapshot** of membership and stored value bindings in the
host's current dimension. Its `iter()` borrows `&T` without cloning values and
lazily decodes saved entries; malformed or incompatible values produce row errors,
not defaults. Later sets, removals and unloads appear only in fresh queries. This
is a residency view: an entity queued for removal can appear until the removal sweep. Captured handles do not keep holders loaded, and stale writes fail.
Interior mutability inside `T` is not deep-frozen by a snapshot.

On a server, import `AttachmentQueriesMut` for `host.query_mut(&TYPE)` (`T: Clone`).
Each borrowed row has `holder()`, `value()`, and explicit `set(host, replacement)` /
`remove(host)` methods. These validate residency against the host's current
dimension and then use the ordinary attachment journal. There is no `&mut T`,
implicit transaction, or commit on drop: wrap a system in `host.transaction` for
all-or-nothing writes. Unload or replacement produces `AttachmentRowError::StaleHolder`.
Rows retain captured values even after successful write-through updates.

Traversal follows dense index order: insertion appends, and removal fills its slot
with the last row. The same ordered mutation history is deterministic, but the
order is neither sorted nor stable across structural changes. Retaining a batch
can make the next live mutation copy row metadata and shared pointers once;
retaining many batches keeps their old bindings alive. Values from an incompatible Rust type domain report `TypeMismatch` rather than
falling back to saved decoding.

## Holders and persistence

Use `Holder::Level`, `Holder::Chunk([x, z])`, `Holder::BlockEntity([x, y, z])`,
`Holder::Entity(id)`, or `Holder::Player(uuid)`. Entity IDs cover every entity in
the level apart from players: mobs, items, experience orbs, projectiles, tridents,
falling blocks, primed TNT, fireworks, boats, minecarts, armor stands, cushions, item
frames, paintings, End crystals, the ender dragon, ominous item spawners and the
server's `OtherEntity` records. An entity keeps its UUID through saves, so its saved
attachments load back with it; an orb saved with a `count` above one loads as several
orbs, and only the first keeps the attachments. Player UUIDs cover online guests and
the acting player. Mutable level
hosts can access their level, loaded chunks and block entities; read-only level hosts
cannot access attachments. Unserialized values disappear on unload or restart. A saved
value is stored under `horizon:attachments`, then the mod namespace and attachment name,
as `{value: <compound>, copy_on_death: 1b, sync: 1b}` (a flag is omitted when false).
Unknown mods' saved entries survive load and save without being decoded. Level
attachments use the dimension's `data/horizon/attachments.dat` SavedData
file, not `level.dat`.

A chunk's saved attachments load when its chunk arrives and go back to disk when it
leaves, so a mod reads and writes chunk attachments in `chunk_load` (each arriving
chunk, `new` when just generated) and level attachments in `level_load` (its
dimension's level opening, before any of its chunks), addressing the holder as
`Holder::Chunk([x, z])` or `Holder::Level`. A level's saved attachments load with
its level.

On the server, `Holder::Level` addresses the host's current level. A runtime level
opened while parked fires `level_load` with `event.dimension` naming that level, so a
write through `Holder::Level` there changes the current level's attachments instead;
see [runtime levels](../how-to/world/runtime-levels.md).

## Synchronization

You cannot supply a holder-aware default, custom copy handler, conditional serialization,
recipient predicate (other than the owner alone, below) or partial synchronization updates. The default is `fn() -> T`;
copying uses the declared policy, and synchronization uses the disk codec rather
than a separate wire codec.

A type with `sync: true` sends its value to Horizon clients when `get` creates the
default, on `set` and `remove`, and on demand with `AttachmentType::sync_data(host,
holder)`; changes made in one tick are sent once, at its end. The recipients are the
players who track the holder: guests who were sent a chunk for a chunk or block entity,
who track an entity for an entity, the player and those tracking them for a player, and
everyone in the level for the level. A client also gets all of a holder's synced values
when it starts seeing it: a chunk sent (with its block entities), a level joined or
re-entered, an entity tracked, and its own player. The wire form is the codec's compound, so `sync` requires
a codec.

For data other players must not receive, such as a quest log or a mana bar, declare an
`OwnerAttachmentType`. Only the player's own client is sent the value: when it changes, and on
joining, respawning and changing dimension. Its methods take the player's UUID.

```rust,ignore
static MANA: OwnerAttachmentType<i32> =
    OwnerAttachmentType::new("example", "mana", || 20, AttachmentCodec { encode, decode })
        .copy_on_death();

MANA.set(host, event.player, 15)?;
```

The value is saved with `owner_sync: 1b`, so a loaded value stays private before its mod reads
it. `MANA.key()` is the same key as a plain `AttachmentType`, for queries and the original player.
If a mod saved a key with `sync: true` before, the old value still goes to everyone until the
new type first reads or writes it. Reading a value never makes it public; only a write through a
type with `sync: true` does.

This hides the value from other players' clients, not from the server's operators, who can read it
with `/data get entity`, nor in the save file. Don't keep secrets such as passwords in it.

Values travel on `horizon:attachment_sync`, an engine declaration in the negotiated
payload table (play, to the client, version 1, optional): only a client whose connection
offered it is sent values, so a vanilla client is sent none. A message is prepared against
the player's current connection epoch and published at the root commit, in order with the
player's other packets; a rolled-back edit sends nothing, and a message prepared before a
reconfiguration never reaches the new one. Its size is bounded by the connection's frame
limits, not by a cap of its own. A message with a namespace or name over 256 UTF-16 code
units, a value that cannot be written, or one past the frame limits is not sent, and the
refusal is logged by name once per connection; the player stays joined. A full outgoing
queue closes that player's connection.

On a client, `Host::attachments` returns a copy of what the server synced, which `get`
decodes; `set` and `remove` change only that copy, which is dropped when the chunk,
entity or player goes. A client keeps no copy for the level hosts (`LevelRandomHost`):
they stay server-only there, though their changes on a server are synced.

## Reacting to changes

Implement `Hooks::attachment_changed` to refresh a cache, animation or other
state when an attachment changes. Only the mod that owns the key's namespace
receives the event. Match both parts of the key, then read the current value
from `event.holder`. Using `get_existing` lets you detect a removal without
creating the default again.

```rust,ignore
fn attachment_changed(&self, host: HostSide<'_>, event: &mut AttachmentChangedEvent<'_>) {
    if (event.namespace, event.name) != (COUNTER.namespace, COUNTER.name) {
        return;
    }
    let value = match host {
        HostSide::Client(host) => COUNTER.get_existing(host, event.holder),
        HostSide::Server(host) => COUNTER.get_existing(host, event.holder),
    };
    if let Ok(count) = value {
        self.update_counter(event.holder, count); // None means removed.
    }
}
```

The server reports sets, default insertions and removals at the next attachment
flush. Several writes to a surviving holder and key in one pass produce one
event with the final state, even for an unsynced type. A failed or rolled-back
write, decoding a saved value and `sync_data` alone produce no server event.
Edits made in this callback still sync without triggering another server event.

The client receives the event after applying the entire sync message. This
includes initial snapshots, resends, and keys a replacement snapshot removes.
Editing the client's local copy produces no event.

## Copying on respawn and conversion

`copy_on_death` requires a codec. Player respawn copies opted-in entries via their
encoded representation, including raw entries of an absent mod; other entries are
removed. A mob's conversion (a villager struck into a witch, a zombie villager cured, a
piglin zombified, a tadpole grown) copies every entry with a codec, raw entries of an absent
mod included, to the new mob through its encoded form, over what its construction set; entries
without a codec stay on the removed mob. A cancelled `living_conversion_pre` copies nothing,
`living_conversion_post` sees the copy, and the copy is not synced on its own (the new mob's
spawn carries its synced entries).

## Reading the original player

`player_clone` supplies `event.original: OriginalPlayerRef` alongside the replacement's
`event.player` UUID. During that hook, `event.original.attachment(host, &COUNTER)` reads
the old value even when `copy_on_death` is false or the type has no codec;
`COUNTER.get(host, Holder::Player(event.player))` reads the replacement's retained value
or fresh default. This works on death and on return from the End, for native and wasm.
The original's `position`, `dimension`, `level`, and `inventory_slot` methods read the
same pre-copy player. Inventory slot numbers are 0–35 for the main inventory,
100–103 for boots through helmet, and -106 for the off hand. Every original read expires
when the hook returns; keeping the handle does not keep the old player alive.
The snapshot retains shared attachment bindings, not a deep freeze of interior mutability.
With no `player_clone` listener, no original snapshot is allocated.
