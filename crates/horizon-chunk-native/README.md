# Native SaveDir backend

`install` registers the factory; nothing registers it yet. `NewWorlds::Anvil` opens only
dimensions that already have `chunks.horizon/`. `NewWorlds::Native` also creates that
directory when none of the three Anvil folders contains `.mca` files. A mixed dimension
is an error. The factory keys open stores by canonical dimension path. It waits for the
store to finish closing before releasing the entry. This is process-local; callers still
need the world's usual cross-process session lock.

One writer serializes batches per dimension. Pair reads, including installation of their
delta baseline, are serialized with writes to the same exact position. Unrelated chunk
loads can proceed during encode and sync. Encoding large batches uses a persistent pool.

A replacement base, deletion or NBT record is synced before removing its old delta. After
an interruption between commits, a native base ignores the old stamp; deletion and NBT
reads ignore the part key entirely. A replacement native base also syncs removal of the
obsolete delta before acknowledging the write. For deletion and NBT, cleanup rides on the
next batch's sync. If that batch
writes a new delta at the same position, the delta wins; if it replaces the base again,
cleanup waits. After a reopen, the next base write to that position queues cleanup again.
Only a durable write can seed the tracker. A store write, sync or maintenance error clears
the tracker and stops all further backend operations until the last SaveDir closes and
the store is reopened. An encode failure writes nothing, forgets the batch's reservations
and allows a later write.

Each successful batch runs a maintenance pass with a 1 MiB relocation budget, plus at
most one record beyond that budget. A maintenance failure does not invalidate a batch
already synced. Pending relocations sync with the next batch or on a best-effort
store close, unless the store flushes earlier to stay within its open-file limit. The
allocator keeps their old extents reserved until the flush. A later pass can truncate
the released tail. Only touched regions are maintained. Region listings
read the live sector index without waiting for the backend writer and exclude delta,
entity and POI keys. A listing is not a durable snapshot: it can include a record whose
batch has not synced yet, or miss one being written. `SavedOldWorld` caches the old-chunk
bits it builds from a listing; no save path adds old records at absent positions today,
so a future import into a live folder has to invalidate that cache.
