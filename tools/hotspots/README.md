# Conflict hotspots

A file that many independent PRs keep editing (a hand-kept list, a registry, a giant module) becomes a generated
list or one file per item, so independent PRs stop conflicting. These scripts keep new long lists
out. Standard library Python and git only.

| Script | For |
|---|---|
| `check_lists.py` | CI's `verify`: a `pub use` brace list under `crates/horizon-mod-vocab/src/exports/` names at most 12 items; the longer ones in its table may not grow past their entry (shortening needs no edit). A fragment a switch removed (`part_table.rs`) may not come back. |
| `check_stand_ins.py` | CI's `verify`: the dispatch tests' stand-ins are one file each (`fixtures/stubs/<Name>.rs`, `fixtures/api/<Name>.rs`, a name in one folder only, none back in `shared.rs`); every type a hook signature names has one; the wire loopback's hand-written impls of vocabulary traits have every required method, and of `CapabilityProviders` every member trait. Its docstring lists what it cannot see (names the generator adds, derives, stub methods). |
