#![cfg(test)]
//! `neoforge:transformables` from a world's data packs to a held tool, and over the wire.
use crate::game::native_data_maps::DataMaps;
use crate::game::{Game, Hit, native_entity_refs::tests::with_game};
use horizon_client::{chunk::Chunk, data_maps_net::SyncedDataMaps, items::ItemStack};
use serde_json::{Value, json};
use std::sync::Arc;

fn copy(block: &str) -> Value {
    json!({"type": "minecraft:copy_properties", "source": {"id": block}})
}

/// The block, sound, loot table and damage `item` makes of `block` on `face`.
fn used(
    game: &mut Game<'_>,
    item: &str,
    block: &str,
    face: [i32; 3],
) -> Option<(String, String, Option<String>, u32)> {
    let registry = &game.pack.assets.registry;
    let id = registry.default_state(block).unwrap();
    game.world.set(0, 64, 0, id).unwrap();
    let hit = Hit {
        pos: [0, 64, 0],
        face,
        point: [0.5, 65.0, 0.5],
        inside: false,
    };
    let (new, sound, loot, damage, ..) = game.block_transform(&ItemStack::new(item, 1), &hit)?;
    let name = registry.state(new).unwrap().name.to_string();
    Some((name, sound, loot, damage))
}

#[test]
#[ignore = "daily"]
fn pack_transforms_follow_vanillas_merge_by_tool_and_reach_clients() {
    const AXE: &str = "minecraft:iron_axe";
    const HOE: &str = "minecraft:iron_hoe";
    const SHOVEL: &str = "minecraft:iron_shovel";
    const UP: [i32; 3] = [0, 1, 0];
    with_game(|game| {
        game.world
            .chunks
            .insert((0, 0), Arc::new(Chunk::empty(0, 0)));
        let root = tempfile::tempdir().unwrap();
        game.world_root = root.path().to_owned();
        game.options.dedicated = Some(Vec::new());
        let write = |pack: &str, file: Value| {
            let pack = root.path().join("datapacks").join(pack);
            let path = pack.join("data/neoforge/data_maps/block/transformables.json");
            std::fs::create_dir_all(path.parent().unwrap()).unwrap();
            std::fs::write(path, file.to_string()).unwrap();
            let meta = r#"{"pack":{"description":"Transformables fixture"}}"#;
            std::fs::write(pack.join("pack.mcmeta"), meta).unwrap();
        };
        write(
            "base",
            json!({"values": {
                "bricks": {"transformer": "axe", "transform_data": {
                    "block_state_provider": copy("minecraft:stone"),
                    "sound": "minecraft:block.anvil.use",
                    "loot": "minecraft:till/rooted_dirt",
                    "item_damage_per_use": 3,
                    "disallowed_faces": ["down"],
                    "consume_on_use": false
                }},
                "minecraft:oak_log": {"transformer": "minecraft:axe", "transform_data": {
                    "block_state_provider": copy("minecraft:stone")
                }},
                "minecraft:cobblestone": {"transformers": {
                    "minecraft:axe": {"block_state_provider": copy("minecraft:stone")},
                    "minecraft:shovel": {"block_state_provider": copy("minecraft:gravel")}
                }},
                "#minecraft:planks": {"transformer": "minecraft:axe", "transform_data": {
                    "block_state_provider": copy("minecraft:stone")
                }},
                "minecraft:glass": {"transformers": {
                    "minecraft:axe": {"block_state_provider": copy("test:missing")},
                    "minecraft:hoe": {"block_state_provider": copy("minecraft:stone"), "sound": "test:missing"},
                    "minecraft:shovel": {"block_state_provider": copy("minecraft:sand")}
                }}
            }}),
        );
        write(
            "top",
            json!({
                "values": {"minecraft:bricks": {"transformer": "minecraft:hoe", "transform_data": {
                    "block_state_provider": copy("minecraft:clay")
                }}},
                "remove": [{"key": "minecraft:cobblestone", "remover": "axe"}]
            }),
        );
        std::fs::write(
            root.path().join("datapacks.json"),
            r#"{"enabled":["file/base","file/top"],"disabled":[]}"#,
        )
        .unwrap();
        let resources = game.options.resources.clone();
        let packs = game.reload_datapacks(false, &[]).unwrap();
        game.world_tables = game
            .stage_world_tables(&packs, false, &resources)
            .unwrap()
            .0;

        let made = |used: Option<(String, String, Option<String>, u32)>| used.map(|used| used.0);
        // What the server does, then what a client makes of the synced map.
        for side in ["server", "client"] {
            assert_eq!(
                used(game, AXE, "minecraft:bricks", UP),
                Some((
                    "minecraft:stone".into(),
                    "minecraft:block.anvil.use".into(),
                    Some("minecraft:till/rooted_dirt".into()),
                    3
                )),
                "{side}"
            );
            for (item, block, face, expected) in [
                (AXE, "minecraft:bricks", [0, -1, 0], None),
                (HOE, "minecraft:bricks", UP, Some("minecraft:clay")),
                (
                    AXE,
                    "minecraft:oak_log",
                    UP,
                    Some("minecraft:stripped_oak_log"),
                ),
                (AXE, "minecraft:cobblestone", UP, None),
                (
                    SHOVEL,
                    "minecraft:cobblestone",
                    UP,
                    Some("minecraft:gravel"),
                ),
                (AXE, "minecraft:oak_planks", UP, None),
                (AXE, "minecraft:glass", UP, None),
                (HOE, "minecraft:glass", UP, None),
                (SHOVEL, "minecraft:glass", UP, Some("minecraft:sand")),
            ] {
                assert_eq!(
                    made(used(game, item, block, face)).as_deref(),
                    expected,
                    "{side}: {item} on {block}"
                );
            }
            let tables = Arc::get_mut(game.world_tables.as_mut().unwrap()).unwrap();
            let bytes = tables.data_maps.sync_snapshot().unwrap().unwrap().encode();
            let sent = SyncedDataMaps::decode(&bytes.unwrap()).unwrap();
            let mut received = DataMaps::from_synced(sent);
            received
                .bind_synced_transformables(&game.pack.assets.registry, Some(&tables.bound.files));
            tables.data_maps = received;
        }

        // A reload takes back what the files no longer give.
        write("top", json!({"replace": true, "values": {}}));
        let packs = game.reload_datapacks(false, &[]).unwrap();
        game.world_tables = game.stage_world_tables(&packs, true, &resources).unwrap().0;
        assert_eq!(used(game, AXE, "minecraft:bricks", UP), None);
    });
}
