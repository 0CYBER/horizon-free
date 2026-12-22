# horizonwow:sky_archipelago

Floating stone islands with no land at sea level. The pack carries the
vanilla `minecraft:floating_islands` noise settings record under its
own id (`data/horizonwow/worldgen/noise_settings/sky_archipelago.json`;
`legacy_random_source: true`, island material rule, no aquifers,
`sea_level` -64) behind a `world_preset` with all three vanilla stems.

Inert until datapack `worldgen/world_preset` records load (#19722,
K-1): today the preset file is `PackFile::NotRead` while the noise
settings file is read into the settings bundle.
