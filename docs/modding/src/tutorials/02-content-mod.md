# Lesson 2: Make a content mod

A content mod adds blocks, items, recipes, loot, models and textures with data files alone — no Rust. In this
lesson you make one glowing block, see it in the game, and pack it as a `.hmod`.

You need Rust 1.95 or newer (`cargo`) and the Horizon launcher with an instance to play in, from
[Lesson 1](01-setup.md).

## 1. Make the project

```sh
cargo horizon-mod new glowing-blocks
cd glowing-blocks
```

The tool turns the folder name into the mod id (`glowing_blocks`) and writes a complete mod with one block:

```text
glowing-blocks/
├── horizon-mod.toml                                   # the manifest: id, name, version, api, capabilities
├── assets/glowing_blocks/
│   ├── blockstates/glowing_amethyst.json
│   ├── models/block/glowing_amethyst.json
│   ├── items/glowing_amethyst.json                    # the item model
│   └── lang/en_us.json                                # the block's name
└── data/
    ├── glowing_blocks/horizon/block/glowing_amethyst.json   # the block itself
    ├── glowing_blocks/loot_table/blocks/glowing_amethyst.json
    ├── glowing_blocks/recipe/glowing_amethyst.json
    └── minecraft/tags/block/mineable/pickaxe.json
```

## 2. Read the files

A Horizon mod is two folders over vanilla's resource and data layout:

- `assets/` holds what the player sees and hears: block states, models, item models, textures, sounds and the
  language files that name things. The namespace is your mod id, so `assets/glowing_blocks/`.
- `data/` holds what the game simulates: block declarations, loot tables, recipes, tags and world generation.
  `data/glowing_blocks/horizon/block/` is where Horizon finds a block declaration; `data/minecraft/tags/`
  contributes to vanilla's own tags.

The block declaration starts from a vanilla block and changes what differs:

```json
{
  "template": "minecraft:amethyst_block",
  "properties": { "hardness": 2.0, "light": 7 }
}
```

The manifest declares the capability the mod needs. A mod needs `registries` to add blocks, items, mob effects
or entity types to a world:

```toml
id = "glowing_blocks"
name = "Glowing Blocks"
version = "0.1.0"
api = "0.2"
capabilities = ["registries"]
```

Every content file kind, from blocks to world generation, is listed in [Content mods](../how-to/content-mods.md).

## 3. Build it

```sh
cargo horizon-mod build
```

This checks the manifest, the content declarations and the internal references, removes any earlier
`target/horizon-mod/glowing_blocks.hmod`, and writes the new `.hmod` file you share.

## 4. Play it

1. In the launcher, open your instance's game folder: **Open folder** in the instance's ⋮ menu in the sidebar.
2. Copy `glowing_blocks.hmod` into its `horizon-mods/` folder (create the folder if it is missing).
3. Turn the mod on: add the line `mod.glowing_blocks:true` to `horizon-mods.txt` in the same folder.
4. Start the instance, open a world and craft the block from an amethyst block and glowstone dust.

The game reads content once, at start-up: after you edit a file, build again, copy the new `.hmod` and restart.

If you run a Horizon game you built yourself, `cargo horizon-mod run --game <path to horizon-client>` builds the
mod and starts that game with it always on.

## 5. Check it before you publish

```sh
cargo horizon-mod check target/horizon-mod/glowing_blocks.hmod
```

`check` runs what the mod registry runs on a submission ([Publishing your mod](../how-to/publish.md)).

## Key ideas

- A content mod is `assets/` + `data/` + `horizon-mod.toml`, packed as one `.hmod`.
- Block declarations start from a vanilla `template` and change properties.
- The manifest's `capabilities = ["registries"]` is what allows new blocks and items.
- The game reads content at start-up; `build` packs, `check` verifies.

## Next

- [Lesson 3: Make a native mod](03-native-mod.md) — add code to a mod.
- [Content mods](../how-to/content-mods.md) — every content file kind.
- [The manifest and the package](../reference/manifest.md) — every manifest field.
