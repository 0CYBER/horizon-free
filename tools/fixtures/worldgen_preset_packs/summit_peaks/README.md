# horizonwow:summit_peaks

Amplified-style peaks to about y=319. The pack carries the vanilla
`minecraft:amplified` noise settings record under its own id
(`data/horizonwow/worldgen/noise_settings/summit_peaks.json`; the
amplified density router does the lifting) behind a `world_preset`
with all three vanilla stems. No custom dimensions.

Inert until datapack `worldgen/world_preset` records load (#19722,
K-1): today the preset file is `PackFile::NotRead` while the noise
settings file is read into the settings bundle.
