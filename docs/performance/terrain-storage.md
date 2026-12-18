# Terrain storage: light as rows, block words in a warm tier

What a loaded column costs is mostly its sections' block indices and light. This page records how
both were measured, the encodings compared, what shipped and what it saves on a dedicated server.

## The shape of the data

11,778 fully generated chunks of a long-running survival world (16 random region files of the
overworld), every array checked to read back byte for byte (`tools/terrain_storage_analysis.py`, offline, below):

| Array | Raw | Zstd 1 | Zlib 1 | LZ4 | Rows (direct read) | 4³ bricks | Layers (16×16) † |
|---|---:|---:|---:|---:|---:|---:|---:|
| Light that varies (67,201 layers) | 131.3 MiB | 10.7 (−91.8 %) | 11.3 (−91.4 %) | 15.3 (−88.3 %) | **29.7 (−77.4 %)** | 37.2 (−71.6 %) | 73.2 (−44.2 %) † |
| Block indices (109,265 sections) | 225.5 MiB | 48.5 (−78.5 %) | 51.7 (−77.1 %) | **78.2 (−65.3 %)** | 111.7 (−50.5 %) | | |

† The Layers (16×16) figure predates the `nibbles` buffer-size fix in
`tools/terrain_storage_analysis.py` (the old helper padded each 128-byte layer slice with 3,840
zero nibbles, inflating non-zero uniform layers) and has not been recomputed on the original
world data, so treat it as unverified. It was a rejected option either way — the shipped choices
(rows for light, LZ4 for block words) do not depend on it — and every other column was measured
on whole-section inputs the helper path did not affect.

- Light changes slowly in space: a light layer has 33 distinct 16-block rows on average out of 256.
  Keeping each distinct row once with an index per row (a palette of rows, as a
  `PalettedContainer` keeps block states) gets most of what a general compressor gets, and a read
  stays two loads with nothing to decompress. The rows figure is with 0/1/2/4/8-bit indices and
  allocator size classes, as stored.
- Block indices are already paletted (4 bits for 85 % of sections), so structure-aware forms save
  far less (rows: −50 %; resident bits below vanilla's minimum of 4: −8 %). Only a real compressor
  gets most of it, and a compressed array has to be decoded to be read.
- Both kinds of light vary in only 5 % of the sections that have light per block.
- Decoding one section's block words (Python, call overhead included): Zstd 12.2 µs, LZ4 2.9 µs.
  In the server (release, Rust): LZ4 decodes a section in 1.3–1.8 µs on average and packs one in
  3.4–3.8 µs.

## What reads a column

On a dedicated server, every chunk a player can see is loaded (`PLAYER_LOADING` tickets over the
view distance), but simulation only reaches the chunks within the simulation distance
(`ticket_levels.rs`): random, scheduled and block-entity ticks, entities, fluids, redstone. What
reads a column beyond that is the chunk send (whole sections, once per player that comes into
view), saves, commands, light at the edge of an edit, and the far terrain. At view distance 32 and
simulation distance 10, 3,700 of 4,225 columns a player holds are out of simulation's reach.

## What shipped

**Light, every section: `NibbleRows`** (`horizon-client-render/src/chunk/light_rows.rs`). The kind
of light that varies in a section is kept as distinct rows plus an index (0, 1, 2, 4 or 8 bits), or
as the 256 rows themselves where they are mostly distinct, never more than a `DataLayer`. The form
is canonical, so equal light is stored equal and comparing two sections' light is comparing their
storage. Every reader is the same as before (`Light::get`, `copy_run`, `extend_layer` for the wire
and saves). No tier, no cache, no synchronisation.

**Block words, a warm tier** (`horizon-core/src/paletted/warm.rs`, `horizon-client-render/src/
terrain_tiers.rs`). On a dedicated server, a column no chunk within one of which is `FULL` or
better on the simulation track, for 10 seconds, has its sections' block words packed with LZ4
(only where that saves an eighth or more). The container reads the same through every method:

- a single read finds the word through the bounds check every read already made, so a hot
  container's reads cost nothing more; a warm one decodes once into an 8-entry per-thread cache
  (an `Rc` per copy, no locks) and reads on from there;
- a whole-container read (send, save) decodes at most once per call;
- any write unpacks the container in place for good, keeping its stamp;
- clones share the packed bytes, as they shared the words;
- the sweep packs a section only where no other `Arc` holds it (a worker's snapshot keeps its copy
  as it was), lets the caches that remember sections by `Weak` see a new address, drops the saved
  form the save cache kept, and unpacks a column again when simulation can reach it.

The sweep runs on the server thread within 0.5 ms a tick: a pass over every column for ones to pack
at most every 5 seconds, and a look at the packed ones for any back within reach every second.
`HORIZON_TERRAIN_TIERS=0` turns it off.

## Results

`tools/server_bench.py --servers horizon`, 10 bots, main and this change back to back on one
Blacksmith Testbox (16 vCPU, no GPU; compare the two sides, not the absolute numbers). Columns is the
game's own census of block, light and biome storage when the window ended; RSS is the whole
process, averaged over the window.

| Scenario | Columns MiB | Light MiB | RSS MB | MSPT mean / P95 / P99 | Chunks/s |
|---|---|---|---|---|---|
| Standing, view 32 | 307.7 → 111.2 (−64 %) | 65.7 → 16.7 | 994 → 861 (−13.3 %) | 2.67 → 2.74 / 3.42 → 3.71 / 4.52 → 4.90 | idle |
| Spread over 4,000², walking, view 16 | 707 → 496 (−30 %) | 185 → 40 | 1,962 → 1,784 (−9.1 %) | 26.6 → 27.1 / 34.0 → 34.1 / 38.0 → 38.1 | 98 = 98 |
| Exploring, view 16 | 520 → 402 (−23 %) | 128 → 29 | 1,634 → 1,518 (−7.1 %) | 27.3 → 27.8 / 34.9 → 35.5 / 38.7 → 39.5 | 252 = 252 |
| Building, view 10 (all in reach) | 47.2 → 39.9 | 10.5 → 3.0 | 569 → 558 (−1.9 %) | 2.72 → 2.74 / 3.39 → 3.46 / 4.02 → 4.21 | idle |

- Packed block words are 38 % of their size (LZ4). A decode takes 1.4 to 2.0 µs on average and
  at most 0.7 ms. Reads of packed sections hit the per-thread cache 51 % (standing) to 96 %
  (walking) of the time.
- The sweep costs 0.08 to 0.3 ms a tick on average, and at most 0.8 ms in a tick (2.4 ms once,
  while exploring).
- The RSS saving is less than the census saving: freed words return to the allocator, which
  keeps some of them.
- What tracing showed reads warm columns, and fixed here: every loaded mob's climbing check ran
  every tick, ticking or not. It now runs for mobs within a chunk of entity ticking, the only
  ones a push can reach. The remaining 1,000 to 3,600 decodes a second have not been traced.

## Not done, and why

- **Zstd** packs block words 21 % smaller than LZ4 but decodes about four times slower and is a C
  dependency; LZ4 was already in the tree for region files.
- **Packing light in the warm tier** would take light from 23 % of its layer size (rows) to about
  12 % (LZ4): another ~1 KiB a column, for a decode on every warm light read.
- **Disk-backed cold columns** are what unloading already is: a column out of view is saved and
  dropped. Keeping a loaded column only on disk would change when it counts as loaded.
- **The client** keeps its columns for meshing; light as rows applies there as well (meshing reads
  light through `copy_run`), the warm tier does not. Both want measuring on a machine with a GPU.
