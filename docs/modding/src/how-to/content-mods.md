# Content mods

Add blocks, items, fluids, entities and world-generation data with a content package.
Create a project, edit its JSON files, then build and run it.

## Create and package your mod

[Install the mod tool](../tutorials/01-setup.md#1-install-the-tool), then create a project with one
block, its model, loot and recipe. The mod id uses an underscore in place of the folder name's hyphen.

```sh
cargo horizon-mod new my-mod
cd my-mod
cargo horizon-mod build
cargo horizon-mod check target/horizon-mod/my_mod.hmod
```

To [play in a launcher instance](../start/first-content-mod.md#4-play-it), use `my_mod.hmod` and
`mod.my_mod:true` for this example. If you have `horizon-client` on your `PATH` and prepared game
resources, you can also use `cargo horizon-mod run`.

- `new <path> [--name "Name"]` writes the content template. `--template native` writes
  a flat native mod instead, and `--template wasm` a wasm one: `horizon-mod.toml`, root `Cargo.toml`
  and `src/lib.rs`, the greeting in `assets/<id>/lang/en_us.json` and an empty `data/` directory.
  The mod is pinned to the build of the current
  Nightly (players have it), or to `--horizon`'s: `nightly-<YYYY-MM-DD>`, or a commit sha (7 hex digits are enough when
  they name one build). A native mod pins it in `[native] horizon`, a wasm mod in `Cargo.toml`'s
  `[package.metadata.horizon] sdk`. `Cargo.toml` names the API by path,
  `horizon-mod-api = { path = ".horizon/sdk/api/crates/horizon-mod-api" }`, the only form the tool and the launcher
  take. Every other form is refused under `E_SDK_SOURCE`, naming why: the old git form, a version alone (Cargo
  would take the crate from crates.io, where anyone can publish its name), another source, or another path. `new` fetches that build's SDK into `.horizon/sdk/`,
  and every command that compiles the mod fetches it again when it is missing or another build's, so a fresh clone
  works after one command; your editor needs that first command too. `.horizon/` is in the template's `.gitignore`
  and is never packed. The fetch checks Horizon's signature on the release and every file against its `sdk.json`;
  `HORIZON_SDK_BASE` (a URL or a folder), only for an offline copy or your own mirror, reads the releases from there
  instead. When that Nightly has no SDK, `new` says so and asks for `--horizon`. `update` repins a native mod the same way
  ([the SDK in a mod project](../reference/sdk/03-in-a-project.md)). Its root `impl Hooks` uses
  `#[mod_api::horizon_mod]` ([writing hooks](../start/writing-hooks.md)). Any other `--template` is refused.
- `build` removes any earlier `target/horizon-mod/<id>.hmod`, checks the project, and packs it into
  `target/horizon-mod/<id>.hmod`: `horizon-mod.toml`, `assets/`, `data/`, optional `icon.png` and, for code,
  the root Cargo project. For a [native mod](../start/first-mod.md#3-build-and-play), `build` then compiles a
  local library against the pinned SDK. For [WebAssembly](../start/first-wasm-mod.md), use `build --wasm`
  to compile before packing. Native code requires both `Cargo.toml` and `[native]`. The tool rejects
  inconsistent declarations and manifests without the `registries` capability.
- `check` (run in a project folder) and `build` also run offline reference checks on the mod's own namespaces:
  missing textures or model parents in `models/`, missing models in `blockstates/` or `items/`, undeclared
  mod ids in `recipe/` or `loot_table/`, undeclared ids in `tags/{block,item,fluid,entity_type}/` and missing
  nested `#tag` files in those folders plus `tags/worldgen/{biome,structure}/`, declared blocks without a
  blockstate (unless `render_shape` is `"INVISIBLE"`), and unreadable JSON. Missing local loot tables,
  `en_us.json` names, item definitions, and registry content declared with `side = "client"` are reported as
  warnings. Own-id checks are skipped for code mods (which can declare ids in code), and file-existence checks
  are skipped when `[[jar]]` layers are declared.
- For content mods, `run` builds, then starts `horizon-client` (on `PATH`, or `--game PATH`, or `HORIZON_CLIENT`) with
  `--dev-mod target/horizon-mod/<id>.hmod`, always on. Arguments after `--` go to the game. The game reads content once
  at start, so rebuild and run again after an edit.
- `check <file>` runs what the registry runs: the file's size and SHA-256, its manifest and content, and a signature
  with `--key <public key> --signature <file>.minisig`. Use `--json` for JSON output. It reads `.hmod`, `.hpack`, resource pack `.zip`
  and `.hshader` files.
- `registry build|review|check|list|release|page` is the registry repository's CI ([the registry index](../reference/registry-index.md)).
- `use-jar <path> [--take <prefix>]...` records an original Java jar as an external asset/data source (staging its
  bytes in `<game home>/jars/<sha512>.jar` outside the mod project), optionally layering only the prefixes it takes
  ([Java jars as external assets](#java-jars-as-external-assets)).

## Declare content in code

Code mods declare content through `BlocksEvent` and `ItemsEvent`, using API-owned
`mod_api::Block` and `mod_api::Item` records. Start with `Block::new(id, template)` or
`Item::new(id, template)`, passing identifier strings, then set the overrides. These records are unvalidated; admission reports malformed values with the content loader's refusal messages.
These are load-time declarations, not live registry entries. The game admits them
with the content-file checks, atomically for each namespace, before resources load.
A block's `item` defaults to true, in code as in a file: `Block::with_item(false)` gives it none. Each mod receives its own declaration
batch. New identifiers from code—including block entity types and other registrar
declarations—may use any namespace owned by that mod's manifest. Bare names use
the mod ID; an explicit owned namespace stays unchanged. An unowned namespace
refuses registration with a diagnostic naming both the mod and namespace. This
is identical for native and wasm mods. Attaching a Part to an existing vanilla or
foreign block or item is a reference, not a new declaration, and remains allowed.

Code declarations carry component patches as `Vec<(String, Option<Tag>)>`:
`Some(tag)` sets the named component and `None` removes it (without a `!` prefix).
Repeated component IDs, including a set and removal of the same ID, are refused; `lore` and `minecraft:lore`
count as the same ID, and an ID may not start with the removal prefix `!`.
The game converts this opaque NBT data at load; file declarations below use JSON.
No declaration conversion runs per tick.

### Choosing what remains after removal

A player who removes your mod loses its blocks and items, unless each block and item file
names the vanilla one to become with `without_mod`:

```json
{ "template": "minecraft:barrel", "without_mod": "minecraft:barrel" }
```

While your mod is loaded the game records these names in the world's `level.dat`
(`horizon.WithoutMod`). When the mod's namespace is not loaded, a saved state of the block is
read as that vanilla block, with the property values both have, and its block entity data
stays. A saved item stack becomes the named item, with its count and components. A block's own
item follows its block. Use a block that keeps the same data: a barrel's contents stay in a
`minecraft:barrel`, not in a `minecraft:stone`. A target with another kind of block entity
keeps the data in the save but cannot use it: the game logs a warning at load, and the missing-mod
prompt does not say your blocks keep what they hold.

- The names are recorded when the world is saved with the mod, so a world not saved since you
  added them still loses the blocks.
- The conversion is one way: what is loaded and saved without the mod stays vanilla when the
  mod returns. Chunks not loaded meanwhile come back as yours.
- Blocks and items only. Your own block entity types, entities, custom components, potions and
  other registered content are not converted, and blocks declared in code have no
  `without_mod`.
- The question before such a world opens (and a dedicated server's refusal, see
  [saved-world mod mismatches](../reference/saved-world-mod-mismatch.md)) says which mods'
  content becomes vanilla.

#### When your mod removes a block in play

Implement `BlockPart::remove_block` for a block that leaves a support or another
state behind when removed. This server-only replacement receives the dimension,
position, removed state and `moved_by_piston`. Answer `Some(state)` to choose the
replacement, or `None` to keep vanilla's fluid block (air when dry). Only the
removed block's own Part is called, not the replacement block's Part.

The chosen state goes through the normal `setBlock` effects with flags 3, plus
64 for piston movement. An unknown or unregistered state is refused with a
reason and the vanilla replacement is written. This covers `Level.removeBlock`,
not every direct `setBlock` or the separate `destroyBlock` path. The level view
is read-only while answering, on both native and wasm.

## The manifest

```toml
id = "my_mod"                # [a-z0-9_]{1,64}: settings key, log name
name = "My mod"
version = "0.1.0"
description = "..."
authors = ["..."]
license = "MIT"              # optional: the Mods screen shows it
license_url = "https://..."  # optional: makes the license a link
credits = "..."              # optional: thanks, shown under the authors
homepage = "https://..."     # optional: the Mods screen's Homepage button
issues = "https://..."       # optional: the Mods screen's Issues button
api = "0.2"                  # content mods
side = "both"
capabilities = ["registries"]
namespaces = []              # optional: more namespaces the mod's files use (below)

[properties]                 # optional: values other mods read (reference/manifest.md)
tier = 3
```

The optional fields fill the game's Mods screen, which lists every mod with its icon, name, version, id, license,
authors, credits and description, as NeoForge's mod list does. A link must be `http` or `https` and at most 2048
characters; the others are plain text. The screen has no switch: a mod runs or not by what the launcher and
`horizon-mods.txt` say.

Unknown keys are refused, so a typo is an error, not a silently ignored permission. The shared manifest
uses exactly `api = "0.2"` and `capabilities = ["registries"]`, with `side = "client"` (the default), `"both"`, `"server"` or `"both_optional"`.
Code mods add `[native]` for exact build pins; their id and version come only
from this manifest, not Cargo metadata ([Native mods](native-mods/02-the-package.md)). Both content and code mods support `[dependencies]`: use `base = "^1.2"` for a required dependency or
`extra = { version = "^2", optional = true }` for an optional one. Missing required dependencies, incompatible installed versions and cycles refuse startup. Content layers load after their dependencies; an absent optional dependency is ignored. Both kinds may include a fixed-name `icon.png` at the top level, with no
manifest key: a valid square PNG, at most 512 × 512 pixels and 256 KiB encoded ([Mod files](../reference/manifest.md)).
Use `cargo horizon-mod build --wasm` to build a Rust mod as `mod.wasm`. A wasm package
requires a matching `[wasm]` declaration. Loading refuses an undeclared or missing module, a module
over 64 MiB, invalid WebAssembly or shared-group structure, or bytes that do not match the declared SHA-512.

Each launch shares one full package validation across code admission, content
selection and the installed-mod list. Explicit installs and resource reloads
read the current packages again; the startup result is not a disk cache.

### Java jars as external assets

From a content or native mod's project folder:

```sh
cargo horizon-mod use-jar /path/to/original-mod.jar
```

The command reads NeoForge, Fabric or Forge metadata and appends a `[[jar]]` table to `horizon-mod.toml` with the original
`id`, `version` and the exact file's `sha512` (128 lowercase hexadecimal characters). It does not infer identity
from the filename, rename the Java mod to the Horizon mod's namespace, or run Java code. An unknown jar, invalid
identity, unresolved version or file larger than the shared 512 MiB hash limit is refused without changing the manifest.
For older Forge metadata (`META-INF/mods.toml`), `${file.jarVersion}` is resolved only from the jar manifest's main
`Implementation-Version` attribute, retaining its full value.

The original manifest text, comments and existing list order are preserved. Listing the same hash and identity again
leaves the file byte-for-byte unchanged; a hash already listed with another ID or version is an error to correct,
not another entry. Use `[[jar]]` tables rather than an inline `jar = [...]` array when adding further jars with the command.
The list is ordered: new references are appended, not sorted.

To layer only part of the jar, name the prefixes it takes:

```sh
cargo horizon-mod use-jar /path/to/original-mod.jar --take assets/original_mod --take assets/minecraft/atlases
```

Each `--take` is checked as the manifest's `take` is, and also against the jar itself: an entry that matches no
file in it is refused. A jar that takes no `data/` is client-only: servers and headless runs never fetch it
([Taking part of a jar](../reference/manifest.md#original-java-jar-layers)). Listing a jar already listed with
another `take` is an error; edit its entry instead.

A file Modrinth does not carry (a CurseForge jar) is named by the address it is downloaded from:

```sh
cargo horizon-mod use-jar /path/to/original-mod.jar --url https://edge.forgecdn.net/files/1/2/original-mod-1.0.jar
```

The address must be `https`, with no port and no user info, and the bytes still have to hash to the `sha512`, so
where a file comes from never decides what is loaded. The launcher fetches such a file when its cache lacks it,
after asking the player, from that address and no other host; a jar with no `url` is looked up on Modrinth by its
SHA-512. The game itself never downloads.

Jar bytes stay outside the mod project and `.hmod`: `cargo horizon-mod use-jar` stages the verified jar into
`<game home>/jars/<sha512>.jar` (`$HORIZON_HOME/jars` when set), and `cargo horizon-mod run` copies staged jars into
any custom `--home` passed to the game. Its `assets/` and `data/` are passive pack layers below the Horizon mod's own
files; a player-local runtime cache is not part of the mod package. Do not copy a jar or its extracted files into the
mod's source or `.hmod`.
A jar reference supplies assets and data, not the original Java behavior: port that behavior through the mod API.

### Content mods (API 0.2)

A content mod has capability `registries` and carries `assets/` and `data/` in the `.hmod`. It adds blocks and items
by declaring them in `data/<id>/horizon/block/*.json` and `data/<id>/horizon/item/*.json`, each copying a vanilla
template ([modpacks.md](https://github.com/horizon-rust/horizon/blob/main/docs/modpacks.md#registries-02-data-driven-blocks-items-and-mob-effects)), and creative tabs, mob
effects, potions, entity types and menu types (each below) in `creative_tab/`, `mob_effect/`, `potion/`, `entity_type/` and `menu/` beside
them. `fluid/` gives a fluid a client look (`sprite`, an atlas sprite id, and `tint`, `0xAARRGGBB`, both optional), as
NeoForge's `IClientFluidTypeExtensions`; the fluid needs no block, and a recipe page draws its well from it. Its `world`
object makes it exist in the world: `{"world": {}}` adds the block `<id>:<path>`, a copy of `minecraft:water` that flows
with vanilla's fluid simulation, and the bucket item `<id>:<path>_bucket`, which needs its model as any item does. `world`
takes `tick_delay` (1 or more, default 5), `drop_off` (1 to 7, default 1), `slope_find_distance` (1 to 4, default 4),
`source_conversion` (default false) and `bucket` (default true). The fluid is in no vanilla fluid tag and by default does
nothing to the entities in it. Setting any of these values, NeoForge's `FluidType` properties, makes players and mobs move
in it as in water, with water's value for each one left out:

| Value | Water's | What it does |
|---|---|---|
| `motion_scale` | 0.014 | how hard its current pushes entities, 0 to 1 |
| `can_push_entity` | true | whether its current pushes them at all |
| `can_swim` | true | whether they rise and swim in it |
| `can_drown` | true | whether eyes in it lose air |
| `can_extinguish` | true | whether it puts out a burning entity |
| `fall_distance_modifier` | 0 | what the fall distance is multiplied by each tick in it, 0 to 1 (lava's is 0.5) |

So `{"world": {"can_swim": true}}` is a fluid to swim in like water. It still isn't water to the game: checks for water,
such as a Riptide trident's, don't find it. A fluid a code mod registers takes these values from its file's `world`. In the world it draws its `sprite`, a block atlas texture such as `mymod:block/oil`, times
its `tint`; with neither it looks like water, and a `tint` alone colours water's textures. A client mod's
`register_fluid_models` hook collects `mod_api::FluidModel` values with separate flowing and overlay sprites and a
`tint` (`0xRRGGBB`) that replaces the look's.
It is collected again before each resource bake, so a resource reload can change model identifiers as well as textures. Far terrain (LOD) omits mod fluids. LAN and dedicated server players play with them when they run the same mods: a client whose mods add different
content is refused when it joins, with the reason.

A fluid turns blocks into others through `fluid_interaction/`, one reaction per file. With this
`data/mymod/horizon/fluid_interaction/lava_oil.json`, lava that touches oil becomes obsidian where it is a source and
basalt where it flows, as cobblestone generators work with water:

```json
{
  "source": "minecraft:lava",
  "contact": "side",
  "fluid": "mymod:oil",
  "result": "minecraft:obsidian",
  "flowing_result": "minecraft:basalt"
}
```

| Field | Meaning |
| --- | --- |
| `source` | The fluid that reacts, still or flowing: `minecraft:water`, `minecraft:lava` or a mod's world fluid. |
| `contact` | `side`: the other block is beside or above the source fluid, and the source fluid's own block changes, at once. `down`: the other block is below, and it changes when the source fluid's tick would flow down, before the fluid replaces it. |
| `fluid` or `block` | What it touches, one of the two: a fluid, still or flowing, or a block in any state, solid ones too. A waterlogged block counts as its fluid beside `source`, but a `down` reaction with a fluid leaves it alone. |
| `result` | The block the changed cell becomes, in its default state. It can't be a fluid. |
| `flowing_result` | For `side`, what it becomes where the source fluid flows; `result` when absent. |

A reaction hisses as lava's do, and the `fluid_place_block` hook can change or cancel its block. Vanilla's own reactions
come first and can't be declared: between water and lava, and of either beside blue ice. The same `source`, `contact`
and `fluid` or `block` can be declared once: a mod that repeats one of its own or of a mod loaded before it does not get
its content loaded. A reaction that names a fluid or block the game doesn't have is left out with a warning.

A model may also name `minecraft:water` or `minecraft:lava` to restyle vanilla's fluid: `still`, `flowing`,
`overlay` and `tint`, each absent one staying vanilla's. Replaced lava is see-through when a sprite it uses has
translucent pixels, so this draws lava as red water that you can see into:

```rust
fn register_fluid_models(&self, _: &RegistrationContext, event: &mut RegisterFluidModelsEvent<'_>) {
    let mut lava = mod_api::FluidModel::default();
    lava.fluid = "minecraft:lava".into();
    lava.still = Some("minecraft:block/water_still".into());
    lava.flowing = Some("minecraft:block/water_flow".into());
    lava.tint = Some(0xE0_5010);
    event.models.push(lava);
}
```

Only the near terrain and fluid items change. Flow, damage, fire, light, the fog and screen overlay inside the fluid,
particles, cauldrons and far terrain (LOD) stay vanilla's.

Every Horizon server checks loaded mods in the configuration phase (`horizon_protocol::mod_list`, channel
`horizon:mod_list`), including when its own list is empty. Only the ids and versions of `side = "both"` mods cross
this channel. Missing mods, extra both-side mods and version differences refuse the join, naming every id and
version in a translated, wrapped disconnect. Client-only mods stay private, and block a join only when they
add content (below). A manifest with no `side` line is `client`, so a mod meant for both halves must say `side = "both"`. `side = "server"` is a mod
only the server needs: it installs and runs like any mod (in single player and on a LAN host it runs in the integrated
server), but it is never compared at join, so players joining need not have it. A server mod is refused by name at
load when it carries what every joining client must know: registry declarations (`data/<id>/horizon/`, or blocks,
items, block entity types, fluids and vanilla block shapes its code declares), a listener on a client-side hook, a part that listens to one,
or a required payload the server sends to clients. Assets, lang and data vanilla syncs itself (recipes, loot, tags)
are allowed. `side = "both_optional"` runs on both installations, including the integrated server's data load, but
neither half requires the other: its id and version are never compared at join, so a missing other half or another
version still joins. Its optional payloads are still negotiated at join: if both halves declare the same channel
with different payload versions, the join is refused, so keep the payload version unchanged or use a new channel id
for an incompatible format. It is refused by name at load when it declares registry content, vanilla block shapes
or a required payload in either direction, and `powder_snow_walkable` still requires `side = "both"`; client-side
hooks and parts are allowed. Where a hook runs is still the hook's own side: the manifest says what a client must have, not where a
hook runs. A vanilla or other
non-Horizon client is refused when the server needs both-side mods, with their names and versions and an English
fallback for clients without Horizon translations.

A mod of any side that adds blocks, items, effects, potions, fluids, entities, block entities or menus also keeps
vanilla clients out, on LAN too, as they could not read the new ids, and so does code that registers item components
or statistics. Tags, recipes, loot, sounds, data packs and code that registers none of these don't. A Horizon client
joins such a world only with the same content. The content registry identity check remains separate; the mod list does
not hash package bytes. Native build inventory validation is a separate server-export concern.

A payload that breaks the format (an oversized list, a duplicate id, trailing bytes) is refused the same way a
mismatch is: the join ends in a translated disconnect naming the decode error, never in play, and never as a
silently empty list.

Horizon peers identify themselves before sharing mod lists. After receiving the server's `horizon` brand, the
client announces its own brand and list before answering known packs; that reply orders the compatibility
check without an extra ping. The server sends its list only to an identified Horizon client, including when
either list is empty. Vanilla clients receive no mod-list payload, and clients do not disclose their mod
identities to servers that have not identified themselves as Horizon. Nothing here repeats per tick.

A block names its template and what differs from it:

```json
{ "template": "minecraft:iron_block",
  "properties": { "hardness": 4.0, "light": 3, "sounds": "minecraft:amethyst_block" },
  "item": true }
```

A fence gate needs no kind of its own: a block whose template is a vanilla `minecraft:*_fence_gate` is a
`FenceGateBlock`, with the template wood's open and close sounds. `"open_sound"` and `"close_sound"` (sound event ids,
such as `"minecraft:block.chain.break"` or a sound of the mod's own `sounds.json`) replace them, as a gate built with its
own `WoodType` has, and they are what opening by hand, a redstone signal and a wind-charge or other explosion toggle all
play. Either key needs a `*_fence_gate` template and a `namespace:path` id, or the load fails naming the file; leaving
both out keeps the wood's sounds.

A block gets a block item of its own id by default. `"item": false` gives it none: pick-block takes nothing and
`Block.asItem` is air (what a block drops comes from its loot table). `"block_item": "<item id>"` (with `"item": false`) makes the block
that other item instead, an item of the mod or a vanilla one, such as `"minecraft:diamond"`: pick-block and
`Block.asItem` both read it, and the load fails naming the block when no such item exists. `"none"` is not an item id;
write `"item": false`.

By default, a block's item takes the block's translation key, `block.<namespace>.<path>`
(`"use_block_description_prefix": true`, matching vanilla's `Item.Properties.useBlockDescriptionPrefix`).
Setting `"use_block_description_prefix": false` (native: `use_block_description_prefix` on
`mod_api::Block`) names the block's item with its own key, `item.<namespace>.<path>`, for mods whose
language files key block items under `item.`. It requires `"item": true`, and an explicit
`minecraft:item_name` component in `components` (set or removed) still wins.

Pick-block takes the block's item by default. `"pick_item": "<item id>"` names a different one, with any `item` and
`block_item`: vanilla's `getCloneItemStack`, which lets a mature crop pick its seed while `Block.asItem` stays what it
is (air for `"item": false`). It is an item of the mod or a vanilla one, and the load fails naming the block when no
such item exists.

#### Floor, wall and ceiling forms

A block with its own item can name a separate wall form, regardless of its template:

```json
{ "template": "minecraft:torch", "wall_block": "ruby:sconce_wall" }
```

```json
{ "template": "minecraft:wall_torch", "item": false }
```

`wall_block` is the full ID of a distinct block owned by the same mod. It must have
`"item": false`, no `block_item` or `pick_item`, and cannot be paired with another item
or name its own wall form. Both forms share the primary block's item for `Block.asItem`
and the wall form's pick-block; give each form its own loot table as needed.

With `wall_block`, `"attachment_direction": "down"` (the default for non-signs) tries
the primary form against a floor; `"up"` tries it against a ceiling instead. Horizontal
directions try the wall form, in the normal placement order. Pairing does not change
either block's support rules: choose suitable templates and, in native mods, give
each block its own `state_for_placement` hook to set its properties. Neither hook
can return a state of the other block. A dispenser ordinarily drops the item, just
like a vanilla torch; pairing doesn't register dispenser placement.

`push_reaction` sets vanilla's `BlockBehaviour.Properties.pushReaction` to `"PUSH_PULL"`, `"PUSH"`, `"POPPED"`, `"IMMOVEABLE"`, or `"IGNORE_ENTITY"`.

`random_ticks` makes a block tick randomly whatever its template does, as vanilla's
`isRandomlyTicking(state)` does for its own blocks, so a crop, sapling or soil on a template that never
ticks grows: `"random_ticks": true` for every state (or `false`, to stop a template that ticks), or
`{ "property": "grown", "values": ["false"] }` for the states whose own state property (declared in
`state_properties`) is one of the values. The block's native `random_tick` hook then fires as it does
for a vanilla block that ticks, and its sections count it.

`render_shape` says how a block is drawn whatever its template does, as vanilla's `getRenderShape`:
`"MODEL"` puts its block model in the chunk mesh, `"ENTITYBLOCK_ANIMATED"` leaves the model out for a block whose
moving parts its block entity draws every frame (a turning shaft, a machine's arm), and `"INVISIBLE"` draws nothing.
Its outline, collision, light and occlusion stay as declared: on a template that occludes (stone), the faces it
covers stay hidden unless it also sets `occludes`.

`occludes: false` makes a block occlude nothing whatever its template does, as vanilla's `noOcclusion()`: the faces
of the blocks beside it are drawn, so a thin panel or a block drawn by its block entity on a full-cube template
doesn't leave a hole in the floor under it. It is not a solid render either, so light passes it as it passes
leaves: dampened by 1, or not at all if skylight passes down; special template light rules remain inherited.
Unset or `true` preserves the template's ability to occlude, using the declared outline when one is supplied.

`destroy_overlay: false` hides the breaking crack (`destroy_stage_0` to `9`) on the block, for one broken by use
(a feast or a cake taken apart bite by bite). It is read once at load into the block's facts, and only the overlay
is skipped: the mining progress, the server's progress and the destroy-progress packets other players see stay
vanilla's. Unset or `true`, the crack is drawn.

`instrument` sets vanilla's `BlockBehaviour.Properties.instrument` to any uppercase `NoteBlockInstrument` constant
(`"HARP"`, `"BELL"`, `"ZOMBIE"`, `"CUSTOM_HEAD"`, and so on; `NoteInstrument` in code declarations). Ordinary
instruments are read from below a note block; head instruments (`"ZOMBIE"` through `"CUSTOM_HEAD"`) are read from
above. `"CUSTOM_HEAD"` needs a skull above the note block with a configured note block sound. Unset inherits the
template.

`ignited_by_lava` sets `BlockBehaviour.Properties.ignitedByLava` (`true` or `false`); unset inherits the template.
The per-position `ignited_by_lava` hook still answers first when a part is attached.

`replaceable` sets `BlockBehaviour.Properties.replaceable` (`true` or `false`) for both gameplay placement and
worldgen/feature block-property checks; unset inherits the template. The held-own-item placement rule stays unchanged.

`skip_same_block_faces` controls same-block face skipping in the block's render definition: `true` sets the rule to
`same_block` (hiding faces between states of the same block, as glass does), `false` sets it to `never`, and unset
inherits the template's rule. Setting the field replaces the template's rule outright (even a leaves or bars
rule), so leaf and ice graphics modes then follow the declared rule instead of the template class.

`redstone_conductor` sets `BlockBehaviour.Properties.isRedstoneConductor` (`true` or `false`) in both the block
behaviour flags (redstone simulation, block-state queries, chests, minecarts) and mob data flags; unset inherits the
template. A block declared in code sets `Block::redstone_conductor` instead, not one of its `properties`.

`dynamic_light: true` makes a block's light depend on where it is, not only on its state
(`IBlockExtension.hasDynamicLightEmission`): a lamp that glows only on a powered rail, a crystal brighter deeper
down. Its parts answer `BlockPart::light_emission` with the light a cell emits, and `light` (or `state_light`) is
what a cell emits without an answer. The game asks on the thread that owns the level, the server's and each
client's, as a chunk holding the block comes in and as an edit sets it, and keeps the answer until the cell's state
changes; the light engine never asks on its own. A part whose answer reads more than the state (the block below
it) calls `LevelRef::check_light(host, pos)` when that changes (`LevelLightEngine.checkBlock`): the server asks
again and relights, and clients ask their own parts again as its light update reaches them. The flag is per block,
as it sits on the block's row: every state of the block is asked, so a block with only some states that vary pays
the ask for all of them. Light that depends only on the state needs no part: use `light` or `state_light`.

A block copies its template's states. It can also declare state properties of
its own, which its template does not have — how a pipe says which sides it
connects to, or a machine whether it is running. Its states then become its
template's states times the combinations of the ones it declares, laid out as
vanilla lays out a block's states (`StateDefinition`): every property, the
template's and the declared ones, sorted by name with the first name varying
slowest, and each declared property's default value first. The order is fixed,
so ids do not move between loads, and a declared name may sort before one of
the template's (`bites` on a carved pumpkin, whose `facing` comes after it):

```json
{ "template": "minecraft:stone",
  "state_properties": {
    "facing": { "type": "enum", "values": ["north", "south", "east", "west"] },
    "lit": { "type": "boolean" } },
  "default_state": { "lit": "true" } }
```

A `boolean` is `false` and `true`, as vanilla spells them; an `enum` is a list
of values, and a name or value is lower case letters, digits and underscores.
A declared name may not be one the template already has, and `default_state`
takes one value per declared property too, so a block's default is exactly one
state of its own. Every combination has to fit in the states a world holds
(2^20), so a declaration that would not is refused when the mods load.

A `minecraft:simple_block` worldgen feature uses the template's placement rules.
For example, a block based on `minecraft:sunflower` gets its own lower and upper
halves when the feature names its lower half. The `minecraft:pale_moss_carpet`
template follows vanilla's carpet placement routine, which writes vanilla pale
moss carpet rather than the candidate block.

A block with template `minecraft:farmland` may set `"base_block": "namespace:block"` to choose the block it becomes when it dries out, is trampled, or has a solid block placed above it. The ID must name a registered block; without the key, the template's dirt base is used.

A custom growing-plant head can name its pair so both blocks get the right survival check. Put `growing_plant` on the
head block only; its `head` id must be that block, and `body` must name another declared block using the matching
vanilla body template from the same mod (including one of its declared namespaces). The body has no item: set
`"item": false` and omit `block_item` and `pick_item`. `direction` is `up` or `down`. Set `kelp` to `true` when the plant rejects support blocks tagged
`minecraft:cannot_support_kelp` (it defaults to `false`). This describes survival checks; it does not add growth or
placement behavior beyond the chosen vanilla templates.

The generated survival rule for the pair takes precedence over entries for either block in
`worldgen/blocks/survival-rules.json`.

```json
{ "template": "minecraft:weeping_vines",
  "growing_plant": {
    "head": "ruby:wisteria",
    "body": "ruby:wisteria_plant",
    "direction": "down"
  } }
```

The body uses `minecraft:weeping_vines_plant` as its template and does not repeat `growing_plant`. The other head/body
template pairs are `kelp`/`kelp_plant`, `cave_vines`/`cave_vines_plant`, and
`twisting_vines`/`twisting_vines_plant`.

A block whose template is one of vanilla's signs is a sign, whatever its name: it has vanilla's sign block
entity, so the text, the editor, dye, glow ink, wax and saving all work as they do on an oak sign, and the
client draws its text. A wooden sign is two blocks and a hanging sign two more, one form per template, and the
one with the item names its wall form:

```json
{ "template": "minecraft:oak_sign", "wood_type": "ruby:elm", "wall_block": "ruby:elm_wall_sign" }
```

```json
{ "template": "minecraft:oak_wall_sign", "wood_type": "ruby:elm", "item": false }
```

The same goes for `minecraft:oak_hanging_sign` and `minecraft:oak_wall_hanging_sign`. `wall_block` is what the
sign's item places on a wall, a block of the same mod, declared in its files when the sign is; without it the
item places the template's wall sign. Signs still require their matching wall template
and direction (`"down"` for standing signs, `"up"` for hanging signs).
`wood_type` names the editor's background:
`ruby:elm` is `assets/ruby/textures/gui/signs/elm.png` (24x26) and `assets/ruby/textures/gui/hanging_signs/elm.png`
(16x16), and a bare name is vanilla's, such as `cherry`; without it the template's wood is used. The board is
the block's model: `minecraft:block/template_sign_rot_0` to `_rot_3` and `template_wall_sign`, and for hanging
signs `template_hanging_sign_rot_0` to `_rot_3`, `template_attached_hanging_sign_rot_0` to `_rot_3` and
`template_wall_hanging_sign`, with `all` and `particle` textures. List your blocks in vanilla's tags as well:
`minecraft:standing_signs`, `minecraft:wall_signs`, `minecraft:ceiling_hanging_signs` and
`minecraft:wall_hanging_signs`, which vanilla's other sign tags and `minecraft:mineable/axe` include. Give the
wall form a loot table of its own, or name it `<x>_wall_sign` so that it drops what `<x>_sign`'s table does.

`sign_text_color` (a `DyeColor` name such as `"white"` or `"light_blue"`, black when unset) and `sign_text_glow`
(`true` or `false`) are the text a new sign starts with, as `SignBlockEntity.createDefaultSignText` gives it, for a
dark board whose black text would not read. They apply to the front and back text of a sign when it is placed, and
dye and glow ink work on it as usual; a saved sign loads as vanilla's does. A sign and its `wall_block` declare the
same values, so a sign does not change colour when it is hung on a wall.

A block can override its targeting outline with `shapes`. The declared outline also controls render
solidity, face occlusion and default lighting: an occluding full cube is solid and blocks light; a partial
shape uses its covered faces to stop light directionally. An empty or partial outline is not a solid
render. Fluid-bearing states, including intrinsic water in bubble-column and kelp templates, retain their
fluid attenuation and downward-skylight behavior when the declared geometry is unchanged. Special
skylight and light-dampening rules remain inherited from the template: fluid-dependent skylight rules
(such as vegetation) use the resolved state's fluid, including declared waterlogging, while glass keeps
its unconditional skylight rule and leaves keep their dampening. For example, a partial poppy-template
outline passes skylight without attenuation when dry, but attenuates it by 1 when waterlogged.
`occludes: false` disables face occlusion.

Movement collision is independently selectable with `collision_shapes`; it does not change the outline,
render solidity, occlusion or lighting. Both take the same table format. Boxes are
`[minX,minY,minZ,maxX,maxY,maxZ]` in block units (one block is 1).
Coordinates must be finite and each minimum must not exceed its maximum. `[]` is an empty shape.
A block's legacy solid bit (`is_solid`) follows its declared collision shape (`collision_shapes`, else
`shapes`) unless the template forces solidity on or off; blocks without a declared shape keep their
template's bit.

```json
{
  "template": "minecraft:stone",
  "state_properties": {
    "facing": { "type": "enum", "values": ["north", "south"] },
    "count": { "type": "enum", "values": ["1", "2"] }
  },
  "shapes": {
    "properties": ["facing", "count"],
    "values": { "north,2": [[0,0,0,1,0.5,1]] },
    "default": [[0,0,0,1,1,1]]
  },
  "collision_shapes": { "default": [] }
}
```

`properties` names an ordered tuple of template and/or declared state properties; each `values` key
lists their values in that order, separated by commas without spaces. A nonmatching tuple uses
`default`. Without `default`, every tuple must be covered. A default-only table gives every state the
same shape. A single-property table uses `"properties":["axis"]`. Unknown properties, unreachable
value tuples, malformed boxes and duplicate property names reject the mod with a load error rather
than silently ignoring a typo. Omitted `shapes` preserves the template outline (or the connecting
block's `thickness` outline). Omitted `collision_shapes` preserves the existing behavior: a declared
outline also becomes collision, otherwise the template collision is retained. An explicit collision
table can be used without an outline override, and overrides `thickness` collision too. Without either,
a block on a template whose shape depends on more than its state (dripstone, icicle, bamboo, powder snow,
a shulker box with its lid) has that changing shape too.

`"scaffolding_collision": true` (native: `scaffolding_collision` on `mod_api::Block`) gives every state
of the block the collision of vanilla's supported scaffolding: a full top face to stand on when the
entity is above it and not sneaking down, and nothing inside, so entities pass through and can descend.
The flagged states are also climbable, like scaffolding, without adding the block to
`#minecraft:climbable`. For movement, the flag takes the place of `collision_shapes`; the outline,
rendering and lighting are unchanged. A block whose template is `minecraft:scaffolding` gets the flag
without declaring it, since scaffolding's collision depends on who touches it and has no other rule.

`"suspicious_stew_effects"` (native: `suspicious_stew_effects: Vec<SuspiciousStewEffect>` on
`mod_api::Block`) declares the suspicious stew effects supplied by the block (`SuspiciousEffectHolder`):

```json
{
  "template": "minecraft:poppy",
  "suspicious_stew_effects": [
    { "id": "minecraft:night_vision", "duration": 100 },
    { "id": "minecraft:glowing" }
  ]
}
```

Each entry names a vanilla or mod mob effect `id` and an optional positive `duration` in ticks
(default `160`). Unknown effect IDs and nonpositive durations are rejected at load. Declared effects feed brown
mooshroom feeding, client interaction prediction, and creative inventory suspicious stew variants
(one stack per distinct ordered effect list in item registration order, for blocks that have an item).
Suspicious stew crafting uses ordinary shapeless recipes in `data/<namespace>/recipe/`.

### Entity-context shape declarations

Native declarations use the same fields on `mod_api::Block`, with API-owned
`ShapeEntityKind::{Item, Player, Living, Other}` keys and `BlockShapes` values.
`interaction_shapes` is an optional `BlockShapes`. The game validates these drafts
at content admission, just like their JSON counterparts.

`outline_context_shapes` and `collision_context_shapes` independently override
`shapes` and `collision_shapes` for a captured entity class. Their keys are
`item`, `player`, `living` (a non-player living entity) and `other`; each value
is a shape table with the same properties, tuples, defaults and box validation
as `shapes`. There is no inheritance between classes or channels. An omitted
class keeps that channel's ordinary shape. Empty and position-only queries
always keep the ordinary shape; a selector is not inferred from a runtime entity ID.

```json
{
  "template": "minecraft:stone",
  "shapes": { "default": [[0, 0, 0, 1, 0.125, 1]] },
  "outline_context_shapes": {
    "player": { "default": [[0, 0.125, 0, 1, 1, 1]] }
  },
  "collision_context_shapes": {
    "item": { "default": [[0, 0, 0, 1, 0.3125, 1]] }
  },
  "interaction_shapes": { "default": [[0, 0, 0, 1, 1, 1]] }
}
```

`interaction_shapes` uses the same state-table format. It supplies
`BlockGetter.clipWithInteractionOverride`: an earlier interaction-shape entry
changes the face of an existing outline hit while keeping its point. It cannot
create a hit through an empty outline or extend the ray's reach.

Tables compile once per resource snapshot. Collision scan emptiness and
out-of-cell metadata account for every collision variant. Dropped-item movement
and overlap checks carry `item`, player movement and placement carry `player`,
and player selection uses its own outline channel. Callers without a captured
entity class retain ordinary shapes. These declarations select state/class-only
geometry, not arbitrary world-dependent block behavior or native callbacks.

### Entity-context shapes for vanilla blocks

A mod gives vanilla blocks an outline or a collision of their own for one entity class, as a mod
block's `outline_context_shapes` and `collision_context_shapes` do, in
`data/<id>/horizon/vanilla_block_shapes/<name>.json`. Players stand on fences, walls and closed
gates cut at one block, while mobs stay penned:

```json
{
  "blocks": ["minecraft:oak_fence", "minecraft:cobblestone_wall", "minecraft:oak_fence_gate"],
  "collision_context_shapes": {
    "player": { "clip": [0, 0, 0, 1, 1, 1] }
  }
}
```

`blocks` names `minecraft:` blocks, each once. `outline_context_shapes` and
`collision_context_shapes` take the same `item`, `player`, `living` and `other` keys; an omitted
class keeps vanilla's shape, and empty and position-only queries always do. Each value is one of:

- `{"clip": [minX,minY,minZ,maxX,maxY,maxZ]}`: every state's own vanilla shape of that channel
  (its collision, or its outline), intersected with the box. A fence's arms and posts are clipped
  for each of its connections, without the mod spelling them out. A block whose vanilla collision
  depends on more than its state (powder snow, scaffolding) cannot be clipped:
  the content is refused, naming the block.
- a shape table, as `shapes` takes it, selected by the block's own vanilla state properties.

Code mods, native and wasm, declare the same records through the `vanilla_block_shapes` hook,
pushing `mod_api::VanillaBlockShapes` with `VanillaShape::Clip` or `VanillaShape::Table` values.
The tables compile once per resource load into the collision table, beside the cached vanilla
shapes, and take the same entity-class paths as a mod block's. When two mods declare the same
block, class and channel, the mod whose id sorts first keeps it; the other's declaration of that
block, class and channel is left out with a warning naming both. A mod with these declarations is
needed on both sides: `side = "server"` refuses it, like a mod that declares blocks.

An item copies its template's data components, with `max_stack_size` and
`rarity` changed, and any other 26.3 component set or removed in
`components`, written as a data component patch is: `minecraft:<type>` sets
one, `!minecraft:<type>` with `{}` removes it. That is how a modded sword
gets its own damage and durability, or a tool its mining speed:

```json
{ "template": "minecraft:iron_sword",
  "components": {
    "minecraft:max_damage": 900,
    "minecraft:attribute_modifiers": [{ "type": "minecraft:attack_damage",
      "id": "minecraft:base_attack_damage", "amount": 7.0,
      "operation": "add_value", "slot": "mainhand" }],
    "!minecraft:repairable": {} } }
```

A spawn egg copied from a vanilla spawn-egg template inherits that template's
`minecraft:entity_data`, so it spawns the template's type unless `components`
sets its own: `{ "template": "minecraft:pig_spawn_egg", "components":
{ "minecraft:entity_data": { "id": "mymod:vulture" } } }` spawns
`mymod:vulture`, not a pig.

A held item's third-person arm pose follows its use animation, as vanilla's `AvatarRenderer.getArmPose` reads it: the
`minecraft:consumable` component's `animation` (`eat`, `drink`, `block`, `bow`, `trident`, `crossbow`, `spyglass`,
`toot_horn`, `brush`, `bundle`, `spear` or `none`), else `block` for an item with `minecraft:blocks_attacks`. A content
item with `"minecraft:consumable": { "animation": "toot_horn", "consume_seconds": 7 }` raises its arm like a goat horn
while it is used, for players and in other players' views.

`arm_pose` names the pose a humanoid's arm takes holding the item, in place of what vanilla gives it, for as long as
the item is in that hand (a used item's animation included): one of vanilla's `HumanoidModel.ArmPose` names, `empty`,
`item`, `block`, `bow_and_arrow`, `crossbow_hold`, `crossbow_charge`, `throw_trident`, `toot_horn`, `spyglass`, `spear`
or `brush`. A name that is no pose fails the mod's load, and an item without the key poses as before. It applies to
player models, in the first person's own third-person view and in other players'; `spear` poses an arm only for an item
with a kinetic weapon. A code mod that must decide by stack, hand or entity answers the `get_arm_pose` hook instead,
which wins over the declared key.

Code mods can also register a namespaced custom pose once in `Hooks::register` through
`Registrar::register_arm_pose("mymod:flip", uses_both_arms, affects_offhand)`. Keep its
`CustomArmPose` token and return `ArmPose::Custom(token)` from `get_arm_pose`. The two
flags independently control the humanoid's two-arm ordering and whether the other
hand's pose gives way. The token carries these flags as Wire data, so the pose's
flag getters do not require a registration table inside a wasm guest. Duplicate, malformed and foreign-namespace ids refuse registration.

In `arm_pose_transform`, match `event.pose` to that token and set `event.angles.right`
or `event.angles.left` to absolute `[pitch, yaw, roll]` in radians. `event.right_arm`
identifies the physical arm; `event.humanoid` supplies both stacks, the use state,
and the poses selected after `get_arm_pose` answers. Transformers follow vanilla's
physical-arm application order and do not run for a suppressed pose.
Each non-finite angle leaves the base model component unchanged. The transform runs
only for selected registered poses, on local players, remote players and humanoid mobs;
swing and mob-specific animations run afterward and can change those angles.
Native and wasm mods use the same registration, token and Wire angle value.

```json
{ "template": "minecraft:stick", "arm_pose": "toot_horn" }
```

An item can place a block by naming it with `block`, whether it is a vanilla block or a declared mod block:

```json
{ "template": "minecraft:wheat_seeds", "block": "ruby:crop" }
```

This uses the block's placement state and survival rules and consumes the item outside creative mode. Add seeds to
`minecraft:villager_plantable_seeds` for farmers to plant them. The mapping does not change what the block drops or
what Pick Block gives.

An item whose template is `minecraft:fishing_rod` (and no `block`) is a fishing rod, as a NeoForge mod's
`new FishingRodItem(...)` is: it casts, floats, bites, reels in and wears as vanilla's rod, its item model's
`minecraft:fishing_rod/cast` is true while its bobber is out, and `player_fish` hears it. List it in
`#minecraft:enchantable/fishing` for Lure and Luck of the Sea, as vanilla's rod is. Other behaviour that vanilla ties
to an item's class, such as a bow's draw or a shield's block, belongs to vanilla's item alone; components
(`minecraft:tool`, `minecraft:consumable`, `minecraft:equippable` and the others) carry over for every template.

```json
{ "template": "minecraft:fishing_rod", "components": { "minecraft:max_damage": 128 } }
```

Code mods register component types through the `component_types` hook before content loads.
A content item can set a registered type with a JSON value, such as `"sample:charge": {"charge": 42}`.
JSON values become NBT values. Values must fit the network NBT limits and
round-trip through saved NBT; negative zero is not supported. A key such as
`"!sample:charge": {}` removes the template's default. Unknown types fail when Horizon builds the content root;
`cargo horizon-mod check` cannot validate types supplied by code at runtime.

`crafting_remainder` names what the item leaves in the crafting grid when a
recipe uses it, as a milk bucket leaves a bucket (vanilla's
`Item.Properties.craftRemainder`, not a data component): a vanilla item or
one of the mod's own, refused at load otherwise. It holds on the crafting
table, the inventory grid, the crafter and as furnace fuel (the last of the stack leaves it in
the fuel slot, a stack with more left drops it), not in a brewing stand. What the item leaves once eaten
or drunk is the `minecraft:use_remainder` component instead:

```json
{ "template": "minecraft:mushroom_stew", "crafting_remainder": "minecraft:bowl" }
```

A block's item takes the same `components`, over the components of its
template block's item; a block with `"item": false` can't have them. Block files
have no `max_stack_size` or `rarity` keys, so those two go in `components` here
(an integer 1 to 99, and one of `common`, `uncommon`, `rare`, `epic`):

```json
{ "template": "minecraft:iron_block",
  "components": {
    "minecraft:max_stack_size": 16,
    "minecraft:damage_resistant": { "types": "#minecraft:is_fire" } } }
```

A block that joins its neighbours in six directions (a cable, a pipe) copies
`minecraft:chorus_plant`, vanilla's `PipeBlock`, and names the block tag it
connects to besides itself:

```json
{ "template": "minecraft:chorus_plant", "connects_to": "#mymod:cable_connects" }
```

It keeps the chorus plant's six sides but none of its rules: it needs no
support, and each side is joined when the block there is the same block or in
the tag, on placement and whenever that neighbour changes. Its shapes are the
chorus plant's (10 pixels across) unless it sets `"thickness"`, 2 to 14
pixels: its outline and collision are then built as `PipeBlock` builds its
own, a core and an arm to each joined side.

Content-only, native, and Wasm mods all declare new creative inventory tabs in
`data/<id>/horizon/creative_tab/*.json`. A file such as `creative_tab/gems.json`
defines `<id>:gems`. It supplies a title, the item on the tab's button, and the
items to display in order. Items the game doesn't have are left out.

```json
{ "title": "Ruby", "icon": "ruby:ruby", "items": ["ruby:ruby", "ruby:ruby_block"] }
```

For an icon with item components, use an object instead of an item ID string.
The icon is a stack of one; `components` is an optional map from namespaced
component IDs to JSON values. One icon's components do not change the item
listed in `items` or its defaults elsewhere.

```json
{
  "title": "Ruby Gems",
  "icon": {
    "id": "ruby:ruby",
    "components": {
      "minecraft:enchantment_glint_override": true
    }
  },
  "items": ["ruby:ruby", "ruby:ruby_block"],
  "before": "gem_tools:extras"
}
```

Each `items` entry may be a plain item ID or the same `{id, components}`
object as the icon. An object with no `components`, or an empty map, is the
plain item. Mix both forms in one list: a plain item and a variant of that
item can both appear, and duplicates stay in file order. Items the game
doesn't have are left out, whether the entry is a plain ID or an object.

```json
{
  "title": "Ruby Gems",
  "icon": "ruby:ruby",
  "items": [
    "ruby:ruby",
    {
      "id": "minecraft:potion",
      "components": {
        "minecraft:potion_contents": { "potion": "ruby:haste" },
        "minecraft:custom_name": { "text": "Ruby Haste" }
      }
    },
    "ruby:ruby_block"
  ]
}
```

Object `items` entries are an addition to content API `0.2`. Object entries
need a build with this reader; older builds cannot read them, and an older
`0.2` reader rejects the package's content. Keep the string form while older
readers are supported.

Custom tabs appear after vanilla's tabs, ten to a page. The buttons above the
inventory turn the pages. Use `before` or `after` (or both) to name another
custom tab by its full ID. Vanilla positions are unchanged. When several tabs
can be placed next, the game uses mod load order, then file path order within
each mod. An anchor in your own namespaces must exist; other mods' anchors are
optional and ignored if the named tab isn't loaded. Cycles are errors.

The title is a lang key or English text: `"title": "itemGroup.ruby"` uses that
key from the mod's lang files. A lang file's `itemGroup.<mod id>.<file name>`
(`creative_tab/gems.json` →
`itemGroup.ruby.gems`) translates any title.

Put each item you want players to find in a creative tab. Search starts with
vanilla's entries in vanilla order, followed by stacks that mods append to
vanilla tabs. It then lists the mod tabs in tab order, keeping the first copy
of each item and component combination. If you list only named variants,
Search shows only those variants.

Unlike vanilla, Horizon adds one plain stack at the end for each new mod item
that no tab lists. Many published mods rely on this fallback. Removing a
declared variant with a resource pack or hook does not create a plain stack.

A declaration only makes a new tab. To edit any tab, including vanilla tabs
such as `minecraft:ingredients` or a tab declared by another mod, native and
Wasm code can listen to `edit_creative_mode_tab_contents` on either logical side.
Push `CreativeTabEdit` values to `edits` to append a stack, insert it before or
after an anchor stack, or remove a stack. Matching uses the item and components,
not stack count. Search, Hotbar, and Inventory can be edited too; this changes
their catalog contents, not a player's inventory or saved toolbars.
Insertions with no matching anchor or with a stack already in the tab do
nothing.

For vanilla categories, inserts also reach Search near the same anchor if it
is there. A removal drops the matching stack from Search only when no other
category still shows it.

A mod's own tab contributes its finished stacks to Search. Inserts follow the
tab's final order. Removing a stack from that tab removes only its contribution.
If vanilla already lists the stack in Search, edit Search directly to remove it.

Search-specific edits run after the category edits and can change Search
without changing those tabs. Hotbar edits also
apply to the saved toolbar grid while it is open; they do not change the
saved toolbar file. Inventory catalog entries do not modify the survival
inventory grid.

`build_creative_mode_tab_contents` (NeoForge's `BuildCreativeModeTabContentsEvent`)
still works for both native and Wasm mods. It only appends to item tabs on the
client; it does not run on the server or for Search, Hotbar, or Inventory.
Its appends participate in the built catalog once the client has refreshed the
creative screen. The newer hook runs when the catalog is published, whether or
not the player opens the screen. Both lanes use the client's creative mode,
game-master permissions and Operator Items Tab setting for its operator view.

On either side, `ItemsHost::creative_tabs()` reads the active catalog before
code edits; `ItemsHost::built_creative_tabs()` reads the last completed catalog
with those edits. The server's snapshots do not require an inventory screen and
use non-operator permissions. Each method returns a `CreativeModeTabs` snapshot
or `CreativeTabReadError::Unavailable` if that catalog isn't available.
Use `tab(&id)` for a specific tab or `tabs_showing(&stack)` to find tabs
displaying an item and its components. Tab entries expose `display_name`,
`display_items`, and the full `icon` stack. `ItemsClientHost::creative_search_items()`
reads the client's unfiltered Search stacks in order.

Unknown component types in block and item declarations fail content loading unless a code mod registers them.
A creative tab stack with one is left out with a warning in the log, and an icon is shown without its components.
Item-id-specific behaviour does not follow a template: a copy of the trident does not throw.

A mod effect is declared in `data/<id>/horizon/mob_effect/<name>.json` with what vanilla's `MobEffect` takes: its
category (`beneficial`, `harmful` or `neutral`) and its RGB colour (0 to `0xFFFFFF`), which its particles take:

```json
{ "category": "harmful", "color": 9154528 }
```

An optional `sort_order` (an integer) sets where the effect sits among the HUD's icons and the inventory's effect list,
as NeoForge's `IMobEffectExtension.getSortOrder` does: the lists compare it where vanilla compares the colour, and it
is the colour when left out. It is fixed per effect, where NeoForge may answer per instance.

An optional `attribute_modifiers` array attaches vanilla-style attribute modifiers (`MobEffect.addAttributeModifier`)
applied while the effect is active and removed when it expires, scaled by `amplifier + 1`. Each entry gives a known
namespaced `attribute`, a unique namespaced modifier `id`, a finite `amount`, and an `operation` (`add_value`,
`add_multiplied_base`, or `add_multiplied_total`):

```json
{
  "category": "harmful",
  "color": 9154528,
  "attribute_modifiers": [
    {
      "attribute": "minecraft:movement_speed",
      "id": "ruby:effect.bind",
      "amount": -0.3,
      "operation": "add_multiplied_total"
    }
  ]
}
```

It is the effect `<id>:<name>`: `/effect give @s ruby:glow 30` gives it, saves and mobs keep it, and it reaches LAN and
dedicated server players who run the same mods (its network id follows vanilla's). Its name is the translation
`effect.<id>.<name>` from the mod's `assets/<id>/lang/`, its icon `assets/<id>/textures/mob_effect/<name>.png` (18x18,
as vanilla's; without one it draws as the missing texture). The declaration supplies no tick behaviour: a code mod's
`apply_effect_tick` hook gives it one. There `event.heal`, `hurt`, `add_exhaustion` and `eat` act on the holder, and on a
mob `set_delta_movement`, `stop_navigation` and `set_target` do too, applied when the hook returns. A world opened without the mod drops the effect from its players and mobs. Clients join a server
only with the same mods' effects, as with its blocks.

Code mods read a registered type's classification with `effect_key.category(host)`,
which returns `EffectCategory::Beneficial`, `Harmful` or `Neutral`. For an active
instance, use `active_effect.id.category(host)`. The read works on both sides and
returns `None` before the effect registry is complete; it never guesses a category.

A potion is declared in `data/<id>/horizon/potion/<name>.json` with what vanilla's `Potion` takes: a name and its
effects. Each effect has an `id` (vanilla's or a mod's), a `duration` in ticks (-1 for ever) and an optional
`amplifier` (0 to 255, default 0):

```json
{ "effects": [{ "id": "minecraft:haste", "duration": 3600 }] }
```

It is the potion `<id>:<name>`: `minecraft:potion_contents` can name it in recipes, loot tables and commands
(`/give @s minecraft:potion[minecraft:potion_contents={potion:"ruby:haste"}]`), and the potion, splash potion, lingering
potion and tipped arrow of it are in the creative inventory. Arrows are crafted from its lingering potion as from
vanilla's. `name` (default: the file's name) is the end of its translation keys, such as
`item.minecraft.potion.effect.<name>` and `item.minecraft.splash_potion.effect.<name>`, so a long or strong version can
share its base potion's name. A list with no `effects` makes a base potion, as `minecraft:awkward` is.

Brewing it takes `minecraft:brewing` recipes in the mod's `data/<id>/recipe/`. As vanilla's recipes are one per potion,
gunpowder and dragon's breath need their own to make the splash and lingering potions:

```json
{
  "type": "minecraft:brewing",
  "input": { "item": "minecraft:potion", "potion_contents": { "potions": "minecraft:awkward" } },
  "reagent": { "item": "minecraft:emerald" },
  "output": { "id": "minecraft:potion", "components": { "minecraft:potion_contents": { "potion": "ruby:haste" } } }
}
```

A mod entity type is declared in `data/<id>/horizon/entity_type/<name>.json`. It copies a vanilla type:
`minecraft:snowball`, a thrown item projectile, or a living mob (below). A thrown type's `item` is one of the mod's own
items (one type per item), and `damage` (0 by default) is what a hit deals to anything it hits, as `thrown` damage from
the thrower (the snowball's 3 to blazes is not copied):

```json
{ "template": "minecraft:snowball", "item": "ruby:ember", "damage": 2.0 }
```

It is the entity type `<id>:<name>`, with its network id after vanilla's. Using its item throws it as a snowball is
thrown: same speed, spread, sound and cooldown, and one item used outside creative. It flies as a snowball, breaks on
what it hits with its item's crumbs, and is drawn as its item's model (`ThrownItemRenderer`), unless a client
mod registers a renderer for it ([entity renderers](client/entity-renderers.md)). Its name is the translation
`entity.<id>.<name>`. It works in single player, on LAN and on dedicated servers with the same mods. Clients join a server only with the same mods' entity types, as with its blocks. It is saved with its
chunk, `/summon <id>:<name>` makes one, and it has its template's row in `entity-types.json`, with `template` naming
it. A world opened without the
mod keeps the saved ones as they are, frozen in place. A dispenser does not throw it.

A code mod can launch a thrown type with
`host.spawn_projectile_from_rotation(owner, &entity_type, &stack, offset, power, inaccuracy)`.
This is the owner-based `Projectile.spawnProjectileFromRotation` operation, not a summon:
ownership is set before shooting and the existing launch hook runs after insertion.
It supports registered mod thrown types and vanilla snowballs, eggs, pearls, potions,
experience bottles and wind charges. Spread uses the projectile's own random in x/y/z
order, and known owner movement is inherited (vertical movement only when airborne).
It does not consume an item, award use statistics or apply cooldowns; invalid parameters
or unsupported types return `None` without spawning or drawing random values.
The owner must be in the current level; a guest in another dimension is refused.
The carried item count is one; the supplied stack is unchanged. Once the projectile is
in the level, the stack's enchantments run their `projectile_spawned` effects on it, as
vanilla's `Projectile.applyOnProjectileSpawned` does after a throw: in the stack's order,
each effect's requirements tested with the level random just before it applies, and its
own draws from the projectile's random. `ignite`, `apply_impulse`, `play_sound` and an
`all_of` of them apply; `apply_mob_effect` and `apply_exhaustion` do nothing to a
projectile, as in vanilla. A stack with any other `projectile_spawned` effect (blocks,
damage, explosions, particles, summons, functions, item damage) is refused before spawning, so this operation never silently discards one.
Owner launch also refuses unsupported requirement contexts (including entity flags),
and invalid clamped level-value ranges before insertion. Supported requirements
are entity type predicates, random chance, and their boolean combinations.

A living type may set optional `shadow_radius` and `shadow_strength` next to `template`:
`{ "template": "minecraft:zombie", "shadow_radius": 0.2, "shadow_strength": 0.6 }`.
Each omitted value inherits the template renderer's value. Values must be finite and nonnegative;
admission errors name the file. Radius 0 disables its shadow. Radius follows `minecraft:scale`,
baby age scaling and the template's extra baby factors; cube sizes, pufferfish and dragon retain
their renderer rules. The usual visibility, 32-block radius cap and distance fade still apply.

A living type copies a mob, the way NeoForge's `EntityType.Builder.of(Zombie::new, ...)` makes a type of a vanilla
class. Its template can be any hostile mob template — every vanilla `Monster` (`minecraft:creeper`, `minecraft:enderman`, `minecraft:stray`, `minecraft:wither_skeleton`, `minecraft:bogged`, `minecraft:parched`, `minecraft:skeleton`, `minecraft:zombie`, `minecraft:husk`, `minecraft:drowned`, `minecraft:zombie_villager`, `minecraft:zombified_piglin`, `minecraft:piglin`, `minecraft:piglin_brute`, `minecraft:spider`, `minecraft:cave_spider`, `minecraft:blaze`, `minecraft:breeze`, `minecraft:witch`, `minecraft:evoker`, `minecraft:vindicator`, `minecraft:pillager`, `minecraft:illusioner`, `minecraft:ravager`, `minecraft:guardian`, `minecraft:elder_guardian`, `minecraft:silverfish`, `minecraft:endermite`, `minecraft:vex`, `minecraft:warden`, `minecraft:wither`, `minecraft:zoglin`, `minecraft:creaking`, `minecraft:frostbite`, `minecraft:giant`, and others) plus the other hostile mobs (`minecraft:ghast`, `minecraft:hoglin`, `minecraft:phantom`, `minecraft:shulker`, `minecraft:slime`, `minecraft:magma_cube`) — or the neutral `minecraft:wandering_trader` or `minecraft:villager`, or one of the tameable mobs
(`TamableAnimal`), `minecraft:wolf`, `minecraft:cat` and `minecraft:parrot`. A tameable type tames with its template's
item, then sits, follows and teleports to its owner, and fights for it, as its template does. Its owner, sitting state
and its template's own fields (a wolf's collar, a cat's or a parrot's variant) save and load under the type's id. A
tamed wolf type's hits are its owner's, as a wolf's are. A parrot type rides a player's shoulder and comes back off
as itself; drawing it there is its mod's (an [entity layer](client/entity-layers.md)), as vanilla draws only its own
parrot there. Every living type is tracked to clients as far, and as often, as its template. It has no `item` or
`damage`. `attributes`
sets default attribute values that differ from its template's (`EntityAttributeCreationEvent`), by attribute id, and
only for attributes the template has; one it lacks stops the content root's build:

```json
{ "template": "minecraft:zombie", "attributes": { "minecraft:max_health": 40.0, "minecraft:movement_speed": 0.3 } }
```

To add a custom raider to particular waves, set `raid_waves` on its entity type.
This example in `data/guards/horizon/entity_type/sentry.json` adds two sentries to
the second wave and one to the bonus wave.

```json
{
  "template": "minecraft:vindicator",
  "attributes": { "minecraft:max_health": 40.0 },
  "raid_waves": { "2": 2, "bonus": 1 }
}
```

Only `minecraft:vindicator`, `minecraft:pillager`, `minecraft:evoker`, `minecraft:illusioner`,
`minecraft:witch` and `minecraft:ravager` templates can declare `raid_waves`. Use one or more
distinct keys `"1"` through `"7"` or `"bonus"`, each with an integer count from 1 to 16.
Regular waves stop at 3 on Easy, 5 on Normal and 7 on Hard. Only `"bonus"` applies to the extra
wave at omen level 2 or higher, even when that wave is number 4 or 6. Omitted waves get no
additional spawns. Omitting `raid_waves` leaves the type out of wave composition.

After the vanilla group spawns, the server adds these raiders in entity type ID order at
the wave's spawn point with spawn reason `Event`. They keep their own type, attributes and AI.
They can lead under their template's rules, count toward the raid bar and victory, and save
their raid and wave with the mob. Cancelled spawns add no members or health. The existing
`raid_spawn_wave` listener sees the joined members through `RaidRef`. Use a packer and game
that support this field, as older API 0.2 readers reject it.

A living type can declare its own box, `width` and `height` in blocks, as NeoForge's
`EntityType.Builder.sized(width, height)` does. They come together, each finite and above 0, or the content root's
build stops naming the file and the field. Its eyes are then vanilla's default for that box, `0.85 * height`. Left out,
the type keeps its template's box and eyes. The box is what it collides, is hit and fits through gaps with; its model
is still its template's, drawn at the template's size. A rider sits at the top of the declared box, vanilla's default
seat for it, unless `passenger_attachments` places the seats; where the type itself rides, it sits as its template
does:

```json
{ "template": "minecraft:zombie", "width": 0.6, "height": 1.8 }
```

A living type can set `baby` to `true` to be always a baby: `Mob.isBaby()` answers true whatever
the mob's age, so baby dimensions, voice pitch, shadow age scaling and baby behaviour apply. Left out or `false` is
not always a baby; `null` and non-booleans are refused, and thrown types cannot set the key. A template with no baby
model of its own (a creeper, enderman or skeleton, for example) draws its adult model at the species' baby scale
unless the type registers its own entity renderer; declare half-size `width` and `height` for its box and use
`MobRef::set_baby` only to keep it a baby (`false` is refused, `true` succeeds).

A living type can set `experience_multiplier` to a finite number 0 or more; omitted is 1.0, and thrown types cannot
set it. The mob's experience reward (`getExperienceReward`, after its template's own bonus) is multiplied by it,
truncated to an integer, and capped at 1,000,000 (the direct-award API's bound): `min((base * multiplier) as i32,
1_000_000)` (a creeper's 5 with 2.5 gives 12). The cap keeps a death's orbs and a sculk catalyst's cursors bounded:

```json
{ "template": "minecraft:creeper", "baby": true, "width": 0.3, "height": 0.85, "experience_multiplier": 2.5 }
```

The hostile mob templates and the `baby` and `experience_multiplier` keys are additions to content API `0.2`
(2026-12-22, #26614). A package that uses them needs a Horizon build from that date or later; an older `0.2` reader
rejects the package's content, so test the package against that build or newer.

A living type can set optional `allowed_in_peaceful` to `true` or `false` (`EntityType.isAllowedInPeaceful`). Left out,
it inherits its template's Peaceful eligibility; `null` and non-booleans are refused, and thrown types cannot set the
key. The flag governs ordinary spawning, Peaceful despawn, spawn egg use/dispensing/prediction, `/summon`, and tooltips.

A living type can change how it pushes against other entities. Each option takes a boolean.
Omit either one to keep the template's rule. Thrown types reject both options.

- `is_pushable` gives a constant answer to `Entity.isPushable`. Set it to `false` to
  keep the mob out of other entities' push queries and prevent recoil when it shoves them.
  Set it to `true` to let other entities push it even on a ladder.
- `do_push` set to `false` leaves `LivingEntity.doPush` empty. The mob skips its own
  shove but still checks for crowding damage. Other mobs can still push it if it is pushable.

For a statue that neither shoves passersby nor moves when they walk into it, set both to `false`.
Movement from AI, gravity and knockback still follows the template.

```json
{ "template": "minecraft:zombie", "is_pushable": false, "do_push": false }
```

A living type can set `sounds.ambient`, `sounds.hurt`, `sounds.death` and `sounds.step`:

```json
{
  "template": "minecraft:wandering_trader",
  "sounds": {
    "ambient": "bird:entity.vulture.ambient",
    "hurt": "bird:hurt",
    "death": "bird:death",
    "step": "none"
  }
}
```

Each omitted slot inherits the template's existing selection, including runtime choices
such as a villager's trading voice and the supporting block's footstep sound. An explicit
full `namespace:path` id selects that sound event from the resource packs; `"none"` mutes
only that slot. Omission and `"none"` are different: a villager with no step override
plays `minecraft:block.stone.step` on stone. Invalid ids stop content admission,
with the entity and sound slot in the error. These four slots cover ordinary ambient,
hurt, death and footstep playback; additional events such as trading interactions or
projectile attacks keep their existing sounds. Native and wasm packages use this same
content definition and resource table.

`sounds` can also tune step playback and voice parameters:

```json
{
  "template": "minecraft:wandering_trader",
  "sounds": {
    "step": { "sound": "bird:step", "volume": 1.0, "pitch": 0.8 },
    "volume": 0.25,
    "voice_pitch": 0.5,
    "ambient_interval": 200
  }
}
```

- `step` accepts `{ "sound": "<namespace:path>", "volume": <number>, "pitch": <number> }` in addition to a plain sound id (which plays at volume `0.15` and pitch `1.0`) or `"none"`.
- `volume` overrides the mob's overall sound volume (`LivingEntity.getSoundVolume()`).
- `voice_pitch` overrides the adult base pitch (`1.0` by default); babies scale their template's baby factor by this base.
- `ambient_interval` overrides the mob's ambient sound interval in ticks (`Mob.getAmbientSoundInterval()`).

`step.volume`, `step.pitch`, `volume` and `voice_pitch` must be finite `f32` numbers, and `ambient_interval` must fit in an `i32`. Omitted keys keep the template's defaults.

A native mod gives a living type rules of its own each tick, as a Java mod overrides `Entity.tick`: attach an
[entity part](../concepts/parts/entity-parts-and-mob-goals.md) to the type and implement `general_entity_tick`. It
runs once per tick for each mob of the type that ticked, right after its template's own tick and before its
`entity_tick_post`, with a `ServerHost` to write with; a mob whose `entity_tick_pre` a mod canceled, or that its own
tick removed, hears none. A part attached to a vanilla type (`minecraft:wandering_trader`) hears no such tick. Each
call hands the mob list back to the game for the part, as a per-entity Pre or Post does, so a type with many mobs
pays for that on each of them.

A code mod can also register an attribute type of its own with `Registrar::declare_attribute(path, default,
min, max, syncable, sentiment, tooltip)` (vanilla's `RangedAttribute` in the attribute registry). Only both-side
packages may declare attributes; client-only packages refuse with `WrongSide` so extra
client mods cannot shift packet IDs. `mod_api::Sentiment` is `Positive`, `Negative`, or `Neutral`.
The id lands in the
mod's namespace, the bounds and default follow `RangedAttribute`'s own checks, `syncable` decides whether the
value syncs to clients, and `sentiment` (POSITIVE by default) colors the attribute's tooltip lines. The declared
attributes append after the vanilla ones in the attribute catalog — sorted by declaring mod id, then attribute
id, so the network ids are the same on every side running the same mods — before entity attribute rows resolve,
so a mod's entity set may name its own new attribute. Values sanitize through the definition (NaN maps to the
minimum, everything else clamps), and saves, item modifiers and the sync set carry the attribute by its string
id.

`tooltip` (`mod_api::AttributeTooltip`, `Default::default()` for vanilla's look) sets how the attribute's
modifier lines read on item tooltips, as NeoForge's `IAttributeExtension` does:

- `display: AttributeDisplay::Percentage` (NeoForge's `PercentageAttribute`) shows added values as percentages
  too, so `+0.05` reads `+5% Swim Speed`. `AttributeDisplay::Boolean` (`BooleanAttribute`) shows an added
  value above zero as enabled and any other as disabled (`horizon.attribute.modifier.enabled` and
  `.disabled`). `Ranged`, the default, is vanilla's.
- `base_modifier: Some("mymod:base_mana")` (`getBaseId`) makes a modifier with that namespaced id read as the
  green total of the player's base value and its amount, as attack damage's base modifier does. The recipe
  search, which has no player, shows it as a plain line. A base modifier that is not a namespaced id refuses
  with `InvalidId`.
- With advanced tooltips (F3+H), a mod attribute's line is followed by its modifier id, as NeoForge's default
  `getDebugInfo` does. There is no per-attribute callback for it.

The display is fixed per attribute type: NeoForge's `toValueComponent` and `toComponent` callbacks, and its
merged attribute tooltips (`getMergedStyle`), have no counterpart.

A code mod can widen the bounds of an attribute that already exists, vanilla's or another mod's, with
`Registrar::widen_attribute_bounds(id, min, max)` (Java mods use a mixin or an access transformer on
`RangedAttribute.minValue` / `maxValue`): an RPG mod lets `minecraft:max_health` go past 1024 with
`widen_attribute_bounds("minecraft:max_health", 1.0, 1e6)`. Every mod's asks join the catalog once, at load, after
the declared attributes: the bounds become their union (the lowest `min`, the highest `max`, never narrower than the
attribute's own), whatever the load order, so an ask narrower than another mod's is a silent no-op. The default never
moves. Every clamp and check of the value reads the catalog, on both sides: the player's and mobs' attributes, the
LAN record check, the sync. Only both-side packages may widen bounds (`WrongSide` otherwise); a non-finite bound
(`NotFinite`) or `min > max` (`InvalidBounds`) refuses at registration, and an attribute the catalog does not have or
a range that leaves the default out refuses the load, naming the mod. A client needs nothing more than the mod-set
check it already passes at join: a client without the mod cannot join. A save keeps a base past vanilla's bound while
the mod is there; once it is gone, the load clamps the base into the bounds and logs it, once per attribute in each
world load.

A code mod can declare a datapack registry of its own with `Registrar::declare_datapack_registry(path, sync,
fields)` (NeoForge's `DataPackRegistryEvent.NewRegistry`).
`path` lands in the mod's namespace (`spell` of `example` is `example:spell`), and `fields` is a flat record
schema: `Bool`, `Int { min, max }`, `Float { min, max }`, `Text { max_len }`, `Identifier` or `Reference { registry }`,
each required or given a default. Entry `addon:fire` is `data/addon/example/spell/fire.json`
(`DatapackRegistryDeclaration::entry_file`), the registry's namespace being a folder as NeoForge's modded
registries have it. The game decodes entries against the schema without running mod code, so native and wasm
mods get the same bounds: an undeclared key, a missing required key, a wrong type or an out-of-range value fails
the entry, and a default never stands in for invalid data. The engine adds no entry-size or field-count limit
of its own. Only both-side packages may declare registries. The game loads entries from mod content and enabled data packs.

Use the host's `level_datapack_entries(level, registry)` to list sorted entry IDs,
`level_datapack_handle(level, registry, entry)` to obtain a `DatapackHandle`, and
`level_datapack_read(level, &handle)` to copy decoded fields in schema order as
`Vec<(String, DatapackValue)>`. Reads do not access disk. Handles fail with
`StaleGeneration` after a reload or `WrongSession` in another world session.
Unknown registries and stale or parked levels return `UnknownRegistry`; absent entries return
`MissingEntry`. Listing returns `None` for an unavailable level or registry. Clients see only
registries declared `Required` or `Optional` that their server sends at join and reload.

A code mod can also use `Registrar::declare_entity_attributes(path, template, attributes)` during registration.
That declaration starts from the vanilla template's attribute row, replacing the content row's overrides.
Declared bases remain available to base-value reads, but computed values and spawn fields clamp them to each
attribute's vanilla range (for example, `minecraft:max_health` is clamped to 1–1024).

To give an existing type, vanilla or a mod's, an attribute it lacks, a code mod calls
`Registrar::modify_entity_attributes(entity, attributes)` (NeoForge's `EntityAttributeModificationEvent`) during
registration. Each attribute takes its base, or with `None` the attribute's own default. It changes the type's
default after every declared set, so entities created after load have it; a later addition of the same attribute
wins. A living type defined only by a content file already has its own attribute supplier, built from its template
and content overrides, so it can be extended without a code declaration. An attribute the game does not know, or a
nonliving type without an attribute row, stops the resource load:

```rust,ignore
registrar.modify_entity_attributes(
    "minecraft:zombie",
    vec![("minecraft:luck".to_string(), Some(2.5))],
)?;
```

It is a mob of its template's class under its own id, `<id>:<name>`: the template's size, model, texture, sounds and
behaviour, with its own attributes. It saves what its template's class saves under its own id (a zombie's `IsBaby`,
`CanBreakDoors` and conversion times) and loads back as itself. Its entity data is its template's class's. Its loot
table is its own, `<id>:entities/<name>` (vanilla's `EntityType.getDefaultLootTable`). It is not in vanilla's entity type
tags (`#minecraft:undead`, `#minecraft:zombies`...) unless the mod adds it. Its row in `entity-types.json` is its
template's, with `template` added and its attributes in place of the template's. To draw a custom model or texture,
a client mod registers a renderer for it ([entity renderers](client/entity-renderers.md)); the content declaration
inherits the template's goals.

#### Menu types

A mod menu type (vanilla's `MenuType`) is declared in `data/<id>/horizon/menu/<name>.json`: its container's slot count
(1 to 256), the data slots its menu syncs (`ContainerData`, 0 to 256, 0 by default), and the slots players only take
from (`results`, as a furnace's result slot):

```json
{ "slots": 9, "data_slots": 2, "results": [7, 8] }
```

It is the menu type `<id>:<name>`, with its network id after vanilla's. A content mod's block names the menu it
opens in its block file, instead of a native mod's `block_container` call:

```json
{ "template": "minecraft:barrel", "menu": "ruby:press" }
```

The name must be one of the mod's own `menu/` declarations, or the mod is refused as it loads. Right-clicking the
block opens that menu on a container of the menu's slots, held by the block's block entity, which a block that has
never been opened does not have. A block whose template holds items in vanilla (`minecraft:chest`, `barrel`,
`hopper`, a furnace) needs no `menu` at all: it opens its template's container, as a chest of the mod's own does.
A mod block's container opens it when its
`menu` names it with as many slots ([native mods](native-mods.md), `r.block_container(&block, container)`). The menu holds
its slots, then the player's 36. A shift-click from the inventory goes to the first slots with room, never a result
slot, and one on the container goes to the inventory, as a chest's does. `results` fence players only: hoppers follow the
container's faces and `inputs`, so leave result slots out of `inputs`. The data slots are the block entity's `data`
(`i32` each: vanilla's 16-bit short on the network, and a Horizon client gets values outside it, and slots that
change together, whole on `horizon:menu_data`), all sent when it opens, then each change. A Horizon client shows it through the
mod's own screen (`screen`); without one it closes again. Clients join a server only with the same mods' menu
types, as with its blocks, and a client that isn't Horizon's is never sent one: the block opens nothing for it. Its
clicks run on the server's vanilla menu engine (`menu::Kind::Mod`), shift-clicks routed as `ChestMenu`'s, and a native
mod can decide what a slot takes in code with `menu_slot_rules` ([hook notes](https://github.com/horizon-rust/horizon/blob/main/crates/horizon-mod-vocab/src/hooks/menu_slot_rules.rs))
and how far away the menu stays open with `menu_still_valid` ([hook notes](https://github.com/horizon-rust/horizon/blob/main/crates/horizon-mod-vocab/src/hooks/menu_still_valid.rs)).
The declaration specifies per-slot rules through `results`; clicks are handled by the server.

To animate a lid, listen for `mod_container_viewers` on the server. Open it when `previous` is zero
and close it when `viewers` reaches zero. The count includes non-spectator players and copper golems.
Opening and closing change it immediately. While the container is open, a recheck every five ticks
catches viewers who leave without closing. Sculk sensors can hear `minecraft:container_open` on the
first open and `minecraft:container_close` on the last close if the block is still there.

##### Lending ingredients and linking containers

For a mod crafting menu, a server `recipe_sources` listener can lend the chest
beside its machine to recipe-book placement and transfer checks:

```rust,ignore
#[mod_api::horizon_mod]
impl mod_api::Hooks for Machine {
    fn recipe_sources(
        &self,
        _host: &mut dyn mod_api::ServerHost,
        event: &mut mod_api::RecipeSourcesEvent<'_>,
    ) {
        if event.menu == "machine:crafting" {
            let [x, y, z] = event.pos;
            event.sources.push([x + 1, y, z]);
        }
    }
}
```

`player` is the requesting player's UUID; their state is not swapped in. The
engine uses the player's inventory first, then answered containers in mod/push
order. It silently skips the open machine itself, duplicate positions (first
wins), missing or non-lendable containers, and anything after 64 accepted
containers. Chest-like block entities (including barrels, shulkers, hoppers,
dispensers and droppers) and mod containers' declared slots can lend. No answer
keeps vanilla placement. The engine owns ingredient removal, container
write-back and `container_changed` notifications, not the listener.

`menu_links` has the same input fields and an append-only `links` output for menu
types declaring linked slots. It silently skips `pos`, duplicate positions, missing
or non-lendable containers, and positions after 64 accepted containers
(`MAX_MENU_LINKS`), preserving first-accepted answer order. It refreshes the named containers' displayed items
in the same server tick. `recipe_sources` is asked per player action, never per
tick; `menu_links` is asked per open linked mod menu each tick, only when a mod
subscribes. With no listener its tick path does no work or allocation. Both hooks
are public server collect hooks with identical native and wasm behavior.

#### Namespaces and limits

The fence: files go in the mod's own namespaces (`assets/<id>/`,
`data/<id>/`, and those its manifest lists), plus additions to vanilla tags
(`data/minecraft/tags/`), to the convention tags NeoForge and Fabric mods
share (`data/c/tags/`), to the blocks villagers of each job also work at
(`data/horizon/tags/block/villager_secondary_poi/<job>.json`), to the golem-head tag
(`data/horizon/tags/block/golem_heads.json`), sources added to vanilla's atlases
(`assets/minecraft/atlases/`), which follow vanilla's own as a reload appends them, and a vanilla item's model
definition (`assets/minecraft/items/<item>.json`, flat, one file per vanilla item), which changes how that item is
drawn; the models and textures it names may be the mod's own or vanilla's.
Templates and `sounds` name vanilla blocks; unknown keys are refused.

Some Java mods ship their files under other names than their mod id (Towns and Towers, mod id `t_and_t`, under
`kaisyn` and `towns_and_towers`). A content mod lists those in its manifest:

```toml
id = "t_and_t"
api = "0.2"
capabilities = ["registries"]
namespaces = ["kaisyn", "towns_and_towers"]
```

A listed namespace is the mod's as its id is: its `assets/` and `data/` files load, and the game reads its tags,
recipes, names and loot. Blocks, items, creative tabs, mob effects, entity types and menu types may be declared in
`data/<owned_namespace>/horizon/`. The same owned set governs code declarations.
For example, a package with ID `ported_farmersdelight` and
`namespaces = ["farmersdelight"]` can declare `farmersdelight:cooking_pot`
and its `farmersdelight:` block entity type without changing saved-world IDs.
The namespace collision fence applies. `minecraft`, `c` and
`horizon` cannot be listed. Two mods that are on may not own the same namespace (one's id or listed namespace being
the other's): the game keeps the first in load order and leaves the other's content out, with "mods A and B both use
the namespace N; turn one of them off" in the log. Paths use vanilla's resource characters, at most 262,144 files (override with `HORIZON_MAX_CONTENT_FILES`; an invalid or zero value falls back to 262,144), 16
MiB each and 512 MiB in all. A mod whose content is refused is left out, with the reason in the log. The game reads
this content into its block and item tables (`horizon_client::mod_content`, [modpacks.md](https://github.com/horizon-rust/horizon/blob/main/docs/modpacks.md)). A tag entry
naming an id nobody registers (a block a port left out, another mod's item) is dropped, so the rest of the tag
loads; vanilla would drop the whole tag.

Common convention tags have default members even without a content mod. For example, `#c:ingots/gold`
includes gold ingots, `#c:rods/wooden` includes sticks, and an enchantment provider can use
`#c:increase_block_drops` for Fortune. Mods can borrow the names from `mod_api::convention_tags`
(`tags.key(&convention_tags::item::INGOTS_IRON)`). The names stay the same across reloads;
membership follows the active packs. Replacing a material tag also changes its parent, such as `#c:ingots`.

Tags merge as a data pack's do. Every mod's file for one tag (vanilla's `data/minecraft/tags/`, the convention
`data/c/tags/`, or another mod's) adds its values after vanilla's and the mods' before it, in load order. A file with
`"replace": true` first drops what came before it, vanilla's entries and the earlier mods', and the mods after it
add theirs, as a higher data pack does. Since the result depends on load order, the game says so in the log:
"mod towns replaces data/minecraft/tags/worldgen/biome/has_structure/village_plains.json: vanilla's entries and those
of adds are left out, ...". Only tags, `assets/minecraft/atlases/` files and `assets/minecraft/items/<item>.json` item definitions may use the `minecraft` namespace; other content stays in owned namespaces.

**Connecting a block to fences, walls or panes**

To make a narrow post connect to oak and other wooden fences, add its id to both
`data/minecraft/tags/block/fences.json` and `data/minecraft/tags/block/wooden_fences.json`:

```json
{ "values": ["mymod:rope_post"] }
```

Use only `fences.json` to join nether brick fences. A fence checks that the neighbour is in
`minecraft:fences` and that both blocks agree on membership in `minecraft:wooden_fences`.
A sturdy face toward the fence can also connect, subject to vanilla's connection exceptions.
Fence gates use their own orientation rule.

Use `data/minecraft/tags/block/walls.json` for a narrow block that should join walls, iron bars
and glass panes. The tags tell vanilla neighbours to draw their arms. Give the custom block
its own model and shapes for any arms it needs to draw.

Enchantments use vanilla files at `data/<namespace>/enchantment/<name>.json` (subfolders keep their path in the id,
`<namespace>:<sub>/<name>`), with the mod's own tags in `data/<namespace>/tags/enchantment/` and its English names
(`enchantment.<namespace>.<name>`) in `assets/<namespace>/lang/en_us.json`. They join vanilla's in the enchanting
table, the anvil, loot, commands and the registry a server sends its players, whose data no client knows, so it is
always sent. An enchantment reaches the enchanting table through vanilla's tags (`data/minecraft/tags/enchantment/
in_enchanting_table.json` and the others), which a mod adds to as any tag. A world's data pack replaces a mod's
enchantment of the same id. What an enchantment does beyond vanilla's effect components is the mod's code: a native
hook reads the held stack's enchantments, or claims a `post_attack` effect of its own kind
([enchantment effect kinds](items/enchantment-effect-kinds.md)).

Armor trims use vanilla's `data/<namespace>/trim_material/<name>.json` and
`data/<namespace>/trim_pattern/<name>.json`. World data packs can replace those entries
on the server, which sends their registry IDs when players join. For rendering, install
the content mod on the client too. Its `palette_id` names a PNG in `textures/palettes/`
and its `asset_id` names a pattern in `textures/trims/entity/<equipment-layer>/`. To
color an item icon, add a `paletted_permutations` source to `assets/minecraft/atlases/items.json`
and a `minecraft:trim_material` select case for the full material ID in the armor's item definition.

A mod adds to structure sets, template pools and processor lists that are not its own (vanilla's villages, another
mod's houses) with a set, pool or processor list file in its own namespace holding `horizon:add_to`, a key vanilla data
never has. Its entries are appended to each set, pool or list named, after every mod's own files, by
`horizon:priority` (lower first, 1000 when it has none), then in mod and file order; the file is no set, pool or list
itself. A name nobody defines is skipped.

```json
{ "horizon:add_to": "minecraft:villages",
  "structures": [ { "structure": "mymod:village_beach", "weight": 10 } ] }
```

A pool addition holds `"elements"` as a pool does, a processor list addition `"processors"`. This is what
Lithostitched's `add_structure_set_entries`, `add_template_pool_elements` and `add_processor_list_processors` modifiers
do on NeoForge and Fabric, and `horizon-port-pack carry` writes the last two from those.

A mod's own configured and placed features (`data/<ns>/worldgen/feature/`, `placed_feature/`) generate in
biomes it does not own (vanilla's) through NeoForge's biome modifiers, files in `data/<ns>/neoforge/biome_modifier/`
(older Forge mods: `data/<ns>/forge/biome_modifier/`, `forge:` types). `add_features` appends its `features` to one
generation `step` of every biome in `biomes`; `remove_features` takes them out of its `steps` (every step when it lists
none); `none` does nothing. `biomes` and `features` are an id, a `#tag` or a list of ids; `biomes` may also be
NeoForge's `any`, `or`, `and` or `not`. Every addition comes before every removal, each in mod and file order, and a
feature already in the step is not added twice. Configured features use 26.3's `worldgen/feature/` directory
(registry `minecraft:worldgen/feature`). A mod's own carvers (`data/<ns>/worldgen/carver/`, 26.3's name for
`configured_carver`) join the root's carvers the same way, so its biomes and carver modifiers can name them. One of a
type the world can't decode, or whose `neoforge:conditions` fail, is left out; a biome naming it drops it once the
world's data packs are in, unless one of them supplies a carver under that id.

Spawn modifiers also apply to those biomes: `add_spawns` appends `spawners` (one object or a list with `type`,
`weight`, `minCount` and `maxCount`) to each entity type's category, converting the count range to 26.3's `count`;
`remove_spawns` removes `entity_types` from every category. `add_spawn_costs` sets `spawn_costs` from `spawn_cost`
(`energy_budget` and `charge`) for its `entity_types`, and `remove_spawn_costs` removes them. Entity type selectors
accept an id, `#tag`, list of ids, or NeoForge's `any`, `or`, `and` or `not`.

Carver modifiers edit the biome's `carvers`: `add_carvers` appends `carvers` (an id or a list of ids) that it lacks, and
`remove_carvers` takes them out. `carvers` may also be a `#tag`. They see the root's carvers and carver tags with the
world's data packs over them, so a carver or tag a pack adds is known to them. NeoForge's docs call these legacy
carvers: noise caves are not carvers.

NeoForge calls a modifier once in each of five phases (`BEFORE_EVERYTHING`, `ADD`, `REMOVE`, `MODIFY`,
`AFTER_EVERYTHING`, in that order; its public biome modifier documentation). Horizon applies every addition, then every
removal, then every `MODIFY` modifier, in mod order within each. NeoForge's own modifier types only add and remove;
`MODIFY` is for the single values (climate, colours) that a mod's own modifier type changes, so Horizon's is its own
type, `horizon:modify_biome`, which sets any of `temperature`, `downfall`, `has_precipitation`, `temperature_modifier`
(`none` or `frozen`) and `effects` colours (`sky_color`, `fog_color`, `water_color`, `water_fog_color`,
`foliage_color`, `dry_foliage_color`, `grass_color`), with vanilla's biome JSON names, on its `biomes`:

```json
{
  "type": "horizon:modify_biome",
  "biomes": "#minecraft:is_forest",
  "temperature": 0.3,
  "has_precipitation": true,
  "effects": { "sky_color": 12632319, "grass_color": "#80a0ff" }
}
```

What the file leaves out stays. A colour is an integer 0 to 0xFFFFFF or `#rrggbb`; the biome keeps `#rrggbb`, with the
sky, fog and water fog colours as its `minecraft:visual/...` attributes, where 26.3 keeps them. A value of the wrong
type, a colour out of range, an unknown colour name or a `temperature_modifier` other than `none` or `frozen` skips that
modifier with a warning naming the mod and file. `BEFORE_EVERYTHING` and `AFTER_EVERYTHING` have no modifier type
here, so the API names no phase for them.

A `null` for `foliage_color`, `dry_foliage_color` or `grass_color` removes that override from the biome's `effects`, so the
colormap tints it again; removing one the biome lacks changes nothing. The other colours are required or are attributes,
so a `null` there skips the modifier with a warning.

In code, these three optional colour overrides are `Option<BiomeColourChange>`:
`Some(BiomeColourChange::Set { rgb })` sets one, `Some(BiomeColourChange::Remove)`
removes one, and `None` preserves it.

A modifier also sets the biome's ambient and music attributes, in an `attributes` object with the vanilla keys and
values of a biome file (`warped_forest.json` has all of them). Each key present replaces the biome's whole value;
the keys it leaves out stay:

```json
{
  "type": "horizon:modify_biome",
  "biomes": "minecraft:plains",
  "attributes": {
    "minecraft:visual/ambient_particles": [{ "particle": { "type": "minecraft:ash" }, "probability": 0.25 }],
    "minecraft:audio/ambient_sounds": {
      "loop": "minecraft:ambient.warped_forest.loop",
      "additions": { "sound": "minecraft:ambient.warped_forest.additions", "tick_chance": 0.0111 },
      "mood": { "sound": "minecraft:ambient.warped_forest.mood", "tick_delay": 6000, "block_search_extent": 8, "offset": 2.0 }
    },
    "minecraft:audio/background_music": { "default": { "sound": "zinc:music.dunes", "min_delay": 12000, "max_delay": 24000 } },
    "minecraft:audio/music_volume": 0.5
  }
}
```

The particle list also accepts `{ "argument": [...] }`.

| Value | Validation |
|---|---|
| Particle or sound | Namespaced ID |
| Particle `probability`, music volume | 0 to 1 |
| Ambient additions | One object or a list; any finite `tick_chance` |
| Ambient mood | Requires sound, `tick_delay`, `block_search_extent` and `offset` |
| Music `default`, `creative`, `underwater` | Requires sound and nonnegative `min_delay` and `max_delay`; delays need not be ordered |

 Any other attribute, or a value that is not valid, skips the modifier with a warning naming the mod,
file and attribute. A client plays these from the biome data the server sends. In code, `ModifyBiome` has
`ambient_particles`, `ambient_loop`, `ambient_additions`, `ambient_mood`, `background_music` and `music_volume`; the
three ambient sound fields together make the one `ambient_sounds` value, and a value out of range refuses the mods at
startup.

**When they apply.** Modifiers are applied while the world's worldgen data is loaded, before any chunk is generated: the content build writes the modified biomes into the content root, and when a world opens, `horizon_client::vanillagen::biome_modifiers_over_packs` applies them again over the world's data packs (`shared_data_with` for the generator, `packed_biomes` for the game's biome table), so a pack that replaces a vanilla biome keeps the mods' changes and a pack's own biome a tag selects gets them. Modifiers a mod declares in code (`Registrar::declare_biome_modifier`) register before any world opens and are read at the same moment. The generator's data is loaded once per bundle and set of packs and shared by the world's dimensions, so a modifier never applies halfway through a world. The dedicated server is the same game run headless (`horizon-client --dedicated`, [server.md](https://github.com/horizon-rust/horizon/blob/main/docs/server.md)), so it takes this path too; `horizon-server` only supervises it.

A biome holder set can also use Horizon's own `horizon:climate` type, alone or nested in those boolean sets; it is not
a NeoForge format. It filters each biome's base `temperature` and `downfall` (the names in
[Fabric's public biome weather API](https://maven.fabricmc.net/docs/yarn-1.21-rc1+build.1/net/minecraft/world/biome/Biome.Weather.html)),
not its positional temperature. Each range takes `min`, `max`, or both, inclusive; an omitted bound is unbounded. At
least one field and one bound per range are required. Unknown keys, non-numbers and inverted bounds stop the content
load. Climate sets apply only to `biomes`, not `features`.

```json
{ "type": "neoforge:and", "values": ["#minecraft:is_overworld",
  { "type": "horizon:climate", "temperature": { "min": 0.8 }, "downfall": { "max": 0.5 } }] }
```

```json
{ "type": "neoforge:add_features", "biomes": "#minecraft:is_overworld",
  "features": "zinc:ore_zinc", "step": "underground_ores" }
```

A code mod declares the same modifiers without a file: `Registrar::declare_biome_modifier(path, modifier)` takes a
`BiomeModifier` (its `biomes`, and an operation: `AddFeatures`, `RemoveFeatures`, `AddSpawns`, `RemoveSpawns`,
`AddSpawnCosts`, `RemoveSpawnCosts`, `AddCarvers`, `RemoveCarvers` or `ModifyBiome`, whose `Option` fields are the
values above). `BiomeModifier::json` renders it as the file above, so a declared modifier and
a shipped one are applied by the same code, in the same order (additions first, then removals, then modifications, mods in dispatch
order, declarations in registration order). An id outside the mod's namespace or that is not a file path, a repeated
id, an empty list, a name that is not namespaced, an unknown generation step, a spawner of weight 0 or with its
smallest group above its largest, a spawn cost that is not finite, a climate number that is not finite, a colour above
0xFFFFFF and a temperature modifier other than `none` or `frozen` refuse the mods at startup, naming the mod.
Declared modifiers apply when the world loads, through the same content loader as file modifiers, to both the
generator and the game's biome table, including when no data pack is enabled.

`Registrar::declare_biome_modifier_selecting(path, selector, operation)` takes a `BiomeSelector` instead of a
`biomes` list: `BiomeSelector::including([..])` or `BiomeSelector::everywhere()`, then `.excluding([..])`. A biome matches when it is in `include` or `all` is set, and it is not in `exclude`; exclusion by id or tag wins over every inclusion, including `all`. The
selector resolves against the world's final biomes and merged tags when the tables build, so biomes other mods
and packs add are matched without being listed. An included biome or tag the world lacks is skipped with a log
line, an excluded one the world lacks is inert, and a selector matching nothing logs that it resolved empty. A defined
exclusion tag that cannot fully expand skips the whole modifier with a log line instead of applying it more broadly. The
selector is code-declared only: a data file naming `horizon:biome_selector` is skipped with a warning.

A modifier changes a biome that already generates. To add a mod's own biomes to the Overworld or the Nether, a code mod
declares a **biome region** instead: `Registrar::declare_biome_region(path, region)` takes a `BiomeRegion` (its
`dimension`, `minecraft:overworld` or `minecraft:nether`; a `weight` from 1 to 1000 against vanilla's 10; and its
`points`, the same `BiomePoint`s as a mod dimension's). An area belongs to one region, and the region's own points
choose the biome there. A malformed or repeated id, an id outside the mod's namespace, another dimension, a weight
outside 1 to 1000, no points or an invalid point refuse the mods at startup, naming the mod. A new world records the
declared regions in `data/horizon/biome_regions.dat`, and from then on that record decides: a changed or added region
reaches an existing world only when its owner opts in, and a world whose region's mod is missing asks before it opens
(a dedicated server reads `[biome_regions] missing = "refuse" | "vanilla"` in `server.toml`).

The modifiers rewrite the biomes when the content root builds, and the generator orders every biome's features as
vanilla's `FeatureSorter` does, so an added feature takes its place in that order (its random seed follows from it). A
biome no modifier names keeps its text, and a world without mods keeps vanilla's biomes byte for byte. A modifier
naming a biome, biome tag, feature, feature tag, entity type or entity type tag the game doesn't have (another mod's, a
`#c:` convention tag), or of an unsupported type (a mod's own serializer), is skipped with a warning
naming the mod and file; the mods load. A malformed modifier of a type
that is read (an unknown step, a missing field, `minCount > maxCount`) stops the build, and the game starts without
content mods ("content mods not loaded: ..." in the log). Feature selectors read vanilla feature tags, not a mod's `placed_feature` tags. Modifiers are reapplied after the world's data packs, so a pack
that replaces a biome keeps the mods' changes too.

**A biome of your own.** A mod's `data/<ns>/worldgen/biome/<path>.json` (any namespace but `minecraft`) adds a biome.
The game loads it into its biome table after vanilla's biomes, sorted by path and then namespace, so vanilla's biome ids
never move. A joining client receives it in the biome registry with its data even when it has the vanilla pack, builds
it from that data, and plays its colours, ambient particles, ambient sounds and music from it; a client with the same
mod already has it. Its network id is its place in the registry sorted by path, then namespace, as in vanilla.
Saved worlds name a column's biomes, not their ids: a world saved before the mod existed holds only vanilla names and
loads unchanged; a world saved with the mod and opened without it reads the mod's biomes as plains, and the next save
writes plains. A mod biome appears in the world only where a dimension's biome source or a worldgen file uses it.

**Terrain of your own.** A mod may ship the files a world data pack would for its own levels and world types, in any
namespace but `minecraft`: `data/<ns>/worldgen/noise_settings/`, `noise/`, `density_function/`, `world_preset/` and
`multi_noise_biome_source_parameter_list/` (its `preset` is `overworld` or `nether`), `data/<ns>/dimension/` and
`data/<ns>/dimension_type/`. `material_rule/`, `material_condition/` and `block_state_provider/` are not read from
mods, and the noise settings' `material_rule` must be the name of one of the game's rules, such as
`minecraft:overworld`, not an inline object. A preset appears under
"World Type" when `data/minecraft/tags/worldgen/world_preset/normal.json` names it. A mod's files sit over the game's and
below the world's data packs, so a pack replaces them, and a pack's `filter` hides them. A dimension the mod
registers in code (`register_dimension`) wins over a file with the same id. Terrain under `minecraft` is not read from mods, since it would
change ordinary worlds; ship that as a world data pack. Terrain in a mod's jar under another enabled mod's namespace
is not read either. Each worldgen file left unread is listed in the content root's
`horizon-mod-content-warnings.txt` and in the log. The game reads all noises and density functions when a world starts,
so when one of a mod's can't be decoded, all of that mod's are left out, with the error in the same place. When a world's pack hides or
replaces something a mod's density function needs, that function is left out of that world. A level the world saved its
own generator for keeps it over a mod's `dimension/` file. A dimension type must have both `min_y` and `height`. A
world saved with a mod's terrain does not open without the mod, or when the mod's dimension type has no valid range.
Nor does a level open with a range that its last saved chunks' blocks don't fit in, wherever that range comes from.

**Choices made on Create World.** Code can give a world preset its own Customize screen: `register_preset_editors` names
the preset and the screen, the screen hooks draw it, and `set_preset_editor_dimensions` changes the new world's dimension
stems. Put your own choices (a size, a depth, an option) in the overworld stem's `generator`, under names in your
namespace; Done saves them with the world. In the world, `world_gen_dimensions` on the server reads them back, on every
start. Read it in `level_load`, which comes before any chunk of the level, and keep what your chunk generator needs, as a
generator has no host of its own:

```rust,ignore
fn level_load(&self, host: &mut dyn ServerHost, event: &mut LevelLoadEvent<'_>) {
    let size = host.world_gen_dimensions().and_then(|stems| {
        match stems.get(&"minecraft:overworld".into())?.get("generator")?.get("example:size")? {
            Tag::Int(size) => Some(*size),
            _ => None,
        }
    });
    // ...
}
```

A pool element may be one of Lithostitched's: `lithostitched:limited` (`delegate`, `limit`, `min_depth`) places its
`delegate` at most `limit` times in one structure start, and `lithostitched:guaranteed` (`delegate`, `count`,
`min_depth`) is tried before its pool's other elements at each jigsaw that reaches that pool (as target or fallback)
until `count` are placed. Neither goes below a piece shallower than `min_depth` (the start is at depth 0).

A structure (and any of its pool elements, in place of the structure's) may hold
`horizon:enhanced_terrain_adaptation`: MoogsStructureLib's terrain kernel, which carves or buries terrain around the
pieces on top of vanilla's `terrain_adaptation`. `kernel_size` and `kernel_distance` shape the kernel; `top` and
`bottom` (`carve`, `bury` or `none`) act above and below a piece's floor; `bottom_offset`, `padding` (`x`, `top`,
`bottom`, `z`) and MoogsStructureLib's `band` (`bottom`, `top`, `piece_heights`) move the box it measures from. On a
structure, `rigid_junctions` adds rigid pieces' junctions as well and `inflate` grows the start's box by the kernel
radius. `kernel_size` 0 is none.

```json
{ "horizon:enhanced_terrain_adaptation": { "kernel_size": 24, "kernel_distance": 24,
    "top": "carve", "bottom": "none", "rigid_junctions": true, "inflate": true } }
```

### Passenger attachment points

An entity type can set `passenger_attachments` to seat offsets relative to its feet.
A list of exactly three plain numbers is **one** `[x, y, z]` point, not three heights.
For multiple seats use nested points, for example `[[1, 2, 3], [-1, 4, 5]]`.
Seats follow passenger order; extra passengers use the last point. Offsets scale with
the entity and rotate with its yaw.

### Custom block-state definition types

Register a type id with `Hooks::register_block_state_models` before client resources
load. Set `neoforge:definition_type` to that id in the blockstate JSON, and answer
`Hooks::instantiate_block_state_definition` on every load and reload. Read the whole
file from `event.config` and enumerate `event.states` in registry order. Append a
`BlockStateModelPick::Model` for each state you choose, with its index, model id,
quarter turns and UV-lock setting; append `Refuse` with a reason to reject a file.
See the generated hook notes for a powered-block example.

A state not picked inherits the lower pack layer's selection when present;
otherwise it draws no model. Pack layers bind independently. An unknown type,
explicit refusal, invalid model, out-of-range state, duplicate state or answer
with no picks rejects the whole layer with a diagnostic, leaving lower layers
available. Vanilla `variants` and `multipart` remain available for ordinary files.

## Per-state light

Blocks in JSON and code can set `state_light`, which overrides `properties.light`.
Use `properties` for an ordered list of state property names, `values` for
comma-separated value tuples mapped to emission (0 to 15), and `default` for
unmatched states. Without a default, every state must match a tuple.
For example, `"state_light":{"properties":["lit"],"values":{"true":15},"default":0}`
makes a lamp dark when unlit and emit 15 when lit. Code uses `mod_api::StateLight`
with the same `properties`, `values` and `default` fields on `Block::state_light`.
