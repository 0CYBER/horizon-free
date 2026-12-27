use super::*;
use horizon_client::{chunk::Chunk, chunk_map::ChunkMap};
use horizon_world::registry::BlockRegistry;
use serde_json::json;
use std::sync::Arc;

#[test]
fn location_shape_uses_loaded_facts_and_rejects_whole_unsupported_conjunctions() {
    let registry = BlockRegistry::from_facts_json(
        &br#"{"defaults":{"minecraft:air":0,"minecraft:oak_log":1},"states":[
            ["air",true,false,"","minecraft:air"],
            ["log",false,false,"",{"id":"minecraft:oak_log","properties":{"axis":"x"}}]
        ]}"#[..],
    )
    .unwrap();
    let mut positive = Chunk::empty(0, 0);
    positive.set(5, 200, 4, 1);
    let mut negative = Chunk::empty(-1, -1);
    negative.set(13, 200, 12, 1);
    let mut chunks = ChunkMap::default();
    chunks.insert((0, 0), Arc::new(positive));
    chunks.insert((-1, -1), Arc::new(negative));
    let items = horizon_client::items::Items::for_tests(Default::default());
    let valid = json!({"type":"minecraft:location_check","offsetX":1,"predicate":{"block":{"blocks":"minecraft:oak_log","state":{"axis":"x"}}}});
    assert_eq!(
        loot_location_block(&valid, [4, 200, 4], &chunks, &registry, &items),
        Some(true)
    );
    assert_eq!(
        loot_location_block(&valid, [-4, 200, -4], &chunks, &registry, &items),
        Some(true)
    );
    assert_eq!(
        loot_location_block(&valid, [8, 200, 4], &chunks, &registry, &items),
        Some(false)
    );
    for (key, value) in [
        ("biomes", json!("minecraft:plains")),
        ("light", json!({"light":15})),
        ("dimension", json!("minecraft:overworld")),
    ] {
        let mut unsupported = valid.clone();
        unsupported["predicate"][key] = value;
        assert_eq!(
            loot_location_block(&unsupported, [4, 200, 4], &chunks, &registry, &items),
            None
        );
    }
    for value in [json!(1.5), json!(2147483648_i64), json!("1")] {
        let mut unsupported = valid.clone();
        unsupported["offsetX"] = value;
        assert_eq!(
            loot_location_block(&unsupported, [4, 200, 4], &chunks, &registry, &items),
            None
        );
    }
    let count = chunks.len();
    assert_eq!(
        loot_location_block(&valid, [32, 200, 32], &chunks, &registry, &items),
        Some(false),
        "an unloaded counterpart fails, as Level.isLoaded does"
    );
    assert_eq!(chunks.len(), count, "no chunk is loaded as a side effect");
}
