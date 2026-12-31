# Fitting another build

A mod is **made for** the build it pins. A native mod on the mod API alone also **fits** another build when nothing
it uses changed there, and the launcher then compiles it against that build on the player's computer. Only the built
binary is exact to the build; the loader's build-id check is unchanged. A wasm mod is never rebuilt: it loads on a
later build that kept every call it makes ([Wasm mods on a later build](02-surface.md#wasm-mods-on-a-later-build)).

## The rule

For another build of the same game version, the launcher checks each enabled native mod in this order:

1. **Made for this build?** Then it is built, as always.
2. **Requires the exact build?** A `[[native.state]]` table or a dependency on `horizon-internals` without
   any `[[internals]]` declarations requires the pinned build.
3. **Does its package say what it uses?** A missing, unreadable or mismatched `uses.json` leaves compatibility
   unknown. The launcher can try compiling an API-only mod. It checks fingerprints for mixins, loops and
   declared internals. A separate check can allow a trial build for eligible mixins, modules and `INVOKE` bridges.
4. **Is every item it uses unchanged?** The launcher compares API entries with this build's `surface.json`:
   - the record exists, with the same hash, under every public path the mod writes it by;
   - a type keeps every trait impl it had;
   - a struct the mod builds with a literal can still be built that way, and, built field by field (no `..`), still
     has the same fields;
   - a hook whose version the manifest names still has that version;
   - a trait member the mod reaches through a trait it calls (a sub-host trait's method called on
     `&mut dyn ServerHost`) is still reached from that trait.
5. **Do the mods it needs fit?** A mod whose library mod is left out is left out too: "it needs Corelib, which
   doesn't fit".
6. **Does it compile?** The compile against the build is the final check. A mod that fits and fails to compile is
   left out of that build, and the other mods build.

A mod that doesn't fit stays installed and is left out of the build, with the changed items named (at most five; the
build log has them all). The texts players see, the check before a game update and what happens to worlds saved with
such a mod are in [What the launcher does](../../how-to/native-mods/04-what-the-launcher-does.md#mods-made-for-another-build).

What fits does not promise: that the behaviour behind an unchanged declaration is the same. That is the API's
contract, as for any library.

## `uses.json`

`cargo horizon-mod build` packs `uses.json` beside `horizon-mod.toml` when it can scan the source against the pinned
SDK. The scan skips native modules, bridges and state tables. It also skips projects that depend directly on
the enclosing game checkout's API crate. The list holds
every surface item whose name occurs as an identifier in the mod's source or that its manifest names, then every
item those items' signatures reference, transitively. A member counts only when its owner is reached, and a hook's
name after a `.` is a method's, not the hook. How the scan reads source, and what it counts as doubt, is in
[Checking a mod against a build](../../how-to/native-mods/14-checking-a-mod-against-a-build.md).

| Field | What it is |
|---|---|
| `schema` | The table's schema number (1). A reader refuses another, and refuses unknown fields, repeated ids and a table over 4 MiB. |
| `made_for` | The build id the hashes come from: the mod's pin. |
| `entries[].id`, `entries[].hash` | A record the mod uses, and its hash at `made_for`. |
| `entries[].impls` | A type's trait impls at `made_for`. |
| `entries[].built` | How the mod builds a struct it names: `full` (some literal or pattern lists its fields with no `..`), `base` (every one ends in `..`) or `none`. |
| `entries[].fields_hash`, `entries[].fields` | With `full`: the struct's field set at `made_for`, and its field names, to name what a build gained. |
| `entries[].built_at` | `file:line` of the first literal that builds it. |
| `entries[].paths` | The public paths the mod writes the item by, besides its id's. |
| `entries[].reached_from` | For a trait's member: the traits the mod calls that lead to its owner. |
| `entries[].version` | For a hook the manifest names a version of: that version. |

A struct built with `..` (for example `..Default::default()`) keeps fitting when the struct gains a field; one built
field by field does not. `cargo horizon-mod check --uses` says which of the mod's literals are which.

Run `cargo horizon-mod fits <file.hmod> --build <name>` to check a package. A folder check
covers the source API. For a Wasm package the tool also reads the actual host imports from
`mod.wasm` and compares the two signed SDKs’ `calls.json` files. A transport change can
require a rebuild even if the source still compiles. A missing SDK boundary gives an unknown
result (exit 2). The tool never runs the mod. Only the game checks the compiled layouts,
links the shared libraries and runs the mod’s initialization code.
