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
| 1 | `u8` flags, bit 0 means lit, all other bits zero |
| 2 | `i32` chunk X |
| 6 | `i32` chunk Z |
| 10 | `u32` block-state count |
| 14 | `u64` stamp, reserved for future deltas; written as zero |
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

Compressed and uncompressed records are capped at 64 MiB, each tick list at 1,048,576 entries,
and NBT at 1,048,576 nodes and depth 128.
