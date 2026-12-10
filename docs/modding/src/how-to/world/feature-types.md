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
message naming your mod.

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
the same seed, origin, config and draws. A panic is not caught: it takes the game's crash path, and
the report names your mod and the type.

`FeatureType::place(&self, context, origin)` answers `Ok(true)` when it placed and `Ok(false)` when
it chose not to. Return `Err(FeatureError::new(cause))` when the placement failed; the game reports
it as it does a vanilla feature that fails.

| `FeatureContext` method | Purpose |
|---|---|
| `config` | The feature's decoded config |
| `random` | The placed feature's `mod_api::feature::RandomSource`, seeded as the game seeds its own features |
| `seed`, `min_y`, `max_y` | The world seed and the level's bounds, `None` where the world can't say |
| `block`, `block_in_tag`, `height` | Read a block, test it against a block tag, or read a heightmap |
| `ensure_can_write` | Whether decoration may write at a position |
| `set_block` | Write a `BlockState` with `NEIGHBORS \| CLIENTS`; a position decoration may not write is skipped and answers `false` |
| `state`, `state_with`, `is_air`, `metadata` | Build a `BlockState` from a `BlockKey` (with properties), test it, borrow the block metadata |
| `dimension`, `biome`, `block_entity` | Reserved: not backed yet, see below |

Writes reach the chunks being decorated: the centre chunk and the ring around it, as Java's
`WorldGenRegion`. A read or write that fails ends your feature: the rest of its reads answer
`None`, its writes `false`, and the game counts the feature as failed for that chunk.

A few methods are named now but not backed yet. They log a warning the first time a mod asks, then
answer as if nothing were there: `dimension` and `biome` answer `None`, `block_entity` answers
`false`, and `set_block` with any flags other than `NEIGHBORS | CLIENTS` writes nothing and answers
`false`.

Feature types are native only: a WebAssembly mod's `register_feature_type` stops loading with a
message naming the type, but its data pack can name a type a native mod registered. Entities and
post-processing marks are not reachable from a mod feature yet.
