# Dimension shape

## Dimension keys

`LevelRef::dimension` returns a `DimensionKey`, a small `Copy` value that names the dimension
for as long as the game runs, custom dimensions included. Compare it with another key or with
`DimensionKey::OVERWORLD`, `NETHER` and `END`; `level.dimension().id(host)` gives the name
(`minecraft:the_nether`). On a client, `host.level(name)` gives the level it shows under the
name the server calls it, whether or not that is a vanilla dimension.

## Dimension shape

`LevelRef::dimension_shape` reads the loaded server level's build range, logical height,
skylight and ceiling from its dimension shape. It accepts `&dyn Host`, including when the
level is parked, and returns `None` for a stale or unavailable level or on a client. It does
not load a level or allocate.

## Dimension type

`level.dimension_type(host)` reads a level's dimension type (`Level.dimensionType()` and its
gameplay attributes) as a `LevelDimensionType`: the build range, `coordinate_scale`, `ambient_light`,
`has_fixed_time`, `infiniburn`, the monster spawn light range, the sky and the gameplay switches. A
level on a vanilla type returns that type's values, a registered dimension returns what its
`DimensionSettings` set, and a data pack's dimension type counts the same way. It returns `None` for
a stale handle. On a client, it reads the displayed level's received dimension type,
including custom types sent by another server.

For mob gameplay, a data pack's dimension type can set `minecraft:visual/cloud_height` and
`minecraft:visual/cloud_color` in `attributes`. A color with zero alpha means mobs never count as
being in clouds. Omitting either attribute keeps that value from the base dimension type.

## Registering a dimension

`register_dimension` gives every world a level of the mod's own. Call it once, at startup, in
`Hooks::register`:

```rust,ignore
#[mod_api::horizon_mod]
impl Hooks for MyMod {
    fn register(&self, r: &mut dyn Registrar, _: &RegistrationContext) {
        r.register_dimension(
            "pocket",
            DimensionSettings { min_y: -128, height: 448, logical_height: 448, ..Default::default() },
        );
    }
}
```

The level is `mymod:pocket`. `DimensionSettings` sets the build height, `has_skylight`,
`has_ceiling`, the `generator` (`minecraft:noise` by default), its `noise_settings` and the level's
one `biome`; the default is the Overworld's shape and terrain over plains. It also sets the rest of
the dimension type the game reads: `has_fixed_time`, `has_ender_dragon_fight`, `coordinate_scale`,
`ambient_light`, `infiniburn`, the monster spawn light range and block light limit, the `skybox`,
the `cardinal_light` and the gameplay switches (`water_evaporates`, `fast_lava`,
`respawn_anchor_works`, `nether_portal_spawns_piglin`, `piglins_zombify`, `snow_golem_melts`,
`can_start_raid`, `sky_light_level`) and the bed rule (`bed_can_sleep`, `bed_can_set_spawn`,
`bed_destroy_on_use`, `bed_destroy_on_leave`: the first two accept `always`, `when_dark` or `never`;
the last two are boolean flags controlling destruction on use or leave; the same four with `straw_bed_` for the straw bed). A field left at its default is the Overworld's, and the game
refuses a value out of range (a `coordinate_scale` outside 0.00001 to 30000000, an `ambient_light` that is not a number, an unknown
`skybox`, a bed rule that is none of the three) at startup with a message naming the mod. The
`coordinate_scale` is what `execute in mymod:pocket` scales a position by, and what a portal
between two levels scales by (`DimensionType.getTeleportationScale`); a position given to a
teleport call is taken as it is. The level opens, ticks, saves and closes as the
Nether and the End do, in `dimensions/mymod/pocket/` of the world, and clients receive its
dimension type when they join. A client of a server takes the whole type, not only the build
range: the level's fluids, mobs, beds and time follow the type the server sent, as on the host,
whether or not the client has the mod that registered the level.

`sky_color`, `fog_color` (`#rrggbb`) and `cloud_height` set the sky overhead, the fog at the
horizon and the clouds' height; left as None they are the Overworld's. A client of a server draws a
level of a mod or a pack with the sky the server's type gives it, as the host does.

`day_cycle` picks the timelines and the clock the dimension type names: `overworld` (the day and moon
cycles, the villagers' schedule and the Overworld's clock, the default), `nether` (the schedule only,
no clock), `end` or `none`. It sets how the level's sky and light change over the day in the host's
world, whether monsters burn in daylight, and which clock `/time` reads there. `level.dimension_type(host)`
gives the timelines and `default_clock` back. Use `level.clock_time(host)` for the dimension's default clock and `level.day_time(host)` for the Overworld clock.

`r.dimension_fixed_time("pocket", 6000)`, called after `register_dimension`, holds the level at one
time of day, in ticks (6000 noon, 7500 morning, 18000 midnight), as a 1.20.1 dimension type's
`fixed_time` did. 26.3's dimension type keeps only `has_fixed_time`; a held time is a clock that
stands still, so the level gets a clock of its own and that clock stands at the value: the level's
sky, light, mobs, `/time` and `level.clock_time(host)` answer it, and `/time` there cannot move it,
while the Overworld's clock runs on. It also sets `has_fixed_time`, which keeps the level from
counting as bright or dark outside. Without the call the level follows its `day_cycle` clock; a bare
`has_fixed_time` does the same and only turns those checks off. `level.fixed_time(host)` reads the
held time of any level, or `None` when its clock runs.

The level's biomes are the one `biome` everywhere unless `biome_source` says otherwise:
`BiomeSourceKind::Checkerboard` alternates the `biomes` in cells `2^biome_scale` chunks wide,
`MultiNoise` uses the Overworld's or the Nether's biomes (`biome_preset`) and `End` the End's islands.
`Points` places the mod's own biomes: `biome_points` lists a `BiomePoint` per biome, with an interval
(`(min, max)`, each from -2 to 2, a single value is `(v, v)`) for temperature, humidity, continentalness,
erosion, depth and weirdness, and an `offset` from 0 to 1. The biome whose point is nearest to the level's
climate at a position wins, as in a data pack's `minecraft:multi_noise` source with an inline `biomes` list;
the biomes can be the mod's own or vanilla's. A mod's points shape its own level only: placing a mod's biomes
among vanilla's in the Overworld or the Nether is a [biome region](../content-mods/biome-regions.md). Only `Fixed` suits a chunk
generator of the mod's own. `mod_biome_source` names a [biome source](#biome-sources) a
mod registered instead, for either generator.

### Flat and void levels

`generator: FLAT_GENERATOR.into()` (`minecraft:flat`) builds the level with the game's superflat
generator (`FlatLevelSource`), as a data pack's flat level stem does, with no chunk generator of the
mod's own. `flat` holds its settings: `layers`, bottom up from `min_y` (`FlatLayer::new(block,
height)`, each 0 to 4064 blocks and 4064 in all), whether the biome's `features` (trees, ores,
flowers) and `lakes` decorate it, and the `structure_sets` that may generate on it (none when the
list is empty). Its one biome is the settings' `biome`. With no layers the level is void:

```rust,ignore
r.register_dimension("void", DimensionSettings {
    generator: FLAT_GENERATOR.into(),
    biome: "minecraft:the_void".into(),
    ..Default::default()
});
r.register_dimension("sandy", DimensionSettings {
    generator: FLAT_GENERATOR.into(),
    biome: "minecraft:desert".into(),
    flat: FlatGenerator {
        layers: vec![FlatLayer::new("minecraft:bedrock", 1), FlatLayer::new("minecraft:sandstone", 3)],
        ..Default::default()
    },
    ..Default::default()
});
```

A flat level's sea level is -63, as a superflat world's, unless `sea_level`
sets it. Layers out of range, and any biome source but the fixed one, stop the game at startup
with a message naming the mod; a block the game doesn't know refuses the level when it opens, as a
data pack's does.

A dimension in an unowned namespace, an empty name, a name that is not a folder of the world
(lowercase letters, digits and `_ . -` only, with `/` between segments that are not empty, `.` or
`..`), a vanilla level's id, an id registered twice, a build height the dimension type codec refuses
(`min_y` and `height` are multiples of 16, and the level stays between -2032 and 2031) and a
generator nobody registered stop the game at startup with a message naming the mod. The generator
may come from a mod that loads later.

A registered dimension is the level stem and dimension type a data pack would give, below every
data pack: a pack with `data/mymod/dimension/pocket.json` or `data/mymod/dimension_type/pocket.json`
replaces that half of it, in the worlds that have the pack.

`register_dimension` is the same call in a mod built to `mod.wasm`, as the settings are plain
data. A wasm mod's dimension can name only the game's own generators, `minecraft:noise` and
`minecraft:flat`, with a
vanilla biome source or one a native mod registered: a chunk generator and a biome source are code,
and `register_chunk_generator` and `register_biome_source` are native only, as is
`register_density_function_type`.

## Starting the spawn search on an island

A native mod can choose where the server starts looking for a spawn in its
own world preset. Register a `PresetSpawnCenter` once in `Hooks::register`.
Use the world preset id as the name.

```rust
use mod_api::{Compound, PresetSpawnCenter, Registrar};

struct Island;

impl PresetSpawnCenter for Island {
    fn center(&self, seed: i64, _overworld: &Compound) -> Option<[i32; 2]> {
        let x = if seed & 1 == 0 { -4104 } else { 4104 };
        Some([x, 120])
    }
}

fn register_island(registrar: &mut dyn Registrar) {
    registrar.register_preset_spawn_center("islands", Island);
}
```

For a mod named `example`, only a world saved with preset `example:islands`
uses this provider. It receives the level seed and that world's saved
`minecraft:overworld` stem, including any edits to the generator. Use the
stem when two worlds with the same seed can have different settings.

Return an absolute block column `[x, z]`. The normal search starts at the
chunk containing that column. Horizon still picks the actual spawn position
and checks space for the player. Returning `None` or a point outside the
border keeps the generator's usual origin. Flat worlds keep their flat
spawn rules. A cancelled `create_spawn_position` supplies the whole position
before the search starts. Loading a world with an existing spawn does not
move it.

## Sending a player to a dimension

There is no portal to a registered level. A mod sends an entity there with
`entity.teleport_to_level(host, dimension, pos, rotation)` from a server hook, the call vanilla has
as `Entity.teleport` with a portal's transition. It works for a player, a mob, a boat, a minecart
(a vehicle takes its passengers along), an item, a primed TNT, an experience orb, an arrow, a
trident, a firework and the thrown items and fireballs a chunk saves. The entity keeps its motion;
set it first with `entity.set_velocity` to stop or turn it.

```rust,ignore
fn run_mod_command(&self, host: &mut dyn ServerHost, event: &mut RunModCommandEvent<'_>) -> Flow {
    let CommandSource::Player { player, .. } = event.source else {
        return Flow::Continue;
    };
    let entity = player.entity();
    entity.teleport_to_level(host, "mymod:pocket", [8.5, 100.0, 8.5], None);
    Flow::Cancel
}
```

`pos` is in the destination's own coordinates: nothing scales it by the level's
`coordinate_scale`. A level nobody has entered opens first, and a player arrives after the current
tick, when `player_teleported` and `player_changed_dimension` report the move. The call
answers whether the move was taken, not whether the player arrived: a level that won't open, such
as one naming a generator nobody registered, logs an error and leaves the player where they were.
It is false for an unregistered dimension and for an entity that cannot change level (an item, an
orb, a projectile); a fake player stays where it is. Nothing builds a platform at the destination, so look for the
ground first, or place one.

## Sea level

`level.sea_level(host)` reads `Level.getSeaLevel`: 63 in the Overworld, 32 in the Nether, 0 in the End. For a level of
the noise generator it is the `sea_level` of its noise settings, a data pack's too when it replaces them. A level
of a chunk generator the mod wrote has no noise settings to read: set `DimensionSettings::sea_level` to give it one
(a level of the noise generator keeps its noise settings'), else it is 63 (-63 for a superflat generator). It is the sea
level the game uses for the level: mob spawning and behaviour (drowned, turtles, phantoms), rain and snow, and maps.
Terrain and aquifers are built with the generator's own sea level, which for a noise level is the noise settings' and
which `DimensionSettings::sea_level` never changes: it only gives `level.sea_level(host)` a value for a generator that has
none, so it does not move where the water is.

## Day clocks

Each level goes by its dimension type's `default_clock`: the Overworld by `minecraft:overworld`, the End by
`minecraft:the_end`, a level without one (the Nether) by the Overworld's. Every clock the world has met runs at its
own rate and keeps its own total, saved in `world_clocks.dat`, so a level with a clock of its own has its own day:
its sky, its spawning and its beds follow that clock, and `/time` in the level sets it.
`level.clock_time(host)` reads the level's own clock in ticks (`None` on a client, for a stale handle or for a level without a default clock);
`level.day_time(host)` reads the Overworld's clock, whichever level you ask.
`level.clock_marker_time(host, &marker)` gives the next time the level's own clock reaches a time marker, as
`/time set <marker>` moves it. Only the Overworld's clock defines markers today, so any other clock answers None.

When enough players have slept, `sleep_finished_time` hands its listeners a `ClockAdjustment` for the level's own
clock: `Absolute(time)`, `Relative(ticks)` from the time now, or `Marker(id)`. It starts as vanilla's
`Marker(minecraft:wake_up_from_sleep)`, a later mod reads what an earlier one set, and the game resolves it once
after all of them. A time before now or past `i64::MAX`, or a marker the clock does not define, is refused and the
clock moves to the morning instead; `new_time` is that morning, read only.

`sleepers_needed` runs on the server with a read-only `Host` whenever the game asks how many sleepers skipping night
requires (both the night-skip check and the sleeping-status announcement), unless `players_sleeping_percentage` is
above 100. `needed` starts as vanilla's count and is clamped to `1..=active.max(1)` after listeners run, so a mod can
lower the threshold without letting zero sleepers skip the night. `sleep_status_announce` fires before the action-bar
status line is sent (after `players_sleeping_percentage <= 100` and published-world checks pass): a listener may edit
or replace `line`, or return `Flow::Cancel` to suppress the overlay for every player.

## Which level a hook is in

The block-behaviour hooks (`neighbor_changed`, `random_tick`, `crop_grow`, `block_changed` and the rest) name their
level with a `LevelDimension`: `Overworld`, `Nether`, `End`, or `Custom(key)` for any other level, a mod's or a data
pack's. `LevelDimension::key()` gives the level's key (`key.id()` its `namespace:path`) and `LevelDimension::of_level`
goes back. Match it with a final `Custom(_)` arm. The game's own rules read the level's own dimension type for these
too (water that evaporates, fast lava, infiniburn, piglin portals), and `player_respawn_position` may send a player to
a `Custom` level.

## Players, structures and chunk watchers

`level.online_players(host)` lists the real online players in that server level, including
when it is parked. Obtain a chunk with `host.chunk(level, pos)`, then call
`chunk.watchers(host)` to ask which players were sent it and have it inside their
view distance; fake players watch nothing.

`level.find_nearest_structure(host, structure, StructureSearch::new(origin, radius))` searches
for a structure id or `#tag` and returns its structure and locate position. This is a
synchronous, `/locate`-cost search, not a cheap loaded-chunk lookup: cache results and avoid
per-tick use. The radius counts placement-cell rings (at most 100); stronghold rings are
checked regardless of radius. It does not load or generate chunks.

## Loaded chunk diagnostics

On a server, `level.loaded_chunks(host)` enumerates the resident chunks. For each handle,
`chunk.full_status(host)` reads the last propagated loading level: `EntityTicking` at 31
or below, `BlockTicking` at 32, `Full` at 33 and `Inaccessible` above that. This is the
loading track, not a guarantee that simulation is ticking there. `chunk.status(host)` still
reports generation status (`ChunkStatus::Full` for a resident chunk).

`chunk.tickets(host)` returns the direct tickets as `{ kind, level }`, sorted by name and level.
Player loading is `player_loading` on chunks inside the server's view range; `player_simulation`
is on player chunks themselves. `portal` is on the arrival chunk and `dragon` is on the arena
chunk while watched. Each viewed area contributes `viewed` inside its square (33 if loaded-only,
31 if ticking). `/forceload` contributes `forced`, and each active persistent or transient mod
ticket contributes its controller id (for example `mymod:quarry`); both use level 31.
The list shows live forced and timed portal tickets, and player, dragon and viewed sources
from the last scheduler update. A non-ticking view pass can stream chunks without updating
the loading lattice. No block, entity or operation identities are returned.

Propagated tickets do not appear in the list: an otherwise unheld neighbour of a forced chunk
can be `BlockTicking` with `Some(vec![])`. Both reads work on parked server levels, load
nothing and return `None` for clients, stale or unavailable levels, and unloaded chunks.

## Watered-area tickets

On the server, `level.add_water_ticket(host, min, max)` returns an `Option<WaterTicket>`
for a sprinkler's watered area. Bounds are integer and half-open on **all three axes**:
`min` is included, `max` is excluded. For 5×1×5 farmland beginning at `[4, 64, 4]`,
use `[4, 64, 4]` and `[9, 65, 9]`; `[8, 64, 8]` is inside, `[9, 64, 4]` is outside.
Empty or reversed boxes and boxes covering more than 65,536 x/z chunks are refused.

Keep the handle, then call `ticket.remove(host)` when the sprinkler stops or breaks.
Removal returns whether that ticket was removed; overlapping tickets remain independent.
Only the mod that added a ticket can remove it. `level.has_water_ticket(host, pos)` tests
whether any ticket covers a block. Both calls reach active or parked server levels without
loading chunks; unavailable/stale handles and clients answer `false` (adding answers `None`).
Adding requires an enabled mod call, and native and wasm use the same generated boundary.

Tickets are chunk-indexed, in memory only, and never force chunks to load. They are removed
on explicit removal, level unload, or their owner's disable; re-enabling does not restore
them. A reopened world starts empty: re-add from `level_load` or a block entity's load
listener. Several boxes can describe a shape without a per-position mod predicate.
Farmland checks the ticket before its vanilla water scan, so dry farmland inside moistens
to 7. Removing the last covering ticket restores normal drying, while nearby water and
rain continue working normally and the moisture-change veto still applies. Empty levels
pay only the empty-index guard, not a mod scan or callback.

## Saving a level

`level.request_save(host)` asks the server to save a level, as the autosave and `/save-all` do, with its
chunks on disk when it ends. The save runs at the start of the next server tick, not inside the call (a hook
may be running in the tick that is saving), and a level asked for twice before then is saved once. The call
answers whether the request was taken. `level_save` fires with the level's dimension once it was written; a
save that fails fires nothing and is logged.

Inside a hook, use `level.request_save(host)`, not a synchronous `save-all` command.
While an entity pass or held-out row is borrowed, synchronous saving refuses with vanilla's
`commands.save.failed` feedback and a failed command result, without writing a partial snapshot.
Requested saves wait for a settled start-of-tick boundary.

## Chunk generators


A chunk generator is a mod's code for a level's terrain: vanilla's `ChunkGenerator`, and
`build_terrain` its `buildTerrain`. A native mod registers it once at startup. A dimension
or a world preset can then name it in a level stem. This example puts a stone floor eight
blocks above the bottom of the level.

```json
{
  "type": "minecraft:overworld",
  "generator": {
    "type": "mymod:floor",
    "offset": 8,
    "biome_source": {"type": "minecraft:fixed", "biome": "minecraft:plains"}
  }
}
```

```rust,ignore
{{#include ../../../examples/src/worldgen.rs:terrain}}
```

When a level opens, the registered generator receives the whole `generator` object once as
JSON text in `for_settings`. This includes the generator's `type`, its biome source and any
custom fields. A generator installed with `replace_level_generator` sees its own id as `type`.
On reopening a world, the saved preset still supplies the settings unless a higher-priority
level stem replaces it. Presets created from JSON keep explicit `null` values in generator
settings. Older saves and edits supplied as NBT alone cannot distinguish a lost `null`
from an empty string or compound.

The default answer, `None`, keeps the registered generator. In the example a level with no
`offset` keeps its floor at the bottom. Return `Some(Ok(generator))` to keep the decoded
options on a separate instance for this level. Other levels can use different offsets at
the same time. Return `Some(Err(message))` to refuse the level. The error names the level
and generator and includes the message.

There is no `Host` in world generation: chunks fill on the worker threads, so a generator sees only
the `ChunkAccess` of the chunk it fills, is `Send + Sync`, and keeps no mutable state, because two
workers can fill neighbouring chunks at once. The same level id, seed and chunk give the same blocks.
`ChunkAccess` has the chunk's `pos`, the id of its level (`level()`, such as `mymod:pocket`, so
one generator can serve several levels and tell them apart), the level's `seed` (the world's seed),
the level's `min_y` and `height`, and borrowed immutable `metadata()`. Resolve `BlockKey`s at registration, then use `state` or
`state_with` to construct API-owned `BlockState`s before the terrain-writing loop, never once per
placed block. `set_block` skips a position outside the chunk or build height and answers whether
it wrote. The chunk starts as air; invalid state ordinals are refused rather than written.

By default the generator gives terrain only: the level has no surface, carvers, structures or
features, every chunk has the stem's one biome, unless its stem names a
[biome source](#biome-sources) a mod registered, and `noise_settings` means nothing to it.

`vanilla_stages` asks for vanilla's stages around the terrain, as `VanillaStages` with the fields
`surface`, `carvers`, `structures` and `features`. The game reads both `vanilla_stages` and
`declines_chunks` at registration and again for each instance returned by `for_settings`. The stages run in
vanilla's order: the structure starts before the terrain, then the level's material rule
(`surface`: grass, sand, deepslate, bedrock and ore veins over every solid block) and its biomes'
carvers, as vanilla's noise generator runs them after its noise fill, then the structure pieces
and the biomes' placed features. The material rule, the carvers' aquifer and the height a structure
starts at come from the level's `noise_settings`, not from the generator's terrain, and so does its
sea level. With any stage, `ChunkAccess`'s `min_y` and `height` are the noise settings' range and
`set_block` writes only inside it, as vanilla's noise fill does. A world with its structures turned
off gets none. A level whose stem names no noise settings or ones the world lacks, one that asks for
structures in a world with no structure sets or for structures or features in one with no placed
features, and one that asks for features the game cannot place yet, refuses to open with a message
naming the generator and what is missing; the surface and the carvers alone need neither. A level that asks for none of them costs
what it did before; one that asks for any runs on vanilla's generator, with the mod's terrain in
place of the noise.

A generator can own only some of its level's chunks. `declines_chunks` answers true and
`owns_chunk(level, seed, pos)` then says per chunk whether the
generator builds it. A chunk it declines gets vanilla's whole pipeline over the level's
`noise_settings` (noise terrain, surface, carvers, structures, features) and none of the
generator's code; a chunk it owns gets `build_terrain` and the `vanilla_stages` it asked for. Both
default to owning everything. `stages_at(level, seed, pos)` gives the stages an owned chunk keeps (per zone: vanilla caves, structures or decoration under the mod's terrain), defaulting to `vanilla_stages`. `owns_chunk` runs on the worker threads, more than once per chunk, so
keep it pure, cheap and a function of the level, seed and position only. The level needs the
`noise_settings` and resources the stages need, as with `vanilla_stages`, because it runs all of
them. Chunks generated before a change in the answer keep the terrain they have.

The destination chunk's stages also govern decoration from its neighbours. With `features` off,
trees, ores and lakes stop at its border. With `structures` off, structure pieces stop there
too, so a structure can be cut in half. Entities and block entities follow the feature or
structure that places them. At an aliased edge the stored chunk's stages apply. A chunk the
generator declines keeps vanilla decoration.

`ChunkAccess::set_block_entity_nbt(nbt)` attaches pending block-entity NBT to the chunk being
built (`ChunkAccess.setBlockEntityNbt`), promoted when the chunk becomes full
(`LevelChunk.promotePendingBlockEntity`). The position comes from the tag's `x`, `y` and `z`
fields (`BlockEntity.getPosFromTag`, defaulting missing coordinates to 0; a position in another
chunk is moved into this chunk at the same local section offset with a warning). Later writes at
the same block replace earlier pending data, and data without a valid `id` identifier, outside
the chunk's height, or for a block that has no block entity is dropped.

`ChunkGenerator::create_biomes(chunk: &mut dyn ChunkBiomes)` (`ChunkGenerator.createBiomes`) runs
at the biome step, after the level's biome source has filled the cells and before `build_terrain`.
The default does nothing, keeping the biome source's cells. Call
`chunk.fill_biomes_from_noise(&mut |quart| ...)` (`ChunkAccess.fillBiomesFromNoise`) to populate
every 4×4×4 biome cell in vanilla's section order (sections bottom to top, within each section
`x`, then `y`, then `z`); naming a biome the world does not have fails the chunk's biome step.

`ChunkAccess::biome_at(pos)` names the biome stored at a block of the chunk being built
(`minecraft:plains`), because the biome cells are filled before `build_terrain`: pick a surface by
biome. It answers None outside the chunk and range, and on a level with no vanilla stage (those
keep a fixed or registered biome source and no name table). `vanilla_mobs_at(level, seed, pos)`
(false by default) asks vanilla's creature packs for a new chunk it owns; a chunk it declines
always gets them. It runs on the game thread when the chunk is first built, with the same purity
rules as `owns_chunk`.

A mod reads what a level's generator makes without touching the world with
`level.generate_chunk(chunk, seed)`: the sections of a new chunk (terrain, then decoration over its
3x3), under the level's seed or, as a world made with that seed would, another one.

A generator in an unowned namespace, an empty name, a name that is not a folder of the world (as
for a dimension), an id registered twice and `minecraft:noise` stop the game at startup with a
message naming the mod. Wasm mods can register dimensions using `minecraft:noise`, but cannot register a chunk generator.

A level stem naming a generator nobody registered, say after its mod was removed, is an error for
whoever opens that level, not for the world: a teleport there fails and is logged, and a player
saved there joins a server in the Overworld. Single player refuses to open a world whose player is
saved in such a level.

### Biome sources

A biome source is a mod's code for where a level's biomes go: vanilla's `BiomeSource`, with
`possible_biomes` its `possibleBiomes` and `noise_biome` its `getNoiseBiome`. Register it once, at
startup, and name it from a dimension's `mod_biome_source`, or from a data pack's level stem as
`"biome_source": {"type": "mymod:chaos"}`:

```rust,ignore
{{#include ../../../examples/src/worldgen.rs:biome_source}}
```

`possible_biomes` lists the biome ids the source places, vanilla's, a data pack's or the mod's own;
it is asked once, at registration. `noise_biome` answers for one quart cell (a block position >> 2,
`[x, y, z]`) of a world with `seed`, with an index into that list; an index past the end wraps
around it. It runs on the worldgen worker threads for every 4x4x4 cell of every chunk generated, with
no `Host`, so it is `Send + Sync`, keeps no mutable state and does not allocate. The same seed and
cell give the same biome.

The source serves the game's noise generator, whose structures and decoration read its possible
biomes as they read a vanilla source's, and a chunk generator of a mod's own, whose chunks then
get its biomes cell by cell instead of one biome. The biomes are saved with the chunks, by name, as
any other.

A source in another mod's namespace, an empty name, a name that is not a folder of the world (as
for a dimension), an id registered twice and an empty `possible_biomes` stop the game at startup
with a message naming the mod, and so does a dimension whose `mod_biome_source` nobody registered.
The source may come from a mod that loads later. A level whose world lacks one of the possible
biomes refuses to open, naming the source and the biome, as does a level stem naming a source that
is gone. A wasm mod's registrar refuses `register_biome_source`, naming the source: `BiomeSource`
is not bound by the generated wasm worker interface.

### Configured biome mappers

A native mod can register a `BiomeMapperType` with `register_biome_mapper_type`. A noise
generator's level stem selects the mapper and saves its settings beside the base biome source:

```json
{
  "type": "mymod:highlands",
  "base": {"type": "minecraft:multi_noise", "preset": "minecraft:overworld"},
  "config": {"enabled": true}
}
```

The factory decodes the `config` object when the level opens. Its contents follow the
same NBT representation as the rest of the stem, and the object is limited to 64 KiB.
The level holds the returned mapper with its own settings. Its `additional_biomes`
must name biomes already present in the world. The engine uses those ids and the base
source's ids for structures and decoration.

For each quart cell, `map` receives the base source's selected biome, the quart
coordinates and the world seed. Return `None` to keep the base biome or an index into
`additional_biomes` to replace it. An invalid index or a returned error fails sampling.
A mapper cannot wrap another mapper. Its id shares the namespace of other native
biome sources, and the registrar accepts mapper factories from native mods.

### Density function types

A density function type is a mod's code for a node of the density graph: any density JSON, a data
pack's `worldgen/density_function`, a noise router or noise settings, can name it as
`{"type": "mymod:plates", ...}` and combine it with vanilla's nodes. Register it once, at startup:

```rust,ignore
{{#include ../../../examples/src/worldgen.rs:density_function}}
```

A data pack then uses it, here in `data/mymod/worldgen/density_function/plated_continents.json`,
the Overworld's continents raised and sunk by plate, for the pack's noise settings to name where
they read `minecraft:overworld/continents`:

```json
{
  "type": "minecraft:add",
  "left": "minecraft:overworld/continents",
  "right": {"type": "mymod:plates", "size": 512}
}
```

`decode` gets the whole JSON object as text, each time worldgen data loads, and reads its own
fields; an `Err` stops the noise settings that name it from loading, with a message naming the
type. As it is a node of the one graph, every reader sees the same values: chunk fill, far
terrain, structure heights, climate and biomes, `/locate biome`, spawn finding, aquifers and ore
veins.

The function must be pure in the seed and the position: the same seed and block position give the
same value on every thread, run and machine. It runs on the worldgen worker threads, with no
`Host`, so it is `Send + Sync` and keeps no mutable state. `range` bounds every value it gives
(vanilla's interval arithmetic works from it): two finite values, the least first, within
±1,000,000 (vanilla's bound on density values), or the density JSON fails to load, naming the
type. `varies_with_y` returning `false` has it asked at y = 0 once per column. `range` and
`varies_with_y` are asked once, when the density JSON loads.

Chunk fill, far terrain and structure heights ask `fill` for whole volumes, `y` fastest, then `x`,
then `z`; its default asks `sample` for each position, so override it to share work across a
column. `fill` must write every slot of `out`. Single-point readers, spawn finding and `/locate
biome`, ask `sample`; aquifers and parts of `interpolated` off the cell lattice ask a point at a
time. `find_top_surface` fills the column of heights it probes in one `fill` call instead of
asking `sample` at every height.

A density function type must not panic. A panic is not caught: it goes to whatever asked for the
value, as a panic in any native worldgen hook does. On the worldgen worker threads that is a crash
report naming your mod and the type, an emergency save on single player, and exit. The far terrain
server's own worker instead refuses that tile. A NaN, a value outside `range`, or a slot `fill`
leaves unwritten panics the same way, naming your mod, the type and the slot or position. This may
be softened later.

A type in another mod's namespace, an empty name, a name an id can't hold and an id registered
twice stop the game at startup with a message naming the mod. Density JSON naming a type nobody
registered, say after its mod was removed, fails to load, naming the type. A wasm mod's registrar
refuses `register_density_function_type`, naming the type, but a wasm mod's data pack can name a
type a native mod registered. A type can't take other density functions as its inputs yet.
