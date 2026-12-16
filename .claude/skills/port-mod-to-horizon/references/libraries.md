# Libraries

Java mods lean on library mods that don't exist in Horizon. Most don't need porting.

## A mod that needs a library

List only what the mod uses from it, as behaviours. Then take the first that works:

1. **Horizon has it.** Registries, events, transfer, networking, config, commands and data loading are in the mod API.
   Check this first for anything taken from Fabric API, NeoForge or Architectury.
2. **A port exists.** Search the registry for the library's id. Check its licence, its pin and that it exposes what you
   need. Declare it under `[dependencies]` in `horizon-mod.toml`. A native mod stops there: the launcher adds the
   Cargo side. A WebAssembly mod that calls the library also lists its crate in `Cargo.toml`, because `build --wasm`
   points existing entries at the library but adds none.
3. **A small part is enough.** Write that part inside your mod, as your own code. One animation curve is not a reason to
   port an animation library.
4. **Several ports need it.** Only now port the library, as its own project, before the mods that need it.
5. **It needs something Horizon lacks.** Mark those rows `blocked` and draft the API request. An imitation would have to
   be thrown away.

For an optional integration, use an optional dependency, and test the mod both with and without it.

Write the choice and its reason in the Libraries table of `PORT.md`.

## A mod that is a library

The workflow is the same, with other users: its behaviours are what dependent mods can do.

- **Start from the users.** List two or three mods that depend on it and what each one uses. Port that first; the rest
  waits until someone needs it.
- **Keep the ids** other mods and packs rely on: the mod id, tags, data folders and file formats.
- **Design for Rust.** Keep the concepts and names, drop the inheritance.
- **Keep shared state in the game** (attachments, components, tags), not in private statics: another mod can't see
  those, and they don't survive a save.
- **Keep the surface small and versioned.** Everything `pub` in the root crate is a promise. Use semver: removing or
  changing a public item is a breaking release.
- **Prove it with a consumer.** Ship a tiny example mod that uses the library and goes through `cargo horizon-mod check`.
  A library tested only from inside isn't tested.
