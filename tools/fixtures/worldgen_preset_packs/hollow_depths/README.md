# horizonwow:hollow_depths

Full-thickness caves and canyon rifts. The pack overrides the vanilla
carver records (`data/minecraft/worldgen/carver/{cave,canyon,cave_extra_underground}.json`):
each `y` range becomes absolute -64..200, cave probability rises
0.15 -> 0.2 (count ceiling 14 -> 20), canyon probability 0.01 -> 0.02,
and extra-underground probability 0.07 -> 0.1. Carver types stay the
vanilla `minecraft:cave` / `minecraft:canyon` forms.

Loadable today: `worldgen/carver` is a pack kind the chunk generator
reads, so enabling the pack applies with no preset support needed.
