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

## Converting a dimension

Use the example on a detached dimension copied from a closed world:

```sh
cargo run --release -p horizon-chunk-native --example convert_dimension -- \
  --resources /path/to/prepared/26.3 --dimension /path/to/dimension-copy --into native --shape overworld
```

Use `--into anvil` to export back. The example infers the shape from an installed vanilla dimension's
ID. For detached copies or custom IDs, pass `--shape overworld|nether|end` if a vanilla shape fits;
otherwise use `convert::convert_dimension` with the correct `BackendContext`.
This changes neither world metadata nor the dimension's location. Converting a dimension in
place inside an existing world leaves its storage incompatible with that world's metadata, in
either direction. Do not copy the result back into the original world or edit the metadata by
hand. Use the whole-world `convert` command (added in the next part of this stack) to convert a
playable world. For a legacy world with storage at the world root, `DIM-1/` or `DIM1/`, open the
world copy in Horizon once to migrate its layout before using either converter.
If the dimension is inside a world, keep the world's `session.lock` in the copy so the
converter can hold it without writing outside the dimension. Symlinks below the world root are not
supported. If an archive omitted the lock, create an empty
`session.lock` in the closed copy's world root first.

The converter opens native input without repairing it. If the store needs recovery,
open a separate writable copy in Horizon, close it cleanly and convert that copy.
The converter compares the reopened staging output against Horizon's vanilla NBT export,
including a check for missing or extra positions. It applies SaveDir's record fixes before
comparison, including to older proto chunks, which stay NBT. It does not compare raw Anvil
bytes, timestamps, or the original heightmap cache; the export recomputes heightmaps. Light is
recomputable and Horizon relights chunks when needed. A damaged Anvil header, unreadable record,
malformed legacy biome array, or full chunk with unknown palette entries or invalid packed
sections stops the conversion. Normal load/save changes, such as block entity order and removal
of the obsolete full-chunk `CarvingMask`, are allowed. Anvil exports must also match after being
loaded as a game save.
Use `--keep-staging` to retain unfinished output for inspection.
Empty region files are not records and remain in the backup. The native codec checks all
three registry hashes on native full records; NBT-only stores have no numeric IDs to remap.

The verified stage becomes a journal before any source move. The converter or the native
factory finishes that journal on reopen: it syncs the backup moves, installs the output,
then removes the journal. Staging without a journal is ignored. Keep vanilla and older
Horizon builds closed until a converter retry or a journal-aware Horizon open finishes;
those builds do not replay the journal. The old directories stay under `chunks.anvil.backup`
or `chunks.horizon.backup`. A conversion never overwrites an existing backup.
