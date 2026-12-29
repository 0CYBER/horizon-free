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

Only a durable write can seed the tracker. An encode failure leaves that position's
previous record in place, forgets its reservation, and allows a later write; other
positions in the batch still reach disk.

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

## Converting a world (experimental)

Run this on a copy of a closed 26.4.1 world (if the world has an older `DataVersion` or legacy
root/`DIM-1`/`DIM1` layout, open the copy in Horizon once to upgrade and migrate it first):

```sh
horizon-client --resources /path/to/prepared/26.4.1 convert /path/to/world-copy --into native
horizon-client --resources /path/to/prepared/26.4.1 convert /path/to/world-copy --into anvil
```

Pass `--game-dir DIR` or `--dev-mod PATH` if the world uses mods, or run
`horizon-server [--dir DIR] convert --into native|anvil` for a stopped managed server. `--verify`
is accepted and always active.

The world converter (`convert::convert_world`) holds the world's `session.lock` for the entire
run and writes `.chunk-convert-world` before modifying anything. While `.chunk-convert-world`
exists, Horizon's client, integrated server, dedicated server and offline world tools refuse to
open the world and ask you to re-run the conversion.

- **Anvil -> native:** writes `.chunk-convert-world`, backs up `level.dat` to
  `level.dat.anvil.backup`, writes `level.horizon.dat`, removes `level.dat_old` (so vanilla's
  recovery cannot restore it), atomically replaces `level.dat` with the native guard placeholder,
  converts every dimension under `dimensions/` with `convert_dimension`, then removes
  `.chunk-convert-world`. Vanilla and older Horizon refuse the world from the moment the
  placeholder is in place, before any dimension changes.
- **Native -> Anvil:** writes `.chunk-convert-world`, converts every dimension back to Anvil,
  backs up `level.horizon.dat` to `level.horizon.dat.backup`, atomically restores `level.dat`
  from `level.horizon.dat`, removes `level.horizon.dat`, then removes `.chunk-convert-world`.
  Vanilla and older Horizon refuse the world until every dimension is Anvil.

Existing backups (`level.dat.anvil.backup`, `level.horizon.dat.backup`, and per-dimension
`chunks.anvil.backup` / `chunks.horizon.backup`) are kept and never overwritten. Before starting
another conversion in a direction you have already used, move that direction's metadata backup
and each dimension's matching `chunks.*.backup` directory outside the world. The converter
refuses to start if a backup path it needs is occupied and tells you which path to move. Do not
move backups when resuming an interrupted conversion; re-run the same command to finish it.

When an Anvil End still has `horizon-end-gateways.json`, conversion applies its legacy exits to
the staged chunks just as loading the End would. An exit already in the chunk wins. After verification
the original side file moves into `chunks.anvil.backup` alongside the original regions. A later Anvil
export reads the saved exits from the chunks.

The world converter expects only files inside `region`, `entities`, `poi` and native
store directories, including those inside a conversion backup. It stops before switching
formats if a nested folder could hide another dimension. Inspect the reported path
on the world copy before retrying.

## Converting a dimension

Use the example on a detached dimension copied from a closed world:

```sh
cargo run --release -p horizon-chunk-native --example convert_dimension -- \
  --resources /path/to/prepared/26.4.1 --dimension /path/to/dimension-copy --into native --shape overworld
```

Use `--into anvil` to export back. The example infers the shape from an installed vanilla dimension's
ID. For detached copies or custom IDs, pass `--shape overworld|nether|end` if a vanilla shape fits;
otherwise use `convert::convert_dimension` with the correct `BackendContext`.
This changes neither world metadata nor the dimension's location. Converting a dimension in
place inside an existing world leaves its storage incompatible with that world's metadata, in
either direction. Do not copy the result back into the original world or edit the metadata by
hand. Use the [whole-world converter](#converting-a-world-experimental) to convert a playable
world. For a legacy world with storage at the world root, `DIM-1/` or `DIM1/`, open the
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

A whole-world conversion verifies the output for every dimension before publishing its world
journal or changing `level.dat`. If a Native conversion is interrupted before replacing Anvil's
`level.dat` with the guard, a retry uses the current readable Anvil metadata while no dimension
has switched. The original Anvil metadata backup is kept. If an Anvil export has already
restored a readable `level.dat` and all dimensions are Anvil, a retry leaves that file in place
and finishes cleanup.
