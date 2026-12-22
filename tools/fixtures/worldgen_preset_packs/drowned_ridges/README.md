# horizonwow:drowned_ridges

A flooded overworld. The pack overrides `minecraft:overworld` noise
settings (`data/minecraft/worldgen/noise_settings/overworld.json`, the
vanilla 26.3 record with two changes): `sea_level` 63 -> 256 and the
`aquifers` key removed, so the raised sea is a plain flood over the
ridges rather than aquifer lakes.

Loadable today: `worldgen/noise_settings` is a pack kind the chunk
generator reads, so enabling the pack floods normal worlds with no
preset support needed.
