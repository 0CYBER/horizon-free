# Structs a mod builds and structs a mod receives

Every public struct in `horizon-mod-api`
and its vocabulary crate that forms the mod-authoring surface is exactly one of two kinds.

1. **A type a mod builds** (definitions, options, screens, declarations). Which form it has depends on whether a
   published SDK has it:

   - **A new type** is `#[non_exhaustive]` from its first SDK on, with public fields, a constructor that takes the
     required fields, and chained methods or plain assignment for the rest. It can gain fields later and no mod breaks.
     `BiomeSelector` and `ScreenExtras` are examples:

     ```rust,ignore
     let forests = BiomeSelector::including(["#minecraft:is_forest"]).excluding(["minecraft:dark_forest"]);
     ```
   - **A type that a published SDK lets mods write as a literal** (`ModContainer`, `ModEnergyBuffer`, `Screen`,
     `DimensionSettings`) stays as it is. A new field breaks each literal that lists every field, and
     `#[non_exhaustive]` breaks every literal, also one that ends in `..Default::default()`. What is new goes into a
     call or type of its own ([what is published stays](direction.md#what-is-published-stays)). A mod should still end
     its literal with `..Default::default()`:

     ```rust,ignore
     let screen = Screen { width: 176.0, height: 166.0, ..Screen::default() };
     ```

   Where a field has no neutral value (an identity, such as a registry id), the type has a constructor that takes
   the required fields and leaves the rest at their defaults, and no `Default` that would invent one.
2. **A type a mod only receives** (event payloads, snapshots, contexts such as `HurtSource`, `Victim` or `Hit`):
   `#[non_exhaustive]`. A mod reads its fields but can't build it or match it without `..`. The game builds it
   through its crate's private built mirror and `From`.

A `#[non_exhaustive]` type that mods build has a constructor; one without is a type they only receive. A snapshot
or event value that a mod's own code decides on (`ClientDisconnect`, `ClientLivingSnapshot`, `EntityTransform`) has one
too, so the mod's tests can build it: `new` takes the fields the type has in its first SDK and stays as it is; a later
field starts at a neutral value there and is set by assignment.

## The checks

The surface gate (`tools/ci/surface_report.py`, in `verify (mod API)`) compares each pull request that changes the API's
code with the last published SDK. A type that SDK lets mods write as a literal must keep its fields, and an exhaustive enum
must not gain a variant. Event types are not compared. An exception is listed with its reason under `[allowed_shapes]` in
`tools/ci/surface.toml`.

It also compares the pull request with every published SDK, signatures, field types and public paths included. What the base still has
as such an SDK had it stays: the old form is kept beside the new one, or the change note says in `breaks_published` why
it can't be.

`tools/mod_api_struct_kinds.py` reads the sources and lists the structs that are neither: a mod can build them
with a literal (named fields, all `pub`, not `#[non_exhaustive]`), but they have no `Default` and no constructor.
`python tools/mod_api_struct_kinds.py --summary` prints the counts.

`tests/test_mod_api_struct_kinds.py` checks a downward-only ceiling, not equality. Parallel
classification batches need not edit the ceiling; a decrease is accepted without a shared-line change.
The ceiling is a regression budget, not proof that every newly added struct has a kind.

This source scanner cannot expand `macro_rules!` or build scripts, can count fixed-name declarations
inside unused macro templates, and does not follow `pub use` reachability. Mirrors are excluded only
at the crate's private built-mirror paths. Engine socket records are also excluded only when they carry both
`#[doc(hidden)]` and the explicit `// hidden: platform-owned instrumentation plumbing, not a mod authoring surface.`
marker, inside the closed engine socket file set in the tool. Neither a hidden attribute alone,
that marker alone, nor both annotations outside those socket files exclude a mod-facing struct.

The batches go by module. Kind 2 is applied mechanically; which fields of a kind 1 type are required is decided by
hand. Each batch updates the samples and this book in the same PR, with no aliases or shims.
