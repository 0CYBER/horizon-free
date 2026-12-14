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
