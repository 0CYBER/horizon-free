# Resource packs: what works

Java Edition resource packs load in Horizon: put the folder or `.zip` in `resourcepacks/`, pick it on the Resource Packs
screen (the same screen as vanilla's) or in game, and every loader reloads from it. This page lists everything a
26.4.1 resource pack can change and whether Horizon honours it, with the proof.

## How it works

`packs.rs` finds the packs (`FolderRepositorySource`: folders and zips, plus the built-in Programmer Art and High
Contrast, which only the asset index holds: preparation copies them, `horizon-prepare packs` repairs older resources),
reads `pack.mcmeta` (format range, overlays, filters) and resolves one shared resource view over the
prepared vanilla resources, later packs winning. Folders and open zip files use the same lookup and listing
interface; archive entries stay in their archives. Files vanilla reads as a resource *stack* (language files,
`sounds.json`, font definitions, atlas definitions) are merged layer by layer as vanilla merges them.
Every loader reads that view; `game/world/packs/mod.rs` (`reload_packs`) prepares a new generation on a worker and
publishes it after loading succeeds, as `Minecraft.reloadResourcePacks` does. Readers of the previous
archive generation retain its open files. Prepared registry tables and disposable decoding caches have
separate filesystem locations.

Colour sprite sheets used by the block/item arrays are limited to 32 MiB of decoded
RGBA per sheet; long animation strips count by their actual pixels. The loader
prefetches at most 128 MiB of decoded work and retains up to 512 MiB of native
colour frames. Work that does not fit prefetch still loads on demand in atlas
order. Sprites that cannot fit the retained limit use the usual missing-texture
handling. These are CPU budgets, not the GPU atlas size or limits for optional
LabPBR maps.

Sound effects are limited to 4 MiB encoded Ogg, 16 MiB of decoded samples, and
90 seconds. Entries marked `stream` in `sounds.json` (music, records) are
limited to 24 MiB encoded Ogg and a 192 kHz sample rate, and are decoded while
they play, keeping about four seconds of samples each; they have no duration
limit. An output admits eight live streams per player sharing it. A sound that
exceeds its size or duration limit does not start, and the log names it, once
until the packs are reloaded; a stream over its size or sample rate is named the
same way. Use `stream` for long music instead of buffering it as an ordinary
effect. Vanilla has no such limits. An ordinary effect in stereo at 44.1 kHz
reaches 16 MiB after 47 seconds.

Vanilla 26.4.1's reload listeners (`Minecraft.<init>`, `Gui`, `Hud`): languages, textures, shaders, sounds, atlases,
fonts, grass / foliage / dry foliage colour maps, models (block states, block models, item definitions), equipment
assets, paletted textures, entity and block entity renderers, particles, the game renderer (post effects), the level
renderer, clouds, GPU warn list, regional compliance, splashes and waypoint styles. Every row below comes from one
of them.

The server-offer parity audit records configuration payload channels in its raw traces. For comparison,
it projects out per player only Horizon's `horizon:build` and `horizon:payloads` pair directly before
known-pack selection; vanilla clients ignore those extensions, and the raw transcript keeps both lines.
The pack offer, its place in configuration, and the client's response are compared with vanilla.

## The table

**Works**: Horizon reads it from the pack and draws or plays it like vanilla. **Partly**: some of it.
**No**: ignored (the vanilla version stays). Proof: a parity harness in `tools/` (compares with the pinned 26.4.1
client), a unit test, or the loader reading the resolved resources (vanilla's files go through the same loader, and the
harness named checks that loader against vanilla).

| Feature | Files | State | Proof |
| --- | --- | --- | --- |
| Pack metadata: description, icon, `min_format`/`max_format`, old `supported_formats`, compatibility warning | `pack.mcmeta`, `pack.png` | works | `test_pack_screen_parity`, `test_pack_selection_parity` |
| Overlays per format | `pack.mcmeta` `overlays` | works | `test_resource_pack_parity` (an overlay for 26.4.1 applied, an older one not) |
| Filters | `pack.mcmeta` `filter` | works | `test_resource_pack_parity` (`horizon-client-core/src/pattern.rs` regex subset) |
| Folder and zip packs, order, built-in packs | `resourcepacks/` | works | `test_resource_pack_parity`, `test_pack_selection_parity` |
| Server resource packs: the prompt, the server list's Server Resource Packs setting, download (250 MiB, SHA-1, `downloads/` keeps 20), download toasts, a progress screen while the packs reload, applied on top of the player's packs, removed on leaving | the server's `resource_pack_push`/`_pop` | works | `tools/server_pack_e2e.py` (against vanilla's server and Horizon's), unit tests in `server_packs.rs`; `test_server_resource_pack_parity` for Horizon's server |
| Other namespaces | `assets/<namespace>/` | works | `test_resource_pack_parity` |
| Block states: variants, multipart, weights, rotations, uvlock | `blockstates/` | works | `test_blockstate_model_parity`, `test_model_choice_parity`, `test_blockstate_transform_parity` |
| Block models: parents, elements, rotations, faces, cullface, tint, shade, light emission, ambient occlusion | `models/block/` | works | `test_model_resolution_parity`, `test_model_baking_parity`, `test_section_mesh_parity` |
| Item definitions and item models (all model types, display transforms, tints) | `items/`, `models/item/` | works | `test_item_model_parity` |
| Custom entity models (OptiFine/EMF): a `.jem` reshapes a mob's model layer, with its animations and texture, and the model draws with it (a texture beside the model under `optifine/cem/` or `emf/cem/`, numbered variants' files too, is packed into the entity atlas), or a block entity's model (chests, shulker boxes, banners, heads, bells, books, conduits, decorated pots) with its texture but no animations yet; Entity Model Features' files win over OptiFine's; random models: a `<name>.properties` beside the `.jem` picks one of its numbered files (`<name>2.jem`) per mob by `models.<n>` rules, with random textures' conditions and weights | `optifine/cem/`, `emf/cem/` | partly | `mobs::cem`, `mobs::cem_anim`, `block_entity_cem` and `block_entity_render` unit tests, `random` tests for `models.<n>`, `horizon-optifine` `cem::files` (which file wins); trapped and ender chests read only their own files and copper chests keep vanilla's model; no sign, hanging sign or bed models, no per-bone textures (vanilla's own entity models are code in 26.4.1, which `test_entity_model_parity` checks); a model texture over 1024x512, or one past the entity atlas's budget, stays out of the atlas and that model draws vanilla's, and an animated strip packs its first frame only |
| Random entity textures (OptiFine/ETF): numbered variants and their rules (biome, height, name, profession, colour, baby, health, moon, time, weather, size, blocks, `nbt.<n>.<path>` against the mob's save), chosen per entity from its UUID and rechecked once a second | `optifine/random/`, `optifine/mob/`, `mcpatcher/mob/`, `etf/random/`, `textures/entity/` with a `.properties` | partly | `horizon-optifine` `random` and `random_textures` tests, `mobs::random_textures` tests; no ETF extra conditions (teams, items...), no block entities |
| Connected textures (OptiFine/Continuity): every method (`ctm`, `ctm_compact` with `ctm.N`, `horizontal`, `vertical`, `horizontal+vertical`, `vertical+horizontal`, `top`, `random`, `repeat`, `fixed`, `overlay`, `overlay_ctm`/`_random`/`_repeat`/`_fixed`, and Continuity's `overlay_horizontal`/`_vertical`/`_h+v`/`_v+h`), `matchTiles`/`matchBlocks` and the file-name forms, `tiles` (ranges, names, paths, `<skip>`, `<default>`), `weight`, `faces`, `biomes`, `heights` (and the old `minHeight`/`maxHeight`), `connect`, `connectTiles`/`connectBlocks`, Horizon's own `horizon.connectBlocks` (a non-overlay method joins the blocks it lists, so a mod's casing and its valve read as one wall) and `horizon.connectHeight` (join neighbours by exact or relative cached collision height and `above`/`side`/`above_or_side`/`side_above` clauses), `innerSeams`, `weights`, `randomLoops`, `symmetry`, `linked`, `width`/`height`, `tintIndex`/`tintBlock`, `layer`; Continuity's `orient`, `prioritize`, `optifineOnly` and its stacked-pane culling; tiles a rule picked matched again by another; panes drawn with OptiFine's unmirrored UVs | `optifine/ctm/**/*.properties` (and `mcpatcher/ctm/`) in any namespace, with their tiles | partly | `horizon-optifine` `ctm` and `ctm::connect` tests (the tile tables read off OptiFine's template images), `connected` and `mesher::quarter_tests` tests; `name=` rules are not loaded (the client meshing chunks never receives block entities' custom names, so they could never match); `random` picks from its own fixed hash, so random tiles land in other places than in OptiFine (same weights); tiles glow with their `_e` overlays, sharing the emissive row's table and limits (block overlays come first) |
| Emissive textures (OptiFine/ETF): `<texture>_e.png` (or the pack's `suffix.emissive`) drawn full bright over mobs, their layers and armour, armour stands, the elytra, the dragon, thrown tridents, block entities, placed blocks and connected-texture tiles | `<texture>_e.png` beside its texture (also random variants', CEM textures' under `optifine/cem/` and `emf/cem/`, and blink frames'); the suffix from `optifine/emissive.properties`, `etf/emissive.properties` or `textures/emissive.properties` | partly | `horizon-optifine` `emissive` tests, `hud` CEM companion tests, `mobs::render::emissive_tests`, `block_entity_render` and `native_emissive` tests; at most 96 block overlays (native mods keep 32 more), cutout; none on translucent faces, nor on blocks whose texture is pixel-identical to another's (they share a layer); not over items, armour trims, other projectiles, minecarts or end crystals |
| Blinking textures (ETF): `<texture>_blink.png` and `_blink2.png`, `blinkLength`/`blinkFrequency` | `textures/entity/`, random variants' folders, CEM textures' folders under `optifine/cem/` and `emf/cem/` | works | `horizon-optifine` `blink` tests, `hud` CEM companion tests, `mobs::render` blink test; sleeping villagers keep their eyes shut |
| Textures, any resolution (16x to 512x) | `textures/` | works | atlases stitched from the overlay; Faithful 32x, Default HD 128x and FPBR checked |
| Texture animation: frames, frame time, frame size | `*.png.mcmeta` `animation` | works | `test_sprite_animation_parity` |
| Texture animation: `interpolate` | `*.png.mcmeta` `animation` | works | `sprites.rs` blends each frame towards the next (`interpolated_animations_blend_towards_the_next_frame`) |
| Mipmap strategy, alpha cutoff bias | `*.png.mcmeta` `texture` | works | `test_mipmap_parity` |
| `blur` / `clamp` | `*.png.mcmeta` `texture` | works | `hud.rs` `TextureFlags` reads them from the overlay, and `screen_effects.rs` samples the screen overlays with them |
| Atlases and sprite sources: `directory`, `single`, `filter`, `unstitch`, `paletted_permutations` | `atlases/` | works | `test_resource_pack_parity` (merged source lists), `atlas_sources.rs` tests |
| GUI sprites | `textures/gui/sprites/` | works | `test_hud_parity`, `test_screen_layout_parity`; the recipe book toggle uses its 20×18 GUI-pixel bounds even for high-resolution or animated sprites |
| GUI sprite scaling: `nine_slice` border | `*.png.mcmeta` `gui` | works | `ui.rs` reads the border; vanilla's buttons, sliders and frames use it |
| GUI sprite scaling: `width`/`height`, `stretch_inner`, `tile`, `stretch` | `*.png.mcmeta` `gui` | partly | `ui.rs` reads a `nine_slice` sprite's size in GUI pixels and its `stretch_inner` (vanilla's tooltip frame); the `tile` and `stretch` scaling types aren't read |
| Fonts: `bitmap`, `space`, `unihex`, `reference` | `font/*.json`, `textures/font/` | works | `test_resource_pack_parity` (merged provider lists) |
| Fonts: `ttf` | `font/*.json` | works | `font.rs` rasterises them with `ab_glyph` (`TrueTypeGlyphProvider`) |
| Fonts picked by text components (`"font": "..."`, custom fonts) | `font/` | works | `component.rs` reads the `font` key and `font.rs` (`glyph_styled`) draws with the font it names |
| Languages, translations | `lang/*.json` | works | `test_resource_pack_parity` (key by key, as `ClientLanguage`) |
| New languages | `pack.mcmeta` `language` | works | `lang.rs` reads every pack's `language` section into the language list |
| Sounds and sound events (`replace`, weights, streams, event references) | `sounds.json`, `sounds/` | works | `test_resource_pack_parity`, `test_sound_event_parity`, `test_sound_engine_parity` |
| Splashes | `texts/splashes.txt` | works | `title.rs` reads it from the overlay |
| Credits, end poem | `texts/credits.json`, `end.txt`, `postcredits.txt` | works | `game/interface/win.rs` (`WinScreen`): after the End, and from Options → *Credits & Attribution* |
| Grass, foliage and dry foliage colours | `textures/colormap/` | works | `biome.rs` reads the overlay; `test_section_mesh_parity` checks the tints |
| Entity textures and variants | `textures/entity/` | works | `test_entity_model_parity`, loaded from the overlay |
| Block entities: chests, signs, beds, banners, shields, shulker boxes, decorated pots | `atlases/`, `textures/entity/` | works | `test_block_entity_render_parity` |
| Villager hats | `*.png.mcmeta` `villager` | **no** | the type layer's hat is always drawn; vanilla hides it under a profession hat marked `full`/`partial` |
| Equipment (armour, horse/llama/wolf/nautilus armour, wings, dyeable layers) | `equipment/`, `textures/entity/equipment/` | works | `game/entities/armor_stands.rs`, `mobs/render.rs` read the overlay |
| Armour trims on items | `atlases/items.json`, `textures/trims/items/` | works | `paletted_permutations` (`atlas_sources.rs` tests) |
| Armour trims on worn armour | `textures/trims/entity/`, `textures/palettes/`, `palette` metadata | works | `trims.rs` (`PalettedTextureManager`), drawn by `game/entities/armor_stands.rs` and the mob renderer |
| Particles | `particles/`, `textures/particle/` | works | `test_particle_providers_parity` |
| Sky: sun, moon phases, stars, end sky, clouds, rain and snow | `atlases/celestials.json`, `textures/environment/` | works | `test_environment_render_parity`, `test_cloud_render_parity`, `test_weather_render_parity` |
| Title panorama | `textures/gui/title/background/` | works | `gfx/panorama.rs` loads it from the overlay |
| Screen overlays: vignette, pumpkin, powder snow, nausea, underwater, world border | `textures/misc/` | works | `test_world_border_render_parity`, `test_hud_parity`; loaded from the overlay |
| Enchantment glint | `textures/misc/enchanted_glint_*` | works | `item_render/gui.rs`, `hud/cit_glint.rs`, `entity.wgsl` |
| Maps: background, decorations | `textures/map/`, `atlases/map_decorations.json` | works | loaded from the overlay |
| Paintings, mob effect icons | `atlases/paintings.json`, `textures/mob_effect/` | works | loaded from the overlay |
| Locator bar styles | `waypoint_style/` | works | `locator_bar.rs` loads `waypoint_style/*.json` (`WaypointStyleManager`); `game/interface/locator_bar.rs` draws the bar |
| Post effects (spectating a creeper, spider or enderman; glowing outlines) | `post_effect/`, `shaders/post/` | works | `post_chain.rs` reads `post_effect/*.json` and `post_glsl.rs` translates the `shaders/post/*.vsh`/`.fsh` with naga, with depth inputs, persistent targets and `TextureInput`. A pack's `entity_outline` chain, or its own version of a shader that chain uses, runs as in vanilla while something glows: after the world, before the hand, over `minecraft:main` and `minecraft:entity_outline` |
| Core shaders | `shaders/core/`, `shaders/include/` | partly | Translated by naga. `core/gui` draws GUI fills and text highlights, unless it is written for an older version in a way vanilla's compiler refuses (such as inputs without `layout(location = ...)`): then only that shader is ignored, where vanilla removes every selected pack (#29971); `core/position_tex_color` handles menu and container backgrounds and standalone screen blits with the original texture, and HUD and screen sprites with the GUI atlas, stitched as vanilla's. The inverted crosshair and sprites a Polytone modifier changes still draw natively. `core/position_color` draws the vanilla sunrise/sunset fan on the native non-linear sky path, not GUI fills or debug shapes. `core/text` draws text; `core/rendertype_lines` handles the block outline; `core/sky` and `core/stars` handle the overworld sky disc and stars. `core/item` runs on ordinary unenchanted baked GUI items from the items atlas, or the blocks atlas for a sprite only that one has. An `oversized_in_gui` item larger than its slot is first drawn into a texture of its own, which `core/position_tex_color` then puts on the screen, so a pack can hand data from one to the other (#30333); `core/entity` runs on ordinary live CPU and posed models using their original entity textures. In the level (dropped, framed and displayed items, and those other entities hold) `core/item` draws the plain quads of both sheets, cutout and translucent, with Improved Transparency too (#32188). `core/rendertype_end_portal` draws End portals and End gateways placed in the world (`PORTAL_LAYERS` 15 and 16), with `end_sky.png` and `end_portal.png` as whole textures (#32177). Special items, item glint, the first-person hand with the item it holds, and special entity passes still draw natively (#13218, #19495). |
| OptiFine / CIT Resewn custom item textures (`type=item`: `texture`, `model`, `texture.<name>`, `model.<name>`; `type=armor`: `texture`, `texture.<layer>` with the pre-1.21.2 layer names such as `diamond_layer_1`, `leather_layer_2_overlay`; `type=elytra`: `texture`; `type=enchantment` layers on GUI items; `useGlint=false` in `cit.properties`, which removes vanilla's glint from items) | `optifine/cit/`, `mcpatcher/cit/`, `citresewn/cit/` | partly | `item_render/cit.rs`, `cit_armor.rs`, `cit_glint.rs` and `hud/cit_glint.rs` tests; enchantment layers on held, dropped, framed and worn items, and `anim/` glints, come later; special renderers (heads, shields, banners) keep their vanilla look; only players and armour stands wear CIT armour and elytra, other mobs keep vanilla's; worn trims are unchanged; armour textures above 1024x512 (16 times vanilla's 64x32) draw vanilla |
| [OptiFine lightmaps](https://optifine.readthedocs.io/custom_lightmaps.html): sky and torch colours by dimension, optional Overworld rain and thunder variants, and optional night vision rows. Fullbright and core lightmap shaders take priority. | `optifine/lightmap/world0.png`, `world0_rain.png`, `world0_thunder.png`, `world-1.png`, `world1.png` (also `mcpatcher/lightmap/`) | works | `gfx::lightmap_tests` |
| GPU warn list, regional compliance | `gpu_warnlist.json`, `regional_compliancies.json` | n/a | OpenGL driver warnings and play-time notices for some regions; not used |

Summary: 51 rows; 42 work, 7 partly (OptiFine/EMF entity models, random entity textures, connected textures,
emissive textures, CIT, GUI sprite scaling, core shaders), 1 no (villager hats), 1 doesn't apply. Every vanilla loader in the list above
reads the pack; what is left is villager hats, the GUI scaling types and the core shaders, plus the OptiFine-format extras.

## Gaps and their work

| Gap | Size | Where |
| --- | --- | --- |
| GUI scaling `tile`, `stretch` | small | `ui.rs` |
| Remaining core shader draw paths | large | [#13218](https://github.com/horizon-rust/horizon/issues/13218), [#19495](https://github.com/horizon-rust/horizon/issues/19495) |

### Font textures visible to core shaders

When a pack replaces `core/text`, GUI and world draws bind the selected font's own 256×256
texture page. Bitmap color and grayscale coverage pages are separate, with vanilla's texel
spacing and UV inset. This applies to ordinary, polygon-offset, and see-through world text.
With no replacement shader those draws still use Horizon's shared glyph atlas. Font rasterization
and glyph selection are unchanged.

The background of a name tag or a text display and the lines of underlined and struck text
are the font's white glyph, drawn by the same program with vanilla's corner order in
`gl_VertexIndex` and in the UV. As in vanilla, the opaque lines of all depth-tested text displays
draw before any background or translucent line, so a background spread over the screen doesn't
hide them. A see-through display draws its background and its lines together.

A map in an item frame is world text too, as in vanilla: each map binds a 128×128 texture of its
own, with UVs from 0 to 1, and its markers bind the GUI atlas. Packs move these quads anywhere on
the screen, so occlusion culling leaves framed maps alone while a pack replaces `core/text`. Maps
in the hand still draw natively.

Sign outlines use the ordinary text program and the letters use polygon offset. When a
shader pack draws the sign with `gbuffers_block`, it also draws the lettering.

The programs get vanilla 26.4's defines: `AFFECTED_BY_FOG_AND_LIGHT` for text in the world,
except see-through text, and `IS_GRAYSCALE` for coverage pages. `IS_GUI` and `IS_SEE_THROUGH`,
which 26.4 dropped, stay defined for packs made for 26.3. With Improved Transparency the
pack's ordinary shader also draws the depth-tested text: Horizon ends it with its own three
stages (`gfx/core_text/oit.glsl`), so the pack needs no `OIT` code and that define is never
set. See-through text is drawn separately.

`core/text` can `#include <polytone_globals.glsl>` and use expression uniforms from
`assets/minecraft/polytone/shader_modifiers/core/text.json`. For example, `{"Weather":"g.rain"}`
feeds `layout(std140) uniform Weather { float rain; };` each frame. These values do not
require a post chain. Outside a world the blocks are zero.

## Polytone packs

[Polytone](https://github.com/MehVahdJukaar/polytone) is a Java mod whose resource packs change colours,
particles, biome and dimension attributes and more from plain JSON. Horizon reads those packs too
(`horizon-polytone`, written clean-room from the public wiki): install one like any other pack and its
files load with it. Without one, nothing changes.

### File layout

A pack's files live under `assets/<namespace>/polytone/` (one pack may use several namespaces):

| Path | What Horizon reads |
| --- | --- |
| `colors.json`, `color.properties` | Custom colours: dye, sheep and redstone colours, mob effect colours, particle colours, the experience bar, entity shadows, effect fog distances, and the four biome colour functions (`biome_colors.grass` / `foliage` / `dry_foliage` / `water`: a colormap id or a flat colour). JSON nests the keys the properties form joins with dots, and wins over properties in the same namespace. |
| `fluid_modifiers/**.json` | Water and lava fog: a flat `fog_colormap` colour with `fog_radius` and `fog_fade` (colormap ids and expressions are not read yet). |
| `biome_modifiers/**.json`, `dimension_modifiers/**.json` | Environment attribute layers (`attributes_modifiers`, in `base` / `post_process`, and a dimension modifier's `rain` / `thunder`), with `targets` and `priority`. |
| `colormaps/**.png` (+ `.json`), `biome_id_mappers/**.json` | Colormaps sampled by expressions for attributes and block/fluid colours; a `biome_id` sampler maps biome ids to columns through a mapper. |
| `config_entries/**.json` | Pack options: sliders, cycle buttons and toggles with defaults, sections, presets and display order. Read from the pack's base, not its overlays; shown in the pack's Options screen and saved in `polytone-configs.json` beside `options.txt`. |
| `custom_particles/**.json` | Particle types whose spawn, every tick and death are expressions, with emitters, sound emitters, physics, limits and render types (including GPU particles). |
| `particle_modifiers/**.json` | Expressions run once on each new particle of the targeted types (`color`, `size`, `life`, `speed`...), plus a colormap and filter. |
| `block_modifiers/**.json`, `entity_modifiers/**.json` | Emitters (particles and sounds) on blocks and particle emitters on entity model bones, block particle suppression, and block colormaps. |
| `item_modifiers/**.json` (+ `_bar.png`) | Durability bar colours by damage. |
| `overlay_modifiers/**.json` | Screen (GUI) sprites moved, resized, recoloured, re-UV'd or replaced, with overlays. |
| `creative_tab_modifiers/**.json` | A creative tab's icon and name, and the items it drops or gains. |
| `post_chains/**.json`, `post_shaders/**.json`, `post_targets/**.json` | Vanilla `post_effect` chains run while an `activation_condition` holds, with expression uniforms, `PolyGlobals`, and persistent targets of their own. |

Beyond that folder, a pack's `pack.mcmeta` overlay entries and `sounds.json` entries may carry a
`polytone_condition`, and files may set `polytone_ignore`. Not every file kind honours it: fluid fog,
item damage bars, and block and fluid colormaps ignore it.

### Order and precedence

- Polytone files resolve through the same merged pack view as every other resource, so where two packs
  carry the same file the later pack wins, exactly as for vanilla files.
- A modifier changes only what its `targets` match: an id, `#tag` or regular expression, or the id its
  file path names when it has no `targets`. Block and fluid colormap modifiers match ids and regular
  expressions only, not tags. The highest `priority` wins where several apply; modifiers apply lowest
  first. Block and fluid colormap modifiers don't read `priority`: each matching file applies in load
  order, so the last one wins.
- A Polytone setting replaces vanilla's value only where the pack sets it; entries it doesn't name keep
  vanilla's (or the texture pack's) value. `REMOVE` drops the game's own attribute layer.
- For the four biome colour functions, `biome_colors` sets the tinted blocks' colormap first. A block
  modifier's colormap then replaces it for the blocks it targets, while other blocks tinted by that
  function keep the biome colour; a fluid modifier's water colormap applies only when `biome_colors`
  doesn't set water. Either wins over the pack's `textures/colormap` texture.

### Expressions

Polytone files' values are scripting expressions (wiki "Scripting Expressions"), parsed once when the
pack loads and evaluated against the thing they describe. Roots:

| Root | Reads |
| --- | --- |
| `o` / `object` | The block, particle or entity: `o.x()`, `o.y()`, `o.z()`, `o.biome()`, `o.temperature()`, `o.downfall()`, `o.skyLight()`, `o.blockLight()`, plus per-kind methods: a particle's `o.age()`, `o.life()`, `o.xd()` and setters (`o.setX(v)`, `o.setSize(v)`, `o.setRed(v)`...), `o.custom(name[, value])`, and block queries (`o.block()`, `o.fluid()`, `o.hasFluid()`, `o.north()` and the other neighbours). |
| `p` / `player` | `p.x()`, `p.y()`, `p.z()`, `p.biome()`, `p.inWater()`, `p.onGround()`, `p.speed()`, `p.speedSq()`, `p.skyLight()`, `p.blockLight()`. |
| `c` / `camera` | `c.x()`, `c.y()`, `c.z()`, `c.biome()`, `c.viewDistance()`. |
| `g` / `global` | `g.time()` (ticks), `g.dayTime()`, `g.rain()`, `g.skyType()`, `g.dimensionType()`, `g.renderDistance()`, `g.moonPhase()`, `g.seaLevel()`. |
| `r` / `random` | `r.rand([min, max])`, `r.gaussian(...)`, `r.noise(x, y)`. |
| `v` / `value` | The value so far, in attribute layers. |

Which roots and methods a file gets depends on what it describes (for example `v` belongs to attribute
layers, and `o.setSize()` to particles). `config('namespace:id')` reads a pack option. Operators are the
usual arithmetic, comparison, `&&`, `||` and the ternary; local variables, `if` blocks and the math and
colour functions (`sin`, `clamp`, `lerp`, `hsb`, `red`...) are supported. Older packs' uppercase dialect
(`AGE`, `SIZE`, `POS_X`, `TIME`...) runs through the same evaluator.

## Testing a pack

`tools/test_resource_pack_parity.py` builds small packs (folder and zip, overlays, a filter, textures, languages,
sounds, fonts, atlases), and a Java oracle answers what vanilla's loaders read from them; Horizon's loaders must
give the same answers. Never commit third-party packs: build test packs in the harness or the test.
