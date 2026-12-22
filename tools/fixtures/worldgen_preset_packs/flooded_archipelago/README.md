# horizonwow:flooded_archipelago

Islands whose undersides sit under water. The pack carries the vanilla
`minecraft:floating_islands` noise settings record under its own id
(`data/horizonwow/worldgen/noise_settings/flooded_archipelago.json`)
with `sea_level` -64 -> 128, behind a `world_preset` with all three
vanilla stems. No custom dimensions.

The noise settings file is read into the settings bundle today; the
`world_preset` wrapper stays inert until datapack `world_preset`
records load (#19722, K-1).
