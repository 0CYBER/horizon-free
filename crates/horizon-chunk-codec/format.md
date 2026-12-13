# Native chunk records

`horizon-chunk-codec` is an opt-in codec, not a store. It does not register a backend or change Anvil saves.

| First byte | Record |
| --- | --- |
| `0x20` | Vanilla NBT in one standard zstd frame. |
| `0x22` | Vanilla NBT as a raw LZ4 block with a little-endian `u32` uncompressed length in front. |
| `0x23` | Uncompressed vanilla NBT. |
| `0x40` | Uncompressed native payload. |
| `0x41` | Native payload in the same length-prefixed LZ4 block format as `0x22`. |
| `0x42` | Native payload in one standard zstd frame. |
| `0x21`, `0x43` | Reserved for the prototype's dictionary zstd formats. |

All records end with a little-endian unseeded XXH3-64 checksum of all preceding record bytes,
including the format byte and any LZ4 length prefix. This detects accidental corruption, not tampering.
The decoder verifies it before decompressing or parsing the body. Unknown format bytes are errors.
Anvil's record IDs `1` through `4` are not accepted. Proto chunks, entities, and POI use the NBT path.
The codec returns NBT unchanged to `SaveDir`, which owns data fixes and status dispatch.

The default codec is zstd level 1. The level affects only encoding. The encoder writes the content
size and checksum in the frame; there is no separate size prefix. The decoder limits decompressed
output to 64 MiB. Any compliant zstd decoder can read the frames, independent of the zrip library.

## Native payload version 1

Fixed header, in order. Fixed-width integers are little-endian. Counts and IDs marked varint use
unsigned canonical LEB128, at most five bytes.

| Offset | Field |
| ---: | --- |
| 0 | `u8` version, `1` |
| 1 | `u8` flags, bit 0 means lit, bit 1 means delta, all other bits zero |
| 2 | `i32` chunk X |
| 6 | `i32` chunk Z |
| 10 | `u32` block-state count |
| 14 | `u64` stamp, random and nonzero in a new base; copied from the base in a delta |
| 22 | `u32` offset of the tick lists, relative to the uncompressed payload |
| 26 | `i16` first section Y |
| 28 | `u8` section count |
| 29 | `u64` block-state table hash |
| 37 | `u64` biome ID table hash |
| 45 | `u64` fluid tick ID table hash |

The section range must match the dimension's resident column, including padding outside build height.
Each section, lowest Y first, has a block container then a biome
container in resident wire form: `u8` bit width, varint palette length and IDs, varint word count and `u64`
words. Global containers have zero palette entries. Lit chunks follow each section with its resident light:
`0` and a uniform byte, `1` and 2048 sky bytes plus one block nibble, `2` and 2048 block bytes plus one sky
nibble, or `3` and 4096 combined bytes. Unlit chunks omit light.

A full record lists all sections. A delta starts at offset 53 with `ceil(section count / 8)`
mask bytes. Bit `i % 8` of byte `i / 8` selects resident section `i`, and unused high bits
must be zero. Only selected sections follow, still in ascending Y order. An empty mask is
valid: ticks or rest NBT can change without any section changing. A delta always carries
both complete tick lists and complete rest NBT, replacing those of the base. Use
`read_tag_with_delta` for a pair. It checks the same header fields as the full decoder
and returns the applicable rest NBT without consulting the registry.

After the sections come the block ticks and then the fluid ticks. Each list starts with its varint count.
Each tick has a varint type ID, four `i32`s (absolute X, Y, Z, delay), and an `i8` priority. Then a `u32`
byte length and the vanilla named NBT from `BlockEntityCache::encode_rest_saved` (the same bytes as
`save::encode_rest_saved`). That tag has no heightmaps or tick
lists and an empty `sections` list. It can be read without decoding the sections or opening the ID tables.
Decoding a full chunk requires the current Minecraft `DataVersion` and matching positions in the rest tag.
The NBT `yPos` is the first section in build height, which need not be the first resident section.

The table hashes are unseeded XXH3-64. The block hash uses the prototype's RegistryMap body:
state count, interned string count, strings in first-use order, and rows in state ID order. Strings
are varint byte length plus UTF-8 bytes. Each row gives its interned name ID, property count, and
interned key/value IDs, visiting properties in lexicographic key/value order. All numbers in that
body are varints. Block tick IDs follow `SaveTables`' consecutive runs of block names in the same rows.
Biome and fluid hashes each cover the varint name count and the same length-prefixed UTF-8 names in
numeric ID order. The fluid table includes the empty fluid and both variants of mod fluids. Biome
placeholders for missing datapacks have load-order-dependent IDs and cannot be stored natively;
a backend must retain such a chunk as NBT or refuse the save rather than drop the unknown names.
Any table mismatch is an error. There is no implicit remap.

Encode and decode calls supply the current dimension context, even before the optional save
tables are ready. The codec caches ID-table hashes, and a tracker can reuse a durable base
only with the same ID tables. Block entity revisions are unique across stores in one process;
the codec's tag cache can survive a level reopening without reusing a tag from another store.

## Cumulative deltas and durability

Read one full base and at most one delta. A delta cannot stand alone. After validation of
the frame and header, ignore a delta with a different stamp. A matching delta must also
match the base's coordinates, section layout, lit flag, state count and all three table
hashes. Readers accept an unstamped full record with stamp zero, but cannot apply a delta
to it.

The tracker keeps weak section identities from the last save or load and accumulates
changed bits until it writes a new base. Replacing a section with equal contents still
counts as a change. The limit of eight changed sections leaves room above the measured
1.1–1.9 changes per 24-section chunk in real play. If a delta exceeds 60% of the base's
encoded size, write a fresh base rather than keep paying for a second record read and decode.
A change to the lit flag also forces a full record. Each tracker keeps at most 16,384
positions and evicts confirmed entries before unconfirmed ones. An evicted position needs
a full save unless loaded again first. If an unconfirmed write is evicted, the tracker stops
accepting loads as baselines for absent positions: it can no longer tell which of those
positions has a write outstanding.

Apply writes for a position in preparation order. The backend must serialize a position's
pair reads and tracker updates with its writes; a reader must not install an older pair
after a newer write is confirmed. To encode a batch outside the tracker lock, call
`DeltaCodec::plan` once per position in preparation order. Planning reserves an outstanding
write immediately; `SavePlan::encode` can then run on a worker and returns the same kind of
receipt as `DeltaCodec::encode`. Forget aborted plans and discard their records. Confirm a
prepared write only after it is durable, using
the receipt from the tracker that prepared it. Load into the tracker only from a pair known
to be durable, decoded with `DeltaCodec::codec`. For each position, the pair read,
`DurableLoad::decode` and `finish_load` must not overlap the span from `plan` to
`confirm_durable` or `forget` of a write to that position. If a load overlaps one anyway,
it invalidates the baseline for the next save. A load of an NBT record leaves no baseline
for its position. When a non-native write or a delete of a position is queued, forget the
position at once, before any later `plan` for it. Forget tracking on an unload, failed
write or failed sync. Call `writes_drained`
to let durable loads seed absent positions again only after all outstanding writes for
the tracker, including evicted writes, are durable and none are queued or in flight, for
example after a successful sync with an empty queue. This is not a substitute for confirming
individual receipts.

A stamp detects a stale delta; it does not make a two-key update atomic. For a full replacement, either publish the
base write and delta deletion atomically, or leave the old delta intact until the new base
is durable. Then the backend may delete the old delta before writing another, or leave it
to be overwritten by the next delta. Do not queue a delayed deletion that could remove that next delta.

For example, while replacing durable `B1 + D1` with `B2`, a store that can recover keys
independently must leave `D1` alone until `B2` is durable. Recovery can then see either
`B1 + D1` or `B2` with a stale `D1`. Replacing or deleting `D1` earlier could leave `B1`
without its last synced changes. Every individual record replacement must itself recover
as the old or new record, not a torn record.

Compressed and uncompressed records are capped at 64 MiB, as is embedded NBT. Each tick list is
capped at 1,048,576 entries. NBT uses the saved-file limits of 33,554,432 nodes and depth 512.
