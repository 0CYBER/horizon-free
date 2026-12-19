# Multiblock patterns

`mod_api::Pattern` validates 3D multiblock shapes against read-only block lookups without loading chunks or mutating the world. It works identically in native and WebAssembly mods.

## Defining a pattern

A pattern is built from bottom-to-top layers (`+Y`) of north-to-south rows (`+Z`), where each character runs west-to-east (`+X`). A `Legend` maps every character to a `CellMatcher` and an optional role name (such as `"controller"` or `"hatch"`):

- `CellMatcher::Any` — matches any readable block at that cell.
- `CellMatcher::Air` — matches air (`minecraft:air`, `minecraft:cave_air`, or `minecraft:void_air`).
- `CellMatcher::Block(BlockKey)` — matches any state of that block.
- `CellMatcher::State(BlockState)` — matches one exact block state.
- `CellMatcher::Tag(String)` — matches any block in a merged block tag (with or without a leading `#`).

`Pattern::new` validates the shape up front and returns a `PatternError` if the pattern is empty (`Empty`), has mismatched layer/row lengths (`UnevenLayer`, `UnevenRow`), references a character missing from the legend (`UnknownSymbol`), or exceeds `i32` bounds (`TooLarge`).

## Matching against a level or test world

Call `Pattern::matches_level(level, host, origin, placement)` in game hooks to validate directly against a `LevelRef` and `Host`, or `Pattern::matches(&world, origin, placement)` against a custom `PatternWorld` (such as an in-memory map in unit tests).

`PatternPlacement` pairs a `StructureRotation` with a `mirrored: bool` flag, turning and mirroring local coordinates about the origin `[0, 0, 0]`. Use `PatternPlacement::IDENTITY`, `PatternPlacement::rotations()` (4 turns), or `PatternPlacement::all()` (8 turns including mirrors).

On success, `PatternMatch` reports `origin()`, `placement()`, `position(local)`, `positions(role)`, and `count(role)` without allocating.

```rust
{{#include ../../examples/src/multiblocks.rs:validate_multiblock}}
```

## Variable-size cuboids

Tanks, boilers and reactors are often hollow cuboids built at any size within limits. `mod_api::CuboidPattern` finds one from a single block instead of a `Pattern` per size. `CuboidPattern::new(min, max, frame, faces, interior)` takes the smallest and largest outer sides `[x, y, z]` (frame included, each from 3 to `CuboidPattern::MAX_SIDE`, 64) and a `CellMatcher` for each part of the cuboid:

- the frame: its edges and corners, the cells on two or three of its outer planes;
- the faces: the cells on exactly one outer plane, such as casing, glass, valves or a controller;
- the interior: every cell inside.

`new` returns a `CuboidError` for a side under 3 (`TooSmall`), above 64 (`TooLarge`), or a minimum above its maximum (`MinAboveMax`).

`CuboidPattern::find_level(level, host, origin)` (or `find(&world, origin)` against a `PatternWorld`) starts at `origin`, which must be a frame or face block, follows the frame and face blocks connected to it to the cuboid's bounds, and checks every cell inside those bounds. It returns `None` if `origin` is inside the cuboid, the bounds fall outside the size limits, a cell doesn't match its part, or a block in the bounds or next to the frame and faces isn't loaded. It never loads chunks or changes the world, and it reads each block in the bounds (at most `MAX_SIDE` on each side) and in the layer around them at most twice. A frame or face block touching the cuboid from outside stretches the bounds, so the cuboid isn't found: keep two structures a block apart, or give their casings different blocks.

On success, `CuboidMatch` reports `min()`, `max()`, `size()`, whether a position `is_frame`, `is_face` or `is_interior`, the frame and face blocks as they were found (`shell()`), and the positions whose block matches a `CellMatcher` (`positions_matching_level(host, matcher)`), such as the valves on its faces.

```rust
{{#include ../../examples/src/multiblocks.rs:find_cuboid}}
```
