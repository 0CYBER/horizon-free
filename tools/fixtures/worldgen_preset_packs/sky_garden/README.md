# horizonwow:sky_garden

The `sky_archipelago` island shape, grassed and treed. Same base
record and preset, with `material_rule` switched from
`minecraft:overworld_floating_islands` to `minecraft:overworld`, so
island tops take the overworld surface (grass and dirt) and trees come
from the overworld biome features on those tops (`legacy_random_source:
true`, as in the base record).

Inert until datapack `worldgen/world_preset` records load (#19722,
K-1): today the preset file is `PackFile::NotRead` while the noise
settings file is read into the settings bundle.
