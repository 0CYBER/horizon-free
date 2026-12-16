# Choosing where each behaviour lives

## Contents
- Where to look things up
- Data first
- From Java idea to Horizon search
- Native route
- Common mistakes

## Where to look things up

1. `cargo horizon-mod hooks <words>`: searches the pinned build offline, by id, description and NeoForge, Fabric and
   Paper names. `--all` adds types and methods.
2. `.horizon/sdk/`: the API source. Read the definition before the first use of anything.
3. The modding book, `docs/modding/src/` in [horizon](https://github.com/horizon-rust/horizon), whose `llms.txt` is an
   index for agents. Read it at the pinned commit, not at `main`:
   `https://github.com/horizon-rust/horizon/blob/<pin>/docs/modding/src/...`
4. `docs/mod-api/agent-rules.md`: the project's short rules for agents. Where they conflict with this file, they win.
5. Recent mods in the registry whose pin is close to yours. Older ones use retired formats.

Search by what the player notices ("trample", "eat", "bonemeal") before searching by class name.

## Data first

Recipes, loot, tags, advancements, models, translations and most plain blocks and items need no code. Copying them also
needs the licence to cover them, and formats change between Minecraft versions: convert to the version Horizon targets
and let `cargo horizon-mod check` find broken references. Horizon's launcher and its `horizon-port-pack` tool already
carry over much of a jar's content; try that before converting files by hand.

## From Java idea to Horizon search

The right column is what to look for, not a promise that a name exists in your build.

| In the Java mod | Look for |
|---|---|
| Event listener (`@SubscribeEvent`, Fabric callback) | A hook with the NeoForge name, in snake case, without `on_` |
| Subclass of `Block`, `Item`, `BlockEntity`, `Entity` | Content declared in data, plus a Part for its behaviour |
| Mixin that cancels or changes something | A cancellable or replacement hook; a Part on the vanilla block or item |
| Mixin accessor | A method on the handle (player, level, entity) |
| NBT on an entity, chunk or stack | An attachment, or a data component for items |
| `IItemHandler`, Transfer API, energy | A capability, with transactions |
| Networking packet | Check if the host already syncs it; otherwise networking in the book |
| Config library | The mod settings page in the book |
| `static` mutable state | An attachment, or interior mutability: one mod value serves both sides |
| `level.random` | The level's own randomness, so results follow the world's seed |

Horizon runs client and server on separate threads in one process, and hooks can call back into your mod. Don't hold a
lock across a host call.

## Native route

`[[native.mixin]]` and its relatives change the game's own functions. They can do nearly anything, and tie the mod to one
exact build: each update may mean new work. Use them only when a behaviour the port can't live without has no hook. Then
explain the cost to the person, keep the patch small, put it in its own file, and link the API request that would
replace it in a comment.

## Common mistakes

- Using an item after reading only its name. Read its whole doc comment: which kinds of entity it covers (an entity's tick
  count is kept for mobs, not players), in which phase it may be called, and how often it fires. `server_tick` fires at
  the start and the end of each tick, and `client_click_input` twice, so an unchecked phase doubles everything.
- Adding a mod's id to a vanilla tag as a required entry. If it can't be resolved when the tag loads, the whole vanilla
  tag is dropped. Write `{ "id": "...", "required": false }`.
- Translating class by class. Port behaviours; much of the Java is loader plumbing with no counterpart.
- Listening to a global tick to watch one kind of block when a Part is called only for that block.
- Scanning a cube of blocks around every player every tick. Space it out, or start from the block.
- Copying code from a mod with another pin. Look each name up again.
- Adding a `rust-toolchain.toml` or a crates.io copy of the API: the SDK sets both.
