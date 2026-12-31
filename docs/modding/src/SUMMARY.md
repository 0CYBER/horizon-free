# Summary

[Modding Horizon](introduction.md)

# Getting started

- [Installing and using mods](start/installing.md)
- [Your first content mod](start/first-content-mod.md)
- [Your first native mod](start/first-mod.md)
- [Your first WebAssembly mod](start/first-wasm-mod.md)
- [Writing hooks](start/writing-hooks.md)

# Tutorials

- [Tutorials: a guided tour](tutorials/index.md)
- [Lesson 1: Set up the mod tool](tutorials/01-setup.md)
- [Lesson 2: Make a content mod](tutorials/02-content-mod.md)
- [Lesson 3: Make a native mod](tutorials/03-native-mod.md)
- [Lesson 4: Build the same mod for WebAssembly](tutorials/04-wasm-mod.md)
- [Lesson 5: Hooks, events and hosts](tutorials/05-hooks.md)
- [Lesson 6: Parts: behaviour for one object](tutorials/06-parts.md)
- [Lesson 7: The manifest: capabilities and dependencies](tutorials/07-manifest.md)
- [Lesson 8: Registry keys](tutorials/08-keys.md)
- [Lesson 9: Capabilities, item storage and transactions](tutorials/09-storage.md)
- [Lesson 10: Settings and config files](tutorials/10-settings.md)
- [Lesson 11: Attachments: save data on the world](tutorials/11-attachments.md)
- [Lesson 12: Test your mod with FakeHost](tutorials/12-testing.md)
- [Lesson 13: Check and publish your mod](tutorials/13-publish.md)
- [Lesson 14: When a mod misbehaves](tutorials/14-troubleshoot.md)
- [Lesson 15: Put it together: a blood moon](tutorials/15-blood-moon.md)

# Concepts

<!-- A page X.md with a folder X/ beside it gets the folder's pages as its sub-chapters, in file name order.
     A page directly in concepts/ or how-to/ that this file doesn't list joins the end of its part, by title. -->

- [Hooks and the Host](concepts/hooks-and-the-host.md)
- [Keeping a mod working across updates](concepts/compatibility.md)
- [Load phases and access](concepts/load-phases.md)
- [Registration and diagnostics](concepts/registration-and-diagnostics.md)
- [Parts](concepts/parts.md)
- [Capabilities](concepts/capabilities.md)
- [Attachments](concepts/attachments.md)
- [Transactions](concepts/transactions.md)
- [Registry keys](concepts/registry-keys.md)
- [Wire types](concepts/wire-types.md)
- [Dependencies between mods](concepts/dependencies.md)
- [Hooks owned by a mod](concepts/mod-hooks.md)
- [Server services](concepts/services.md)
- [The native route](concepts/native-route.md)
- [Testing a mod](concepts/testing.md)

# How-to

- [Content mods](how-to/content-mods.md)
- [Native mods: building and shipping](how-to/native-mods.md)
- [WebAssembly mods](how-to/wasm-mods.md)
- [Config files and settings](how-to/mod-settings.md)
- [Publishing your mod](how-to/publish.md)
- [Levels, dimensions and blocks](how-to/world.md)
- [Items, recipes and loot](how-to/items.md)
  - [Fishing outside water](how-to/items/fishing-medium.md)
- [Entities, players and commands](how-to/entities.md)
- [Client, rendering and sound](how-to/client.md)
  - [Sky, fog and clouds](how-to/client/sky-fog-and-clouds.md)
  - [Export a video](how-to/client/video-export.md)

# Reference

- [The manifest and the package](reference/manifest.md)
- [FML loader APIs and their Horizon routes](reference/fml-loader-apis.md)
- [The registry index and `.hpack`](reference/registry-index.md)
- [The mod API reference](reference/api.md)
- [The mod SDK](reference/sdk.md)
<!-- The hook-notes preprocessor supplies this chapter and its published URL from catalog notes. -->
- [Hook notes]()
<!-- The counterparts preprocessor renders the current declarations at the published URL. -->
- [NeoForge counterparts]()
- [The process, versions and game tests](reference/process-environment.md)
- [Maths and network NBT](reference/maths-and-network-nbt.md)
- [Saved-world mod mismatches](reference/saved-world-mod-mismatch.md)

- [Container loot](reference/container-loot.md)

- [Crafting recipe kinds](crafting-recipe-kinds.md)
