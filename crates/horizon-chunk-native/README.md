# Native SaveDir backend

The mod host called by `horizon-game` registers `install` for both the client and the
dedicated game, including the SDK executable. The factory gets
the world root and dimension folder separately. The world's `level.horizon.dat` opts all its
dimensions in; the factory requires the `level.dat` guard and refuses Anvil records in a
native dimension or a native store without its world metadata. `HORIZON_NATIVE_CHUNKS=1`
only affects newly created worlds. The guard is gzip NBT: `Data.version` is the int `0`,
`Data.DataVersion` is the game's data version, and `Data.Version` has the strings
`Series: "horizon:native"` and `Name: "Horizon native chunk storage"`. Vanilla refuses the
storage version; pre-switch Horizon refuses the foreign series. There is no `level.dat_old`.
The guard stops older builds from generating terrain, not from writing any files. At
`567aa7ac21`, dedicated startup runs biome setup before the series check. It can write
`session.lock` and, if opted in, the biome layout before refusing the world.

Use offline backups for native worlds. `save-off` does not pause all streaming writes.

The factory keys open stores by canonical dimension path. It waits for the store to finish
closing before releasing the entry. This is process-local; callers still
need the world's usual cross-process session lock.

`scene_replay` reads Anvil region files for remeshing. It does not write to the world.

One writer serializes batches per dimension. Pair reads, including installation of their
delta baseline, are serialized with writes to the same exact position. Unrelated chunk
loads can proceed during encode and sync. Encoding large batches uses a persistent pool.

Every nonempty flush syncs the commit file after the region files. After an unclean
stop, a failed checksum in the last committed flush is reported as damage instead of
silently restoring an older version. This costs one extra sync per nonempty flush.

A replacement base, deletion or NBT record removes the old delta in the same region
index. If a payload in an uncommitted region is torn, recovery uses the previous
index for the whole region, including its deltas. This does not make a batch atomic
across different regions.

Only a durable write can seed the tracker. An encode failure writes nothing, forgets the
batch's reservations and allows a later write.

An I/O or decode failure while reading, or an I/O failure during publication, sync or
maintenance, disables chunk, entity and point-of-interest
saves in every dimension until the world is reopened. Streaming can still generate chunks in
memory, but cannot save replacements. Autosave and world exit also skip level metadata and
player files (`save_game_metadata`, `save_game_if_storage_healthy`), whereas a player's own
logout save (`save_guest`) and other standalone saves outside the store still write.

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
