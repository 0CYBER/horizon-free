# Reading data maps

A data map attaches a value to the entries of a registry (NeoForge's `DataMapType`): any registry
the game names, built in (`minecraft:item`, `minecraft:entity_type`, `minecraft:worldgen/biome`...),
a pack's or a datapack registry a mod declares. Data packs and mods' files set the values; a mod reads
what the server made of them, so a server pack can rebalance a mod's numbers without a rebuild.

Describe the map once with `DataMap`: its id, the registry its entries are in (`Entry`: an
`ItemKey`, `BlockKey`, `FluidKey`, `EffectKey`, `EntityTypeKey`, `EnchantmentKey`,
`BlockEntityTypeKey` or `ProfessionKey`), and how a value decodes. Values arrive as the NBT form of the JSON a
file held: a whole number is an `Int`, or a `Long` past `i32`, a fraction a `Double`, a boolean a
`Byte`, an object a `Compound` and an array a `List`. Integer tokens must fit signed
64-bit NBT `Long`; larger unsigned integers return `DataMapError::Undecodable`,
never a rounded `Double`. Fractional/exponent tokens use the JSON parser's `f64`
value (including an integral value written as `1.0`). A JSON `null` anywhere in a
value also refuses the entire read as `Undecodable`; it is not an empty string.
Empty and heterogeneous arrays preserve their elements as in-memory `List` values.
These rules are identical for native and wasm readers.

```rust,ignore
use mod_api::{DataMap, DataMapTypesEvent, ItemKey, ServerHost, Tag};

/// `mymod:emc`: an item's value.
struct Emc;
impl DataMap for Emc {
    type Entry = ItemKey;
    type Value = i64;
    fn id(&self) -> &str {
        "mymod:emc"
    }
    fn decode(&self, value: &Tag) -> Option<i64> {
        match value {
            Tag::Int(value) => Some(i64::from(*value)),
            Tag::Long(value) => Some(*value),
            _ => None,
        }
    }
}

// In `impl Hooks`: register it each time the server loads its data.
fn data_map_types(&self, _: &mut dyn ServerHost, event: &mut DataMapTypesEvent<'_>) {
    event.types.push(Emc.ty());
}
```

Its values are `data/mymod/data_maps/item/emc.json` in any data pack, and files the mod pushes
through `data_pack_files` under `data_maps/mymod:item/emc`. The folder is the registry's path for
a `minecraft` registry (`entity_type`, `worldgen/biome`) and `<namespace>/<path>` for another.
An id the registry doesn't hold is skipped, with one warning per file. A value may carry its own
load conditions (`WithConditions`): it counts only when they hold.

```json
{ "values": {
    "minecraft:coal": 10,
    "#minecraft:logs": 32,
    "create:zinc_ingot": {
      "neoforge:conditions": [{ "type": "neoforge:mod_loaded", "modid": "create" }],
      "value": 64
    }
} }
```

Read an entry with its key's `data` (`item.data(host, &Emc)`, `entity_type.data(host, &map)`),
from any hook with a host. To walk every entry of a typed map in id order without hand-decoding
raw tags, call `data_map_decoded_entries(host, &Emc)`: each item is `Ok((entry_id, value))` or
`Err(DataMapEntryDecodeError { entry })`, so one malformed entry is reported without stopping the
walk (while `project_data_map` still fails whole on any malformed entry). A registry without a
typed key is read by name:
`data_map_value(host, "minecraft:worldgen/biome", "minecraft:plains", "mymod:heat")` gives the
raw `Tag`, and `data_map_entries(host, registry, map)` the whole map, every entry with a value in
id order (`IRegistryExtension.getDataMap`). The answers are:

- `Ok(Some(value))`: the merged value. Layered files combine through the type's `DataMapMerger`
  (`Replace` by default, or `ListAppend`, `ListUnique`, `ObjectMerge`, `ObjectDeepMerge`, `Sum`,
  `Min`, `Max`); a `#tag` gives every entry in it the value; file-level `replace` drops what
  earlier files set; per-entry `{"value": ..., "replace": true}` overrides the merger for that
  entry; and `remove` drops whole entries or applies partial removals (`DataMapRemover::ListItems`
  or `ObjectKeys` via `{"key": ..., "remover": ...}`).
- `Ok(None)`: the map gives this entry no value.
- `Err(DataMapError::UnknownType)`: neither the engine nor a mod registered the map for that registry in this load.
- `Err(DataMapError::Undecodable)`: the value is not one `decode` takes.
- `Err(DataMapError::Unavailable)`: no maps are loaded here (a client that received no synced maps,
  or a server before its world's data first loads).

By default a map is `DataMapSync::ServerOnly`. Override `DataMap::sync` (or call
`DataMapType::sync`) with `DataMapSync::Optional` or `DataMapSync::Required` to sync the merged
map to Horizon clients during join and after every `/reload`. Synced clients store the received
maps, fire `data_maps_updated` with `DataMapsUpdateCause::ClientSync`, and serve reads from that
store. Override `DataMap::entry_key` with `DataMapEntryKey::UncheckedId` or `Literal` when a map's
files use keys outside the registry's static id list.

`ClientSync` also fires for registries removed by a reload, so listeners can clear stale
caches. Synced keys are limited to 32,767 UTF-16 units. Values must fit network NBT
(including the 65,535-byte modified UTF-8 limit per string) and the whole snapshot must
fit in 64 MiB. A load that exceeds these limits fails before publishing the new tables.

The server merges every map when its data loads: a world's first open and every `/reload`. A
read sees the last load whole, never part of one, and a value a reload drops is gone at once.
`data_maps_updated` fires after each load. Use it to rebuild anything computed from the
values. Reads also work in world hooks. A lookup reads the loaded map: it parses nothing and
touches no file.

Wasm mods read data maps the same way, with the same answers.

## NeoForge's built-in mob and item maps

These maps are already registered in the server's common store. Do not register them again.
Their files are `data/neoforge/data_maps/<registry path>/<name>.json`:

| Name | Registry path | Codec field |
| --- | --- | --- |
| `acceptable_villager_distances` | `entity_type` | `acceptable_villager_distance` |
| `parrot_imitations` | `entity_type` | `sound` |
| `villager_types` | `worldgen/biome` | `villager_type` |
| `raid_hero_gifts` | `villager_profession` | `loot_table` |
| `vibration_frequencies` | `game_event` | `frequency` |
| `villager_compostables` | `item` | `can_villager_compost` |

Every name has the `neoforge:` namespace. Values may be a scalar, a record with the codec
field above, or the usual conditional `{"value": ..., "replace": false}` wrapper.
File and entry conditions run before merging. Every value is decoded before applying the
file's replacement, values or removals: one invalid value refuses that whole file, even
when its target is unknown. Valid unknown targets and unknown removals are skipped. Tags
use the target registry, including profession and game-event tags.

Distances parse the original decimal directly to `f32`, including negative values,
signed zero and overflow to infinity (`1e500`). Frequencies truncate the exact decimal,
retain the low 32 bits as a signed integer, then require 1 through 15: `4294967297`
becomes 1, `4294967311` becomes 15, and `15.999999999999999999999` becomes 15.
Sound and villager-type values must name registered sounds and supported villager types;
loot tables are resource identifiers. Compostability is boolean.

Builtin reads return canonical NBT compounds with the field above, rather than the
input's shorthand: distances are `Float`, frequencies `Int`, compostability `Byte`, and
identifiers `String`. Infinity remains an NBT Float, never JSON null. Biome values
are queryable through `BiomeKey`; typed game-event coverage remains in arismoko/horizon#4199.
Registering these stores and firing `data_maps_updated` does not sync them to clients.

The gameplay readers and structure generation use immutable world-owned snapshots.
Villager types apply to finalizeSpawn only; bred villagers retain the existing biome-facts
rule rather than reading this map. Reload replaces the whole generation; a structure finalization already in progress may
finish with its old snapshot. Custom entity types are matched by their exact registered
ID, not by the vanilla species used as their behaviour template.

## NeoForge's built-in block maps

The game itself reads three of NeoForge's block maps (`NeoForgeDataMaps`), with no code in your
mod: `neoforge:flammable`, `neoforge:oxidizables` and `neoforge:waxables`, in
`data/neoforge/data_maps/block/<name>.json`. They load from the world's data packs and mods'
files on every server data load, merged as your own maps are, and each load replaces the last.

```json
{ "values": { "mymod:tin": { "next_oxidation_stage": "mymod:dull_tin" } } }
```

- `neoforge:flammable` (`ignite_odds`, `burn_odds`): fire asks a mod's fire hook first, then this
  map, then vanilla's table. Burn odds are clamped to 300, as a hook's answer is.
- `neoforge:oxidizables` (`next_oxidation_stage`, optional `generate_block_transform`): the stage a
  random tick weathers a block to, its properties kept. A mapped block weathers only where the
  game's weathering already ticks it (vanilla's copper blocks), so naming another block does not
  make it age by itself. `generate_block_transform` false still weathers forward and still
  records the inverse step, so lightning still steps back through it, but that entry gives the
  axe no mapped scrape step back from it. When another entry shares the stage, the axe takes the
  entry that generates a transform; the axe's own transform table can still apply to a block it
  already knows.
- `neoforge:waxables` (`waxed`, optional `generate_block_transform`): the twin honeycomb waxes a
  block to, for the player's honeycomb and the dispenser's, its properties kept.
  `generate_block_transform` false still waxes forward, and the twin still counts as waxed, but
  that entry gives the axe no mapped wax-off from it. When another entry shares the twin, the axe
  takes the entry that generates a transform; the axe's own transform table can still apply to a
  block it already knows.

The axe reads the inverse maps before its own transform table: the oxidation inverse scrapes one
stage back, the waxing inverse takes the wax off. They are derived on every load from all forward
map entries, never declared. The axe only steps from entries whose `generate_block_transform` is
absent or true. Where several blocks share a next stage or a waxed twin, the one with the lowest
block registry id among all entries is the one the full inverse gives back, and the one among
those that generate a transform is the one the axe gives back. That is a Horizon choice: NeoForge
keeps whichever its map iteration met last. A present `generate_block_transform` that is not a
boolean skips the whole entry with a warning naming the map and the block.

Random-tick oxidation, honeycomb, dispenser waxing and the axe each move exactly one step, so a
chain that loops only alternates there. Lightning resets a struck block along the whole oxidation
inverse. So that mod data can never hang it, an oxidation chain that loops (a block that is its own
next stage included) is refused at load with an error naming `neoforge:oxidizables` and the
blocks, and those blocks get no scraping step; the lightning walk also stops where it would come
back to a block it already passed. A block the oxidation map names (as a stage or as a next stage) counts as weathering
copper for the strike, so a mod's own chain is cleaned too. Lightning's waxed check, the carved pumpkin and the copper chest
keep vanilla's own lists. A block the maps don't name keeps vanilla's behaviour.

`neoforge:transformables` adds a block's own uses of an axe, a hoe, a shovel or any tool whose
`minecraft:block_transformer` component names a transformer. The value names one transformer, or
several under `transformers`:

```json
{ "values": {
    "mymod:tin_log": {
      "transformer": "minecraft:axe",
      "transform_data": {
        "block_state_provider": {
          "type": "minecraft:copy_properties",
          "source": { "id": "mymod:stripped_tin_log" }
        },
        "sound": "minecraft:item.axe.strip",
        "item_damage_per_use": 1
      }
    }
} }
```

`transform_data` has every field of an entry in `data/<ns>/block_transformer/<path>.json`: the state
provider with its predicates, `disallowed_faces`, `sound`, `particle`, `loot`, `drop_strategy`,
`item_damage_per_use` and the rest.

- The transformer's own list comes first, then `neoforge:block_transform_appenders`, then the
  block's entry where nothing earlier matched.
- An entry applies only to the block it is attached to, even where its provider would match others.
  A tag as the key is refused.
- Files merge by transformer: a later pack's hoe entry leaves an earlier pack's axe entry alone. A
  removal's `remover` is the id of the transformer to take away.
- An entry that can't be read is left out with an error in the log; the others still load.
- Horizon clients get the map, so they predict the use.

`neoforge:block_transform_appenders` adds transforms to a `minecraft:block_transformer` entry
itself. The file is `data/neoforge/data_maps/block_transformer/block_transform_appenders.json`
(contributed files use `data_maps/neoforge:block_transformer/block_transform_appenders`). The
value is a bare list of the same `BlockTransformData` entries a transformer file holds, with no
`entries` object around it:

```json
{ "values": { "minecraft:axe": [
  { "block_state_provider": { "type": "minecraft:rule_based", "rules": [
      { "if_true": { "type": "minecraft:matching_blocks", "blocks": "#mymod:axe_transformable" },
        "then": { "id": "mymod:transformed_block" } } ] },
    "sound": "minecraft:item.axe.strip", "item_damage_per_use": 1 } ] } }
```

- Files merge by appending lists: a later pack's entries follow an earlier pack's for the same
  transformer. A per-entry `replace` takes that transformer over; a `remove` drops the whole
  value. Pack order is the append order, and the first entry whose face and provider match wins.
- The transformer's own list still comes first; appenders run next; transformables last. The
  axe's derived scrape and wax-off steps keep their current precedence.
- An empty list is valid and appends nothing. A value that is not a list, or an entry that
  cannot bind or cannot be sent to clients, is left out with an error; sibling entries and
  other transformers still load, and a later pack's non-list value leaves an earlier pack's
  list for that transformer in place. A file with only `remove` (no `values`) still applies.
- A tag key expands to that tag's transformer ids. A key the registry does not hold never fires.
- Horizon clients get the map, so they predict the use. A reload replaces the bound store.

`host.biome_key("minecraft:plains")` resolves a `BiomeKey` in the installed
server world registry. Its `id(host)` returns `Ok(canonical_id)`, and
`data(host, &map)` reads maps whose `DataMap::Entry` is `BiomeKey`, including
`neoforge:villager_types` in `minecraft:worldgen/biome`. Missing entries return
`Ok(None)`. Lookup returns `None` on clients and before world data is installed;
data maps there return `DataMapError::Unavailable`. Reacquire biome keys after
reload: tokens from earlier generations or another world return
`BiomeKeyError::WrongGeneration` from `id`, or `DataMapError::InvalidKey` from
`data`. An unavailable host returns `BiomeKeyError::Unavailable` from `id`.
Validation uses the receiving host’s installed snapshot, so a mod retaining a
key across reload receives an error without panicking the server.
Native and wasm use the same generated route and installed snapshot.

Game events use `GameEventKey`, resolved with `host.game_event_key("minecraft:step")`
after startup registry completion. The key is load-owned and survives world data
reloads. `key.id(host)` returns the exact namespaced name or `GameEventKeyError`;
unknown slots return `InvalidKey` rather than panicking. A `DataMap` whose `Entry`
is `GameEventKey` reads `minecraft:game_event`, including
`neoforge:vibration_frequencies` (canonical NBT compound with an `Int` `frequency` field). Missing values return
`Ok(None)`; clients and reads before data installation return
`DataMapError::Unavailable`. Invalid keys return `DataMapError::InvalidKey`.
