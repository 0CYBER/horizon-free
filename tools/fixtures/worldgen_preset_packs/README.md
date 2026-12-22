# Worldgen preset packs (horizonwow catalog)

Six datapack-ready world-config packs for Minecraft 26.3, delivered as
static JSON only: record forms are the ones the vanilla corpus uses,
with no custom `dimension_type`, no custom carver/feature types, and
no multi_noise climate points. Each pack is a directory with
`pack.mcmeta` at format 121 ([121, 0] bounds) and a README naming its
field changes against the vanilla base record.

| Pack | Kind today | Base record, changed fields |
| --- | --- | --- |
| `drowned_ridges` | loadable (noise_settings override) | overworld settings: `sea_level` 256, aquifers removed |
| `hollow_depths` | loadable (carver overrides) | cave/canyon/extra carvers: `y` -64..200, raised probabilities |
| `summit_peaks` | preset, inert until #19722 | amplified settings under `horizonwow:summit_peaks` |
| `sky_archipelago` | preset, inert until #19722 | floating_islands settings under `horizonwow:sky_archipelago` |
| `sky_garden` | preset, inert until #19722 | floating_islands, grassed (`material_rule` overworld) |
| `flooded_archipelago` | settings read; preset inert until #19722 | floating_islands settings, `sea_level` 128 |

The four preset packs carry all three vanilla stems. One pack family
(the sky/flooded settings) is based on `legacy_random_source: true`
records; their digests must be re-checked against a live generation
run before any parity claim. No live-generation renders are claimed:
this is static validation only.

Validate the catalog (pristine pass plus the 17-mutation self-test):

    python3 tools/validate_worldgen_preset_packs.py --self-test

Enable a pack by copying its directory into a world's `datapacks/`
folder (or the server's). Enabling reloads the datapack's registries,
but an open world keeps the terrain generator it was created with: the
two override packs take effect when the world is reopened, and chunks
generated after that use the new settings. The preset packs
additionally need datapack `worldgen/world_preset` loading.
