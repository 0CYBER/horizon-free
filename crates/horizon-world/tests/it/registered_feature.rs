//! Exercise a mod feature on the real decoration worker with two adjacent biomes.
use horizon_core::position::ChunkPos;
use horizon_world::{
    level::data::load_registry,
    worldgen::{
        generator::{GeneratorData, OverworldGenerator},
        mod_features::{
            ModFeature, ModFeatureRandom, ModFeatureType, ModFeatureWorld,
            install_mod_feature_types,
        },
        overrides::WorldgenOverrides,
    },
};
use serde_json::{Value, json};
use std::{collections::BTreeMap, path::PathBuf, sync::Arc};

struct Border;
impl ModFeatureType for Border {
    fn decode(&self, _: &str) -> Result<Arc<dyn ModFeature>, String> {
        Ok(Arc::new(Border))
    }
}
impl ModFeature for Border {
    fn place(
        &self,
        world: &mut dyn ModFeatureWorld,
        _: &mut dyn ModFeatureRandom,
        [x, _, z]: [i32; 3],
    ) -> Result<bool, String> {
        let Some(sea) = world.sea_level() else {
            return Ok(false);
        };
        let here = [x >> 2, sea >> 2, z >> 2];
        let west = [here[0] - 1, here[1], here[2]];
        if world.noise_biome_is(here, "minecraft:plains") != Some(true)
            || world.noise_biome_is(west, "minecraft:plains") != Some(false)
            || world.noise_biome_is(west, "minecraft:desert") != Some(true)
            || world.noise_biome_is([here[0] + 4, here[1], here[2]], "minecraft:desert")
                != Some(true)
        {
            return Ok(false);
        }
        let gold = world
            .registry()
            .unwrap()
            .default_state("minecraft:gold_block")
            .unwrap();
        Ok(world.set_block([x, sea + 200, z], gold, 3))
    }
}

#[test]
#[ignore = "daily"]
fn a_feature_checks_the_neighboring_quart_and_the_worlds_sea_level() {
    install_mod_feature_types(BTreeMap::from([(
        "test:border".into(),
        Arc::new(Border) as _,
    )]))
    .map_err(drop)
    .unwrap();
    let root = std::env::var_os("HORIZON_TEST_RESOURCES")
        .map(PathBuf::from)
        .unwrap_or_else(|| {
            PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("../../.local/horizon-client/26.3")
        });
    let registry = Box::leak(Box::new(load_registry(&root).unwrap()));
    let dir = root.join("worldgen");
    let read = |bundle: &str, name: &str| -> Value {
        let json = std::fs::read(dir.join(format!("{bundle}.json"))).unwrap();
        let entries: BTreeMap<String, String> = serde_json::from_slice(&json).unwrap();
        serde_json::from_str(&entries[name]).unwrap()
    };
    let mut packs = WorldgenOverrides::default();
    packs.set(
        "features",
        "test:border",
        json!({"type": "test:border"}).to_string(),
    );
    packs.set(
        "placed_features",
        "test:border",
        json!({"feature":"test:border","placement":[]}).to_string(),
    );
    for id in ["minecraft:plains", "minecraft:desert"] {
        let mut biome = read("biomes", id);
        biome["features"] = json!([["test:border"]]);
        packs.set("biomes", id, biome.to_string());
    }
    let data = GeneratorData::load_with(&dir, registry, &packs).unwrap();
    let mut settings = read("settings", "minecraft:overworld");
    settings["sea_level"] = json!(49);
    let stem = json!({
        "type": "minecraft:overworld",
        "generator": {
            "type": "minecraft:noise", "settings": settings,
            "biome_source": {"type":"minecraft:checkerboard", "scale":0,
                "biomes":["minecraft:plains","minecraft:desert"]}
        }
    });
    let world = OverworldGenerator::for_world_with_settings(
        data,
        77,
        "minecraft:normal",
        "minecraft:overworld",
        false,
        Some(&stem),
        None,
    )
    .unwrap();
    let mut worker = world.worker();
    let mut region = std::array::from_fn(|i| {
        worker
            .generate_proto(ChunkPos::new(i as i32 % 3 - 1, i as i32 / 3 - 1))
            .unwrap()
    });
    let stats = worker.decorate(&mut region).unwrap();
    assert_eq!(
        (stats.placed, stats.failed, stats.unsupported),
        (1, 0, 0),
        "{:?}",
        stats.skipped
    );
    assert_eq!(
        region[4].block(0, 249, 0),
        registry.default_state("minecraft:gold_block").unwrap()
    );
}
