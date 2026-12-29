# Feature types

Register a `FeatureType` in `Hooks::register` to place features your code draws: ores in your own
shape, boulders, rock layers. A data pack feature (`data/<ns>/worldgen/feature/<name>.json`, 26.3's
name for `configured_feature`) whose `"type"` is `"mymod:boulder"` then places through your
registered `mymod:boulder`. It plays the part of a Java `Feature` subclass registered in
`FEATURE_TYPE`, with the codec replaced by a config schema the game reads for you.

```rust,ignore
use mod_api::{
    BlockKey, BlockUpdateFlags, DatapackField, DatapackFieldKind, DatapackValue, FeatureContext,
    FeatureError, FeatureType, HeightmapType, Hooks, Registrar, RegistrationContext,
};

/// `{"type": "mymod:boulder", "radius": 2}`; `radius` defaults to 1.
struct Boulder {
    stone: BlockKey,
}
impl FeatureType for Boulder {
    fn place(
        &self,
        context: &mut dyn FeatureContext,
        [x, _, z]: [i32; 3],
    ) -> Result<bool, FeatureError> {
        let Some(&DatapackValue::Int(radius)) = context.config().get("radius") else {
            return Ok(false);
        };
        let Some(ground) = context.height(HeightmapType::WorldSurfaceWg, x, z) else {
            return Ok(false);
        };
        let stone = context.state(self.stone);
        let flags = BlockUpdateFlags::NEIGHBORS | BlockUpdateFlags::CLIENTS;
        let r = radius as i32 + context.random().next_int_bound(2);
        for dx in -r..=r {
            for dy in -r..=r {
                for dz in -r..=r {
                    if dx * dx + dy * dy + dz * dz <= r * r {
                        context.set_block([x + dx, ground + dy, z + dz], stone, flags);
                    }
                }
            }
        }
        Ok(true)
    }
}

#[derive(Default)]
struct MyMod;
#[mod_api::horizon_mod]
impl Hooks for MyMod {
    fn register(&self, registrar: &mut dyn Registrar, _: &RegistrationContext) {
        let stone = registrar.block_key("minecraft:mossy_cobblestone");
        let config = vec![DatapackField::with_default(
            "radius",
            DatapackFieldKind::Int { min: 1, max: 8 },
            DatapackValue::Int(1),
        )];
        registrar.register_feature_type("boulder", config, Boulder { stone });
    }
}
```

A placed feature (`data/<ns>/worldgen/placed_feature/`) names the feature as it names a vanilla
one, and a biome's step, a biome modifier's `add_features`, a selector such as
`minecraft:random_selector` or `/place feature` reach it the same way. The placed feature's
modifiers, the biome's steps and the feature seed stay the game's own.

Use an ID in your mod's namespace. A duplicate ID, an ID in another mod's namespace, an empty name,
a name with characters an ID can't hold, or a config schema that isn't valid (the field kinds and
their bounds are the ones a [datapack registry](../content-mods.md) declares) stops startup with a
message naming your mod. So does a config field called `type`: that key of the feature's JSON
always holds the feature type's own ID, so the field could never be given a value.

## Config

`register_feature_type(name, config, ty)` takes the feature's config as a `Vec<DatapackField>`,
the same flat schema a datapack registry uses. When worldgen data loads, the game reads every key
of the feature's JSON except `type` against that schema; your code does not run. A field left out
takes its default, and a key the schema doesn't declare, a missing required field or a value out of
its bounds leaves that feature undecoded: it places nothing, and the log names it with the reason.
A feature whose `"type"` no mod registered is treated the same way.

While placing, `context.config()` gives the decoded `DatapackEntry`: one value per schema field, in
schema order, defaults filled in. Block keys you need are best resolved once with
`registrar.block_key` at registration and kept in your type.

## Placing

World generation has no `Host`. Features place while chunks decorate, on worker threads, many at
once: your `FeatureType` must be `Send + Sync`, keep no mutable state, and give the same blocks for
the same seed, origin, config and draws. Only native mods can register feature types. A
WebAssembly mod's data pack can use a type registered by a native mod.

`FeatureType::place(&self, context, origin)` answers `Ok(true)` when it placed and `Ok(false)` when
it chose not to. Only `Ok(true)` commits. During the call you can read back your own writes,
but the world sees no blocks, block entities or update effects until you succeed. Returning
`Ok(false)` discards the placement and leaves the type available. It does not rewind the random.

Return `Err(FeatureError::new(cause))` for a fault in your code. An error or panic discards the
placement, logs your mod and feature type, and disables that type for the session across all
configurations and workers. Later calls to that type fail without running your code. A failed
world read ends just that placement.

| `FeatureContext` method | Purpose |
|---|---|
| `config` | The feature's decoded config |
| `random` | The placed feature's `mod_api::feature::RandomSource`, seeded as the game seeds its own features |
| `seed`, `min_y`, `max_y` | The world seed and the level's lowest and highest block Y, `None` where the world can't say |
| `block`, `block_in_tag`, `height` | Read a block, test it against a block tag, or read a heightmap |
| `sea_level` | Read the placing world's sea level in blocks |
| `noise_biome_is` | Compare a stored noise biome with a namespaced biome id before biome zoom |
| `is_face_sturdy`, `can_attach_to` | Whether the block at a position has a sturdy `Full` or `Center` face (`BlockState.isFaceSturdy`), and whether a vine-like block at a position can grow a side on a face because the neighbour there holds it (`MultifaceBlock.canAttachTo`: a sturdy face, or a full collision face such as leaves). `None` where the world can't answer, and always for `SupportType::Rigid` |
| `can_occlude` | `BlockState.canOcclude()` of the block at a position (`None` where the world can't answer; a position outside the region the feature may read ends the feature, as `block` does) |
| `ensure_can_write` | Whether decoration may write at a position |
| `set_block` | Write a `BlockState` with the `BlockUpdateFlags` you pass; a position decoration may not write is skipped and answers `false` |
| `state`, `state_with`, `is_air`, `metadata` | Build a `BlockState` from a `BlockKey` (with properties), test it, borrow the block metadata |
| `dimension` | The id of the dimension being decorated (or placed into, by a command) — `minecraft:overworld`, say — `None` where the world can't say |
| `biome` | The resolved biome at a position as a `BiomeKey`, or `None` when the biome is unavailable, has no key in the active world data, or a read/write failed |
| `block_entity` | Set block entity data at a writable position, including on a loaded live chunk |

Writes reach the chunks being decorated: the centre chunk and the ring around it, as Java's
`WorldGenRegion`. `set_block` hands your flags to the world unchanged, as Java's `setBlock` does:
most vanilla features write with `NEIGHBORS | CLIENTS`, while a few use `CLIENTS` alone or
`INVISIBLE | SKIP_BLOCK_ENTITY_SIDE_EFFECTS`, and a port can keep whichever the original used.
During worldgen, `set_block`'s `true` says the write was accepted, as Java's does, not that the
block changed. A feature placed in the live world (by a command or a mod at runtime) answers as
Java's `Level.setBlock` does instead: `true` only when the block changed, so writing the block
already there, or at an unloaded position, answers `false`.

Two answers are ordinary and don't end anything: a `set_block` outside the writable area answers
`false`, and a read the world can't answer here (a reserved one, or `block_in_tag` with no tags to
ask) answers `None`; your feature carries on. A read or write that fails is different: it ends
your feature, the rest of its reads (`seed`, `min_y` and `max_y` included) answer `None`, its
writes `false`, and the game counts the feature as failed for that chunk.

`max_y` is the highest Y a block can occupy (319 in a default overworld), not one past it. If you
are porting from a version whose `getMaxBuildHeight` answered the first Y above the build limit,
compare with `<=` against `max_y` where the original compared with `<` against that value.

### Which `RandomSource`

`context.random()` returns `mod_api::feature::RandomSource`, an object-safe trait made for a
random the game lends you for one call. It is not the `mod_api::RandomSource` at the crate root,
which is the game's general generic random and can't be used behind `dyn`. Import the feature one
by its full path (`use mod_api::feature::RandomSource;`) when you name it, for instance in a helper
that takes `&mut dyn RandomSource`.

For a feature that tapers at a biome edge, use
`context.noise_biome_is([x >> 2, y >> 2, z >> 2], "minecraft:badlands")`.
These are absolute quart coordinates. Each cell covers 4 × 4 × 4 blocks, so the block
at x = -1 belongs to quart -1. This reads the generation palette directly. A different
biome returns `Some(false)`. Worlds without a noise palette, including live
`/place feature`, return `None` and the feature may continue. Stay inside the generation
region, since an out-of-region read ends the placement.

`block_entity(pos, nbt)` uses the block at `pos`, including a block you just staged. Supply a
matching `id` (for example `minecraft:chest`) or omit it to use the block's own type. The game
sets `x`, `y`, `z` from `pos`. A mismatched type, invalid data, a block without an entity, an
unloaded live chunk or an already completed neighbour during decoration answers `false`.
If the entity is essential to your feature, return `Ok(false)` in that case to discard the
block too. A successful placement persists the entity and sends live updates to watching clients.

## Placement modifier types

A placed feature's `placement` list can name a rule of your own too, beside vanilla's modifiers:

```rust,ignore
registrar.register_placement_modifier_type("height_band", config, HeightBand);
```

```json
{
  "feature": "mymod:mossy_boulder",
  "placement": [
    { "type": "minecraft:in_square" },
    { "type": "mymod:height_band", "above": 90 }
  ]
}
```

`PlacementModifierType::positions(&self, context, origin)` takes one position and returns the
positions the next modifier takes, in order: an empty `Vec` drops the position, a `Vec` holding only
`origin` keeps it. `PlacementModifierContext` has the reads of `FeatureContext` in the table above
that a rule needs (`config`, `random`, `seed`, `dimension`, `min_y`, `max_y`, `block`, `is_air`,
`block_in_tag`, `biome`, `height`, `metadata`) and no writes. `random` is the placed feature's own
stream, so a draw you add moves the draws of the modifiers after it. The config, the ID rules, the
worker threads and the WebAssembly limit are the ones feature types have.
