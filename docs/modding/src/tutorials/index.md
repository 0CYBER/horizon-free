# Tutorials: a guided tour

Fifteen short lessons take you from nothing to a published Horizon mod. Each lesson is one
small task with commands and code you can type, and ends with the key ideas. The lessons build on each other;
you can also start at any of them.

## What you need

- Rust 1.95 or newer (`cargo`), and `rustup` for the WebAssembly lesson.
- The Horizon launcher with an instance to play in, for content and WebAssembly mods. Native mods build and
  run without the launcher.
- Minecraft: Java Edition, for the launcher's resource preparation.

## The lessons

| Lesson | What you end up with |
| --- | --- |
| [1. Set up the mod tool](01-setup.md) | The `cargo horizon-mod` command, and your game folder and mod folders mapped out |
| [2. Make a content mod](02-content-mod.md) | A glowing block packed as a `.hmod` |
| [3. Make a native mod](03-native-mod.md) | A Rust mod that greets every player who joins |
| [4. Build the same mod for WebAssembly](04-wasm-mod.md) | The same code as `mod.wasm`, sandboxed |
| [5. Hooks, events and hosts](05-hooks.md) | Your first own hook: a block protection rule |
| [6. Parts: behaviour for one object](06-parts.md) | A Part that changes one block's behaviour |
| [7. The manifest: capabilities and dependencies](07-manifest.md) | A manifest that declares what the mod needs |
| [8. Registry keys](08-keys.md) | Resolving names to keys, once, at load |
| [9. Capabilities, item storage and transactions](09-storage.md) | A block that stores items, with rollback |
| [10. Settings and config files](10-settings.md) | A mod the player configures |
| [11. Attachments: save data on the world](11-attachments.md) | Your own data, saved with the world |
| [12. Test your mod with FakeHost](12-testing.md) | Tests that run without the game |
| [13. Check and publish your mod](13-publish.md) | A release in the mod registry |
| [14. When a mod misbehaves](14-troubleshoot.md) | Reading the errors and fixing the usual ones |
| [15. Put it together: a blood moon](15-blood-moon.md) | A whole mod for both sides, read piece by piece |

## How the lessons relate to the rest of this book

- The [Getting started](../start/installing.md) pages are the same first walks in their shortest form.
- [Concepts](../concepts/hooks-and-the-host.md) explain how the pieces fit, with no steps.
- [How-to](../how-to/content-mods.md) pages each solve one task.
- [Reference](../reference/manifest.md) lists the facts: the manifest, the package and the registry formats.
- [The mod API reference](../reference/api.md) documents every hook, event and `Host` method.

An example mod lives at <https://github.com/arismoko/horizon-machine-sample>.
